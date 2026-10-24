//! Thumbnails for Files' icon view, made off the UI thread: the shell's own
//! (`IShellItemImageFactory::GetImage` with `SIIGBF_THUMBNAILONLY` — the same cache
//! Explorer fills), on two worker threads. The newest requests go first and the queue is
//! capped, so scrolling past a folder of photos makes only what is on screen.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Condvar, Mutex, OnceLock};

use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits,
    GetObjectW, HBITMAP, HGDIOBJ, ReleaseDC,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF, SIIGBF_RESIZETOFIT,
    SIIGBF_THUMBNAILONLY,
};
use windows::core::PCWSTR;

/// Requests waiting beyond this are dropped (oldest first): they scrolled out of view.
const QUEUE_MAX: usize = 256;
const WORKERS: usize = 2;

#[derive(Clone, Debug, PartialEq)]
pub struct Thumb {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Default)]
struct State {
    queue: VecDeque<(String, PathBuf, i32)>,
    pending: HashSet<String>,
    /// Finished, not yet taken by the UI; `None` = the file has no thumbnail.
    done: HashMap<String, Option<Thumb>>,
    started: bool,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static WAKE: Condvar = Condvar::new();
static SINK: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

/// Called (on a worker) when a thumbnail is ready — the UI repaints Files.
pub fn set_sink(sink: impl Fn() + Send + Sync + 'static) {
    let _ = SINK.set(Box::new(sink));
}

/// Kinds the shell makes thumbnails for (others get their icon, and are not queued).
pub fn has_thumbnail(path: &std::path::Path) -> bool {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp" | "tif" | "tiff" | "heic" | "heif" | "ico"
            | "jfif" | "avif" | "mp4" | "mkv" | "avi" | "mov" | "wmv" | "webm" | "m4v" | "pdf"
            | "psd" | "svg" | "dng" | "cr2" | "nef" | "arw"
    )
}

/// Ask for `path`'s thumbnail at `px` (physical pixels, the longer side) under `key`.
pub fn request(key: &str, path: &std::path::Path, px: i32) {
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let state = guard.get_or_insert_with(State::default);
    if state.pending.contains(key) || state.done.contains_key(key) {
        return;
    }
    state.pending.insert(key.to_string());
    state.queue.push_front((key.to_string(), path.to_path_buf(), px));
    while state.queue.len() > QUEUE_MAX {
        if let Some((old, _, _)) = state.queue.pop_back() {
            state.pending.remove(&old);
        }
    }
    if !state.started {
        state.started = true;
        for i in 0..WORKERS {
            let _ = std::thread::Builder::new()
                .name(format!("liteshell-thumbs-{i}"))
                .spawn(worker);
        }
    }
    WAKE.notify_one();
}

/// A finished request: `Some(Some(thumb))`, `Some(None)` = no thumbnail, `None` = not yet.
pub fn take(key: &str) -> Option<Option<Thumb>> {
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    guard.as_mut()?.done.remove(key)
}

fn worker() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    loop {
        let job = {
            let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(job) = guard.as_mut().and_then(|s| s.queue.pop_front()) {
                    break job;
                }
                guard = WAKE.wait(guard).unwrap_or_else(|e| e.into_inner());
            }
        };
        let (key, path, px) = job;
        let thumb = make(&path, px);
        {
            let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(state) = guard.as_mut() {
                state.pending.remove(&key);
                state.done.insert(key, thumb);
            }
        }
        if let Some(sink) = SINK.get() {
            sink();
        }
    }
}

fn make(path: &std::path::Path, px: i32) -> Option<Thumb> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let flags = SIIGBF(SIIGBF_THUMBNAILONLY.0 | SIIGBF_RESIZETOFIT.0);
        let bitmap = factory.GetImage(SIZE { cx: px, cy: px }, flags).ok()?;
        let thumb = to_rgba(bitmap);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        thumb
    }
}

/// A shell bitmap as top-down RGBA at its own size; an all-transparent one (no alpha
/// channel, only zeros) made opaque.
fn to_rgba(bitmap: HBITMAP) -> Option<Thumb> {
    unsafe {
        let mut bm = BITMAP::default();
        if GetObjectW(
            HGDIOBJ(bitmap.0),
            std::mem::size_of::<BITMAP>() as i32,
            Some((&mut bm as *mut BITMAP).cast()),
        ) == 0
        {
            return None;
        }
        let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
        if w <= 0 || h <= 0 {
            return None;
        }
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut px = vec![0u8; (w * h * 4) as usize];
        let dc = GetDC(None);
        let lines = GetDIBits(dc, bitmap, 0, h as u32, Some(px.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        if lines != h {
            return None;
        }
        let opaque = px.chunks_exact(4).all(|p| p[3] == 0);
        for p in px.chunks_exact_mut(4) {
            p.swap(0, 2);
            if opaque {
                p[3] = 255;
            }
        }
        Some(Thumb { width: w as u32, height: h as u32, rgba: px })
    }
}
