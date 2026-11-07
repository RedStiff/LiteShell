//! Windows' «Відкрити за допомогою» goes straight to LiteShell's picker: every route to it —
//! «Вибрати іншу програму» of a shell menu, Properties «Змінити…», a file with no program —
//! activates the COM class `Execute Unknown` (`{e44e9428-…}`, served by `OpenWith.exe`),
//! a `DelegateExecute` command with the files as its selection, or — from the Open With
//! dialog API itself (`SHOpenWithDialog`: Properties «Змінити…», `OpenAs_RunDLL`) — the
//! class's `IOpenWithLauncher::Launch(owner, path, flags)`. The shell registers that
//! class for itself while it runs (`CoRegisterClassObject`); COM uses a running class object
//! before it starts the registered server, so `OpenWith.exe` never starts and nothing is
//! written to the registry. With LiteShell not running, Windows' own dialog comes as before.

use std::sync::Mutex;

use windows::core::{implement, IUnknown, IUnknown_Vtbl, Interface, Ref, BOOL, GUID, PCWSTR};
use windows::Win32::Foundation::{CLASS_E_NOAGGREGATION, E_NOINTERFACE, E_POINTER, POINT};
use windows::Win32::System::Com::{
    CoRegisterClassObject, IClassFactory, IClassFactory_Impl, CLSCTX_LOCAL_SERVER, REGCLS_MULTIPLEUSE,
};
use windows::Win32::UI::Shell::{
    IExecuteCommand, IExecuteCommand_Impl, IObjectWithSelection, IObjectWithSelection_Impl,
    IShellItemArray, SIGDN_FILESYSPATH,
};

use crate::logutil;

/// What `SHOpenWithDialog` asks `Execute Unknown` for (not in the SDK headers).
#[windows::core::interface("6a283fe2-ecfa-4599-91c4-e80957137b26")]
unsafe trait IOpenWithLauncher: IUnknown {
    fn Launch(&self, owner: windows::Win32::Foundation::HWND, path: PCWSTR, flags: u32) -> windows::core::HRESULT;
}

/// `Execute Unknown` — the Open With command (`HKCR\CLSID\{e44e9428-…}` → `OpenWith.exe`).
const CLSID_EXECUTE_UNKNOWN: GUID = GUID::from_u128(0xe44e9428_bdbc_4987_a099_40dc8fd255e7);

/// Serve `Execute Unknown` from this process (the UI thread: its message loop takes the
/// calls). Once at start; the registration lives as long as the process.
pub fn register() {
    let factory: IClassFactory = CommandFactory.into();
    match unsafe { CoRegisterClassObject(&CLSID_EXECUTE_UNKNOWN, &factory, CLSCTX_LOCAL_SERVER, REGCLS_MULTIPLEUSE) } {
        Ok(cookie) => logutil::info(&format!("open_with_com: «Відкрити за допомогою» served by LiteShell (cookie {cookie})")),
        Err(err) => logutil::info(&format!("open_with_com: CoRegisterClassObject failed: {err}")),
    }
    // The factory stays registered (and alive) for the process.
    std::mem::forget(factory);
}

#[implement(IClassFactory)]
struct CommandFactory;

impl IClassFactory_Impl for CommandFactory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<'_, IUnknown>,
        riid: *const GUID,
        object: *mut *mut core::ffi::c_void,
    ) -> windows::core::Result<()> {
        if object.is_null() || riid.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe { *object = std::ptr::null_mut() };
        if outer.is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let command: IUnknown = OpenWithCommand { selection: Mutex::new(None) }.into();
        unsafe { command.query(riid, object).ok() }
    }

    fn LockServer(&self, _lock: BOOL) -> windows::core::Result<()> {
        Ok(())
    }
}

/// One Open With request: the files come as the selection, `Execute` shows the picker.
#[implement(IExecuteCommand, IObjectWithSelection, IOpenWithLauncher)]
struct OpenWithCommand {
    selection: Mutex<Option<IShellItemArray>>,
}

impl IObjectWithSelection_Impl for OpenWithCommand_Impl {
    fn SetSelection(&self, items: Ref<'_, IShellItemArray>) -> windows::core::Result<()> {
        if let Ok(mut slot) = self.selection.lock() {
            *slot = items.cloned();
        }
        Ok(())
    }

    fn GetSelection(&self, riid: *const GUID, object: *mut *mut core::ffi::c_void) -> windows::core::Result<()> {
        if object.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe { *object = std::ptr::null_mut() };
        let slot = self.selection.lock().ok().and_then(|s| s.clone());
        match slot {
            Some(items) => unsafe { items.query(riid, object).ok() },
            None => Err(E_NOINTERFACE.into()),
        }
    }
}

impl IOpenWithLauncher_Impl for OpenWithCommand_Impl {
    unsafe fn Launch(&self, _owner: windows::Win32::Foundation::HWND, path: PCWSTR, flags: u32) -> windows::core::HRESULT {
        // The launcher's own flags, not `OAIF_*` (seen live): Properties «Змінити…» passes
        // 0x4004 — choose the program for the type, nothing opens; «Відкрити за допомогою»
        // (`OpenAs_RunDLL`) passes 0x40 — open the file with the pick.
        const ASSIGN: u32 = 0x4000 | 0x0004;
        let path = if path.is_null() { None } else { unsafe { path.to_string().ok() } };
        logutil::info(&format!("open_with_com: Launch flags={flags:#x}"));
        show(path, flags & ASSIGN != 0);
        windows::core::HRESULT(0)
    }
}

/// LiteShell's picker for the file Windows asked about; `assign`: to choose the program
/// for its type.
fn show(path: Option<String>, assign: bool) {
    match path.filter(|p| !p.is_empty()) {
        Some(path) => {
            logutil::info(&format!("open_with_com: Windows asked about {path} (assign={assign})"));
            let path = std::path::Path::new(&path);
            if assign {
                crate::open_with::show_assign(path);
            } else {
                crate::open_with::show_picker(path);
            }
        }
        None => logutil::info("open_with_com: Open With without a file — nothing to show"),
    }
}

impl IExecuteCommand_Impl for OpenWithCommand_Impl {
    fn SetKeyState(&self, _keys: u32) -> windows::core::Result<()> {
        Ok(())
    }
    fn SetParameters(&self, _parameters: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn SetPosition(&self, _at: &POINT) -> windows::core::Result<()> {
        Ok(())
    }
    fn SetShowWindow(&self, _show: i32) -> windows::core::Result<()> {
        Ok(())
    }
    fn SetNoShowUI(&self, _no_ui: BOOL) -> windows::core::Result<()> {
        Ok(())
    }
    fn SetDirectory(&self, _dir: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }

    fn Execute(&self) -> windows::core::Result<()> {
        let items = self.selection.lock().ok().and_then(|s| s.clone());
        let path = items.and_then(|items| unsafe {
            let item = items.GetItemAt(0).ok()?;
            let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let text = name.to_string().ok();
            windows::Win32::System::Com::CoTaskMemFree(Some(name.0.cast()));
            text
        });
        show(path, false);
        Ok(())
    }
}
