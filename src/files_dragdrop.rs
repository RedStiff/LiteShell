//! OLE drag & drop of the Files window, as Explorer's: a drop on a folder row goes to that
//! folder's own shell drop target, anywhere else in the window to the open folder's — so
//! copy / move by the keys held, the right-drag menu and browsers' virtual files all work
//! as there. Rows dragged out are a shell drag (`SHDoDragDrop`) to any program, the desktop
//! or another folder.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Mutex;

use windows::Win32::Foundation::{HWND, POINT, POINTL};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IDataObject};
use windows::Win32::System::Ole::{
    DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DROPEFFECT_NONE, IDropSource,
    IDropTarget, IDropTarget_Impl, RegisterDragDrop, RevokeDragDrop,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::{CLSID_DragDropHelper, IDropTargetHelper, SHDoDragDrop};
use windows::core::{Ref, Result, implement};

use crate::logutil;

/// What the drop goes into: the open folder, and the folder rows on screen (physical
/// client pixels), refreshed every paint.
struct Spots {
    cwd: Option<PathBuf>,
    folders: Vec<([f32; 4], PathBuf)>,
    /// The folder row a drag hovers (Files paints it lit).
    hot: Option<PathBuf>,
}

/// Per Files window (its HWND).
static SPOTS: Mutex<Vec<(isize, Spots)>> = Mutex::new(Vec::new());
/// The Files window being painted now (its rows go to its own spots).
static PAINTING: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

fn with_spots<R>(key: isize, f: impl FnOnce(&mut Spots) -> R) -> R {
    let mut all = SPOTS.lock().unwrap_or_else(|e| e.into_inner());
    if !all.iter().any(|(k, _)| *k == key) {
        all.push((key, Spots { cwd: None, folders: Vec::new(), hot: None }));
    }
    let spots = &mut all.iter_mut().find(|(k, _)| *k == key).expect("just added").1;
    f(spots)
}

/// The window the next `set_folder_rows` / `hot_folder` are about.
pub fn set_painting(hwnd: HWND) {
    PAINTING.store(hwnd.0 as isize, std::sync::atomic::Ordering::Relaxed);
}

fn painting() -> isize {
    PAINTING.load(std::sync::atomic::Ordering::Relaxed)
}
static REGISTERED: Mutex<Vec<isize>> = Mutex::new(Vec::new());
/// What Files itself is dragging now: none of it is a place to drop on (a folder onto itself
/// — the shell's «the destination is a subfolder» box inside the drag loop).
static DRAGGING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
static REDRAW: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>> = std::sync::OnceLock::new();

pub fn set_redraw(redraw: impl Fn() + Send + Sync + 'static) {
    let _ = REDRAW.set(Box::new(redraw));
}

/// Window `hwnd`'s open folder (`None` = the roots: nothing to drop into but the drives).
pub fn set_cwd(hwnd: HWND, cwd: Option<PathBuf>) {
    with_spots(hwnd.0 as isize, |s| s.cwd = cwd);
}

/// This paint's folder rows, `[left, top, right, bottom]` in physical client pixels.
pub fn set_folder_rows(rows: Vec<([f32; 4], PathBuf)>) {
    with_spots(painting(), |s| s.folders = rows);
}

pub fn hot_folder() -> Option<PathBuf> {
    with_spots(painting(), |s| s.hot.clone())
}

fn set_hot(key: isize, hot: Option<PathBuf>) {
    let changed = with_spots(key, |s| {
        let changed = s.hot != hot;
        s.hot = hot;
        changed
    });
    if changed {
        if let Some(redraw) = REDRAW.get() {
            redraw();
        }
    }
}

/// Where a drop at `client` of window `key` goes: the folder row under it, else the open
/// folder.
fn spot_at(key: isize, client: POINT) -> Option<(PathBuf, bool)> {
    let all = SPOTS.lock().unwrap_or_else(|e| e.into_inner());
    let spots = &all.iter().find(|(k, _)| *k == key)?.1;
    let (x, y) = (client.x as f32, client.y as f32);
    if let Some((_, path)) = spots
        .folders
        .iter()
        .find(|(r, _)| x >= r[0] && x < r[2] && y >= r[1] && y < r[3])
    {
        return Some((path.clone(), true));
    }
    spots.cwd.clone().map(|cwd| (cwd, false))
}

/// Make `hwnd` (the Files window) an OLE drop target — in place of winit's own file drop,
/// which knows no move / right-drag / virtual files. Once per window.
pub fn register(hwnd: HWND) {
    let key = hwnd.0 as isize;
    {
        let mut done = REGISTERED.lock().unwrap_or_else(|e| e.into_inner());
        if done.contains(&key) {
            return;
        }
        done.push(key);
    }
    unsafe {
        let _ = windows::Win32::System::Ole::OleInitialize(None);
        let _ = RevokeDragDrop(hwnd);
    }
    let helper: Option<IDropTargetHelper> =
        unsafe { CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER) }.ok();
    let target: IDropTarget = FilesDropTarget {
        hwnd: key,
        helper,
        data: RefCell::new(None),
        current: RefCell::new(None),
    }
    .into();
    match unsafe { RegisterDragDrop(hwnd, &target) } {
        Ok(()) => logutil::info("files dragdrop: OLE drop target registered"),
        Err(err) => logutil::info(&format!("files dragdrop: RegisterDragDrop failed: {err}")),
    }
}

/// Drag `paths` out as a shell drag; blocks in OLE's drag loop until the drop.
pub fn drag_out(hwnd: HWND, paths: &[PathBuf]) -> Option<DROPEFFECT> {
    let data = crate::shell_clipboard::data_object(paths)
        .map_err(|err| logutil::info(&format!("files dragdrop: data object failed: {err}")))
        .ok()?;
    *DRAGGING.lock().unwrap_or_else(|e| e.into_inner()) = paths.to_vec();
    let result = unsafe {
        SHDoDragDrop(Some(hwnd), &data, None::<&IDropSource>, DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK)
    };
    DRAGGING.lock().unwrap_or_else(|e| e.into_inner()).clear();
    match result {
        Ok(effect) => Some(effect),
        Err(err) => {
            logutil::info(&format!("files dragdrop: SHDoDragDrop failed: {err}"));
            None
        }
    }
}

struct Current {
    spot: Option<(PathBuf, bool)>,
    target: Option<IDropTarget>,
}

#[implement(IDropTarget)]
struct FilesDropTarget {
    hwnd: isize,
    helper: Option<IDropTargetHelper>,
    data: RefCell<Option<IDataObject>>,
    current: RefCell<Option<Current>>,
}

impl FilesDropTarget {
    fn hwnd(&self) -> HWND {
        HWND(self.hwnd as *mut core::ffi::c_void)
    }

    fn track(&self, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) {
        let mut client = POINT { x: pt.x, y: pt.y };
        unsafe {
            let _ = ScreenToClient(self.hwnd(), &mut client);
        }
        let spot = spot_at(self.hwnd, client).filter(|(path, _)| {
            !DRAGGING.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|d| path.starts_with(d))
        });
        let allowed = unsafe { *effect };
        let mut current = self.current.borrow_mut();
        if let Some(cur) = current.as_ref().filter(|c| c.spot == spot) {
            unsafe {
                match &cur.target {
                    Some(target) if target.DragOver(keys, *pt, effect).is_ok() => {}
                    _ => *effect = DROPEFFECT_NONE,
                }
            }
            return;
        }
        if let Some(target) = current.take().and_then(|old| old.target) {
            unsafe {
                let _ = target.DragLeave();
            }
        }
        let target = spot
            .as_ref()
            .and_then(|(path, _)| crate::desktop_dragdrop::item_target(self.hwnd(), path));
        set_hot(self.hwnd, spot.as_ref().filter(|(_, row)| *row && target.is_some()).map(|(p, _)| p.clone()));
        unsafe {
            match (&target, self.data.borrow().as_ref()) {
                (Some(target), Some(data)) => {
                    *effect = allowed;
                    if target.DragEnter(data, keys, *pt, effect).is_err() {
                        *effect = DROPEFFECT_NONE;
                    }
                }
                _ => *effect = DROPEFFECT_NONE,
            }
        }
        *current = Some(Current { spot, target });
    }

    fn reset(&self) {
        if let Some(target) = self.current.borrow_mut().take().and_then(|old| old.target) {
            unsafe {
                let _ = target.DragLeave();
            }
        }
        *self.data.borrow_mut() = None;
        set_hot(self.hwnd, None);
    }
}

impl IDropTarget_Impl for FilesDropTarget_Impl {
    fn DragEnter(&self, data: Ref<'_, IDataObject>, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let data = data.ok()?.clone();
        *self.data.borrow_mut() = Some(data.clone());
        *self.current.borrow_mut() = None;
        self.track(keys, pt, effect);
        if let Some(helper) = &self.helper {
            let point = POINT { x: pt.x, y: pt.y };
            unsafe {
                let _ = helper.DragEnter(self.hwnd(), &data, &point, *effect);
            }
        }
        Ok(())
    }

    fn DragOver(&self, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        self.track(keys, pt, effect);
        if let Some(helper) = &self.helper {
            let point = POINT { x: pt.x, y: pt.y };
            unsafe {
                let _ = helper.DragOver(&point, *effect);
            }
        }
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        self.reset();
        if let Some(helper) = &self.helper {
            unsafe {
                let _ = helper.DragLeave();
            }
        }
        Ok(())
    }

    fn Drop(&self, data: Ref<'_, IDataObject>, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let data = data.ok()?.clone();
        self.track(keys, pt, effect);
        let current = self.current.borrow_mut().take();
        *self.data.borrow_mut() = None;
        set_hot(self.hwnd, None);
        if let Some(helper) = &self.helper {
            let point = POINT { x: pt.x, y: pt.y };
            unsafe {
                let _ = helper.Drop(&data, &point, *effect);
            }
        }
        match current {
            Some(Current { target: Some(target), spot }) => {
                logutil::info(&format!("files dragdrop: drop on {spot:?}"));
                unsafe { target.Drop(&data, keys, *pt, effect) }
            }
            _ => {
                unsafe { *effect = DROPEFFECT_NONE };
                Ok(())
            }
        }
    }
}
