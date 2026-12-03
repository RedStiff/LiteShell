//! Live (video) wallpaper — X1.
//!
//! A video file loops under the desktop icons, entirely on the GPU: Media Foundation
//! decodes it into D3D11 textures (DXVA), a D3D11 video processor scales each frame to fill
//! every monitor straight into a composition swap chain, and DirectComposition shows that
//! swap chain over the desktop window's own (GDI) content. No frame is ever copied to the
//! CPU, so playing costs a few ms of one core a second and no frame buffers in RAM.
//!
//! The icons stay GDI: while the video shows, `desktop::paint` draws the changed part of
//! the icon layer twice — on black and on white — and [`submit_overlay`] turns the pair into
//! premultiplied BGRA (alpha = 1 − (white − black)) for a DirectComposition surface above
//! the video. That happens only when something on the desktop changes, not per frame.
//!
//! The picture / colour set in Windows stays as it is: it shows before the first frame,
//! when the video cannot be played and after a restore to Explorer.
//!
//! Playback holds the last frame (no decoding, no present) while nobody can see the
//! desktop — every monitor under a maximized / full-screen window, the session locked —
//! and, when the user asks for it, on battery / energy saver or over Remote Desktop.
//!
//! Stored in `%LOCALAPPDATA%\LiteShell\video-wallpaper.json`.

use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::core::{Interface, BOOL, GUID, HSTRING};
use windows::Win32::Foundation::{HMODULE, HWND, LPARAM, POINT, RECT, TRUE};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
    ID3D11VideoContext, ID3D11VideoDevice, ID3D11VideoProcessor,
    ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorInputView,
    ID3D11VideoProcessorOutputView, D3D11_BOX, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION, D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV,
    D3D11_VIDEO_COLOR, D3D11_VIDEO_COLOR_0, D3D11_VIDEO_COLOR_RGBA,
    D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_CAPS,
    D3D11_VIDEO_PROCESSOR_COLOR_SPACE, D3D11_VIDEO_PROCESSOR_CONTENT_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_STREAM, D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
    D3D11_VPIV_DIMENSION_TEXTURE2D, D3D11_VPOV_DIMENSION_TEXTURE2D,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionSurface, IDCompositionTarget,
    IDCompositionVisual,
};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM,
    DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIAdapter, IDXGIDevice, IDXGIFactory2, IDXGISwapChain1, DXGI_PRESENT,
    DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, InvalidateRect, HDC, HMONITOR, MONITORINFO,
};
use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer, IMFAttributes, IMFDXGIBuffer, IMFDXGIDeviceManager, IMFSample,
    IMFSourceReader, MFCreateAttributes, MFCreateDXGIDeviceManager, MFCreateMediaType,
    MFCreateSourceReaderFromURL, MFMediaType_Video, MFShutdown, MFStartup, MFVideoFormat_NV12,
    MFVideoFormat_RGB32, MFSTARTUP_LITE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE,
    MF_MT_SUBTYPE, MF_MT_YUV_MATRIX, MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READERF_ERROR, MF_SOURCE_READER_ALL_STREAMS,
    MF_SOURCE_READER_D3D_MANAGER, MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING,
    MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_VERSION,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
};
use windows::Win32::System::Variant::VT_I8;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetClientRect, GetForegroundWindow, GetSystemMetrics, IsIconic,
    IsWindowVisible, SM_REMOTESESSION, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use crate::logutil;
use crate::personalization::WallpaperFit;

const CONFIG_FILE: &str = "video-wallpaper.json";
/// What the picker lists — containers Media Foundation opens out of the box.
pub const VIDEO_EXTENSIONS: [&str; 6] = ["mp4", "m4v", "mov", "wmv", "avi", "mkv"];
/// How often the player asks whether anyone can see the desktop.
const VISIBILITY_POLL: Duration = Duration::from_millis(500);
/// Longest single wait — `stop` is noticed within this even without a wake-up.
const WAIT_SLICE: Duration = Duration::from_millis(100);
/// Further behind than this, the clock restarts at the current frame instead of racing.
const RESYNC_LATE: Duration = Duration::from_millis(1000);
/// Held this long, the decoder (its frame pool is most of the video's memory, ~170 MB for
/// 1920×1200 H.264) is let go; the last frame stays on screen. Resuming opens it again and
/// decodes forward to where it was, so the motion goes on without a jump.
const RELEASE_DECODER_AFTER: Duration = Duration::from_secs(15);
/// A lost GPU (driver update / reset) gets this many fresh starts before the picture stays.
const GPU_RETRIES: u32 = 3;
const GPU_RETRY_DELAY: Duration = Duration::from_secs(3);

/// The user's choice (Personalize → «Фон» → «Відео»).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// `None` = no video: the picture / colour shows.
    pub path: Option<PathBuf>,
    /// On battery or with energy saver on, the last frame stays.
    pub pause_on_battery: bool,
    /// In a Remote Desktop session (every frame would cross the network).
    pub pause_in_remote: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            path: None,
            pause_on_battery: true,
            pause_in_remote: false,
        }
    }
}

static CONFIG: Mutex<Option<Config>> = Mutex::new(None);

struct Player {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

static PLAYER: Mutex<Option<Player>> = Mutex::new(None);

/// The video owns the desktop's look: `desktop::paint` hands its icons to
/// [`submit_overlay`] instead of presenting them itself.
static OVERLAY_ON: AtomicBool = AtomicBool::new(false);

/// A changed part of the icon layer, premultiplied BGRA, `rect` wide rows.
struct OverlayUpdate {
    rect: RECT,
    full: bool,
    pixels: Vec<u8>,
}

/// Icon-layer updates waiting for the player thread (the only one touching the GPU).
static OVERLAY_QUEUE: Mutex<Vec<OverlayUpdate>> = Mutex::new(Vec::new());
/// Wakes the player: an overlay update, or `stop`.
static WAKE: Condvar = Condvar::new();

fn config_path() -> PathBuf {
    logutil::app_dir().join(CONFIG_FILE)
}

/// Current settings (read from disk once).
pub fn config() -> Config {
    let Ok(mut slot) = CONFIG.lock() else {
        return Config::default();
    };
    slot.get_or_insert_with(|| {
        std::fs::read(config_path())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    })
    .clone()
}

/// Save new settings; a new file restarts playback (off the caller's thread). The pause
/// rules are read live.
pub fn set_config(next: Config) {
    let path_changed = config().path != next.path;
    if let Ok(mut slot) = CONFIG.lock() {
        *slot = Some(next.clone());
    }
    let file = config_path();
    if let Some(parent) = file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(&next) {
        let _ = std::fs::write(file, json);
    }
    logutil::info(&format!(
        "video wallpaper: config path={} battery_pause={} remote_pause={}",
        next.path.as_deref().map_or_else(|| "(none)".into(), |p| p.display().to_string()),
        next.pause_on_battery,
        next.pause_in_remote
    ));
    if path_changed {
        std::thread::spawn(restart);
    }
}

pub fn is_video_file(path: &Path) -> bool {
    path.extension().is_some_and(|ext| {
        VIDEO_EXTENSIONS
            .iter()
            .any(|known| ext.eq_ignore_ascii_case(known))
    })
}

/// The video shows: the desktop paints its icons through [`submit_overlay`].
pub fn overlay_active() -> bool {
    OVERLAY_ON.load(Ordering::Acquire)
}

/// The desktop painted `dirty` of its icon layer on black (`black`) and on white
/// (`white`) — top-down 32bpp of `stride` bytes a row, covering its whole client. Queue it
/// for the GPU as premultiplied BGRA; `full` = `dirty` is the whole client.
pub fn submit_overlay(dirty: RECT, full: bool, black: &[u8], white: &[u8], stride: usize) {
    if !overlay_active() || dirty.right <= dirty.left || dirty.bottom <= dirty.top {
        return;
    }
    let w = (dirty.right - dirty.left) as usize;
    let h = (dirty.bottom - dirty.top) as usize;
    let mut pixels = Vec::with_capacity(w * h * 4);
    for y in dirty.top as usize..dirty.bottom as usize {
        let start = y * stride + dirty.left as usize * 4;
        let (Some(row_b), Some(row_w)) = (black.get(start..start + w * 4), white.get(start..start + w * 4)) else {
            return;
        };
        for (b, wh) in row_b.chunks_exact(4).zip(row_w.chunks_exact(4)) {
            // What shows through: how far white got lighter than black (averaged — ClearType
            // gives each channel its own coverage).
            let through = (i32::from(wh[0]) - i32::from(b[0]))
                + (i32::from(wh[1]) - i32::from(b[1]))
                + (i32::from(wh[2]) - i32::from(b[2]));
            let a = (255 - through / 3).clamp(0, 255) as u8;
            pixels.extend_from_slice(&[b[0].min(a), b[1].min(a), b[2].min(a), a]);
        }
    }
    if let Ok(mut queue) = OVERLAY_QUEUE.lock() {
        if full {
            queue.clear();
        }
        queue.push(OverlayUpdate { rect: dirty, full, pixels });
    }
    WAKE.notify_all();
}

/// Stop the player (if any) and start it again on the configured file — the desktop
/// window came up, the monitors changed, the file changed.
pub fn restart() {
    let Ok(mut slot) = PLAYER.lock() else {
        return;
    };
    if let Some(old) = slot.take() {
        end(old);
    }
    let Some(path) = config().path.filter(|path| path.is_file()) else {
        return;
    };
    if crate::desktop::hwnd().is_none() {
        // No surface yet — `desktop` calls `restart` once it has one.
        return;
    }
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let spawned = std::thread::Builder::new()
        .name("video-wallpaper".into())
        .spawn(move || player_thread(path, flag));
    match spawned {
        Ok(thread) => *slot = Some(Player { stop, thread }),
        Err(err) => logutil::info(&format!("video wallpaper: no thread: {err}")),
    }
}

/// Stop playback (the desktop window is going away).
pub fn stop() {
    if let Ok(mut slot) = PLAYER.lock() {
        if let Some(old) = slot.take() {
            end(old);
        }
    }
}

fn end(player: Player) {
    player.stop.store(true, Ordering::Relaxed);
    WAKE.notify_all();
    let _ = player.thread.join();
}

/// Monitor layout changed: new sizes — restart only when something plays.
pub fn layout_changed() {
    let running = PLAYER.lock().map(|slot| slot.is_some()).unwrap_or(false);
    if running {
        std::thread::spawn(restart);
    }
}

fn player_thread(path: PathBuf, stop: Arc<AtomicBool>) {
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    if unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }.is_err() {
        logutil::info("video wallpaper: MFStartup failed");
        unsafe { CoUninitialize() };
        return;
    }
    for attempt in 0..=GPU_RETRIES {
        let result = Presenter::new(&path).and_then(|mut presenter| presenter.run(&stop));
        // The presenter (and its composition tree) is gone: the window's own content again.
        OVERLAY_ON.store(false, Ordering::Release);
        if let Ok(mut queue) = OVERLAY_QUEUE.lock() {
            queue.clear();
        }
        crate::desktop::repaint_wallpaper();
        match result {
            Ok(()) => break,
            Err(err) => {
                logutil::info(&format!(
                    "video wallpaper: {} (attempt {}): {err}",
                    path.display(),
                    attempt + 1
                ));
                if attempt == GPU_RETRIES || !wait_until(Instant::now() + GPU_RETRY_DELAY, &stop) {
                    break;
                }
            }
        }
    }
    unsafe {
        let _ = MFShutdown();
        CoUninitialize();
    }
}

/// Wait until `until`, an overlay update or `stop`; `false` when told to stop.
fn wait_until(until: Instant, stop: &AtomicBool) -> bool {
    let Ok(mut queue) = OVERLAY_QUEUE.lock() else {
        return !stop.load(Ordering::Relaxed);
    };
    loop {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let now = Instant::now();
        if now >= until || !queue.is_empty() {
            return true;
        }
        queue = match WAKE.wait_timeout(queue, (until - now).min(WAIT_SLICE)) {
            Ok((queue, _)) => queue,
            Err(_) => return true,
        };
    }
}

fn pack(w: u32, h: u32) -> u64 {
    (u64::from(w) << 32) | u64::from(h)
}

fn unpack(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
    RECT { left, top, right, bottom }
}

/// What the reader says about the video.
struct VideoInfo {
    w: u32,
    h: u32,
    /// Frames per second as (numerator, denominator).
    rate: (u32, u32),
    bt709: bool,
}

/// Source reader on `path`: the video stream only, hardware-decoded to NV12 textures on
/// `manager`'s device.
fn open_reader(path: &Path, manager: &IMFDXGIDeviceManager) -> windows::core::Result<(IMFSourceReader, VideoInfo)> {
    unsafe {
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 2)?;
        let attrs = attrs.ok_or_else(windows::core::Error::empty)?;
        attrs.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, manager)?;
        attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), &attrs)?;
        let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        reader.SetStreamSelection(stream, true)?;
        let native = reader.GetNativeMediaType(stream, 0)?;
        let (w, h) = unpack(native.GetUINT64(&MF_MT_FRAME_SIZE)?);
        let rate = native
            .GetUINT64(&MF_MT_FRAME_RATE)
            .ok()
            .map(unpack)
            .filter(|(num, den)| *num > 0 && *den > 0)
            .unwrap_or((30, 1));
        // MFVideoTransferMatrix: 1 = BT.709, 2 = BT.601; untagged HD is BT.709.
        let bt709 = native
            .GetUINT32(&MF_MT_YUV_MATRIX)
            .map_or(h >= 720, |matrix| matrix == 1);
        let out = MFCreateMediaType()?;
        out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        reader.SetCurrentMediaType(stream, None, &out)?;
        Ok((reader, VideoInfo { w, h, rate, bt709 }))
    }
}

/// Decoder → video processor → composition swap chain, with the icon layer above it.
struct Presenter {
    path: PathBuf,
    /// `None` while held long enough to let the decoder go.
    reader: Option<IMFSourceReader>,
    manager: IMFDXGIDeviceManager,
    context: ID3D11DeviceContext,
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    swapchain: IDXGISwapChain1,
    dcomp: IDCompositionDevice,
    target: IDCompositionTarget,
    _visuals: [IDCompositionVisual; 3],
    overlay: IDCompositionSurface,
    /// Swap chain / overlay size = the desktop's client (the virtual screen).
    size: (u32, u32),
    streams: u32,
    frame_100ns: i64,
}

impl Presenter {
    fn new(path: &Path) -> windows::core::Result<Self> {
        let desktop = crate::desktop::hwnd().ok_or_else(windows::core::Error::empty)?;
        let mut client = RECT::default();
        unsafe { GetClientRect(desktop, &mut client)? };
        let size = ((client.right - client.left).max(1) as u32, (client.bottom - client.top).max(1) as u32);
        unsafe {
            // Device: decode + video processing, shared with Media Foundation's threads.
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            D3D11CreateDevice(
                None::<&IDXGIAdapter>,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let device = device.ok_or_else(windows::core::Error::empty)?;
            let context = context.ok_or_else(windows::core::Error::empty)?;
            if let Ok(multithread) = device.cast::<ID3D11Multithread>() {
                let _ = multithread.SetMultithreadProtected(true);
            }

            // Reader: hardware decode to NV12 textures on that device.
            let mut token = 0u32;
            let mut manager: Option<IMFDXGIDeviceManager> = None;
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.ok_or_else(windows::core::Error::empty)?;
            manager.ResetDevice(&device, token)?;
            let (reader, info) = open_reader(path, &manager)?;
            let VideoInfo { w: vw, h: vh, rate: (rate_num, rate_den), bt709 } = info;

            // Video processor: NV12 at the video's size → BGRA at the desktop's size.
            let video_device: ID3D11VideoDevice = device.cast()?;
            let video_context: ID3D11VideoContext = context.cast()?;
            let rate = DXGI_RATIONAL { Numerator: rate_num, Denominator: rate_den };
            let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: rate,
                InputWidth: vw,
                InputHeight: vh,
                OutputFrameRate: rate,
                OutputWidth: size.0,
                OutputHeight: size.1,
                Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
            };
            let enumerator = video_device.CreateVideoProcessorEnumerator(&desc)?;
            let mut caps = D3D11_VIDEO_PROCESSOR_CAPS::default();
            enumerator.GetVideoProcessorCaps(&mut caps)?;
            let processor = video_device.CreateVideoProcessor(&enumerator, 0)?;

            // One stream per monitor, each filled (cropped to its aspect); past what the
            // processor takes, one stream spanning the virtual screen.
            let (virt_x, virt_y) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
            let mut areas: Vec<RECT> = crate::work_area::list_monitor_rects()
                .into_iter()
                .map(|m| rect(m.left - virt_x, m.top - virt_y, m.right - virt_x, m.bottom - virt_y))
                .collect();
            if areas.is_empty() || areas.len() > caps.MaxInputStreams.max(1) as usize {
                areas = vec![rect(0, 0, size.0 as i32, size.1 as i32)];
            }
            // Bitfield: Usage:1 RGB_Range:1 YCbCr_Matrix:1 YCbCr_xvYCC:1 Nominal_Range:2.
            let input_space = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                _bitfield: (u32::from(bt709) << 2) | (1 << 4),
            };
            for (i, area) in areas.iter().enumerate() {
                let i = i as u32;
                let place = crate::personalization::placement(
                    WallpaperFit::Fill,
                    vw as i32,
                    vh as i32,
                    area.right - area.left,
                    area.bottom - area.top,
                );
                let (sx, sy, sw, sh) = place.src;
                video_context.VideoProcessorSetStreamFrameFormat(&processor, i, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
                video_context.VideoProcessorSetStreamColorSpace(&processor, i, &input_space);
                video_context.VideoProcessorSetStreamAutoProcessingMode(&processor, i, false);
                video_context.VideoProcessorSetStreamSourceRect(&processor, i, true, Some(&rect(sx, sy, sx + sw, sy + sh)));
                video_context.VideoProcessorSetStreamDestRect(&processor, i, true, Some(area));
            }
            video_context.VideoProcessorSetOutputColorSpace(
                &processor,
                &D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 },
            );
            let black = D3D11_VIDEO_COLOR {
                Anonymous: D3D11_VIDEO_COLOR_0 {
                    RGBA: D3D11_VIDEO_COLOR_RGBA { R: 0.0, G: 0.0, B: 0.0, A: 1.0 },
                },
            };
            video_context.VideoProcessorSetOutputBackgroundColor(&processor, false, &black);
            video_context.VideoProcessorSetOutputTargetRect(&processor, false, None);

            // Composition: swap chain (video) with the icon surface above, over the window.
            let dxgi_device: IDXGIDevice = device.cast()?;
            let factory: IDXGIFactory2 = dxgi_device.GetAdapter()?.GetParent()?;
            let chain_desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: size.0,
                Height: size.1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                ..Default::default()
            };
            let swapchain = factory.CreateSwapChainForComposition(&device, &chain_desc, None)?;
            let dcomp: IDCompositionDevice = DCompositionCreateDevice(&dxgi_device)?;
            let target = dcomp.CreateTargetForHwnd(desktop, true)?;
            let root = dcomp.CreateVisual()?;
            let video = dcomp.CreateVisual()?;
            let icons = dcomp.CreateVisual()?;
            video.SetContent(&swapchain)?;
            let overlay = dcomp.CreateSurface(size.0, size.1, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ALPHA_MODE_PREMULTIPLIED)?;
            icons.SetContent(&overlay)?;
            root.AddVisual(&video, false, None)?;
            root.AddVisual(&icons, true, &video)?;
            target.SetRoot(&root)?;
            // Not committed yet: the tree shows once it has a frame and the icons.

            logutil::info(&format!(
                "video wallpaper: {} {vw}x{vh} @ {rate_num}/{rate_den} fps {} → {}x{} on {} stream(s)",
                path.display(),
                if bt709 { "BT.709" } else { "BT.601" },
                size.0,
                size.1,
                areas.len()
            ));
            Ok(Self {
                path: path.to_path_buf(),
                reader: Some(reader),
                manager,
                context,
                video_device,
                video_context,
                enumerator,
                processor,
                swapchain,
                dcomp,
                target,
                _visuals: [root, video, icons],
                overlay,
                size,
                streams: areas.len() as u32,
                frame_100ns: i64::from(rate_den) * 10_000_000 / i64::from(rate_num),
            })
        }
    }

    /// Play until `stop`; `Err` = the GPU / file failed.
    fn run(&mut self, stop: &AtomicBool) -> windows::core::Result<()> {
        // From here the desktop paints its icons for us — a full layer first.
        OVERLAY_ON.store(true, Ordering::Release);
        if let Some(desktop) = crate::desktop::hwnd() {
            unsafe {
                let _ = InvalidateRect(Some(desktop), None, false);
            }
        }
        let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        let frame_len = Duration::from_nanos(self.frame_100ns as u64 * 100);
        let mut shown = false;
        let mut have_icons = false;
        let mut have_frame = false;
        let mut pending: Option<(IMFSample, i64)> = None;
        // Media time of the current loop's start, so the clock runs on across the wrap.
        let mut loop_base: i64 = 0;
        let mut last_ts: i64 = 0;
        let mut empty_loops = 0;
        // (wall clock, media time) the clock was last set on.
        let mut sync: Option<(Instant, i64)> = None;
        let mut next_poll = Instant::now();
        let mut visible = true;
        let mut held_since: Option<Instant> = None;
        // After the decoder was let go: frames before this media time (of the loop) are
        // decoded but not shown.
        let mut skip_until: Option<i64> = None;
        loop {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            let updates = OVERLAY_QUEUE.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default();
            let mut uploaded = false;
            for update in updates {
                // A part only means something on top of a whole layer.
                if update.full || have_icons {
                    self.upload(&update)?;
                    have_icons |= update.full;
                    uploaded = true;
                }
            }
            if !shown && have_icons && have_frame {
                unsafe { self.dcomp.Commit()? };
                shown = true;
                logutil::info("video wallpaper: shown");
            } else if shown && uploaded {
                unsafe { self.dcomp.Commit()? };
            }
            if Instant::now() >= next_poll {
                let now_visible = should_play();
                if now_visible != visible {
                    logutil::info(&format!(
                        "video wallpaper: {}",
                        if now_visible { "resume" } else { "hold (desktop not seen)" }
                    ));
                    visible = now_visible;
                    sync = None;
                }
                next_poll = Instant::now() + VISIBILITY_POLL;
            }
            // Held: the last frame stays; the first one is shown regardless.
            if !visible && have_frame {
                let since = *held_since.get_or_insert_with(Instant::now);
                if self.reader.is_some() && since.elapsed() >= RELEASE_DECODER_AFTER {
                    pending = None;
                    self.reader = None;
                    logutil::info("video wallpaper: decoder released while held");
                }
                if !wait_until(next_poll, stop) {
                    return Ok(());
                }
                continue;
            }
            held_since = None;
            if self.reader.is_none() {
                let (reader, _) = open_reader(&self.path, &self.manager)?;
                // Back to the frame after the one on screen: seek lands on the key frame
                // before it, the rest is decoded without showing.
                let resume = last_ts + self.frame_100ns;
                seek(&reader, resume)?;
                skip_until = Some(resume);
                self.reader = Some(reader);
                logutil::info(&format!("video wallpaper: decoder reopened at {} ms", resume / 10_000));
            }
            let Some(reader) = self.reader.as_ref() else {
                continue;
            };
            if pending.is_none() {
                let mut flags = 0u32;
                let mut ts = 0i64;
                let mut sample: Option<IMFSample> = None;
                unsafe {
                    reader.ReadSample(stream, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample))?;
                }
                if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
                    return Err(windows::core::Error::empty());
                }
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    // A file with no frames would spin here.
                    empty_loops += 1;
                    if empty_loops > 3 {
                        return Err(windows::core::Error::empty());
                    }
                    // A resume point past the end (the frame on screen was the last one).
                    skip_until = None;
                    loop_base += last_ts + self.frame_100ns;
                    last_ts = 0;
                    seek(reader, 0)?;
                    continue;
                }
                let Some(sample) = sample else {
                    continue;
                };
                empty_loops = 0;
                if skip_until.is_some_and(|until| ts < until) {
                    continue;
                }
                skip_until = None;
                last_ts = ts;
                pending = Some((sample, loop_base + ts));
            }
            let Some((sample, media)) = pending.as_ref() else {
                continue;
            };
            let (at, base) = *sync.get_or_insert((Instant::now(), *media));
            let due = at + Duration::from_nanos(((media - base).max(0) as u64) * 100);
            let now = Instant::now();
            if now < due && have_frame {
                if !wait_until(due.min(next_poll), stop) {
                    return Ok(());
                }
                continue;
            }
            if now > due + RESYNC_LATE {
                sync = Some((now, *media));
            } else if now > due + frame_len * 2 && have_frame {
                // Behind (a busy moment): skip showing this one, decode on.
                pending = None;
                continue;
            }
            self.present(sample)?;
            have_frame = true;
            pending = None;
        }
    }

    /// Scale the decoded frame into the swap chain and present it.
    fn present(&self, sample: &IMFSample) -> windows::core::Result<()> {
        unsafe {
            let buffer = sample.GetBufferByIndex(0)?;
            let dxgi: IMFDXGIBuffer = buffer.cast()?;
            let mut raw = std::ptr::null_mut();
            dxgi.GetResource(&ID3D11Texture2D::IID, &mut raw)?;
            let texture = ID3D11Texture2D::from_raw(raw);
            let slice = dxgi.GetSubresourceIndex()?;
            let input_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: slice },
                },
            };
            let mut input: Option<ID3D11VideoProcessorInputView> = None;
            self.video_device
                .CreateVideoProcessorInputView(&texture, &self.enumerator, &input_desc, Some(&mut input))?;
            let back: ID3D11Texture2D = self.swapchain.GetBuffer(0)?;
            let output_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                },
            };
            let mut output: Option<ID3D11VideoProcessorOutputView> = None;
            self.video_device
                .CreateVideoProcessorOutputView(&back, &self.enumerator, &output_desc, Some(&mut output))?;
            let output = output.ok_or_else(windows::core::Error::empty)?;
            let streams: Vec<D3D11_VIDEO_PROCESSOR_STREAM> = (0..self.streams)
                .map(|_| D3D11_VIDEO_PROCESSOR_STREAM {
                    Enable: TRUE,
                    pInputSurface: ManuallyDrop::new(input.clone()),
                    ..Default::default()
                })
                .collect();
            let blt = self.video_context.VideoProcessorBlt(&self.processor, &output, 0, &streams);
            for stream in streams {
                drop(ManuallyDrop::into_inner(stream.pInputSurface));
            }
            blt?;
            self.swapchain.Present(0, DXGI_PRESENT(0)).ok()
        }
    }

    /// Copy a changed part of the icon layer into the composition surface (not committed).
    fn upload(&self, update: &OverlayUpdate) -> windows::core::Result<()> {
        let r = update.rect;
        let (w, h) = ((r.right - r.left) as u32, (r.bottom - r.top) as u32);
        if r.left < 0 || r.top < 0 || r.right as u32 > self.size.0 || r.bottom as u32 > self.size.1 {
            return Ok(());
        }
        unsafe {
            let mut offset = POINT::default();
            let texture: ID3D11Texture2D = self.overlay.BeginDraw(Some(&r), &mut offset)?;
            let area = D3D11_BOX {
                left: offset.x as u32,
                top: offset.y as u32,
                front: 0,
                right: offset.x as u32 + w,
                bottom: offset.y as u32 + h,
                back: 1,
            };
            self.context.UpdateSubresource(&texture, 0, Some(&area), update.pixels.as_ptr().cast(), w * 4, 0);
            self.overlay.EndDraw()
        }
    }
}

impl Drop for Presenter {
    fn drop(&mut self) {
        // Take the tree off the window before the device goes.
        unsafe {
            let _ = self.target.SetRoot(None::<&IDCompositionVisual>);
            let _ = self.dcomp.Commit();
            let _ = self.dcomp.WaitForCommitCompletion();
        }
    }
}

/// Go to `at_100ns` (the reader lands on the key frame at or before it).
fn seek(reader: &IMFSourceReader, at_100ns: i64) -> windows::core::Result<()> {
    let mut at = PROPVARIANT::default();
    unsafe {
        let inner = &mut *at.Anonymous.Anonymous;
        inner.vt = VT_I8;
        inner.Anonymous.hVal = at_100ns;
        reader.SetCurrentPosition(&GUID::zeroed(), &at)
    }
}

/// Whether a frame now would be seen and the user's rules allow playing.
fn should_play() -> bool {
    let cfg = config();
    if cfg.pause_in_remote && unsafe { GetSystemMetrics(SM_REMOTESESSION) } != 0 {
        return false;
    }
    if cfg.pause_on_battery {
        let mut power = SYSTEM_POWER_STATUS::default();
        if unsafe { GetSystemPowerStatus(&mut power) }.is_ok()
            // ACLineStatus 0 = on battery; SystemStatusFlag 1 = energy saver on.
            && (power.ACLineStatus == 0 || power.SystemStatusFlag == 1)
        {
            return false;
        }
    }
    let Some(desktop) = crate::desktop::hwnd() else {
        return false;
    };
    unsafe {
        if !IsWindowVisible(desktop).as_bool() {
            return false;
        }
        // Locked / secure desktop: no foreground window of this session.
        if GetForegroundWindow().0.is_null() {
            return false;
        }
    }
    !all_monitors_covered(desktop)
}

struct Coverage {
    desktop: HWND,
    /// Work areas still visible somewhere.
    open: Vec<RECT>,
}

/// Every monitor's work area lies under one app window (maximized / full screen).
fn all_monitors_covered(desktop: HWND) -> bool {
    let mut work: Vec<RECT> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(collect_work_area),
            LPARAM(&mut work as *mut Vec<RECT> as isize),
        );
    }
    if work.is_empty() {
        return false;
    }
    let mut coverage = Coverage { desktop, open: work };
    unsafe {
        let _ = EnumWindows(
            Some(cover_window),
            LPARAM(&mut coverage as *mut Coverage as isize),
        );
    }
    coverage.open.is_empty()
}

unsafe extern "system" fn collect_work_area(
    monitor: HMONITOR,
    _: HDC,
    _: *mut RECT,
    data: LPARAM,
) -> BOOL {
    let list = unsafe { &mut *(data.0 as *mut Vec<RECT>) };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        list.push(info.rcWork);
    }
    TRUE
}

/// Classes that are part of the desktop, not windows over it.
const DESKTOP_CLASSES: [&str; 4] = ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"];

unsafe extern "system" fn cover_window(hwnd: HWND, data: LPARAM) -> BOOL {
    let coverage = unsafe { &mut *(data.0 as *mut Coverage) };
    if hwnd == coverage.desktop {
        return TRUE;
    }
    let mut frame = RECT::default();
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return TRUE;
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4);
        if cloaked != 0 {
            return TRUE;
        }
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut frame as *mut RECT).cast(),
            std::mem::size_of::<RECT>() as u32,
        )
        .is_err()
        {
            return TRUE;
        }
        // Cheap test before the class name.
        if !coverage.open.iter().any(|work| covers(frame, *work)) {
            return TRUE;
        }
        let mut buf = [0u16; 64];
        let len = GetClassNameW(hwnd, &mut buf).max(0) as usize;
        let class = String::from_utf16_lossy(&buf[..len]);
        if DESKTOP_CLASSES.contains(&class.as_str()) {
            return TRUE;
        }
    }
    coverage.open.retain(|work| !covers(frame, *work));
    if coverage.open.is_empty() {
        // Done — stop enumerating.
        return BOOL(0);
    }
    TRUE
}

/// `win` covers `area` (a couple of px of slack for frame rounding).
fn covers(win: RECT, area: RECT) -> bool {
    const SLACK: i32 = 2;
    win.left <= area.left + SLACK
        && win.top <= area.top + SLACK
        && win.right >= area.right - SLACK
        && win.bottom >= area.bottom - SLACK
}

/// Video size scaled (aspect kept) so it covers `target`.
fn cover_size(video: (u32, u32), target: (u32, u32)) -> (u32, u32) {
    let (vw, vh) = (video.0.max(1) as f64, video.1.max(1) as f64);
    let (tw, th) = (target.0.max(1) as f64, target.1.max(1) as f64);
    let scale = (tw / vw).max(th / vh);
    // Even sizes: the processor's chroma works in 2×2 blocks.
    let even = |v: f64| ((v.ceil() as u32 + 1) & !1).max(2);
    (even(vw * scale), even(vh * scale))
}

/// First frame of `path`, about `max` — RGBA for the picker's card. Software decode (no
/// GPU device per thumbnail); `None` when Media Foundation cannot read the file. Call it
/// off the UI thread.
pub fn thumbnail(path: &Path, max: (u32, u32)) -> Option<(usize, usize, Vec<u8>)> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if MFStartup(MF_VERSION, MFSTARTUP_LITE).is_err() {
            return None;
        }
    }
    let result = first_frame(path, max);
    unsafe {
        let _ = MFShutdown();
        CoUninitialize();
    }
    result
}

fn first_frame(path: &Path, max: (u32, u32)) -> Option<(usize, usize, Vec<u8>)> {
    unsafe {
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 1).ok()?;
        let attrs = attrs?;
        attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1).ok()?;
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), &attrs).ok()?;
        let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false).ok()?;
        reader.SetStreamSelection(stream, true).ok()?;
        let native = reader.GetNativeMediaType(stream, 0).ok()?;
        let video = unpack(native.GetUINT64(&MF_MT_FRAME_SIZE).ok()?);
        // Covering half of `max`: a card crops it to its own shape anyway.
        let (w, h) = cover_size(video, (max.0 / 2, max.1 / 2));
        let out = MFCreateMediaType().ok()?;
        out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).ok()?;
        out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32).ok()?;
        out.SetUINT64(&MF_MT_FRAME_SIZE, pack(w, h)).ok()?;
        reader.SetCurrentMediaType(stream, None, &out).ok()?;
        let (w, h) = unpack(reader.GetCurrentMediaType(stream).ok()?.GetUINT64(&MF_MT_FRAME_SIZE).ok()?);
        for _ in 0..8 {
            let mut flags = 0u32;
            let mut sample: Option<IMFSample> = None;
            reader
                .ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample))
                .ok()?;
            if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 | MF_SOURCE_READERF_ERROR.0) as u32 != 0 {
                return None;
            }
            let Some(sample) = sample else {
                continue;
            };
            let buffer = sample.ConvertToContiguousBuffer().ok()?;
            let planar: IMF2DBuffer = buffer.cast().ok()?;
            let mut scan0: *mut u8 = std::ptr::null_mut();
            let mut pitch = 0i32;
            planar.Lock2D(&mut scan0, &mut pitch).ok()?;
            let row = w as usize * 4;
            let mut rgba = Vec::with_capacity(row * h as usize);
            for y in 0..h as isize {
                let src = std::slice::from_raw_parts(scan0.offset(y * pitch as isize), row);
                for px in src.chunks_exact(4) {
                    rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
                }
            }
            let _ = planar.Unlock2D();
            return Some((w as usize, h as usize, rgba));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_size_fills_and_keeps_aspect() {
        // 16:10 video on a 16:9 box: width matches, height overflows (cropped by the card).
        assert_eq!(cover_size((1920, 1200), (2560, 1440)), (2560, 1600));
        assert_eq!(cover_size((1920, 1200), (1920, 1200)), (1920, 1200));
        let (w, h) = cover_size((1920, 1200), (124, 78));
        assert!(w >= 124 && h >= 78 && w % 2 == 0 && h % 2 == 0);
    }

    #[test]
    fn covers_with_slack() {
        let work = rect(0, 0, 1920, 1040);
        assert!(covers(rect(1, 0, 1919, 1040), work));
        assert!(!covers(rect(0, 0, 1000, 1040), work));
    }

    #[test]
    fn overlay_alpha_from_black_and_white() {
        OVERLAY_ON.store(true, Ordering::Release);
        // 3 px: nothing drawn, opaque red, white at half coverage.
        let black = [0, 0, 0, 0, 0, 0, 255, 0, 128, 128, 128, 0];
        let white = [255, 255, 255, 0, 0, 0, 255, 0, 255, 255, 255, 0];
        submit_overlay(rect(0, 0, 3, 1), true, &black, &white, 12);
        let update = OVERLAY_QUEUE.lock().unwrap().pop().unwrap();
        OVERLAY_ON.store(false, Ordering::Release);
        assert_eq!(&update.pixels[0..4], &[0, 0, 0, 0]);
        assert_eq!(&update.pixels[4..8], &[0, 0, 255, 255]);
        assert_eq!(&update.pixels[8..12], &[128, 128, 128, 128]);
    }
}
