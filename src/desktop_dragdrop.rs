//! OLE drag & drop of the desktop surface (step 3 of `docs/explorer-replacement-gap.md`).
//!
//! Drops onto the wallpaper go to the shell's own Desktop drop target (copy / move by the
//! keys held, virtual files from browsers and mail, the right-drag menu); drops onto a
//! folder, Recycle Bin or program icon go to that item's drop target, as in Explorer.
//! Icons dragged off the desktop into another program become a shell drag
//! (`SHDoDragDrop`); while that drag runs, a drop back onto the wallpaper only moves the
//! icons (`desktop::self_drop`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use windows::core::{implement, Ref, Result};
use windows::Win32::Foundation::{HWND, POINT, POINTL};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, IDataObject, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Ole::{
    IDropSource, IDropTarget, IDropTarget_Impl, RegisterDragDrop, RevokeDragDrop, DROPEFFECT,
    DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DROPEFFECT_NONE,
};
use windows::Win32::System::SystemServices::{MK_CONTROL, MK_LBUTTON, MK_SHIFT, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::Shell::{
    CLSID_DragDropHelper, IDropTargetHelper, IShellFolder, SHBindToParent, SHDoDragDrop,
    SHGetDesktopFolder,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;

use crate::logutil;

thread_local! {
    /// A drag LiteShell started from the desktop is running (`drag_out`).
    static SELF_DRAG: Cell<bool> = const { Cell::new(false) };
    /// `accepts_drops` per icon — an in-desktop drag asks on every mouse move, and binding a
    /// drop target is a shell round trip.
    static ACCEPTS: RefCell<HashMap<PathBuf, bool>> = RefCell::new(HashMap::new());
}

/// The icon takes drops of its own (folder, program, archive, Recycle Bin).
pub fn accepts_drops(hwnd: HWND, path: &Path) -> bool {
    if let Some(known) = ACCEPTS.with(|cache| cache.borrow().get(path).copied()) {
        return known;
    }
    let accepts = item_target(hwnd, path).is_some();
    ACCEPTS.with(|cache| cache.borrow_mut().insert(path.to_path_buf(), accepts));
    accepts
}

/// Shift / Ctrl / Alt as `grfKeyState` bits — they pick copy, move or link for the target.
fn modifier_keys() -> MODIFIERKEYS_FLAGS {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT};
    let held = |vk: u16| unsafe { GetKeyState(i32::from(vk)) } < 0;
    let mut keys = MODIFIERKEYS_FLAGS(0);
    if held(VK_SHIFT.0) {
        keys |= MK_SHIFT;
    }
    if held(VK_CONTROL.0) {
        keys |= MK_CONTROL;
    }
    if held(VK_MENU.0) {
        keys |= MODIFIERKEYS_FLAGS(MK_ALT);
    }
    keys
}

/// `MK_ALT` of `grfKeyState` (not in `MODIFIERKEYS_FLAGS`).
const MK_ALT: u32 = 0x20;

/// An in-desktop drag dropped `paths` onto the icon `item` (screen point `screen`): hand
/// them to the icon's own drop target, as Explorer does — a folder moves them in, a
/// program opens them. `None` = the icon takes no drops or the shell call failed.
pub fn drop_on_item(hwnd: HWND, paths: &[PathBuf], item: &Path, screen: POINT) -> Option<DROPEFFECT> {
    let target = item_target(hwnd, item)?;
    let data = crate::shell_clipboard::data_object(paths).ok()?;
    let pt = POINTL {
        x: screen.x,
        y: screen.y,
    };
    let keys = modifier_keys();
    let mut effect = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
    unsafe {
        target.DragEnter(&data, keys | MK_LBUTTON, pt, &mut effect).ok()?;
        if effect == DROPEFFECT_NONE {
            let _ = target.DragLeave();
            return Some(effect);
        }
        target.Drop(&data, keys, pt, &mut effect).ok()?;
    }
    Some(effect)
}

/// What lies under a point of the desktop surface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropSpot {
    Background,
    Item(PathBuf),
}

struct Current {
    spot: DropSpot,
    /// `None` = the wallpaper during our own drag: we move the icons, no shell target.
    target: Option<IDropTarget>,
    /// `target` is the item's own, not the wallpaper's.
    on_item: bool,
}

#[implement(IDropTarget)]
struct DesktopDropTarget {
    hwnd: isize,
    helper: Option<IDropTargetHelper>,
    data: RefCell<Option<IDataObject>>,
    current: RefCell<Option<Current>>,
}

/// Register the desktop surface as an OLE drop target. `false` = keep `WM_DROPFILES`.
pub fn register(hwnd: HWND) -> bool {
    // Normally on already (winit's own drag & drop); S_FALSE counts as ready.
    if unsafe { windows::Win32::System::Ole::OleInitialize(None) }.is_err() {
        logutil::info("desktop dragdrop: OleInitialize failed — WM_DROPFILES fallback");
        return false;
    }
    let helper: Option<IDropTargetHelper> =
        unsafe { CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER) }.ok();
    let target: IDropTarget = DesktopDropTarget {
        hwnd: hwnd.0 as isize,
        helper,
        data: RefCell::new(None),
        current: RefCell::new(None),
    }
    .into();
    match unsafe { RegisterDragDrop(hwnd, &target) } {
        Ok(()) => {
            logutil::info("desktop dragdrop: OLE drop target registered");
            true
        }
        Err(err) => {
            logutil::info(&format!(
                "desktop dragdrop: RegisterDragDrop failed ({err}) — WM_DROPFILES fallback"
            ));
            false
        }
    }
}

pub fn revoke(hwnd: HWND) {
    unsafe {
        let _ = RevokeDragDrop(hwnd);
    }
}

/// Drag `paths` out of the desktop as a shell drag; blocks in OLE's drag loop until the drop.
/// `None` = the drag could not start.
pub fn drag_out(hwnd: HWND, paths: &[PathBuf]) -> Option<DROPEFFECT> {
    let data = match crate::shell_clipboard::data_object(paths) {
        Ok(data) => data,
        Err(err) => {
            logutil::info(&format!("desktop dragdrop: data object failed: {err}"));
            return None;
        }
    };
    SELF_DRAG.with(|flag| flag.set(true));
    let result = unsafe {
        SHDoDragDrop(
            Some(hwnd),
            &data,
            None::<&IDropSource>,
            DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK,
        )
    };
    SELF_DRAG.with(|flag| flag.set(false));
    match result {
        Ok(effect) => Some(effect),
        Err(err) => {
            logutil::info(&format!("desktop dragdrop: SHDoDragDrop failed: {err}"));
            None
        }
    }
}

fn self_drag() -> bool {
    SELF_DRAG.with(Cell::get)
}

/// The Desktop folder's own drop target — what Explorer's wallpaper hands drops to.
fn desktop_target(hwnd: HWND) -> Option<IDropTarget> {
    unsafe {
        SHGetDesktopFolder()
            .and_then(|desk| desk.CreateViewObject::<IDropTarget>(hwnd))
            .ok()
    }
}

/// The item's own drop target; `None` when it takes no drops (a text file, This PC).
pub(crate) fn item_target(hwnd: HWND, path: &Path) -> Option<IDropTarget> {
    let pidl = crate::shell_clipboard::parse_pidl(path)?;
    let target = unsafe {
        let mut child: *mut ITEMIDLIST = std::ptr::null_mut();
        SHBindToParent::<IShellFolder>(pidl, Some(&mut child))
            .and_then(|parent| {
                parent.GetUIObjectOf::<IDropTarget>(hwnd, &[child as *const ITEMIDLIST], None)
            })
            .ok()
    };
    // `child` points into `pidl`: freed only after the call.
    unsafe { CoTaskMemFree(Some(pidl as *const _)) };
    target
}

impl DesktopDropTarget {
    fn hwnd(&self) -> HWND {
        HWND(self.hwnd as *mut core::ffi::c_void)
    }

    fn client_point(&self, pt: &POINTL) -> POINT {
        let mut point = POINT { x: pt.x, y: pt.y };
        unsafe {
            let _ = ScreenToClient(self.hwnd(), &mut point);
        }
        point
    }

    /// Target for what lies under the cursor. An item without a drop target of its own
    /// counts as the wallpaper, as in Explorer; during our own drag the wallpaper has no
    /// shell target (`self_drop` moves the icons).
    fn resolve(&self, spot: &DropSpot) -> (Option<IDropTarget>, bool) {
        if let DropSpot::Item(path) = spot {
            if let Some(target) = item_target(self.hwnd(), path) {
                return (Some(target), true);
            }
        }
        let target = if self_drag() {
            None
        } else {
            desktop_target(self.hwnd())
        };
        (target, false)
    }

    /// Point the drag at what lies under `pt` — leaving the previous target and entering the
    /// new one when that changed — and set `effect` to what the drop would do.
    fn track(&self, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) {
        let client = self.client_point(pt);
        // Keyed by the item under the cursor, even when it resolved to the wallpaper, so
        // DragOver over the same icon does not bind its drop target again.
        let spot = crate::desktop::drop_spot_at(client.x, client.y);
        let allowed = unsafe { *effect };
        let mut current = self.current.borrow_mut();
        if let Some(cur) = current.as_ref().filter(|c| c.spot == spot) {
            unsafe {
                match &cur.target {
                    Some(target) => {
                        if target.DragOver(keys, *pt, effect).is_err() {
                            *effect = DROPEFFECT_NONE;
                        }
                    }
                    None if self_drag() => *effect = allowed & DROPEFFECT_MOVE,
                    None => *effect = DROPEFFECT_NONE,
                }
            }
            return;
        }
        if let Some(target) = current.take().and_then(|old| old.target) {
            unsafe {
                let _ = target.DragLeave();
            }
        }
        let (target, on_item) = self.resolve(&spot);
        crate::desktop::set_drop_highlight(match (&spot, on_item) {
            (DropSpot::Item(path), true) => Some(path.clone()),
            _ => None,
        });
        unsafe {
            match (&target, self.data.borrow().as_ref()) {
                (Some(target), Some(data)) => {
                    *effect = allowed;
                    if target.DragEnter(data, keys, *pt, effect).is_err() {
                        *effect = DROPEFFECT_NONE;
                    }
                }
                (None, _) if self_drag() => *effect = allowed & DROPEFFECT_MOVE,
                _ => *effect = DROPEFFECT_NONE,
            }
        }
        *current = Some(Current {
            spot,
            target,
            on_item,
        });
    }

    fn reset(&self) {
        if let Some(old) = self.current.borrow_mut().take() {
            if let Some(target) = old.target {
                unsafe {
                    let _ = target.DragLeave();
                }
            }
        }
        *self.data.borrow_mut() = None;
        crate::desktop::set_drop_highlight(None);
    }
}

impl IDropTarget_Impl for DesktopDropTarget_Impl {
    fn DragEnter(
        &self,
        data: Ref<'_, IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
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

    fn Drop(
        &self,
        data: Ref<'_, IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        let data = data.ok()?.clone();
        self.track(keys, pt, effect);
        let client = self.client_point(pt);
        let current = self.current.borrow_mut().take();
        *self.data.borrow_mut() = None;
        crate::desktop::set_drop_highlight(None);
        if let Some(helper) = &self.helper {
            let point = POINT { x: pt.x, y: pt.y };
            unsafe {
                let _ = helper.Drop(&data, &point, *effect);
            }
        }
        match current {
            Some(Current {
                target: Some(target),
                spot,
                on_item,
            }) => {
                if !on_item {
                    // New icons land where they were dropped (F4.2); the shell may copy on
                    // its own thread, so the point stays armed (it expires on its own).
                    crate::desktop::arm_drop_place(client.x, client.y);
                }
                logutil::info(&format!("desktop dragdrop: drop on {spot:?}"));
                unsafe { target.Drop(&data, keys, *pt, effect) }
            }
            _ if self_drag() => {
                // Our own icons back on the wallpaper: a move of the icons, not of files.
                crate::desktop::self_drop(client.x, client.y);
                unsafe { *effect = DROPEFFECT_NONE };
                Ok(())
            }
            _ => {
                unsafe { *effect = DROPEFFECT_NONE };
                Ok(())
            }
        }
    }
}
