//! Shared filesystem shell ops (Recycle delete, rename prompt, properties, IContextMenu).
//! Used by desktop and Files browser.

use std::cell::RefCell;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

use windows::core::{w, Interface, BOOL, PCSTR, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, HWND, LPARAM, LRESULT, POINT, PROPERTYKEY, RECT, STILL_ACTIVE, WPARAM,
};
use windows::Win32::UI::Shell::PropertiesSystem::PSGetPropertyKeyFromName;
use windows::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_LOCAL_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::Graphics::Gdi::{
    CreateFontIndirectW, DeleteObject, DrawTextW, GetDC, GetMonitorInfoW,
    MonitorFromPoint, ReleaseDC, SelectObject, DEFAULT_CHARSET,
    DT_CALCRECT, DT_EDITCONTROL, DT_NOPREFIX, DT_WORDBREAK, HBRUSH, HGDIOBJ, LOGFONTW,
    MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    ApplicationActivationManager, IApplicationActivationManager, ILFree, SHBindToParent,
    SHCreateItemFromParsingName, SHCreateShellItemArrayFromShellItem, SHFileOperationW,
    SHParseDisplayName, AO_NONE, CMF_EXPLORE, CMF_NORMAL, CMINVOKECOMMANDINFO, FO_DELETE,
    FOF_ALLOWUNDO, FOF_NOCONFIRMMKDIR, GCS_VERBW, IContextMenu, IContextMenu2, IContextMenu3,
    IShellFolder, IShellItem, IShellItem2, IShellItemArray, SHFILEOPSTRUCTW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, CreateWindowExW, DefWindowProcW, DeleteMenu, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetDlgItem, GetMenuItemCount, GetMenuItemID, GetMenuStringW,
    GetMessageW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, IsDialogMessageW, IsWindow,
    LoadCursorW, PostQuitMessage, RegisterClassW, SendMessageW, SetForegroundWindow,
    SetWindowPos, ShowWindow, TrackPopupMenu, TranslateMessage,
    CS_DBLCLKS, ES_AUTOHSCROLL, HMENU, IDC_ARROW, MF_BYPOSITION, MSG, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE,
    SWP_NOZORDER, SW_SHOW, SW_SHOWNORMAL, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_COMMAND, WM_CTLCOLORBTN, WM_CTLCOLOREDIT,
    WM_CTLCOLORSTATIC, WM_DESTROY, WM_DRAWITEM, WM_INITMENUPOPUP, WM_MEASUREITEM, WM_MENUCHAR,
    WM_NCHITTEST, WM_SETFONT, WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN,
    BS_OWNERDRAW, WM_ERASEBKGND, WM_PAINT,
    WS_EX_CONTROLPARENT, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_TABSTOP,
    WS_VISIBLE, HTCAPTION,
};
use windows::core::PSTR;

use crate::loc;
use crate::logutil;
use crate::taskbar;

/// Shell verb IDs occupy this range inside the popup; LiteShell-only IDs stay below it.
pub const SHELL_CMD_FIRST: u32 = 100;
const SHELL_CMD_LAST: u32 = 0x7FFF;

/// Move paths to the Recycle Bin after a Yes/No confirm.
pub fn delete_to_recycle(owner: Option<HWND>, paths: &[PathBuf]) -> bool {
    if paths.is_empty() {
        return false;
    }
    let prompt = if paths.len() == 1 {
        let name = elide_name(
            &paths[0]
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| paths[0].to_string_lossy().into_owned()),
        );
        loc::owned(
            format!("Перемістити «{name}» до Кошика?"),
            format!("Move '{name}' to the Recycle Bin?"),
        )
    } else {
        let n = paths.len();
        loc::owned(
            format!("Перемістити {n} елементів до Кошика?"),
            format!("Move {n} items to the Recycle Bin?"),
        )
    };
    let hwnd = owner.unwrap_or_default();
    if !confirm_owned(owner, &prompt, loc::t("Видалення", "Delete")) {
        return false;
    }
    let mut from: Vec<u16> = Vec::new();
    for path in paths {
        from.extend(path.as_os_str().encode_wide());
        from.push(0);
    }
    from.push(0);
    let mut op = SHFILEOPSTRUCTW {
        hwnd,
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_mut_ptr()),
        pTo: PCWSTR::null(),
        fFlags: FOF_ALLOWUNDO.0 as u16 | FOF_NOCONFIRMMKDIR.0 as u16,
        fAnyOperationsAborted: BOOL(0),
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: PCWSTR::null(),
    };
    let result = unsafe { SHFileOperationW(&mut op) };
    let ok = result == 0 && !op.fAnyOperationsAborted.as_bool();
    if ok {
        logutil::info(&format!("shell_ops: deleted {} item(s)", paths.len()));
    } else {
        logutil::info(&format!(
            "shell_ops: delete failed count={} code={result}",
            paths.len()
        ));
    }
    ok
}

/// File name short enough for a one-glance confirm: the middle of a long one becomes «…»
/// (the extension stays readable).
pub fn elide_name(name: &str) -> String {
    const MAX: usize = 48;
    const TAIL: usize = 12;
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= MAX {
        return name.to_string();
    }
    let head: String = chars[..MAX - TAIL - 1].iter().collect();
    let tail: String = chars[chars.len() - TAIL..].iter().collect();
    format!("{head}…{tail}")
}

/// Prompt for a new name and rename `path` in place. Returns the new path on success.
/// `owner` (a window of the calling thread) is disabled while the prompt is open.
pub fn rename_path(owner: Option<HWND>, path: &Path) -> Option<PathBuf> {
    let current = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let new_name = prompt_text_owned(
        owner,
        loc::t("Нове імʼя:", "New name:"),
        loc::t("Перейменувати", "Rename"),
        &current,
    )?;
    let new_name = new_name.trim();
    if new_name.is_empty() || new_name == current {
        return None;
    }
    if new_name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']) {
        logutil::info("shell_ops: rename rejected — invalid characters");
        return None;
    }
    let parent = path.parent()?;
    let dest = parent.join(new_name);
    // A case-only change «exists» as the item itself.
    if dest.exists() && new_name.to_lowercase() != current.to_lowercase() {
        logutil::info(&format!(
            "shell_ops: rename aborted — exists {}",
            dest.display()
        ));
        return None;
    }
    match std::fs::rename(path, &dest) {
        Ok(()) => {
            logutil::info(&format!(
                "shell_ops: renamed {} → {}",
                path.display(),
                dest.display()
            ));
            Some(dest)
        }
        Err(err) => {
            logutil::info(&format!("shell_ops: rename failed: {err}"));
            None
        }
    }
}

pub fn show_properties(path: &Path) {
    // The desktop's shell icons: their Properties are Explorer pages — LiteShell's own here.
    let text = path.to_string_lossy().to_ascii_lowercase();
    // The desktop names them `shell:MyComputerFolder` / `shell:NetworkPlacesFolder`, others by CLSID.
    if (text.contains("20d04fe0-3aea-1069-a2d8-08002b30309d") || text == "shell:mycomputerfolder") && crate::system_page::open() {
        logutil::info("shell_ops: This PC properties → LiteShell «Система»");
        return;
    }
    if (text.contains("f02c1a0d-be21-4350-88b0-7367fc96ef3c") || text == "shell:networkplacesfolder") && crate::network_page::open() {
        logutil::info("shell_ops: Network properties → LiteShell «Мережеві підключення»");
        return;
    }
    if (text.contains("645ff040-5081-101b-9f08-00aa002f954e") || crate::recycle::is_bin(path)) && crate::sysutil::open_page("bin") {
        logutil::info("shell_ops: Recycle Bin properties → LiteShell «Кошик»");
        return;
    }
    taskbar::shell_execute_verb("properties", &path.to_string_lossy());
}

/// Settings (immersive control panel) AUMID — activated directly, no `ms-settings:` association.
const SETTINGS_AUMID: &str =
    "windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel";
const SETTINGS_EXE: &str = r"%SystemRoot%\ImmersiveControlPanel\SystemSettings.exe";
const SETTINGS_SCHEME: &str = "ms-settings:";
/// A healthy immersive shell answers in ~1–2 s; without it the call blocks 45 s (0x80040900).
const ACTIVATION_WAIT: Duration = Duration::from_secs(6);
/// After a timed-out activation, skip straight to the classic fallbacks for this long.
const ACTIVATION_RETRY: Duration = Duration::from_secs(600);
const SETTINGS_EXE_SETTLE: Duration = Duration::from_secs(2);

static ACTIVATION_DOWN: Mutex<Option<Instant>> = Mutex::new(None);

/// Sole-shell: `ms-settings:` has no association (0x80070483) and packaged-app activation
/// has no immersive shell to talk to. Runs off the UI thread — see [`open_settings_uri`].
/// Display has no classic stand-in at all, so it skips the chain for LiteShell's own window.
pub fn open_display_settings() {
    logutil::info("shell_ops: display via LiteShell window");
    crate::display_settings::open();
}

/// Personalization: LiteShell's chrome popout (H4) — the classic page is thin and
/// `ms-settings:personalization` is dead in sole-shell.
pub fn open_personalization_settings() {
    logutil::info("shell_ops: personalization via LiteShell popout");
    crate::personalization::open();
}

/// Windows Update: LiteShell's thin page (`windows_update.rs`) — `ms-settings:windowsupdate`
/// has no host in sole-shell, and the classic Update CPL is gone.
pub fn open_windows_update_page() {
    logutil::info("shell_ops: windows update via LiteShell window");
    crate::windows_update::open();
}

/// «Системні оновлення» in the Update window: the Settings chain for `ms-settings:windowsupdate`
/// without the info box — the card shows the outcome. Blocking — run off the UI thread.
pub fn try_open_system_windows_update() -> bool {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    try_open_settings_uri("windowsupdate", "ms-settings:windowsupdate")
}

/// BT popout «Додати пристрій»: the classic pairing wizard runs without the Settings host.
pub fn open_bt_pairing_wizard() {
    open_classic(r"%SystemRoot%\System32\DevicePairingWizard.exe", None, false);
}

pub fn open_system_settings() {
    if crate::system_page::open() {
        return;
    }
    spawn_settings("system", "ms-settings:about");
}

/// Settings home page (Win+X «Налаштування»).
pub fn open_settings_home() {
    spawn_settings("settings", SETTINGS_SCHEME);
}

/// Hook for `taskbar::open_uri`: every `ms-settings:` URI goes through the Settings chain,
/// every packaged `shell:AppsFolder\Family!App` through [`open_packaged_app`], and web
/// links (also behind `microsoft-edge:` / an Edge shortcut) to the default browser.
type SearchOpener = Box<dyn Fn() + Send + Sync>;
static SEARCH_OPENER: std::sync::OnceLock<SearchOpener> = std::sync::OnceLock::new();

/// The UI's way to show LiteShell's own search.
pub fn set_search_opener(opener: impl Fn() + Send + Sync + 'static) {
    let _ = SEARCH_OPENER.set(Box::new(opener));
}

/// Windows Search links (`ms-search:`, `search:`, `search-ms:`) — SearchHost, which LiteShell
/// does not run.
pub fn is_search_uri(uri: &str) -> bool {
    let lower = uri.trim().to_ascii_lowercase();
    ["ms-search:", "search:", "search-ms:"].iter().any(|scheme| lower.starts_with(scheme))
}

pub fn open_special_uri(uri: &str) -> bool {
    if is_search_uri(uri) {
        if let Some(open) = SEARCH_OPENER.get() {
            logutil::info(&format!("shell_ops: {uri} → LiteShell search"));
            open();
            return true;
        }
    }
    // Windows Security's links (`windowsdefender://threat`, …): LiteShell's security page.
    if has_prefix_ignore_case(uri, "windowsdefender:") && crate::sysutil::open_page("security") {
        logutil::info(&format!("shell_ops: {uri} → LiteShell «Безпека й обслуговування»"));
        return true;
    }
    if crate::builtin_apps::copilot_link_blocked(uri) {
        logutil::info(&format!("shell_ops: {uri} not opened — Copilot is turned off"));
        return true;
    }
    if crate::browser::open_redirected(uri) {
        return true;
    }
    if let Some(aumid) = packaged_aumid(uri) {
        let (uri, aumid) = (uri.to_string(), aumid.to_string());
        std::thread::spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            }
            open_packaged_app(&uri, &aumid);
        });
        return true;
    }
    if !has_prefix_ignore_case(uri, SETTINGS_SCHEME) {
        return false;
    }
    let page = &uri[SETTINGS_SCHEME.len()..];
    if page.eq_ignore_ascii_case("display") {
        open_display_settings();
        return true;
    }
    // Every `personalization*` page (background, colors, …) lands on the one popout.
    if has_prefix_ignore_case(page, "personalization") {
        open_personalization_settings();
        return true;
    }
    // `windowsupdate`, `windowsupdate-action`, `windowsupdate-history`, … → the thin page.
    if has_prefix_ignore_case(page, "windowsupdate") {
        open_windows_update_page();
        return true;
    }
    // Time, region and language → «Годинник і регіон» (`clock_page.rs`).
    let lower = page.to_ascii_lowercase();
    if (lower == "dateandtime" || lower.starts_with("regionlanguage") || lower.starts_with("regionformatting") || lower == "region")
        && crate::clock_page::open()
    {
        return true;
    }
    if (lower == "powersleep" || lower == "batterysaver") && crate::power_page::open() {
        return true;
    }
    if lower == "otherusers" && crate::users_page::open() {
        return true;
    }
    let own = match lower.as_str() {
        "sound" | "sound-devices" | "apps-volume" => Some("sound"),
        "mousetouchpad" | "mouse" | "typing" | "keyboard" => Some("input"),
        "windowsdefender" | "securitymaintenance" => Some("security"),
        "defaultapps" | "defaultbrowsersettings" => Some("defaults"),
        _ => None,
    };
    // `force_windows_settings`: the pages' own «У Параметрах Windows» must not come back here.
    let forced = FORCE_SETTINGS.swap(false, std::sync::atomic::Ordering::Relaxed);
    if let Some(page) = own.filter(|_| !forced) {
        if crate::sysutil::open_page(page) {
            return true;
        }
    }
    spawn_settings(if page.is_empty() { "settings" } else { page }, uri);
    true
}

/// The next `ms-settings:` page goes to Windows' Settings even when LiteShell has its own.
static FORCE_SETTINGS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Windows' own Settings at `uri` — what a LiteShell page's «У Параметрах Windows…» opens.
pub fn open_windows_settings(uri: &str) {
    FORCE_SETTINGS.store(true, std::sync::atomic::Ordering::Relaxed);
    if !open_special_uri(uri) {
        FORCE_SETTINGS.store(false, std::sync::atomic::Ordering::Relaxed);
    }
}
fn has_prefix_ignore_case(text: &str, prefix: &str) -> bool {
    text.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn settings_page(uri: &str) -> String {
    uri.get(SETTINGS_SCHEME.len()..)
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn spawn_settings(label: &str, uri: &str) {
    let (label, uri) = (label.to_string(), uri.to_string());
    std::thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        open_settings_uri(&label, &uri);
    });
}

/// `page=` launch arguments for the pages LiteShell opens by name; other pages → Home.
fn settings_page_args(page: &str) -> &'static [&'static str] {
    match page {
        "personalization" => &["page=SettingsPagePersonalization"],
        "about" => &["page=SettingsPageAbout", "page=SettingsPageSystem"],
        _ => &[""],
    }
}

/// Win32 stand-ins that need no packaged-app activation: `(file, params, via thin explorer)`.
fn classic_fallback(page: &str) -> Option<(&'static str, Option<&'static str>, bool)> {
    Some(match page {
        "" => ("explorer.exe", Some("shell:::{26EE0668-A00A-44D7-9371-BEB064C98683}"), true),
        "personalization" => (
            "explorer.exe",
            Some("shell:::{ED834ED6-4B5A-4bfe-8F11-A626DCB6A921}"),
            true,
        ),
        "about" => ("msinfo32.exe", None, false),
        "sound" => ("mmsys.cpl", None, false),
        "network-wifi" => ("ncpa.cpl", None, false),
        "regionlanguage" => ("intl.cpl", None, false),
        "powersleep" => ("powercfg.cpl", None, false),
        "appsfeatures" => ("appwiz.cpl", None, false),
        // `bthprops.cpl` / `control /name Microsoft.DevicesAndPrinters` redirect to Settings;
        // the «Пристрої Bluetooth» shell folder opens in a thin Explorer (checked on 26200).
        "bluetooth" | "connecteddevices" | "devices" => (
            "explorer.exe",
            Some("shell:::{28803F59-3A75-4058-995F-4EE5503B023C}"),
            true,
        ),
        _ => return None,
    })
}

const RUNDLL32: &str = r"%SystemRoot%\System32\rundll32.exe";

/// What actually runs for a classic route: `(file, params, via thin explorer)`. A bare
/// `*.cpl` ShellExecute goes through `control.exe`, which on Windows 11 redirects many
/// applets to Settings (nothing opens in sole-shell, only the busy cursor) — so a dialog
/// applet runs as `rundll32.exe shell32.dll,Control_RunDLL <applet>[,<params>]` and a
/// folder-page one ([`cpl_folder_page`]) in a thin Explorer window.
fn classic_command(
    file: &str,
    params: Option<&str>,
    thin_explorer: bool,
) -> (String, Option<String>, bool) {
    let is_cpl = file
        .len()
        .checked_sub(4)
        .and_then(|at| file.get(at..))
        .is_some_and(|ext| ext.eq_ignore_ascii_case(".cpl"));
    if is_cpl {
        let applet = match params {
            Some(params) => format!("shell32.dll,Control_RunDLL {file},{params}"),
            None => format!("shell32.dll,Control_RunDLL {file}"),
        };
        return (RUNDLL32.to_string(), Some(applet), false);
    }
    let file = if file.eq_ignore_ascii_case("rundll32.exe") { RUNDLL32 } else { file };
    (file.to_string(), params.map(str::to_string), thin_explorer)
}

/// Launch a classic Win32 stand-in (`.cpl`, `.msc`, `explorer.exe shell:::{…}`). With
/// `thin_explorer` the launch goes through a thin `explorer.exe` that needs the sole-shell
/// cleanup afterwards. `false` = ShellExecute refused it.
pub fn open_classic(file: &str, params: Option<&str>, thin_explorer: bool) -> bool {
    // `powercfg.cpl` is LiteShell's own page now (its dialogs — `,,3` — still run classic).
    if file.eq_ignore_ascii_case("powercfg.cpl") && params.is_none() && crate::power_page::open() {
        logutil::info("shell_ops: powercfg.cpl → LiteShell «Електроживлення»");
        return true;
    }
    // The printers and Bluetooth device folders are LiteShell's «Пристрої та принтери».
    let devices_folder = params.is_some_and(|p| {
        let p = p.to_ascii_lowercase();
        p == "shell:printersfolder" || p.contains("{28803f59-3a75-4058-995f-4ee5503b023c}") || p.contains("{a8a91a66-3a7d-4424-8d24-04e180695c7a}")
    });
    if (file.eq_ignore_ascii_case("explorer.exe") && devices_folder) && crate::devices_page::open() {
        logutil::info("shell_ops: devices folder → LiteShell «Пристрої та принтери»");
        return true;
    }
    // Control Panel itself (all items / categories) and Personalization: LiteShell's pages.
    let lower = params.map(str::to_ascii_lowercase).unwrap_or_default();
    if file.eq_ignore_ascii_case("explorer.exe") {
        if (lower.contains("{26ee0668-a00a-44d7-9371-beb064c98683}")
            || lower.contains("{5399e694-6ce5-4d6c-8fce-1d8870fdcba0}")
            || lower == "shell:controlpanelfolder")
            && crate::cpl::open_hub()
        {
            logutil::info("shell_ops: Control Panel folder → LiteShell hub");
            return true;
        }
        if lower.contains("{ed834ed6-4b5a-4bfe-8f11-a626dcb6a921}") {
            logutil::info("shell_ops: Personalization folder → LiteShell page");
            crate::personalization::open();
            return true;
        }
    }
    let fonts_folder = params.is_some_and(|p| {
        let p = p.to_ascii_lowercase();
        p == "shell:fonts" || p.contains("{bd84b380-8ca2-1069-ab1d-08000948f534}")
    });
    if file.eq_ignore_ascii_case("explorer.exe") && fonts_folder && crate::fonts_page::open() {
        logutil::info("shell_ops: fonts folder → LiteShell «Шрифти»");
        return true;
    }
    if (file.eq_ignore_ascii_case("timedate.cpl") || file.eq_ignore_ascii_case("intl.cpl")) && params.is_none() && crate::clock_page::open() {
        logutil::info(&format!("shell_ops: {file} → LiteShell «Годинник і регіон»"));
        return true;
    }
    if file.eq_ignore_ascii_case("netplwiz.exe") && params.is_none() && crate::users_page::open() {
        logutil::info("shell_ops: netplwiz → LiteShell «Облікові записи»");
        return true;
    }
    if file.eq_ignore_ascii_case("firewall.cpl") && params.is_none() && crate::firewall_page::open() {
        logutil::info("shell_ops: firewall.cpl → LiteShell «Брандмауер Windows»");
        return true;
    }
    if file.eq_ignore_ascii_case("appwiz.cpl") && params.is_none() && crate::programs_page::open() {
        logutil::info("shell_ops: appwiz.cpl → LiteShell «Програми й засоби»");
        return true;
    }
    // Sound, Mouse / Keyboard, Security and Maintenance: LiteShell's pages (their tabs —
    // `,,2`, `@1` from the pages' own buttons — run classic through `sysutil::system_cmd`).
    let own_page = if file.eq_ignore_ascii_case("mmsys.cpl") && params.is_none() {
        Some("sound")
    } else if file.eq_ignore_ascii_case("main.cpl") && (params.is_none() || params == Some("@1")) {
        Some("input")
    } else if file.eq_ignore_ascii_case("wscui.cpl") && params.is_none() {
        Some("security")
    } else {
        None
    };
    if let Some(page) = own_page {
        if crate::sysutil::open_page(page) {
            logutil::info(&format!("shell_ops: {file} → LiteShell page «{page}»"));
            return true;
        }
    }
    if file.eq_ignore_ascii_case("ncpa.cpl") && params.is_none() && crate::network_page::open() {
        logutil::info("shell_ops: ncpa.cpl → LiteShell «Мережеві підключення»");
        return true;
    }
    let (run, args, thin_explorer) = classic_command(file, params, thin_explorer);
    let run = taskbar::expand_env_path(&run);
    if !taskbar::open_cmd_checked(&run, args.as_deref()) {
        logutil::info(&format!("shell_ops: classic {file} — launch failed ({run})"));
        return false;
    }
    logutil::info(&format!(
        "shell_ops: classic {file} launched: {run} {}",
        args.as_deref().unwrap_or("")
    ));
    crate::classic_chrome::note_launch(thin_explorer);
    if thin_explorer {
        crate::desktop::after_thin_explorer_launch();
    }
    true
}

/// Open a Settings page; a step counts only on real success:
/// 1. `IApplicationActivationManager` (protocol, then `page=` args) — HRESULT + non-zero PID,
///    time-boxed because it blocks 45 s when the immersive shell is absent;
/// 2. `SystemSettings.exe` — PID still alive after [`SETTINGS_EXE_SETTLE`];
/// 3. `ms-settings:` ShellExecute — only while activation answers (else ~45 s → 0x80070483);
/// 4. classic Win32 stand-in, else an info dialog (nothing can show that page).
fn open_settings_uri(label: &str, uri: &str) -> bool {
    if try_open_settings_uri(label, uri) {
        return true;
    }
    let text = loc::t(
        "Не вдалося відкрити «Параметри Windows»: у режимі sole-shell застосунки Microsoft Store не активуються, а класичного відповідника цієї сторінки немає.",
        "Windows Settings could not be opened: packaged apps cannot be activated in sole-shell mode and this page has no classic equivalent.",
    );
    info_owned(None, text, "LiteShell");
    false
}

/// Steps 1–3 of [`open_settings_uri`] plus the classic stand-in; `false` without any dialog.
fn try_open_settings_uri(label: &str, uri: &str) -> bool {
    let page = settings_page(uri);
    // False once activation timed out: the `ms-settings:` ShellExecute rides the same
    // broken activation and blocks ~45 s before 0x80070483, so it is skipped as well.
    let mut packaged = !activation_down();
    if !packaged {
        logutil::info(&format!(
            "shell_ops: {label} — packaged activation unavailable, skipping to fallbacks"
        ));
    } else {
        match activate_settings(label, uri, &page) {
            Activation::Launched => return true,
            Activation::TimedOut => packaged = false,
            Activation::Failed => {
                for args in settings_page_args(&page) {
                    let params = (!args.is_empty()).then_some(*args);
                    let Some(pid) = taskbar::open_cmd_pid(SETTINGS_EXE, params) else {
                        continue;
                    };
                    std::thread::sleep(SETTINGS_EXE_SETTLE);
                    if process_alive(pid) {
                        logutil::info(&format!(
                            "shell_ops: {label} via SystemSettings.exe {args} pid={pid}"
                        ));
                        return true;
                    }
                    logutil::info(&format!(
                        "shell_ops: {label} SystemSettings.exe {args} pid={pid} exited — no UI"
                    ));
                }
            }
        }
    }
    if packaged && taskbar::open_uri_raw(uri) {
        logutil::info(&format!("shell_ops: {label} via {uri}"));
        return true;
    }
    if let Some((file, params, thin_explorer)) = classic_fallback(&page) {
        if open_classic(file, params, thin_explorer) {
            logutil::info(&format!(
                "shell_ops: {label} via classic {file} {}",
                params.unwrap_or("")
            ));
            return true;
        }
    }
    logutil::info(&format!("shell_ops: {label} — all launchers failed"));
    false
}

/// Parsing-name prefixes of the AppsFolder namespace (`catalog::apps_folder_launch_path`).
const APPS_FOLDER_PREFIXES: [&str; 3] = [
    "shell:AppsFolder\\",
    "shell:::{4234d49b-0245-4df3-b780-3893943456e1}\\",
    "::{4234d49b-0245-4df3-b780-3893943456e1}\\",
];
const FULL_TRUST_ENTRY: &str = "Windows.FullTrustApplication";

/// `Family!AppId` of a packaged AppsFolder item. Unpackaged ids (`{KnownFolder}\app.exe`,
/// `Microsoft.AutoGenerated.{…}`) return `None` — plain ShellExecute opens those in sole-shell.
fn packaged_aumid(uri: &str) -> Option<&str> {
    let id = APPS_FOLDER_PREFIXES
        .iter()
        .find(|prefix| has_prefix_ignore_case(uri, prefix))
        .map(|prefix| &uri[prefix.len()..])?;
    let (family, app) = id.split_once('!')?;
    (!family.is_empty() && !app.is_empty() && !id.contains(['\\', '/'])).then_some(id)
}

/// `<Application>` of an `AppxManifest.xml`, see [`manifest_application`].
#[derive(Debug, PartialEq)]
struct ManifestApp {
    /// Relative to the package root, `\`-separated.
    executable: String,
    /// Plain Win32 process: starts from its exe, no CoreWindow / immersive shell needed.
    full_trust: bool,
}

/// Entry `app_id` of a package manifest; `None` if absent or it has no `Executable`.
fn manifest_application(manifest: &str, app_id: &str) -> Option<ManifestApp> {
    const OPEN: &str = "<Application";
    let mut rest = manifest;
    while let Some(start) = rest.find(OPEN) {
        rest = &rest[start + OPEN.len()..];
        // `<Applications>` shares the prefix.
        if !rest.starts_with(char::is_whitespace) {
            continue;
        }
        let tag = &rest[..rest.find('>')?];
        if !xml_attr(tag, "Id").is_some_and(|id| id.eq_ignore_ascii_case(app_id)) {
            continue;
        }
        let executable = xml_attr(tag, "Executable")?.replace('/', "\\");
        if executable.is_empty() {
            return None;
        }
        let full_trust = xml_attr(tag, "EntryPoint")
            .is_some_and(|entry| entry.eq_ignore_ascii_case(FULL_TRUST_ENTRY))
            || xml_attr(tag, "RuntimeBehavior").is_some_and(|behavior| {
                behavior.eq_ignore_ascii_case("win32App")
                    || behavior.eq_ignore_ascii_case("packagedClassicApp")
            });
        return Some(ManifestApp {
            executable,
            full_trust,
        });
    }
    None
}

/// Value of attribute `name` (any namespace prefix) inside one start tag.
fn xml_attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut from = 0;
    while let Some(found) = tag[from..].find(name) {
        let at = from + found;
        from = at + name.len();
        let boundary = tag[..at]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_whitespace() || c == ':');
        let Some(value) = tag[from..].trim_start().strip_prefix('=') else {
            continue;
        };
        let value = value.trim_start();
        let Some(quote) = value.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
            continue;
        };
        if boundary {
            return value[1..].split(quote).next();
        }
    }
    None
}

/// Package root of an AppsFolder item (`System.AppUserModel.PackageInstallPath`).
fn package_install_path(uri: &str) -> Result<PathBuf, String> {
    apps_folder_path(uri, w!("System.AppUserModel.PackageInstallPath"))
}

/// A path-valued property of an AppsFolder item.
fn apps_folder_path(uri: &str, property: PCWSTR) -> Result<PathBuf, String> {
    let uri_w = wide_null(uri);
    unsafe {
        let item: IShellItem2 = SHCreateItemFromParsingName(PCWSTR(uri_w.as_ptr()), None)
            .map_err(|e| format!("SHCreateItemFromParsingName hr=0x{:08X}", e.code().0 as u32))?;
        let mut key = PROPERTYKEY::default();
        PSGetPropertyKeyFromName(property, &mut key)
            .map_err(|e| format!("PSGetPropertyKeyFromName hr=0x{:08X}", e.code().0 as u32))?;
        let raw = item
            .GetString(&key)
            .map_err(|e| format!("property hr=0x{:08X}", e.code().0 as u32))?;
        let path = raw.to_string().unwrap_or_default();
        CoTaskMemFree(Some(raw.0 as *const core::ffi::c_void));
        if path.is_empty() {
            Err("property empty".into())
        } else {
            Ok(PathBuf::from(path))
        }
    }
}

/// The executable behind `aumid` as the Start menu knows it: the shortcut's target for a
/// desktop program, the manifest's executable for a packaged one.
pub fn app_exe_for_aumid(aumid: &str) -> Option<PathBuf> {
    let uri = format!(r"shell:AppsFolder\{aumid}");
    if let Ok(target) = apps_folder_path(&uri, w!("System.Link.TargetParsingPath")) {
        return Some(target);
    }
    packaged_app_exe(&uri, aumid).ok().map(|(exe, _)| exe)
}

/// Executable of packaged app `aumid` and whether it is full-trust (Win32).
fn packaged_app_exe(uri: &str, aumid: &str) -> Result<(PathBuf, bool), String> {
    let root = package_install_path(uri)?;
    let manifest_path = root.join("AppxManifest.xml");
    let bytes = std::fs::read(&manifest_path)
        .map_err(|e| format!("read {}: {e}", manifest_path.display()))?;
    let app_id = aumid.split_once('!').map(|(_, app)| app).unwrap_or_default();
    let app = manifest_application(&String::from_utf8_lossy(&bytes), app_id)
        .ok_or_else(|| format!("no Application Id={app_id} in {}", manifest_path.display()))?;
    Ok((root.join(&app.executable), app.full_trust))
}

/// Launch a packaged (Store / MSIX / UWP) app from `shell:AppsFolder\Family!App` (G1).
/// Runs off the UI thread; a step counts only on real success:
/// 1. plain ShellExecute — works under an Explorer shell; sole-shell fails fast with
///    «Class not registered» (the AppsFolder execute handler lives in the shell process);
/// 2. full-trust app (`Windows.FullTrustApplication` / `win32App`): start the package
///    executable directly — needs no immersive shell;
/// 3. UWP app: `ActivateApplication`, time-boxed like Settings (dead in sole-shell);
/// 4. info dialog — a UWP app cannot show a window without the immersive shell.
fn open_packaged_app(uri: &str, aumid: &str) -> bool {
    // Without Explorer the AppsFolder handler is gone: skip the certain failure (and its log).
    if crate::explorer_factory::explorer_running() && taskbar::open_uri_raw(uri) {
        logutil::info(&format!("shell_ops: app {aumid} via ShellExecute"));
        return true;
    }
    let full_trust = match packaged_app_exe(uri, aumid) {
        Ok((exe, true)) => {
            let exe = exe.to_string_lossy().into_owned();
            if taskbar::open_cmd_checked(&exe, None) {
                logutil::info(&format!("shell_ops: app {aumid} via package exe {exe}"));
                return true;
            }
            logutil::info(&format!("shell_ops: app {aumid} package exe {exe} failed"));
            true
        }
        Ok((exe, false)) => {
            // Started directly, a UWP exe only leaves a windowless process behind.
            logutil::info(&format!(
                "shell_ops: app {aumid} is UWP ({}) — needs packaged activation",
                exe.display()
            ));
            false
        }
        Err(err) => {
            logutil::info(&format!("shell_ops: app {aumid} manifest lookup failed: {err}"));
            false
        }
    };
    if activation_down() {
        logutil::info(&format!(
            "shell_ops: app {aumid} — packaged activation unavailable, not retried"
        ));
    } else {
        let aumid_t = aumid.to_string();
        let launched = run_activation(aumid, move || {
            match activate_application(&aumid_t, "") {
                Ok(pid) => {
                    logutil::info(&format!(
                        "shell_ops: app {aumid_t} via ActivateApplication pid={pid}"
                    ));
                    true
                }
                Err(err) => {
                    logutil::info(&format!(
                        "shell_ops: app {aumid_t} ActivateApplication failed: {err}"
                    ));
                    false
                }
            }
        });
        if matches!(launched, Activation::Launched) {
            return true;
        }
    }
    logutil::info(&format!("shell_ops: app {aumid} — all launchers failed"));
    let text = if full_trust {
        loc::owned(
            format!("Не вдалося запустити застосунок «{aumid}»."),
            format!("The app '{aumid}' could not be started."),
        )
    } else {
        loc::owned(
            format!(
                "Не вдалося запустити «{aumid}»: це застосунок UWP, а в режимі sole-shell (без оболонки Explorer) такі застосунки не активуються."
            ),
            format!(
                "'{aumid}' could not be started: it is a UWP app, and UWP apps cannot be activated in sole-shell mode (no Explorer shell)."
            ),
        )
    };
    info_owned(None, &text, "LiteShell");
    false
}

enum Activation {
    Launched,
    Failed,
    TimedOut,
}

fn activation_down() -> bool {
    ACTIVATION_DOWN
        .lock()
        .ok()
        .and_then(|guard| *guard)
        .is_some_and(|since| since.elapsed() < ACTIVATION_RETRY)
}

fn set_activation_down(down: bool) {
    if let Ok(mut guard) = ACTIVATION_DOWN.lock() {
        *guard = down.then(Instant::now);
    }
}

fn activate_settings(label: &str, uri: &str, page: &str) -> Activation {
    let (label_t, uri_t) = (label.to_string(), uri.to_string());
    let pages = settings_page_args(page);
    run_activation(label, move || {
        let label = label_t.as_str();
        let mut launched = false;
        match activate_for_protocol(SETTINGS_AUMID, &uri_t) {
            Ok(pid) => {
                logutil::info(&format!(
                    "shell_ops: {label} via ActivateForProtocol {uri_t} pid={pid}"
                ));
                launched = true;
            }
            Err(err) => logutil::info(&format!(
                "shell_ops: {label} ActivateForProtocol {uri_t} failed: {err}"
            )),
        }
        for args in pages {
            if launched {
                break;
            }
            match activate_application(SETTINGS_AUMID, args) {
                Ok(pid) => {
                    logutil::info(&format!(
                        "shell_ops: {label} via ActivateApplication {args} pid={pid}"
                    ));
                    launched = true;
                }
                Err(err) => logutil::info(&format!(
                    "shell_ops: {label} ActivateApplication {args} failed: {err}"
                )),
            }
        }
        launched
    })
}

/// Runs the blocking activation `job` (`true` = launched) on a helper thread and waits
/// [`ACTIVATION_WAIT`].
fn run_activation(label: &str, job: impl FnOnce() -> bool + Send + 'static) -> Activation {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let launched = job();
        // Receiver gone = we already timed out; a late success means activation works again.
        if tx.send(launched).is_err() && launched {
            set_activation_down(false);
        }
    });
    match rx.recv_timeout(ACTIVATION_WAIT) {
        Ok(true) => Activation::Launched,
        Ok(false) => Activation::Failed,
        Err(_) => {
            set_activation_down(true);
            logutil::info(&format!(
                "shell_ops: {label} activation gave no answer in {}s — immersive shell absent",
                ACTIVATION_WAIT.as_secs()
            ));
            Activation::TimedOut
        }
    }
}

fn process_alive(pid: u32) -> bool {
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code).is_ok();
        let _ = CloseHandle(handle);
        ok && code == STILL_ACTIVE.0 as u32
    }
}

fn activation_manager() -> windows::core::Result<IApplicationActivationManager> {
    unsafe { CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER) }
}

/// `IApplicationActivationManager::ActivateApplication`; `Ok` only with a non-zero PID.
/// Blocks up to 45 s without an immersive shell — never call it on a UI thread.
fn activate_application(aumid: &str, args: &str) -> Result<u32, String> {
    let aumid_w = wide_null(aumid);
    let args_w = wide_null(args);
    unsafe {
        let manager = activation_manager().map_err(|e| format!("CoCreateInstance: {e}"))?;
        let pid = manager
            .ActivateApplication(PCWSTR(aumid_w.as_ptr()), PCWSTR(args_w.as_ptr()), AO_NONE)
            .map_err(|e| format!("hr=0x{:08X}", e.code().0 as u32))?;
        if pid == 0 {
            Err("pid=0".into())
        } else {
            Ok(pid)
        }
    }
}

/// Deliver `uri` to the app as a protocol activation — no association lookup involved.
fn activate_for_protocol(aumid: &str, uri: &str) -> Result<u32, String> {
    let aumid_w = wide_null(aumid);
    let uri_w = wide_null(uri);
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(uri_w.as_ptr()), None)
            .map_err(|e| format!("SHCreateItemFromParsingName hr=0x{:08X}", e.code().0 as u32))?;
        let items: IShellItemArray = SHCreateShellItemArrayFromShellItem(&item)
            .map_err(|e| format!("item array hr=0x{:08X}", e.code().0 as u32))?;
        let manager = activation_manager().map_err(|e| format!("CoCreateInstance: {e}"))?;
        let pid = manager
            .ActivateForProtocol(PCWSTR(aumid_w.as_ptr()), &items)
            .map_err(|e| format!("hr=0x{:08X}", e.code().0 as u32))?;
        if pid == 0 {
            Err("pid=0".into())
        } else {
            Ok(pid)
        }
    }
}

fn wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}


/// Swap the shell's «Відкрити за допомогою» cascade (its «Вибрати іншу програму» starts the
/// dead `OpenWith.exe`) for one item with `id`, at the same place. `true` when it was there.
pub fn replace_open_with_submenu(menu: HMENU, id: u32) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{InsertMenuW, RemoveMenu, MF_STRING};
    let labels = menu_labels(menu);
    let Some(pos) = labels.iter().position(|label| {
        label.id == u32::MAX
            && (label.text == "відкрити за допомогою" || label.text == "open with")
    }) else {
        return false;
    };
    let text = crate::loc::wide("Відкрити за допомогою…", "Open with…");
    unsafe {
        // Remove, not delete: the cascade belongs to the shell extension.
        let _ = RemoveMenu(menu, pos as u32, MF_BYPOSITION);
        let _ = InsertMenuW(
            menu,
            pos as u32,
            MF_BYPOSITION | MF_STRING,
            id as usize,
            PCWSTR(text.as_ptr()),
        );
    }
    true
}

/// `IContextMenu3` / `IContextMenu2` of the menu being tracked on this thread (F3.3).
#[derive(Clone)]
struct MenuHost {
    ctx3: Option<IContextMenu3>,
    ctx2: Option<IContextMenu2>,
}

thread_local! {
    static MENU_HOST: RefCell<Option<MenuHost>> = const { RefCell::new(None) };
}

const MENU_HOST_CLASS: PCWSTR = w!("LiteShellMenuHost");

/// `TrackPopupMenu(TPM_RETURNCMD)` at screen point `at` (keyboard menu: Shift+F10 / Menu
/// key; `None` = the cursor); returns the chosen id (0 = cancelled). Uses a dedicated owner
/// HWND whose WndProc forwards `WM_INITMENUPOPUP` / owner-draw messages to
/// `IContextMenu2`/`IContextMenu3` — required for New / Send to cascades. `owner` is only
/// used for foreground activation (may be an egui HWND).
pub fn track_shell_menu_at(
    owner: HWND,
    menu: HMENU,
    ctx: Option<&IContextMenu>,
    at: Option<windows::Win32::Foundation::POINT>,
) -> u32 {
    unsafe {
        let host = ctx
            .map(|ctx| MenuHost {
                ctx3: ctx.cast::<IContextMenu3>().ok(),
                ctx2: ctx.cast::<IContextMenu2>().ok(),
            })
            .filter(|host| host.ctx3.is_some() || host.ctx2.is_some());
        let track_owner = ensure_menu_host().unwrap_or(owner);
        let forwarding = host.is_some();
        if forwarding {
            MENU_HOST.with(|slot| *slot.borrow_mut() = host);
        } else if ctx.is_some() {
            logutil::info("shell_ops: no IContextMenu2/3 forwarding — cascades may be empty");
        }
        let pt = at.unwrap_or_else(|| {
            let mut pt = windows::Win32::Foundation::POINT::default();
            let _ = GetCursorPos(&mut pt);
            pt
        });
        if !owner.0.is_null() {
            let _ = SetForegroundWindow(owner);
        }
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN,
            pt.x,
            pt.y,
            Some(0),
            track_owner,
            None,
        )
        .0 as u32;
        if forwarding {
            let _ = MENU_HOST.with(|slot| slot.borrow_mut().take());
        }
        cmd
    }
}

fn ensure_menu_host() -> Option<HWND> {
    thread_local! {
        static HOST: RefCell<Option<HWND>> = const { RefCell::new(None) };
    }
    HOST.with(|slot| {
        if let Some(hwnd) = *slot.borrow() {
            unsafe {
                if IsWindow(Some(hwnd)).as_bool() {
                    return Some(hwnd);
                }
            }
        }
        unsafe {
            let instance = GetModuleHandleW(None).unwrap_or_default();
            let wc = WNDCLASSW {
                style: CS_DBLCLKS,
                lpfnWndProc: Some(menu_host_wndproc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: HBRUSH::default(),
                lpszClassName: MENU_HOST_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
            let created = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                MENU_HOST_CLASS,
                w!(""),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance.into()),
                None,
            );
            match created {
                Ok(hwnd) if !hwnd.0.is_null() => {
                    *slot.borrow_mut() = Some(hwnd);
                    logutil::info(&format!("shell_ops: menu host hwnd={:?}", hwnd.0));
                    Some(hwnd)
                }
                _ => {
                    logutil::info("shell_ops: menu host CreateWindowExW failed");
                    None
                }
            }
        }
    })
}

unsafe extern "system" fn menu_host_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // WM_DRAWITEM / WM_MEASUREITEM with wParam != 0 come from controls, not menus.
    let menu_msg = match msg {
        WM_INITMENUPOPUP | WM_MENUCHAR => true,
        WM_DRAWITEM | WM_MEASUREITEM => wparam.0 == 0,
        _ => false,
    };
    if menu_msg {
        if let Some(host) = MENU_HOST.with(|slot| slot.borrow().clone()) {
            unsafe {
                if let Some(ctx3) = host.ctx3 {
                    let mut result = LRESULT(0);
                    if ctx3
                        .HandleMenuMsg2(msg, wparam, lparam, Some(&mut result))
                        .is_ok()
                    {
                        return result;
                    }
                } else if let Some(ctx2) = host.ctx2 {
                    if msg != WM_MENUCHAR && ctx2.HandleMenuMsg(msg, wparam, lparam).is_ok() {
                        return LRESULT(if msg == WM_INITMENUPOPUP { 0 } else { 1 });
                    }
                }
            }
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Populate `menu` with shell verbs starting at [`SHELL_CMD_FIRST`].
/// Returns the `IContextMenu` so the caller can show it with [`track_shell_menu`] and
/// `InvokeCommand` afterwards.
pub fn fill_shell_context_menu(
    owner: HWND,
    menu: HMENU,
    folder: &Path,
    items: &[PathBuf],
) -> Option<IContextMenu> {
    unsafe {
        let ctx = build_context_menu(owner, folder, items).ok()?;
        let hr = ctx.QueryContextMenu(
            menu,
            0,
            SHELL_CMD_FIRST,
            SHELL_CMD_LAST,
            CMF_NORMAL | CMF_EXPLORE,
        );
        if hr.is_err() {
            logutil::info(&format!(
                "shell_ops: QueryContextMenu hr=0x{:08X}",
                hr.0 as u32
            ));
            return None;
        }
        strip_junk_shell_verbs(menu, &ctx);
        Some(ctx)
    }
}

/// Drop editor / “Open with Notepad”-class clutter after QueryContextMenu (N4).
fn strip_junk_shell_verbs(menu: HMENU, ctx: &IContextMenu) {
    unsafe {
        let mut removed = 0u32;
        let mut pos = GetMenuItemCount(Some(menu)).max(0) - 1;
        while pos >= 0 {
            let id = GetMenuItemID(menu, pos);
            let mut label_buf = [0u16; 160];
            let label_len =
                GetMenuStringW(menu, pos as u32, Some(&mut label_buf), MF_BYPOSITION).max(0) as usize;
            let label = normalize_menu_label(&String::from_utf16_lossy(&label_buf[..label_len]));
            let verb = if (SHELL_CMD_FIRST..=SHELL_CMD_LAST).contains(&id) {
                shell_verb_of(ctx, id - SHELL_CMD_FIRST)
            } else {
                String::new()
            };
            if is_junk_shell_verb(&verb, &label) {
                removed += 1;
                logutil::info(&format!(
                    "shell_ops: stripped junk menu verb={verb:?} label={label:?}"
                ));
                let _ = DeleteMenu(menu, pos as u32, MF_BYPOSITION);
            }
            let _ = id;
            pos -= 1;
        }
        if removed > 0 {
            logutil::info(&format!("shell_ops: stripped {removed} junk context verb(s)"));
        }
    }
}

fn shell_verb_of(ctx: &IContextMenu, id_offset: u32) -> String {
    let mut buf = vec![0u8; 256];
    let ok = unsafe {
        ctx.GetCommandString(
            id_offset as usize,
            GCS_VERBW,
            None,
            PSTR(buf.as_mut_ptr()),
            (buf.len() / 2) as u32,
        )
        .is_ok()
    };
    if !ok {
        return String::new();
    }
    let units = unsafe {
        std::slice::from_raw_parts(buf.as_ptr() as *const u16, buf.len() / 2)
    };
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end]).to_ascii_lowercase()
}

/// Labels/verbs that are noise on desktop / Files (especially `.lnk`).
pub fn is_junk_shell_verb(verb: &str, label: &str) -> bool {
    let v = verb.trim().to_ascii_lowercase();
    let l = label.trim().to_ascii_lowercase();
    if l.is_empty() && v.is_empty() {
        return false;
    }
    // Keep core shell verbs even if a vendor stuffed junk into the display string.
    const KEEP_VERBS: [&str; 10] = [
        "open", "openas", "cut", "copy", "paste", "delete", "rename", "properties", "link", "pintostartscreen",
    ];
    if KEEP_VERBS.iter().any(|keep| v == *keep) {
        return false;
    }
    const LABEL_BITS: [&str; 26] = [
        "notepad",
        "блокнот",
        "notepad++",
        "visual studio code",
        "vscode",
        "sublime text",
        "wordpad",
        "word pad",
        "відкрити в блокноті",
        "open with notepad",
        "edit with notepad",
        "редагувати за допомогою блокнота",
        "git gui",
        "git bash",
        // Copilot / Windows clutter still injected into Explorer menus.
        "copilot",
        "ask copilot",
        "windows copilot",
        "запитати copilot",
        "запитати у copilot",
        "cast to device",
        "трансляція на пристрій",
        "share with skype",
        "always available offline",
        "доступно автономно",
        "troubleshoot compatibility",
        "усунення проблем із сумісністю",
    ];
    if LABEL_BITS.iter().any(|bit| l.contains(bit)) {
        return true;
    }
    if v.contains("copilot") || v == "windows.casttodevice" {
        return true;
    }
    // Bare "edit" on shortcuts often launches Notepad — drop it; keep open/properties.
    if v == "edit" || (v.is_empty() && (l == "edit" || l == "змінити" || l == "редагувати")) {
        return true;
    }
    false
}

pub fn invoke_shell_command(ctx: &IContextMenu, owner: HWND, id_offset: u32) {
    unsafe {
        let info = CMINVOKECOMMANDINFO {
            cbSize: std::mem::size_of::<CMINVOKECOMMANDINFO>() as u32,
            fMask: 0,
            hwnd: owner,
            lpVerb: PCSTR((id_offset as usize) as *const u8),
            lpParameters: PCSTR::null(),
            lpDirectory: PCSTR::null(),
            nShow: SW_SHOWNORMAL.0,
            dwHotKey: 0,
            hIcon: windows::Win32::Foundation::HANDLE::default(),
        };
        if let Err(err) = ctx.InvokeCommand(&info) {
            logutil::info(&format!("shell_ops: InvokeCommand failed: {err}"));
        }
    }
}

/// Run `path`'s default verb through its shell menu — what the menu's «Відкрити» does,
/// and the route that starts packaged apps (Photos, Store editors) when ShellExecute and
/// aliases cannot. `false` = no menu / no default.
pub fn invoke_default_verb(path: &Path) -> bool {
    use windows::Win32::UI::Shell::CMF_DEFAULTONLY;
    use windows::Win32::UI::WindowsAndMessaging::GetMenuDefaultItem;
    let Some(folder) = path.parent() else {
        return false;
    };
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return false;
        };
        let owner = HWND::default();
        let ok = build_context_menu(owner, folder, &[path.to_path_buf()])
            .ok()
            .filter(|ctx| {
                ctx.QueryContextMenu(menu, 0, SHELL_CMD_FIRST, SHELL_CMD_LAST, CMF_DEFAULTONLY).is_ok()
            })
            .and_then(|ctx| {
                let id = GetMenuDefaultItem(menu, 0, windows::Win32::UI::WindowsAndMessaging::GET_MENU_DEFAULT_ITEM_FLAGS(0));
                (id != u32::MAX && id >= SHELL_CMD_FIRST).then(|| {
                    invoke_shell_command(&ctx, owner, id - SHELL_CMD_FIRST);
                })
            })
            .is_some();
        let _ = DestroyMenu(menu);
        logutil::info(&format!("shell_ops: default verb {} → {ok}", path.display()));
        ok
    }
}

fn build_context_menu(
    owner: HWND,
    folder: &Path,
    items: &[PathBuf],
) -> Result<IContextMenu, String> {
    unsafe {
        if items.is_empty() {
            let desktop = windows::Win32::UI::Shell::SHGetDesktopFolder()
                .map_err(|e| format!("SHGetDesktopFolder: {e}"))?;
            let folder_pidl = parse_pidl(folder)?;
            let folder_iface: IShellFolder = desktop.BindToObject(folder_pidl, None).map_err(|e| {
                ILFree(Some(folder_pidl));
                format!("BindToObject {}: {e}", folder.display())
            })?;
            ILFree(Some(folder_pidl));
            return folder_iface
                .CreateViewObject::<IContextMenu>(owner)
                .map_err(|e| format!("CreateViewObject: {e}"));
        }

        // Relative PIDLs via SHBindToParent — works for FS paths and shell: namespace items.
        let mut abs_pidls: Vec<*mut ITEMIDLIST> = Vec::new();
        let mut child_ptrs: Vec<*const ITEMIDLIST> = Vec::new();
        let mut parent_folder: Option<IShellFolder> = None;
        for item in items {
            match parse_pidl(item) {
                Ok(abs) => {
                    let mut child: *mut ITEMIDLIST = std::ptr::null_mut();
                    match SHBindToParent::<IShellFolder>(abs, Some(&mut child as *mut _)) {
                        Ok(parent) if !child.is_null() => {
                            if parent_folder.is_none() {
                                parent_folder = Some(parent);
                            }
                            child_ptrs.push(child);
                            abs_pidls.push(abs);
                        }
                        _ => ILFree(Some(abs)),
                    }
                }
                Err(err) => logutil::info(&format!("shell_ops: parse item: {err}")),
            }
        }
        let Some(folder_iface) = parent_folder else {
            for p in abs_pidls {
                ILFree(Some(p));
            }
            return Err("no item PIDLs".into());
        };
        let result = folder_iface.GetUIObjectOf::<IContextMenu>(owner, &child_ptrs, None);
        for p in abs_pidls {
            ILFree(Some(p));
        }
        result.map_err(|e| format!("GetUIObjectOf: {e}"))
    }
}

fn parse_pidl(path: &Path) -> Result<*mut ITEMIDLIST, String> {
    let path = crate::files::backslashed(path);
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut pidl, 0, None)
            .map_err(|e| format!("SHParseDisplayName {}: {e}", path.display()))?;
        if pidl.is_null() {
            Err(format!("null PIDL for {}", path.display()))
        } else {
            Ok(pidl)
        }
    }
}

/// One top-level item of a popup menu, see [`menu_labels`].
pub struct MenuLabel {
    /// Command id; `u32::MAX` for separators and submenus.
    pub id: u32,
    /// Normalized by [`normalize_menu_label`]; empty for separators / owner-draw items.
    pub text: String,
}

/// Top-level items of `menu` in position order (index = menu position).
pub fn menu_labels(menu: HMENU) -> Vec<MenuLabel> {
    unsafe {
        let count = GetMenuItemCount(Some(menu)).max(0);
        (0..count)
            .map(|pos| {
                let mut buf = [0u16; 160];
                let len = GetMenuStringW(menu, pos as u32, Some(&mut buf), MF_BYPOSITION);
                let len = (len.max(0) as usize).min(buf.len());
                MenuLabel {
                    id: GetMenuItemID(menu, pos),
                    text: normalize_menu_label(&String::from_utf16_lossy(&buf[..len])),
                }
            })
            .collect()
    }
}

/// Lower-case label without the `&` mnemonic, accelerator tail (`\tCtrl+V`) or ellipsis.
pub fn normalize_menu_label(raw: &str) -> String {
    raw.split('\t')
        .next()
        .unwrap_or("")
        .replace('&', "")
        .trim()
        .trim_end_matches(['.', '…'])
        .trim_end()
        .to_lowercase()
}

const PROMPT_CLASS: PCWSTR = w!("LiteShellPrompt");
// IDOK / IDCANCEL — `IsDialogMessageW` maps Enter / Esc to them.
const PROMPT_ID_OK: i32 = 1;
const PROMPT_ID_CANCEL: i32 = 2;
const PROMPT_ID_EDIT: i32 = 100;
const PROMPT_ID_TITLE: i32 = 101;
const EM_SETSEL: u32 = 0x00B1;
// STATIC styles: wrap like an edit control (mid-word too), `&` is literal.
const SS_EDITCONTROL: u32 = 0x2000;
const SS_NOPREFIX: u32 = 0x0080;
const PROMPT_CAPTION_H: i32 = 40;

// Client layout at 96 DPI (body below the chrome caption).
const PROMPT_W: i32 = 360;
const PROMPT_H: i32 = 112;
const PROMPT_MARGIN: i32 = 12;
/// Height of the wrapping question / message label; an info message may grow up to the max.
const PROMPT_LABEL_H: i32 = 54;
const PROMPT_LABEL_MAX_H: i32 = 360;

#[derive(Clone, Copy)]
enum PromptKind<'a> {
    /// Text field preset with this value + OK / Скасувати.
    Text(&'a str),
    /// A hidden text field (a password) + OK / Скасувати.
    Password,
    /// Question + Так / Ні.
    Confirm,
    /// Message + OK.
    Info,
}

struct PromptState {
    active: bool,
    done: bool,
    result: Option<String>,
    owner: Option<HWND>,
    /// A [`choose_owned`] window: its buttons answer with their index (Enter = the first).
    choice: bool,
}

thread_local! {
    // Never held across a Win32 call: focus moves and DestroyWindow re-enter the wndproc.
    static PROMPT: RefCell<PromptState> = const {
        RefCell::new(PromptState {
            active: false,
            done: false,
            result: None,
            owner: None,
            choice: false,
        })
    };
}

const CHOICE_ID_FIRST: i32 = 200;
const CHOICE_ID_ALL: i32 = 300;
const CHOICE_ID_ALL_LABEL: i32 = 301;
const CHOICE_W: i32 = 440;
const CHOICE_BUTTON_H: i32 = 30;
const CHOICE_GAP: i32 = 6;
const SS_NOTIFY: u32 = 0x0100;

/// Modal choice in the rename prompt's chrome: `message`, then `buttons` one under another
/// (Enter = the first; Esc / closing = `None`), and an «all» check box above them when
/// `all` names it. `Some((button, all ticked))`.
pub fn choose_owned(
    owner: Option<HWND>,
    message: &str,
    title: &str,
    buttons: &[&str],
    all: Option<&str>,
) -> Option<(usize, bool)> {
    let owner = owner.filter(|h| !h.0.is_null());
    let busy = PROMPT.with(|state| {
        let mut state = state.borrow_mut();
        if state.active {
            return true;
        }
        *state = PromptState { active: true, done: false, result: None, owner, choice: true };
        false
    });
    if busy {
        logutil::info("shell_ops: prompt already open on this thread");
        return None;
    }
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        // No class brush: WM_ERASEBKGND paints the palette of the moment.
        let wc = WNDCLASSW {
            lpfnWndProc: Some(prompt_wndproc),
            hInstance: instance.into(),
            lpszClassName: PROMPT_CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let dpi = GetDpiForSystem().max(96) as i32;
        let s = |v: i32| v * dpi / 96;
        // The outline is DWM's (prompt_chrome), not WS_BORDER's black line.
        let style = WS_POPUP | WS_CLIPCHILDREN;
        let ex_style = WS_EX_CONTROLPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
        let created = CreateWindowExW(ex_style, PROMPT_CLASS, PCWSTR::null(), style, 0, 0, s(CHOICE_W), s(200), owner, None, Some(instance.into()), None);
        let hwnd = match created {
            Ok(hwnd) if !hwnd.0.is_null() => hwnd,
            _ => {
                logutil::info("shell_ops: choice CreateWindowExW failed");
                PROMPT.with(|state| state.borrow_mut().active = false);
                return None;
            }
        };
        crate::prompt_chrome::style_window(hwnd);
        let mut logfont = LOGFONTW { lfHeight: -s(15), lfWeight: 400, lfCharSet: DEFAULT_CHARSET, ..Default::default() };
        for (slot, unit) in logfont.lfFaceName.iter_mut().zip("Segoe UI".encode_utf16()) {
            *slot = unit;
        }
        let font = CreateFontIndirectW(&logfont);
        let mut title_font = logfont;
        title_font.lfWeight = 600;
        title_font.lfHeight = -s(16);
        let title_hf = CreateFontIndirectW(&title_font);
        let child = |class: PCWSTR, text: &[u16], style: u32, id: i32, rect: (i32, i32, i32, i32), font: windows::Win32::Graphics::Gdi::HFONT| {
            let ctl = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                PCWSTR(text.as_ptr()),
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style),
                s(rect.0),
                s(rect.1),
                s(rect.2),
                s(rect.3),
                Some(hwnd),
                Some(HMENU(id as isize as *mut core::ffi::c_void)),
                Some(instance.into()),
                None,
            )
            .unwrap_or_default();
            SendMessageW(ctl, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            ctl
        };
        let width = CHOICE_W - 2 * PROMPT_MARGIN;
        child(w!("STATIC"), &wide_null(title), 0, PROMPT_ID_TITLE, (PROMPT_MARGIN, 10, width, 22), title_hf);
        // The message wraps; its height is measured.
        let hdc = GetDC(Some(hwnd));
        let old = SelectObject(hdc, HGDIOBJ(font.0));
        let mut text = wide_null(message);
        text.pop();
        let mut rect = RECT { left: 0, top: 0, right: s(width), bottom: 0 };
        let px = DrawTextW(hdc, &mut text, &mut rect, DT_CALCRECT | DT_WORDBREAK | DT_EDITCONTROL | DT_NOPREFIX);
        SelectObject(hdc, old);
        ReleaseDC(Some(hwnd), hdc);
        let label_h = ((px * 96 + dpi - 1) / dpi + 2).clamp(20, PROMPT_LABEL_MAX_H);
        let mut y = PROMPT_CAPTION_H + 8;
        child(w!("STATIC"), &wide_null(message), SS_EDITCONTROL | SS_NOPREFIX, -1, (PROMPT_MARGIN, y, width, label_h), font);
        y += label_h + 10;
        if let Some(all) = all {
            // The box alone (owner-drawn, prompt_chrome), its text a label of ours.
            child(w!("BUTTON"), &[0], WS_TABSTOP.0 | BS_OWNERDRAW as u32, CHOICE_ID_ALL, (PROMPT_MARGIN, y + 1, 20, 20), font);
            child(w!("STATIC"), &wide_null(all), SS_NOTIFY | SS_NOPREFIX, CHOICE_ID_ALL_LABEL, (PROMPT_MARGIN + 24, y + 2, width - 24, 20), font);
            y += 30;
        }
        let mut first_button = HWND::default();
        for (i, label) in buttons.iter().enumerate() {
            let style = WS_TABSTOP.0 | BS_OWNERDRAW as u32;
            let button = child(w!("BUTTON"), &wide_null(label), style, CHOICE_ID_FIRST + i as i32, (PROMPT_MARGIN, y, width, CHOICE_BUTTON_H), font);
            if i == 0 {
                first_button = button;
            }
            y += CHOICE_BUTTON_H + CHOICE_GAP;
        }
        let client_h = y - CHOICE_GAP + PROMPT_MARGIN;
        let mut frame = RECT { left: 0, top: 0, right: s(CHOICE_W), bottom: s(client_h) };
        let _ = AdjustWindowRectExForDpi(&mut frame, style, false, ex_style, dpi as u32);
        let _ = SetWindowPos(hwnd, None, 0, 0, frame.right - frame.left, frame.bottom - frame.top, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        center_on_cursor_monitor(hwnd);
        if let Some(owner) = owner {
            let _ = EnableWindow(owner, false);
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(first_button));
        let mut msg = MSG::default();
        while !PROMPT.with(|state| state.borrow().done) {
            let got = GetMessageW(&mut msg, None, 0, 0).0;
            if got <= 0 {
                finish_prompt(hwnd, None);
                if got == 0 {
                    PostQuitMessage(msg.wParam.0 as i32);
                }
                break;
            }
            if crate::prompt_chrome::pre_translate(&msg, hwnd, prompt_drawn, prompt_push)
                || IsDialogMessageW(hwnd, &msg).as_bool()
            {
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = DeleteObject(HGDIOBJ(font.0));
        let _ = DeleteObject(HGDIOBJ(title_hf.0));
    }
    let result = PROMPT.with(|state| {
        let mut state = state.borrow_mut();
        state.active = false;
        state.owner = None;
        state.choice = false;
        state.result.take()
    })?;
    let all = result.ends_with('*');
    result.trim_end_matches('*').parse().ok().map(|i| (i, all))
}

/// The answer of a choice window: the button's index, `*` when «all» is ticked.
fn choice_result(index: i32) -> String {
    format!("{index}{}", if crate::prompt_chrome::ticked() { "*" } else { "" })
}

/// Owner-drawn controls of the prompt windows: the buttons and the «all» box.
fn prompt_drawn(id: i32) -> bool {
    prompt_push(id) || id == CHOICE_ID_ALL
}

/// Push buttons of the prompt windows (Enter presses the focused one).
fn prompt_push(id: i32) -> bool {
    id == PROMPT_ID_OK || id == PROMPT_ID_CANCEL || (CHOICE_ID_FIRST..CHOICE_ID_ALL).contains(&id)
}

/// Modal text prompt without an owner window, see [`prompt_text_owned`].
pub fn prompt_text(prompt: &str, title: &str, default: &str) -> Option<String> {
    prompt_text_owned(None, prompt, title, default)
}

/// Modal text prompt (F4.4 / N1): frameless LiteShell chrome — no Win32 blue caption.
/// Nested message loop; `owner` disabled meanwhile. `None` = cancelled or empty.
/// A password, typed hidden (`None` = cancelled; an empty one is a valid answer).
pub fn prompt_password_owned(owner: Option<HWND>, prompt: &str, title: &str) -> Option<String> {
    run_prompt(owner, prompt, title, PromptKind::Password)
}

pub fn prompt_text_owned(
    owner: Option<HWND>,
    prompt: &str,
    title: &str,
    default: &str,
) -> Option<String> {
    run_prompt(owner, prompt, title, PromptKind::Text(default)).filter(|text| !text.is_empty())
}

/// Modal «Так / Ні» question in the same chrome as the rename prompt — instead of a
/// Win32 `MessageBoxW`. Enter = Так (the default button), Esc = Ні.
pub fn confirm_owned(owner: Option<HWND>, question: &str, title: &str) -> bool {
    run_prompt(owner, question, title, PromptKind::Confirm).is_some()
}

/// Modal message in the same chrome — instead of a Win32 `MessageBoxW`. A single OK
/// button; Enter / Esc dismiss. The window grows with the message.
pub fn info_owned(owner: Option<HWND>, message: &str, title: &str) {
    run_prompt(owner, message, title, PromptKind::Info);
}

/// The prompt window, see [`PromptKind`]. `Some` = accepted (the field text, empty for
/// a question or a message).
fn run_prompt(
    owner: Option<HWND>,
    prompt: &str,
    title: &str,
    kind: PromptKind,
) -> Option<String> {
    let owner = owner.filter(|h| !h.0.is_null());
    let default = match kind {
        PromptKind::Text(default) => Some(default),
        PromptKind::Password => Some(""),
        PromptKind::Confirm | PromptKind::Info => None,
    };
    let busy = PROMPT.with(|state| {
        let mut state = state.borrow_mut();
        if state.active {
            return true;
        }
        *state = PromptState {
            active: true,
            done: false,
            result: None,
            owner,
            choice: false,
        };
        false
    });
    if busy {
        logutil::info("shell_ops: prompt already open on this thread");
        return None;
    }
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        // No class brush: WM_ERASEBKGND paints the palette of the moment.
        let wc = WNDCLASSW {
            lpfnWndProc: Some(prompt_wndproc),
            hInstance: instance.into(),
            lpszClassName: PROMPT_CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let dpi = GetDpiForSystem().max(96) as i32;
        let s = |v: i32| v * dpi / 96;
        // Frameless popup — chrome title is a child STATIC (N1); the outline is DWM's.
        let style = WS_POPUP | WS_CLIPCHILDREN;
        let ex_style = WS_EX_CONTROLPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
        let mut client_h = PROMPT_H + PROMPT_CAPTION_H;
        let mut frame = RECT {
            left: 0,
            top: 0,
            right: s(PROMPT_W),
            bottom: s(client_h),
        };
        let _ = AdjustWindowRectExForDpi(&mut frame, style, false, ex_style, dpi as u32);
        let created = CreateWindowExW(
            ex_style,
            PROMPT_CLASS,
            PCWSTR::null(),
            style,
            0,
            0,
            frame.right - frame.left,
            frame.bottom - frame.top,
            owner,
            None,
            Some(instance.into()),
            None,
        );
        let hwnd = match created {
            Ok(hwnd) if !hwnd.0.is_null() => hwnd,
            _ => {
                logutil::info("shell_ops: prompt CreateWindowExW failed");
                PROMPT.with(|state| state.borrow_mut().active = false);
                return None;
            }
        };
        crate::prompt_chrome::style_window(hwnd);

        let mut logfont = LOGFONTW {
            lfHeight: -s(15),
            lfWeight: 400,
            lfCharSet: DEFAULT_CHARSET,
            ..Default::default()
        };
        for (slot, unit) in logfont.lfFaceName.iter_mut().zip("Segoe UI".encode_utf16()) {
            *slot = unit;
        }
        let font = CreateFontIndirectW(&logfont);
        let mut title_font = logfont;
        title_font.lfWeight = 600;
        title_font.lfHeight = -s(16);
        let title_hf = CreateFontIndirectW(&title_font);
        let child = |class: PCWSTR, text: &[u16], style: u32, ex: WINDOW_EX_STYLE, id: i32, rect: (i32, i32, i32, i32)| {
            let ctl = CreateWindowExW(
                ex,
                class,
                PCWSTR(text.as_ptr()),
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style),
                s(rect.0),
                s(rect.1),
                s(rect.2),
                s(rect.3),
                Some(hwnd),
                Some(HMENU(id as isize as *mut core::ffi::c_void)),
                Some(instance.into()),
                None,
            )
            .unwrap_or_default();
            SendMessageW(ctl, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            ctl
        };
        let none = WINDOW_EX_STYLE(0);
        let tab = WS_TABSTOP.0;
        let width = PROMPT_W - 2 * PROMPT_MARGIN;
        let caption = child(
            w!("STATIC"),
            &wide_null(title),
            0,
            none,
            PROMPT_ID_TITLE,
            (PROMPT_MARGIN, 10, width, 22),
        );
        SendMessageW(
            caption,
            WM_SETFONT,
            Some(WPARAM(title_hf.0 as usize)),
            Some(LPARAM(1)),
        );
        let body_top = PROMPT_CAPTION_H;
        // A question has the room of the missing text field and wraps (a name has no spaces).
        let (label_style, mut label_h) = match default {
            Some(_) => (0, 18),
            None => (SS_EDITCONTROL | SS_NOPREFIX, PROMPT_LABEL_H),
        };
        if default.is_none() {
            // A message or a question (no text field): measure it and grow the window to fit
            // (a long question ran under the buttons).
            let hdc = GetDC(Some(hwnd));
            let old = SelectObject(hdc, HGDIOBJ(font.0));
            let mut text = wide_null(prompt);
            text.pop();
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: s(width),
                bottom: 0,
            };
            let px = DrawTextW(
                hdc,
                &mut text,
                &mut rect,
                DT_CALCRECT | DT_WORDBREAK | DT_EDITCONTROL | DT_NOPREFIX,
            );
            SelectObject(hdc, old);
            ReleaseDC(Some(hwnd), hdc);
            let needed = (px * 96 + dpi - 1) / dpi + 2;
            label_h = needed.clamp(PROMPT_LABEL_H, PROMPT_LABEL_MAX_H);
            client_h += label_h - PROMPT_LABEL_H;
            let mut frame = RECT {
                left: 0,
                top: 0,
                right: s(PROMPT_W),
                bottom: s(client_h),
            };
            let _ = AdjustWindowRectExForDpi(&mut frame, style, false, ex_style, dpi as u32);
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                frame.right - frame.left,
                frame.bottom - frame.top,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        child(
            w!("STATIC"),
            &wide_null(prompt),
            label_style,
            none,
            -1,
            (PROMPT_MARGIN, body_top + 8, width, label_h),
        );
        let edit = default.map(|default| {
            // Inset in the rounded field that WM_PAINT draws round it.
            let edit = child(
                w!("EDIT"),
                &wide_null(default),
                tab | ES_AUTOHSCROLL as u32 | if matches!(kind, PromptKind::Password) { 0x0020 } else { 0 }, // ES_PASSWORD
                none,
                PROMPT_ID_EDIT,
                (PROMPT_MARGIN + 8, body_top + 34, width - 16, 20),
            );
            // Preselect the stem so typing replaces the name but keeps the extension.
            let units = default.encode_utf16().count();
            let stem = match default.rfind('.') {
                Some(dot) if dot > 0 => default[..dot].encode_utf16().count(),
                _ => units,
            };
            SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(stem as isize)));
            edit
        });
        let (accept, reject) = match kind {
            PromptKind::Text(_) | PromptKind::Password => (loc::wide("OK", "OK"), Some(loc::wide("Скасувати", "Cancel"))),
            PromptKind::Confirm => (loc::wide("Так", "Yes"), Some(loc::wide("Ні", "No"))),
            PromptKind::Info => (loc::wide("OK", "OK"), None),
        };
        let button_y = client_h - PROMPT_MARGIN - 28;
        let button_x = |slot: i32| PROMPT_W - PROMPT_MARGIN - 100 - (1 - slot) * 108;
        let accept_button = child(
            w!("BUTTON"),
            &accept,
            tab | BS_OWNERDRAW as u32,
            none,
            PROMPT_ID_OK,
            // A lone OK takes the right-hand slot.
            (button_x(if reject.is_some() { 0 } else { 1 }), button_y, 100, 28),
        );
        if let Some(reject) = &reject {
            child(
                w!("BUTTON"),
                reject,
                tab | BS_OWNERDRAW as u32,
                none,
                PROMPT_ID_CANCEL,
                (button_x(1), button_y, 100, 28),
            );
        }

        center_on_cursor_monitor(hwnd);
        if let Some(owner) = owner {
            let _ = EnableWindow(owner, false);
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(edit.unwrap_or(accept_button)));

        let mut msg = MSG::default();
        while !PROMPT.with(|state| state.borrow().done) {
            let got = GetMessageW(&mut msg, None, 0, 0).0;
            if got <= 0 {
                // WM_QUIT belongs to the outer loop — close the prompt and pass it on.
                finish_prompt(hwnd, None);
                if got == 0 {
                    PostQuitMessage(msg.wParam.0 as i32);
                }
                break;
            }
            if crate::prompt_chrome::pre_translate(&msg, hwnd, prompt_drawn, prompt_push)
                || IsDialogMessageW(hwnd, &msg).as_bool()
            {
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = DeleteObject(HGDIOBJ(font.0));
        let _ = DeleteObject(HGDIOBJ(title_hf.0));
    }
    PROMPT.with(|state| {
        let mut state = state.borrow_mut();
        state.active = false;
        state.owner = None;
        state.result.take()
    })
}

/// Re-enable the owner first (so activation returns to it), then destroy the prompt.
fn finish_prompt(hwnd: HWND, result: Option<String>) {
    let owner = PROMPT.with(|state| {
        let mut state = state.borrow_mut();
        state.result = result;
        state.owner.take()
    });
    unsafe {
        if let Some(owner) = owner {
            let _ = EnableWindow(owner, true);
        }
        if IsWindow(Some(hwnd)).as_bool() {
            let _ = DestroyWindow(hwnd);
        }
    }
}

unsafe extern "system" fn prompt_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => {
            // Drag by the chrome title strip; controls stay client.
            let sx = (lparam.0 & 0xffff) as i16 as i32;
            let sy = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
            let mut rc = RECT::default();
            if unsafe { GetWindowRect(hwnd, &mut rc) }.is_ok() {
                let dpi = unsafe { GetDpiForSystem() }.max(96) as i32;
                let caption = PROMPT_CAPTION_H * dpi / 96;
                if sy >= rc.top && sy < rc.top + caption {
                    return LRESULT(HTCAPTION as isize);
                }
            }
            let _ = sx;
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORBTN => {
            crate::prompt_chrome::ctl_color(wparam, msg == WM_CTLCOLOREDIT)
        }
        WM_ERASEBKGND => crate::prompt_chrome::erase(hwnd, wparam),
        WM_PAINT => {
            let field = unsafe { GetDlgItem(Some(hwnd), PROMPT_ID_EDIT) }.ok();
            crate::prompt_chrome::paint(hwnd, PROMPT_CAPTION_H, field)
        }
        WM_DRAWITEM => {
            let look = match wparam.0 as i32 {
                PROMPT_ID_OK | CHOICE_ID_FIRST => crate::prompt_chrome::Look::Primary,
                CHOICE_ID_ALL => crate::prompt_chrome::Look::Check,
                _ => crate::prompt_chrome::Look::Secondary,
            };
            crate::prompt_chrome::draw_item(lparam, look)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as i32;
            if PROMPT.with(|state| state.borrow().choice) {
                match id {
                    // Enter: the default (first) button.
                    PROMPT_ID_OK => finish_prompt(hwnd, Some(choice_result(0))),
                    PROMPT_ID_CANCEL => finish_prompt(hwnd, None),
                    // The box, or a click on its label.
                    CHOICE_ID_ALL | CHOICE_ID_ALL_LABEL => {
                        if let Ok(b) = unsafe { GetDlgItem(Some(hwnd), CHOICE_ID_ALL) } {
                            crate::prompt_chrome::toggle(b);
                        }
                    }
                    id if (CHOICE_ID_FIRST..CHOICE_ID_ALL).contains(&id) => {
                        finish_prompt(hwnd, Some(choice_result(id - CHOICE_ID_FIRST)))
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            const EN_SETFOCUS: usize = 0x0100;
            const EN_KILLFOCUS: usize = 0x0200;
            if id == PROMPT_ID_EDIT && matches!(wparam.0 >> 16, EN_SETFOCUS | EN_KILLFOCUS) {
                // The field's frame is accent while it has the caret.
                unsafe {
                    let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
                }
                return LRESULT(0);
            }
            match id {
                PROMPT_ID_OK => {
                    let text = unsafe {
                        let edit = GetDlgItem(Some(hwnd), PROMPT_ID_EDIT).unwrap_or_default();
                        let mut buf = vec![0u16; GetWindowTextLengthW(edit).max(0) as usize + 1];
                        let len = GetWindowTextW(edit, &mut buf).max(0) as usize;
                        String::from_utf16_lossy(&buf[..len])
                    };
                    finish_prompt(hwnd, Some(text));
                }
                PROMPT_ID_CANCEL => finish_prompt(hwnd, None),
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            finish_prompt(hwnd, None);
            LRESULT(0)
        }
        WM_DESTROY => {
            PROMPT.with(|state| state.borrow_mut().done = true);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Centre on the work area of the monitor under the cursor.
fn center_on_cursor_monitor(hwnd: HWND) {
    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let mut window = RECT::default();
        if !GetMonitorInfoW(MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY), &mut info).as_bool()
            || GetWindowRect(hwnd, &mut window).is_err()
        {
            return;
        }
        let work = info.rcWork;
        let x = work.left + ((work.right - work.left) - (window.right - window.left)) / 2;
        let y = work.top + ((work.bottom - work.top) - (window.bottom - window.top)) / 2;
        let _ = SetWindowPos(
            hwnd,
            None,
            x.max(work.left),
            y.max(work.top),
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpl_applets_run_through_rundll32() {
        for applet in ["mmsys.cpl", "main.cpl", "inetcpl.cpl", "timedate.cpl", "intl.cpl"] {
            assert_eq!(
                classic_command(applet, None, false),
                (
                    RUNDLL32.to_string(),
                    Some(format!("shell32.dll,Control_RunDLL {applet}")),
                    false
                )
            );
        }
        assert_eq!(
            classic_command("MAIN.CPL", Some("@1"), false).1.as_deref(),
            Some("shell32.dll,Control_RunDLL MAIN.CPL,@1")
        );
        assert_eq!(
            classic_command("appwiz.cpl", Some(",3"), false),
            (
                RUNDLL32.to_string(),
                Some("shell32.dll,Control_RunDLL appwiz.cpl,,3".to_string()),
                false
            )
        );
        assert_eq!(
            classic_command("rundll32.exe", Some("keymgr.dll,KRShowKeyMgr"), false),
            (RUNDLL32.to_string(), Some("keymgr.dll,KRShowKeyMgr".to_string()), false)
        );
        assert_eq!(
            classic_command("services.msc", None, false),
            ("services.msc".to_string(), None, false)
        );
        assert_eq!(
            classic_command("explorer.exe", Some("shell:Fonts"), true),
            ("explorer.exe".to_string(), Some("shell:Fonts".to_string()), true)
        );
    }

    #[test]
    fn folder_page_applets_never_open_explorer() {
        // LiteShell's own pages (stage 4); with no UI to show them, plain `Control_RunDLL`.
        for applet in ["powercfg.cpl", "ncpa.cpl", "appwiz.cpl", "Firewall.cpl"] {
            let (run, _, thin) = classic_command(applet, None, false);
            assert_eq!(run, RUNDLL32, "{applet}");
            assert!(!thin, "{applet}");
        }
    }

    #[test]
    fn elide_name_keeps_short_and_tail() {
        assert_eq!(elide_name("звіт.docx"), "звіт.docx");
        let long = format!("{}.docx", "я".repeat(80));
        let short = elide_name(&long);
        assert_eq!(short.chars().count(), 48);
        assert!(short.contains('…') && short.ends_with(".docx"));
    }

    #[test]
    fn menu_label_normalized() {
        assert_eq!(normalize_menu_label("Пере&йменувати"), "перейменувати");
        assert_eq!(normalize_menu_label("&Paste\tCtrl+V"), "paste");
        assert_eq!(normalize_menu_label("Display settings..."), "display settings");
        assert_eq!(normalize_menu_label(""), "");
    }

    #[test]
    fn junk_shell_verbs_match_editors() {
        assert!(is_junk_shell_verb("", "відкрити в блокноті"));
        assert!(is_junk_shell_verb("", "Open with Notepad"));
        assert!(is_junk_shell_verb("edit", "Edit"));
        assert!(is_junk_shell_verb("", "Edit with Visual Studio Code"));
        assert!(is_junk_shell_verb("", "Ask Copilot"));
        assert!(is_junk_shell_verb("", "Запитати Copilot"));
        assert!(is_junk_shell_verb("windows.casttodevice", "Cast to Device"));
        assert!(is_junk_shell_verb("runasuser_copilot", "something"));
        assert!(!is_junk_shell_verb("open", "відкрити"));
        assert!(!is_junk_shell_verb("delete", "видалити"));
        assert!(!is_junk_shell_verb("properties", "властивості"));
        assert!(is_search_uri("ms-search:") && is_search_uri("search-ms:query=x") && is_search_uri("Search:"));
        assert!(!is_search_uri("ms-settings:search") && !is_search_uri("https://search.example"));
        assert!(!is_junk_shell_verb("", "перейменувати"));
        // Core verb wins over junky display text.
        assert!(!is_junk_shell_verb("open", "Open with Copilot somehow"));
    }

    #[test]
    fn packaged_aumid_from_apps_folder_path() {
        assert_eq!(
            packaged_aumid(r"shell:AppsFolder\Microsoft.Paint_8wekyb3d8bbwe!App"),
            Some("Microsoft.Paint_8wekyb3d8bbwe!App")
        );
        assert_eq!(
            packaged_aumid(r"SHELL:appsfolder\Claude_pzs8sxrjxfjjc!Claude"),
            Some("Claude_pzs8sxrjxfjjc!Claude")
        );
        assert_eq!(
            packaged_aumid(r"::{4234D49B-0245-4DF3-B780-3893943456E1}\Fam_x!App"),
            Some("Fam_x!App")
        );
        // Unpackaged AppsFolder ids and everything else stay on plain ShellExecute.
        assert_eq!(
            packaged_aumid(r"shell:AppsFolder\{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\charmap.exe"),
            None
        );
        assert_eq!(packaged_aumid(r"shell:AppsFolder\Microsoft.Windows.ControlPanel"), None);
        assert_eq!(packaged_aumid(r"C:\Tools\run!me.exe"), None);
        assert_eq!(packaged_aumid("ms-settings:display"), None);
    }

    #[test]
    fn manifest_application_trust() {
        let manifest = r#"<Package><Applications>
            <Application Id="App" Executable="PaintApp/mspaint.exe" EntryPoint="Windows.FullTrustApplication">
              <uap:VisualElements DisplayName="Paint" />
            </Application>
            <Application Id="Calc" Executable="CalculatorApp.exe" EntryPoint="Calculator.App" />
            <Application Id="Copilot" Executable='proxy.exe' uap10:TrustLevel="mediumIL" uap10:RuntimeBehavior="win32App">
            <Application Id="Backup" Executable="Backup.exe" EntryPoint="WindowsBackup.App" uap10:RuntimeBehavior="windowsApp" uap10:TrustLevel="mediumIL" />
            <Application Id="Web" StartPage="index.html" />
        </Applications></Package>"#;
        let app = |id| manifest_application(manifest, id);
        assert_eq!(
            app("app"),
            Some(ManifestApp {
                executable: r"PaintApp\mspaint.exe".into(),
                full_trust: true
            })
        );
        assert_eq!(app("Calc").map(|a| a.full_trust), Some(false));
        assert_eq!(
            app("Copilot"),
            Some(ManifestApp {
                executable: "proxy.exe".into(),
                full_trust: true
            })
        );
        assert_eq!(app("Backup").map(|a| a.full_trust), Some(false));
        assert_eq!(app("Web"), None);
        assert_eq!(app("Missing"), None);
    }

    /// Live probe: `LITESHELL_G1_URI=shell:AppsFolder\…` → runs the real launch chain.
    #[test]
    #[ignore]
    fn g1_live_launch() {
        let uri = std::env::var("LITESHELL_G1_URI").expect("LITESHELL_G1_URI");
        let aumid = packaged_aumid(&uri).expect("packaged AppsFolder path");
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        println!("resolved: {:?}", packaged_app_exe(&uri, aumid));
        if std::env::var("LITESHELL_G1_RESOLVE_ONLY").is_err() {
            println!("launched: {}", open_packaged_app(&uri, aumid));
        }
    }

    /// Live probe: the name-conflict choice, then the rename prompt; a UI script answers.
    #[test]
    #[ignore]
    fn prompt_live_windows() {
        unsafe {
            let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
                windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            );
        }
        let choice = choose_owned(
            None,
            "У «dst» уже є тека «D».\n\nНаявна: 03.11.2026 16:15\nНова: 03.11.2026 16:15",
            "Таке ім'я вже є",
            &["Об'єднати теки", "Замінити повністю (стара — в Кошик)", "Зберегти обидві", "Пропустити", "Скасувати"],
            Some("Так само для решти тек"),
        );
        println!("choice={choice:?}");
        println!("rename={:?}", prompt_text("Нове ім'я:", "Перейменувати", "звіт.txt"));
    }

    /// Live probe: a «Так / Ні» question; a UI script answers with Enter (= «Так»).
    #[test]
    #[ignore]
    fn confirm_live_window() {
        unsafe {
            let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
                windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            );
        }
        let text = std::env::var("CONFIRM_TEXT").unwrap_or_else(|_| "Видалити цей елемент назавжди?".into());
        println!("confirm={}", confirm_owned(None, &text, "Кошик"));
    }
}
