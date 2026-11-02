//! Files windows in the shell's list of folder windows (`IShellWindows`), as Explorer's are.
//!
//! «Show in folder» (`SHOpenFolderAndSelectItems` — browsers, Electron apps, `explorer
//! /select`) looks there for a window showing the folder and asks its view to select the file
//! (`IShellView::SelectItem`). With LiteShell's «Open in Files» folder verb no Explorer window
//! ever appears, so the file was lost: Files got the folder alone. Each Files window now
//! registers itself with its folder, and a minimal browser object answers the shell. A
//! program in another process reaches it through automation — `IWebBrowser2` (the window:
//! `HWND`, `LocationURL`, `Document`) → `IShellFolderViewDual::SelectItem` — the only kind
//! of call that crosses processes (`IShellBrowser` / `IShellView` have no proxies; they are
//! there for callers in this process). Everything else is `E_NOTIMPL`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{
    E_NOINTERFACE, E_NOTIMPL, HWND, LPARAM, LRESULT, RECT, SHANDLE_PTR, VARIANT_BOOL, VARIANT_FALSE, VARIANT_TRUE, WPARAM,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, CoCreateInstance, DISPATCH_FLAGS, DISPPARAMS, EXCEPINFO, IDispatch, IDispatch_Impl,
    IServiceProvider, IServiceProvider_Impl, IStream, ITypeInfo,
};
use windows::Win32::System::Ole::{IOleWindow_Impl, OLECMDEXECOPT, OLECMDF, OLECMDID, OLEMENUGROUPWIDTHS, READYSTATE, READYSTATE_COMPLETE};
use windows::Win32::System::Variant::{InitVariantFromBuffer, VARIANT};
use windows::Win32::UI::Controls::TBBUTTON;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    FOLDERSETTINGS, Folder, FolderItem, FolderItems, ILCombine, ILFree, ILGetSize, IShellBrowser, IShellBrowser_Impl,
    IShellDispatch, IShellFolderViewDual2_Impl, IShellFolderViewDual3, IShellFolderViewDual3_Impl,
    IShellFolderViewDual_Impl, IShellView, IShellView_Impl, IShellWindows,
    IWebBrowser2, IWebBrowser2_Impl, IWebBrowserApp_Impl, IWebBrowser_Impl, SHGetPathFromIDListW, SHParseDisplayName,
    SID_STopLevelBrowser, SWC_BROWSER, Shell, ShellWindows, _SVGIO,
};
use windows::Win32::UI::WindowsAndMessaging::{HMENU, MSG};
use windows::core::{BSTR, GUID, HRESULT, IUnknown, IUnknownImpl, Interface, PCWSTR, Ref, Result, implement};

use crate::logutil;

/// `SID_SShellBrowser` — the other name a browser is asked by.
const SID_SSHELLBROWSER: GUID = GUID::from_u128(0x000214e2_0000_0000_c000_000000000046);

/// A file the shell asked a Files window to select: (window, the file).
static SELECT_SINK: OnceLock<Box<dyn Fn(isize, PathBuf) + Send + Sync>> = OnceLock::new();

pub fn set_select_sink(sink: impl Fn(isize, PathBuf) + Send + Sync + 'static) {
    let _ = SELECT_SINK.set(Box::new(sink));
}

#[implement(IWebBrowser2, IServiceProvider, IShellBrowser, IShellView)]
struct FilesBrowser {
    hwnd: isize,
    folder: Mutex<Option<PathBuf>>,
}

struct Registered {
    cookie: i32,
    browser: IDispatch,
    object: windows::core::ComObject<FilesBrowser>,
}

thread_local! {
    /// Folders about to get a window (`register_pending`): their cookies.
    static PENDING: std::cell::RefCell<Vec<(PathBuf, i32)>> = const { std::cell::RefCell::new(Vec::new()) };
    static WINDOWS: std::cell::RefCell<HashMap<isize, Registered>> = std::cell::RefCell::new(HashMap::new());
    static SHELL_WINDOWS: std::cell::RefCell<Option<IShellWindows>> = const { std::cell::RefCell::new(None) };
}

fn shell_windows() -> Option<IShellWindows> {
    SHELL_WINDOWS.with(|cell| {
        let mut cell = cell.borrow_mut();
        if cell.is_none() {
            match unsafe { CoCreateInstance::<_, IShellWindows>(&ShellWindows, None, CLSCTX_ALL) } {
                Ok(windows) => *cell = Some(windows),
                Err(err) => logutil::info(&format!("files shellwindow: no ShellWindows: {err}")),
            }
        }
        cell.clone()
    })
}

/// `path` as a pidl in a `VARIANT` (a byte array, as Explorer registers its location).
fn location(path: &Path) -> Option<VARIANT> {
    let wide: Vec<u16> = path.as_os_str().encode_wide_null();
    let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
    unsafe {
        SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut pidl, 0, None).ok()?;
        let size = ILGetSize(Some(pidl));
        let variant = InitVariantFromBuffer(pidl as *const _, size).ok();
        ILFree(Some(pidl));
        variant
    }
}

trait EncodeWideNull {
    fn encode_wide_null(&self) -> Vec<u16>;
}

impl EncodeWideNull for std::ffi::OsStr {
    fn encode_wide_null(&self) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        self.encode_wide().chain(std::iter::once(0)).collect()
    }
}

/// A window for `folder` is on its way (Files starting, a folder asked over IPC): in the
/// list as pending at once, as Explorer does. «Show in folder» with Files closed waits for
/// exactly this, then for the window, then selects — registered only once the window was
/// up, the shell had given up already (E_ABORT, the file not selected).
pub fn register_pending(folder: &Path) {
    let (Some(loc), Some(windows)) = (location(folder), shell_windows()) else {
        return;
    };
    let thread = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() } as i32;
    match unsafe { windows.RegisterPending(thread, &loc, &VARIANT::default(), SWC_BROWSER) } {
        Ok(cookie) => {
            logutil::info(&format!("files shellwindow: pending {} cookie={cookie}", folder.display()));
            PENDING.with(|p| p.borrow_mut().push((folder.to_path_buf(), cookie)));
        }
        Err(err) => logutil::info(&format!("files shellwindow: RegisterPending failed: {err}")),
    }
}

/// Files window `hwnd` shows `folder` now (`None`: «Цей ПК» — the last folder stays its
/// place in the list). Registers the window the first time.
pub fn navigate(hwnd: isize, folder: Option<&Path>) {
    let Some(folder) = folder else {
        return;
    };
    let Some(loc) = location(folder) else {
        return;
    };
    let known = WINDOWS.with(|w| {
        w.borrow().get(&hwnd).map(|r| {
            *r.object.folder.lock().unwrap_or_else(|e| e.into_inner()) = Some(folder.to_path_buf());
            r.cookie
        })
    });
    let Some(windows) = shell_windows() else {
        return;
    };
    match known {
        Some(cookie) => unsafe {
            if let Err(err) = windows.OnNavigate(cookie, &loc) {
                logutil::info(&format!("files shellwindow: OnNavigate failed: {err}"));
            }
        },
        None => {
            let _ = register(&windows, hwnd, folder, &loc);
        }
    }
}

fn register(windows: &IShellWindows, hwnd: isize, folder: &Path, loc: &VARIANT) -> Option<()> {
    {
        {
            let object = windows::core::ComObject::new(FilesBrowser {
                hwnd,
                folder: Mutex::new(Some(folder.to_path_buf())),
            });
            let browser: IDispatch = object.to_interface::<IWebBrowser2>().cast().ok()?;
            // The pending registration of this folder becomes this window.
            let pending = PENDING.with(|p| {
                let mut p = p.borrow_mut();
                let at = p.iter().position(|(f, _)| f == folder)?;
                Some(p.remove(at).1)
            });
            let registered = match pending {
                Some(cookie) => unsafe {
                    let made = windows.Register(&browser, hwnd as i32, SWC_BROWSER);
                    if made.as_ref().is_ok_and(|c| *c != cookie) {
                        let _ = windows.Revoke(cookie);
                    }
                    made
                },
                None => unsafe { windows.Register(&browser, hwnd as i32, SWC_BROWSER) },
            };
            match registered {
                Ok(cookie) => {
                    unsafe {
                        let _ = windows.OnNavigate(cookie, loc);
                        let _ = windows.OnActivated(cookie, VARIANT_TRUE);
                    }
                    logutil::info(&format!("files shellwindow: registered hwnd={hwnd:#x} cookie={cookie}"));
                    WINDOWS.with(|w| {
                        w.borrow_mut().insert(hwnd, Registered { cookie, browser, object });
                    });
                }
                Err(err) => logutil::info(&format!("files shellwindow: Register failed: {err}")),
            }
        }
    }
    Some(())
}

/// The Files process ends: every window and pending folder out of the list (a pending
/// entry left behind makes «show in folder» wait 20 s on that folder for nothing).
pub fn forget_all() {
    let windows: Vec<isize> = WINDOWS.with(|w| w.borrow().keys().copied().collect());
    for hwnd in windows {
        forget(hwnd);
    }
    let pending = PENDING.with(|p| std::mem::take(&mut *p.borrow_mut()));
    if let Some(shell) = shell_windows() {
        for (_, cookie) in pending {
            unsafe {
                let _ = shell.Revoke(cookie);
            }
        }
    }
}

/// Files window `hwnd` closes: out of the list.
pub fn forget(hwnd: isize) {
    let Some(gone) = WINDOWS.with(|w| w.borrow_mut().remove(&hwnd)) else {
        return;
    };
    if let Some(windows) = shell_windows() {
        unsafe {
            let _ = windows.Revoke(gone.cookie);
        }
    }
    drop(gone.browser);
}

/// The file the shell asked for goes to the UI (selected, scrolled to, window in front).
fn select(hwnd: isize, path: Option<PathBuf>, how: &str) {
    logutil::info(&format!("files shellwindow: SelectItem ({how}) {path:?}"));
    if let (Some(path), Some(sink)) = (path, SELECT_SINK.get()) {
        sink(hwnd, path);
    }
}

/// `child` (a pidl relative to `folder`, or absolute when `folder` is `None`) as a path.
fn pidl_path(folder: Option<&Path>, child: *const ITEMIDLIST) -> Option<PathBuf> {
    unsafe {
        let mut parent: *mut ITEMIDLIST = std::ptr::null_mut();
        let full = match folder {
            Some(folder) => {
                let wide = folder.as_os_str().encode_wide_null();
                SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut parent, 0, None).ok()?;
                ILCombine(Some(parent), Some(child))
            }
            None => ILCombine(None, Some(child)),
        };
        if !parent.is_null() {
            ILFree(Some(parent));
        }
        let mut buf = [0u16; 260];
        let ok = SHGetPathFromIDListW(full, &mut buf).as_bool();
        ILFree(Some(full));
        ok.then(|| {
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            PathBuf::from(String::from_utf16_lossy(&buf[..end]))
        })
    }
}

/// The window's folder as a `Folder` of Shell.Application (what `Folder` returns).
fn shell_folder(folder: &Path) -> Result<Folder> {
    unsafe {
        let shell: IShellDispatch = CoCreateInstance(&Shell, None, CLSCTX_ALL)?;
        shell.NameSpace(&VARIANT::from(BSTR::from(folder.to_string_lossy().as_ref())))
    }
}

/// The window's view as automation sees it (`IWebBrowser2::Document`).
#[implement(IShellFolderViewDual3, IServiceProvider)]
struct FilesView {
    hwnd: isize,
    folder: Option<PathBuf>,
    /// The window's browser object (it is the view the shell asks for).
    browser: IUnknown,
}

impl IShellFolderViewDual2_Impl for FilesView_Impl {
    fn CurrentViewMode(&self) -> Result<u32> {
        Ok(4)
    }
    fn SetCurrentViewMode(&self, _mode: u32) -> Result<()> {
        Ok(())
    }
    fn SelectItemRelative(&self, relative: i32) -> Result<()> {
        logutil::info(&format!("files shellwindow: view.SelectItemRelative {relative}"));
        Ok(())
    }
}

impl IShellFolderViewDual3_Impl for FilesView_Impl {
    fn GroupBy(&self) -> Result<BSTR> { Ok(BSTR::new()) }
    fn SetGroupBy(&self, _g: &BSTR) -> Result<()> { Ok(()) }
    fn FolderFlags(&self) -> Result<u32> { Ok(0) }
    fn SetFolderFlags(&self, _f: u32) -> Result<()> { Ok(()) }
    fn SortColumns(&self) -> Result<BSTR> { Ok(BSTR::new()) }
    fn SetSortColumns(&self, _c: &BSTR) -> Result<()> { Ok(()) }
    fn SetIconSize(&self, _s: i32) -> Result<()> { Ok(()) }
    fn IconSize(&self) -> Result<i32> { Ok(16) }
    fn FilterView(&self, _t: &BSTR) -> Result<()> { Ok(()) }
}

impl IServiceProvider_Impl for FilesView_Impl {
    /// `SID_SFolderView` → `IShellView` (then `SelectItem` with the file's pidl): the
    /// window's own browser object answers it.
    fn QueryService(&self, service: *const GUID, riid: *const GUID, ppv: *mut *mut core::ffi::c_void) -> Result<()> {
        let (service, wanted) = unsafe { (*service, *riid) };
        let _ = service;
        unsafe { self.browser.query(&wanted, ppv).ok() }
    }
}

impl IDispatch_Impl for FilesView_Impl {
    fn GetTypeInfoCount(&self) -> Result<u32> {
        Ok(0)
    }
    fn GetTypeInfo(&self, _itinfo: u32, _lcid: u32) -> Result<ITypeInfo> {
        Err(E_NOTIMPL.into())
    }
    fn GetIDsOfNames(&self, _riid: *const GUID, _names: *const PCWSTR, _count: u32, _lcid: u32, _ids: *mut i32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Invoke(&self, _id: i32, _riid: *const GUID, _lcid: u32, _flags: DISPATCH_FLAGS, _params: *const DISPPARAMS, _result: *mut VARIANT, _excepinfo: *mut EXCEPINFO, _argerr: *mut u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
}

impl IShellFolderViewDual_Impl for FilesView_Impl {
    fn Application(&self) -> Result<IDispatch> {
        Err(E_NOTIMPL.into())
    }
    fn Parent(&self) -> Result<IDispatch> {
        Err(E_NOTIMPL.into())
    }
    fn Folder(&self) -> Result<Folder> {
        self.folder.as_deref().map_or_else(|| Err(E_NOTIMPL.into()), shell_folder)
    }
    fn SelectedItems(&self) -> Result<FolderItems> {
        Err(E_NOTIMPL.into())
    }
    fn FocusedItem(&self) -> Result<FolderItem> {
        Err(E_NOTIMPL.into())
    }
    /// `pvfi`: a `FolderItem`, a path or name (`BSTR`), or a pidl (byte array).
    fn SelectItem(&self, pvfi: *const VARIANT, flags: i32) -> Result<()> {
        use windows::Win32::System::Variant::{VT_ARRAY, VT_BSTR, VT_DISPATCH, VT_UI1};
        let Some(v) = (unsafe { pvfi.as_ref() }) else {
            return Err(E_NOTIMPL.into());
        };
        let vt = unsafe { v.Anonymous.Anonymous.vt };
        let path = unsafe {
            if vt == VT_BSTR {
                let text = v.Anonymous.Anonymous.Anonymous.bstrVal.to_string();
                let p = PathBuf::from(&text);
                Some(if p.is_absolute() { p } else { self.folder.clone().unwrap_or_default().join(p) })
            } else if vt == VT_DISPATCH {
                v.Anonymous.Anonymous.Anonymous.pdispVal.as_ref()
                    .and_then(|d| d.cast::<FolderItem>().ok())
                    .and_then(|item| item.Path().ok())
                    .map(|p| PathBuf::from(p.to_string()))
            } else if vt.0 == (VT_ARRAY.0 | VT_UI1.0) {
                let array = v.Anonymous.Anonymous.Anonymous.parray;
                array.as_ref().and_then(|a| {
                    let pidl = a.pvData as *const ITEMIDLIST;
                    pidl_path(None, pidl).or_else(|| pidl_path(self.folder.as_deref(), pidl))
                })
            } else {
                None
            }
        };
        select(self.hwnd, path, &format!("view vt={} flags={flags:#x}", vt.0));
        Ok(())
    }
    fn PopupItemMenu(&self, _item: Ref<'_, FolderItem>, _x: &VARIANT, _y: &VARIANT) -> Result<BSTR> {
        Err(E_NOTIMPL.into())
    }
    fn Script(&self) -> Result<IDispatch> {
        Err(E_NOTIMPL.into())
    }
    fn ViewOptions(&self) -> Result<i32> {
        Ok(0)
    }
}

impl IDispatch_Impl for FilesBrowser_Impl {
    fn GetTypeInfoCount(&self) -> Result<u32> {
        Ok(0)
    }
    fn GetTypeInfo(&self, _itinfo: u32, _lcid: u32) -> Result<ITypeInfo> {
        Err(E_NOTIMPL.into())
    }
    fn GetIDsOfNames(&self, _riid: *const GUID, _names: *const PCWSTR, _count: u32, _lcid: u32, _ids: *mut i32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Invoke(
        &self,
        _id: i32,
        _riid: *const GUID,
        _lcid: u32,
        _flags: DISPATCH_FLAGS,
        _params: *const DISPPARAMS,
        _result: *mut VARIANT,
        _excepinfo: *mut EXCEPINFO,
        _argerr: *mut u32,
    ) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
}

fn folder_of(this: &FilesBrowser) -> Option<PathBuf> {
    this.folder.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

impl IWebBrowser_Impl for FilesBrowser_Impl {
    fn GoBack(&self) -> Result<()> { Err(E_NOTIMPL.into()) }
    fn GoForward(&self) -> Result<()> { Err(E_NOTIMPL.into()) }
    fn GoHome(&self) -> Result<()> { Err(E_NOTIMPL.into()) }
    fn GoSearch(&self) -> Result<()> { Err(E_NOTIMPL.into()) }
    fn Navigate(&self, _url: &BSTR, _f: *const VARIANT, _t: *const VARIANT, _p: *const VARIANT, _h: *const VARIANT) -> Result<()> { Err(E_NOTIMPL.into()) }
    fn Refresh(&self) -> Result<()> { Ok(()) }
    fn Refresh2(&self, _level: *const VARIANT) -> Result<()> { Ok(()) }
    fn Stop(&self) -> Result<()> { Ok(()) }
    fn Application(&self) -> Result<IDispatch> { Ok(self.to_interface::<IWebBrowser2>().cast()?) }
    fn Parent(&self) -> Result<IDispatch> { Ok(self.to_interface::<IWebBrowser2>().cast()?) }
    fn Container(&self) -> Result<IDispatch> { Err(E_NOTIMPL.into()) }
    fn Document(&self) -> Result<IDispatch> {
        let view = FilesView { hwnd: self.hwnd, folder: folder_of(self), browser: self.to_interface() };
        let view: IShellFolderViewDual3 = view.into();
        Ok(view.cast()?)
    }
    fn TopLevelContainer(&self) -> Result<VARIANT_BOOL> { Ok(VARIANT_TRUE) }
    fn Type(&self) -> Result<BSTR> { Ok(BSTR::from("File Folder")) }
    fn Left(&self) -> Result<i32> { Ok(0) }
    fn SetLeft(&self, _v: i32) -> Result<()> { Ok(()) }
    fn Top(&self) -> Result<i32> { Ok(0) }
    fn SetTop(&self, _v: i32) -> Result<()> { Ok(()) }
    fn Width(&self) -> Result<i32> { Ok(0) }
    fn SetWidth(&self, _v: i32) -> Result<()> { Ok(()) }
    fn Height(&self) -> Result<i32> { Ok(0) }
    fn SetHeight(&self, _v: i32) -> Result<()> { Ok(()) }
    fn LocationName(&self) -> Result<BSTR> {
        Ok(BSTR::from(folder_of(self).and_then(|f| f.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_default()))
    }
    fn LocationURL(&self) -> Result<BSTR> {
        let url = folder_of(self).map(|f| format!("file:///{}", f.to_string_lossy().replace('\\', "/"))).unwrap_or_default();
        Ok(BSTR::from(url))
    }
    fn Busy(&self) -> Result<VARIANT_BOOL> { Ok(VARIANT_FALSE) }
}

impl IWebBrowserApp_Impl for FilesBrowser_Impl {
    fn Quit(&self) -> Result<()> { Err(E_NOTIMPL.into()) }
    fn ClientToWindow(&self, _x: *mut i32, _y: *mut i32) -> Result<()> { Ok(()) }
    fn PutProperty(&self, _p: &BSTR, _v: &VARIANT) -> Result<()> { Ok(()) }
    fn GetProperty(&self, _p: &BSTR) -> Result<VARIANT> { Ok(VARIANT::default()) }
    fn Name(&self) -> Result<BSTR> { Ok(BSTR::from("LiteShell Files")) }
    fn HWND(&self) -> Result<SHANDLE_PTR> {
        Ok(SHANDLE_PTR(self.hwnd))
    }
    fn FullName(&self) -> Result<BSTR> {
        Ok(BSTR::from(std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()))
    }
    fn Path(&self) -> Result<BSTR> { Ok(BSTR::new()) }
    fn Visible(&self) -> Result<VARIANT_BOOL> { Ok(VARIANT_TRUE) }
    fn SetVisible(&self, _v: VARIANT_BOOL) -> Result<()> { Ok(()) }
    fn StatusBar(&self) -> Result<VARIANT_BOOL> { Ok(VARIANT_FALSE) }
    fn SetStatusBar(&self, _v: VARIANT_BOOL) -> Result<()> { Ok(()) }
    fn StatusText(&self) -> Result<BSTR> { Ok(BSTR::new()) }
    fn SetStatusText(&self, _t: &BSTR) -> Result<()> { Ok(()) }
    fn ToolBar(&self) -> Result<i32> { Ok(0) }
    fn SetToolBar(&self, _v: i32) -> Result<()> { Ok(()) }
    fn MenuBar(&self) -> Result<VARIANT_BOOL> { Ok(VARIANT_FALSE) }
    fn SetMenuBar(&self, _v: VARIANT_BOOL) -> Result<()> { Ok(()) }
    fn FullScreen(&self) -> Result<VARIANT_BOOL> { Ok(VARIANT_FALSE) }
    fn SetFullScreen(&self, _v: VARIANT_BOOL) -> Result<()> { Ok(()) }
}

impl IWebBrowser2_Impl for FilesBrowser_Impl {
    fn Navigate2(&self, _url: *const VARIANT, _f: *const VARIANT, _t: *const VARIANT, _p: *const VARIANT, _h: *const VARIANT) -> Result<()> { Err(E_NOTIMPL.into()) }
    fn QueryStatusWB(&self, _id: OLECMDID) -> Result<OLECMDF> { Err(E_NOTIMPL.into()) }
    fn ExecWB(&self, _id: OLECMDID, _opt: OLECMDEXECOPT, _in: *const VARIANT, _out: *mut VARIANT) -> Result<()> { Err(E_NOTIMPL.into()) }
    fn ShowBrowserBar(&self, _c: *const VARIANT, _s: *const VARIANT, _z: *const VARIANT) -> Result<()> { Err(E_NOTIMPL.into()) }
    fn ReadyState(&self) -> Result<READYSTATE> { Ok(READYSTATE_COMPLETE) }
    fn Offline(&self) -> Result<VARIANT_BOOL> { Ok(VARIANT_FALSE) }
    fn SetOffline(&self, _v: VARIANT_BOOL) -> Result<()> { Ok(()) }
    fn Silent(&self) -> Result<VARIANT_BOOL> { Ok(VARIANT_TRUE) }
    fn SetSilent(&self, _v: VARIANT_BOOL) -> Result<()> { Ok(()) }
    fn RegisterAsBrowser(&self) -> Result<VARIANT_BOOL> { Ok(VARIANT_TRUE) }
    fn SetRegisterAsBrowser(&self, _v: VARIANT_BOOL) -> Result<()> { Ok(()) }
    fn RegisterAsDropTarget(&self) -> Result<VARIANT_BOOL> { Ok(VARIANT_TRUE) }
    fn SetRegisterAsDropTarget(&self, _v: VARIANT_BOOL) -> Result<()> { Ok(()) }
    fn TheaterMode(&self) -> Result<VARIANT_BOOL> { Ok(VARIANT_FALSE) }
    fn SetTheaterMode(&self, _v: VARIANT_BOOL) -> Result<()> { Ok(()) }
    fn AddressBar(&self) -> Result<VARIANT_BOOL> { Ok(VARIANT_TRUE) }
    fn SetAddressBar(&self, _v: VARIANT_BOOL) -> Result<()> { Ok(()) }
    fn Resizable(&self) -> Result<VARIANT_BOOL> { Ok(VARIANT_TRUE) }
    fn SetResizable(&self, _v: VARIANT_BOOL) -> Result<()> { Ok(()) }
}

impl IServiceProvider_Impl for FilesBrowser_Impl {
    fn QueryService(&self, service: *const GUID, riid: *const GUID, ppv: *mut *mut core::ffi::c_void) -> Result<()> {
        let (service, wanted) = unsafe { (*service, *riid) };
        if service != SID_STopLevelBrowser && service != SID_SSHELLBROWSER {
            return Err(E_NOINTERFACE.into());
        }
        let unknown: IUnknown = self.to_interface();
        unsafe { unknown.query(&wanted, ppv).ok() }
    }
}

impl IOleWindow_Impl for FilesBrowser_Impl {
    fn GetWindow(&self) -> Result<HWND> {
        Ok(HWND(self.hwnd as *mut _))
    }
    fn ContextSensitiveHelp(&self, _enter: windows::core::BOOL) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
}

impl IShellBrowser_Impl for FilesBrowser_Impl {
    fn InsertMenusSB(&self, _menu: HMENU, _widths: *mut OLEMENUGROUPWIDTHS) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn SetMenuSB(&self, _menu: HMENU, _ole: isize, _active: HWND) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn RemoveMenusSB(&self, _menu: HMENU) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn SetStatusTextSB(&self, _text: &PCWSTR) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn EnableModelessSB(&self, _enable: windows::core::BOOL) -> Result<()> {
        Ok(())
    }
    fn TranslateAcceleratorSB(&self, _msg: *const MSG, _id: u16) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn BrowseObject(&self, _pidl: *const ITEMIDLIST, _flags: u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn GetViewStateStream(&self, _mode: u32) -> Result<IStream> {
        Err(E_NOTIMPL.into())
    }
    fn GetControlWindow(&self, _id: u32) -> Result<HWND> {
        Err(E_NOTIMPL.into())
    }
    fn SendControlMsg(&self, _id: u32, _msg: u32, _w: WPARAM, _l: LPARAM, _ret: *mut LRESULT) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn QueryActiveShellView(&self) -> Result<IShellView> {
        Ok(self.to_interface())
    }
    fn OnViewWindowActive(&self, _view: Ref<'_, IShellView>) -> Result<()> {
        Ok(())
    }
    fn SetToolbarItems(&self, _buttons: *const TBBUTTON, _count: u32, _flags: u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
}

impl IShellView_Impl for FilesBrowser_Impl {
    fn TranslateAccelerator(&self, _msg: *const MSG) -> HRESULT {
        windows::Win32::Foundation::S_FALSE
    }
    fn EnableModeless(&self, _enable: windows::core::BOOL) -> Result<()> {
        Ok(())
    }
    fn UIActivate(&self, _state: u32) -> Result<()> {
        Ok(())
    }
    fn Refresh(&self) -> Result<()> {
        Ok(())
    }
    fn CreateViewWindow(&self, _prev: Ref<'_, IShellView>, _fs: *const FOLDERSETTINGS, _sb: Ref<'_, IShellBrowser>, _rc: *const RECT) -> Result<HWND> {
        Err(E_NOTIMPL.into())
    }
    fn DestroyViewWindow(&self) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn GetCurrentInfo(&self) -> Result<FOLDERSETTINGS> {
        Err(E_NOTIMPL.into())
    }
    fn AddPropertySheetPages(&self, _reserved: u32, _add: windows::Win32::UI::Controls::LPFNSVADDPROPSHEETPAGE, _l: LPARAM) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn SaveViewState(&self) -> Result<()> {
        Ok(())
    }
    /// The file to select: `pidl` is relative to the folder this window shows.
    fn SelectItem(&self, pidl: *const ITEMIDLIST, flags: u32) -> Result<()> {
        let folder = folder_of(self);
        select(self.hwnd, pidl_path(folder.as_deref(), pidl), &format!("shell view flags={flags:#x}"));
        Ok(())
    }
    fn GetItemObject(&self, _item: &_SVGIO, _riid: *const GUID, _ppv: *mut *mut core::ffi::c_void) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
}
