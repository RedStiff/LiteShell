//! Now playing (Seelen-style media controls, native): the system media session —
//! `GlobalSystemMediaTransportControlsSessionManager`, the one the media keys and the stock
//! flyout drive — read in this process, no host behind it. A worker thread re-reads the
//! current session on its change events (track, play / pause, session switch) and keeps a
//! snapshot the UI paints from; ⏮ ⏯ ⏭ go out on a thread of their own. The manager's events
//! need a packaged app to be reliable, so a slow re-read backs them up: a player started
//! while nothing played only shows in a manager asked for anew (`IDLE_POLL`).

use std::hash::{Hash, Hasher};
use std::sync::Mutex;
use std::time::Duration;

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Storage::Streams::DataReader;

use crate::logutil;

/// No session: ask for a new manager this often (it is what sees a player started later).
const IDLE_POLL: Duration = Duration::from_secs(10);
/// A session: its events say what changed; this only backs up a missed one.
const PLAYING_POLL: Duration = Duration::from_secs(30);
/// Cover art is scaled to fit this square (px) — what the card shows at 150 % and then some.
const ART_PX: u32 = 128;

#[derive(Clone, Debug, PartialEq)]
pub struct MediaState {
    /// The player (its AUMID, tidied: `Spotify`, `chrome`).
    pub app: String,
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub can_prev: bool,
    pub can_next: bool,
    pub can_toggle: bool,
    /// Cover art as RGBA; `art_key` changes when it does (texture cache key).
    pub art: Option<Art>,
    pub art_key: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Art {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaCmd {
    Previous,
    PlayPause,
    Next,
}

static STATE: Mutex<Option<MediaState>> = Mutex::new(None);

/// What is playing now; `None` = no media session.
pub fn current() -> Option<MediaState> {
    STATE.lock().ok().and_then(|state| state.clone())
}

/// The bar chip's per-frame read: what is playing, without cloning the cover art.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaBrief {
    pub app: String,
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub can_toggle: bool,
    pub can_next: bool,
}

pub fn brief() -> Option<MediaBrief> {
    let state = STATE.lock().ok()?;
    state.as_ref().map(|m| MediaBrief {
        app: m.app.clone(),
        title: m.title.clone(),
        artist: m.artist.clone(),
        playing: m.playing,
        can_toggle: m.can_toggle,
        can_next: m.can_next,
    })
}

/// Start the worker; `on_change` runs (on the worker) whenever the snapshot changes.
pub fn start(on_change: impl Fn() + Send + 'static) {
    let spawned = std::thread::Builder::new()
        .name("liteshell-media".into())
        .spawn(move || {
            init_mta();
            let (tx, rx) = std::sync::mpsc::channel::<()>();
            let mut manager: Option<Manager> = None;
            let mut watched: Option<Watched> = None;
            loop {
                if manager.is_none() {
                    manager = request_manager();
                    if let Some(m) = &manager {
                        watch_manager(m, &tx);
                    }
                }
                let next = manager.as_ref().and_then(|m| snapshot(m, &current()));
                // The events of the session now current (a new player, or the next one).
                let session = manager.as_ref().and_then(|m| m.GetCurrentSession().ok());
                watched = rewatch(watched, session, &tx);
                // A manager asked for while nothing played does not see a player that starts
                // later (its session list stays empty) — ask anew until there is one.
                if next.is_none() {
                    manager = None;
                }
                let changed = STATE
                    .lock()
                    .map(|mut state| {
                        let changed = *state != next;
                        *state = next;
                        changed
                    })
                    .unwrap_or(false);
                if changed {
                    match current() {
                        Some(m) => logutil::info(&format!(
                            "media: {} — {} / {} playing={} art={}",
                            m.app,
                            m.title,
                            m.artist,
                            m.playing,
                            m.art.is_some()
                        )),
                        None => logutil::info("media: no session"),
                    }
                    on_change();
                }
                let wait = if STATE.lock().map(|s| s.is_some()).unwrap_or(false) { PLAYING_POLL } else { IDLE_POLL };
                if let Err(std::sync::mpsc::RecvTimeoutError::Disconnected) = rx.recv_timeout(wait) {
                    return;
                }
                // Events come in bursts (a new track: properties, then playback info).
                std::thread::sleep(Duration::from_millis(150));
                while rx.try_recv().is_ok() {}
            }
        });
    if let Err(err) = spawned {
        logutil::error(&format!("media: worker failed: {err}"));
    }
}

/// ⏮ ⏯ ⏭ on the current session, off the calling (UI) thread.
pub fn command(cmd: MediaCmd) {
    std::thread::spawn(move || {
        init_mta();
        let Some(session) = request_manager().and_then(|m| m.GetCurrentSession().ok()) else {
            return;
        };
        let sent = match cmd {
            MediaCmd::Previous => session.TrySkipPreviousAsync(),
            MediaCmd::PlayPause => session.TryTogglePlayPauseAsync(),
            MediaCmd::Next => session.TrySkipNextAsync(),
        }
        .and_then(|op| op.get());
        logutil::info(&format!("media: {cmd:?} → {sent:?}"));
    });
}

fn init_mta() {
    let _ = unsafe {
        windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_MULTITHREADED,
        )
    };
}

/// The session whose change events the worker listens to, and their registrations.
struct Watched {
    session: Session,
    properties: i64,
    playback: i64,
}

/// A session switch or list change wakes the worker.
fn watch_manager(manager: &Manager, tx: &std::sync::mpsc::Sender<()>) {
    use windows::Foundation::TypedEventHandler;
    let wake = tx.clone();
    let _ = manager.CurrentSessionChanged(&TypedEventHandler::new(move |_, _| {
        let _ = wake.send(());
        Ok(())
    }));
    let wake = tx.clone();
    let _ = manager.SessionsChanged(&TypedEventHandler::new(move |_, _| {
        let _ = wake.send(());
        Ok(())
    }));
}

/// Listen to `session`'s track / playback changes (dropping the previous session's).
fn rewatch(old: Option<Watched>, session: Option<Session>, tx: &std::sync::mpsc::Sender<()>) -> Option<Watched> {
    use windows::Foundation::TypedEventHandler;
    // A fresh proxy each time: the same session is the same player (its AUMID).
    let id = |s: &Session| s.SourceAppUserModelId().map(|h| h.to_string()).unwrap_or_default();
    let same = match (&old, &session) {
        (Some(w), Some(s)) => id(&w.session) == id(s),
        (None, None) => true,
        _ => false,
    };
    if same {
        return old;
    }
    if let Some(w) = old {
        let _ = w.session.RemoveMediaPropertiesChanged(w.properties);
        let _ = w.session.RemovePlaybackInfoChanged(w.playback);
    }
    let session = session?;
    let wake = tx.clone();
    let properties = session
        .MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| {
            let _ = wake.send(());
            Ok(())
        }))
        .unwrap_or(0);
    let wake = tx.clone();
    let playback = session
        .PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| {
            let _ = wake.send(());
            Ok(())
        }))
        .unwrap_or(0);
    Some(Watched { session, properties, playback })
}

fn request_manager() -> Option<Manager> {
    match Manager::RequestAsync().and_then(|op| op.get()) {
        Ok(manager) => Some(manager),
        Err(err) => {
            logutil::info(&format!("media: session manager unavailable: {err}"));
            None
        }
    }
}

/// The current session now; the cover art is fetched again only for a new track.
fn snapshot(manager: &Manager, previous: &Option<MediaState>) -> Option<MediaState> {
    let session = manager.GetCurrentSession().ok()?;
    let props = match session.TryGetMediaPropertiesAsync().and_then(|op| op.get()) {
        Ok(props) => props,
        Err(err) => {
            logutil::info(&format!("media: properties failed: {err}"));
            return None;
        }
    };
    let title = props.Title().map(|h| h.to_string()).unwrap_or_default();
    let artist = props.Artist().map(|h| h.to_string()).unwrap_or_default();
    let info = session.GetPlaybackInfo().ok()?;
    let playing = info.PlaybackStatus().ok() == Some(Status::Playing);
    let controls = info.Controls().ok();
    let flag = |f: fn(&windows::Media::Control::GlobalSystemMediaTransportControlsSessionPlaybackControls) -> windows::core::Result<bool>| {
        controls.as_ref().and_then(|c| f(c).ok()).unwrap_or(false)
    };
    let app = tidy_app(&session);
    // A player without tags (a plain file) still gets its card, named after the player.
    let title = if title.is_empty() { app.clone() } else { title };
    let art_key = {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (&app, &title, &artist).hash(&mut hasher);
        hasher.finish()
    };
    let art = match previous {
        Some(old) if old.art_key == art_key => old.art.clone(),
        _ => props.Thumbnail().ok().and_then(|thumb| read_art(&thumb)),
    };
    Some(MediaState {
        app,
        title,
        artist,
        playing,
        can_prev: flag(|c| c.IsPreviousEnabled()),
        can_next: flag(|c| c.IsNextEnabled()),
        can_toggle: flag(|c| c.IsPlayPauseToggleEnabled()),
        art,
        art_key,
    })
}

/// `Spotify.exe` → `Spotify`; a packaged `Family!App` → `Family`'s first part.
fn tidy_app(session: &Session) -> String {
    let aumid = session
        .SourceAppUserModelId()
        .map(|h| h.to_string())
        .unwrap_or_default();
    let name = aumid.rsplit(['\\', '/']).next().unwrap_or(&aumid);
    let name = name.split('!').next().unwrap_or(name);
    let name = name.split('_').next().unwrap_or(name);
    let name = name.strip_suffix(".exe").unwrap_or(name);
    name.rsplit('.').next().unwrap_or(name).to_string()
}

fn read_art(thumb: &windows::Storage::Streams::IRandomAccessStreamReference) -> Option<Art> {
    let stream = thumb.OpenReadAsync().ok()?.get().ok()?;
    let size = u32::try_from(stream.Size().ok()?).ok()?.min(8 * 1024 * 1024);
    if size == 0 {
        return None;
    }
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0).ok()?).ok()?;
    reader.LoadAsync(size).ok()?.get().ok()?;
    let mut bytes = vec![0u8; size as usize];
    reader.ReadBytes(&mut bytes).ok()?;
    let image = image::load_from_memory(&bytes).ok()?;
    let image = image.thumbnail(ART_PX, ART_PX).to_rgba8();
    Some(Art {
        width: image.width(),
        height: image.height(),
        rgba: image.into_raw(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Live: prints the sessions this code sees (start a player first).
    #[test]
    #[ignore]
    fn live_sessions() {
        init_mta();
        let manager = request_manager().expect("manager");
        let count = manager.GetSessions().and_then(|v| v.Size());
        println!("sessions={count:?}");
        println!("snapshot={:?}", snapshot(&manager, &None).map(|m| (m.app, m.title, m.playing)));
    }
}
