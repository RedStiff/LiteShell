//! «Відкрити за допомогою» of LiteShell — the system Open With dialog (`OpenWith.exe`) is
//! dead in sole-shell: it opens empty, off-screen, at the top-left corner.
//!
//! * Files LiteShell opens (desktop, Files, Start) whose default is a packaged app go to
//!   the app's execution alias (`%LOCALAPPDATA%\Microsoft\WindowsApps\<family>\*.exe`,
//!   which carries the package identity through a plain `CreateProcess`) — the
//!   `DelegateExecute` activation Explorer would use does not answer without it.
//! * With no alias, or no association, LiteShell shows its own picker (`ui.rs`
//!   `PopoutId::OpenWith`): the handlers `SHAssocEnumHandlers` lists, «Інша програма…»,
//!   and «Завжди» kept in `open-with.json` (LiteShell's own). Choosing the program for a
//!   type (Properties «Змінити…») also writes Windows' `UserChoice` (`user_choice`).
//! * Windows' own «Відкрити за допомогою» (a menu's «Вибрати іншу програму», Properties
//!   «Змінити…») comes to this picker directly: the shell serves its COM class while it runs
//!   (`open_with_com`), so `OpenWith.exe` does not start.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    AssocQueryStringW, FileOpenDialog, IAssocHandler, IFileOpenDialog, SHAssocEnumHandlers,
    ASSOCF_NONE, ASSOCSTR, ASSOCSTR_APPID, ASSOCSTR_FRIENDLYAPPNAME, ASSOCSTR_DELEGATEEXECUTE, ASSOCSTR_EXECUTABLE,
    ASSOC_FILTER_NONE, ASSOC_FILTER_RECOMMENDED, SIGDN_FILESYSPATH,
};

use crate::logutil;
use crate::taskbar;

/// One row of the picker.
#[derive(Clone, Debug)]
pub struct HandlerInfo {
    pub name: String,
    /// The program behind it (exe path), shown as a hint.
    pub detail: String,
    pub recommended: bool,
    /// `false` = a packaged app without an execution alias: it cannot start in sole-shell.
    pub available: bool,
}

enum Launch {
    /// Packaged app through its execution alias.
    Alias(PathBuf),
    /// A desktop program: the handler's own command (`IAssocHandler::Invoke`).
    Invoke,
    Unavailable,
}

struct Handler {
    info: HandlerInfo,
    /// `GetName` — the exe path for a program; how a saved choice finds the handler again.
    key: String,
    handler: IAssocHandler,
    launch: Launch,
}

thread_local! {
    /// The picker's handlers (COM objects of the UI thread), for the file being opened.
    static HANDLERS: RefCell<Vec<Handler>> = const { RefCell::new(Vec::new()) };
}

/// Shows the picker for a file (`ui.rs` posts `UserEvent::OpenWith`); `true` = to assign
/// the program for its type (Properties «Змінити…»), not to open the file.
static OPENER: OnceLock<Box<dyn Fn(PathBuf, bool) + Send + Sync>> = OnceLock::new();

pub fn set_opener(open: impl Fn(PathBuf, bool) + Send + Sync + 'static) {
    let _ = OPENER.set(Box::new(open));
}

/// The picker for `path` (also the desktop's «Відкрити за допомогою…»).
pub fn show_picker(path: &Path) {
    open_picker(path, false);
}

/// The picker to choose the program for `path`'s type (Windows' «Змінити…»): a pick is
/// kept as the default, the file is not opened.
pub fn show_assign(path: &Path) {
    open_picker(path, true);
}

fn open_picker(path: &Path, assign: bool) {
    match OPENER.get() {
        Some(open) => open(path.to_path_buf(), assign),
        None => logutil::info("open_with: no picker yet — UI not started"),
    }
}

/// A saved «Завжди» for an extension.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Choice {
    /// An exe or execution alias, started as `exe "file"`.
    Exe { path: PathBuf },
    /// A listed handler by its `GetName`.
    Handler { key: String },
}

fn choices_path() -> PathBuf {
    logutil::app_dir().join("open-with.json")
}

fn load_choices() -> HashMap<String, Choice> {
    std::fs::read(choices_path())
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save_choice(ext: &str, choice: Choice) {
    if cfg!(test) {
        return;
    }
    let mut all = load_choices();
    all.insert(ext.to_string(), choice);
    match serde_json::to_string_pretty(&all) {
        Ok(json) => {
            if let Err(err) = std::fs::write(choices_path(), json) {
                logutil::info(&format!("open_with: open-with.json write: {err}"));
            }
        }
        Err(err) => logutil::info(&format!("open_with: open-with.json encode: {err}")),
    }
}

/// What opens `ext` (`.mp3`, or a scheme like `mailto`): LiteShell's own «Завжди» (`true`)
/// or Windows' default (`false`). Blocking (COM: an STA thread).
pub fn program_for(ext: &str) -> Option<(String, bool)> {
    let exe_name = |p: &Path| p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    if let Some(choice) = load_choices().get(ext) {
        let name = match choice {
            Choice::Exe { path } => exe_name(path),
            Choice::Handler { key } => enumerate(ext)
                .iter()
                .find(|h| &h.key == key)
                .map(|h| h.info.name.clone())
                .unwrap_or_else(|| exe_name(Path::new(key))),
        };
        return Some((name, true));
    }
    assoc(ext, ASSOCSTR_FRIENDLYAPPNAME).filter(|n| !n.is_empty()).map(|n| (n, false))
}

/// Drop LiteShell's own «Завжди» for `ext` (Windows' default applies again).
pub fn forget_choice(ext: &str) -> bool {
    let mut all = load_choices();
    if all.remove(ext).is_none() {
        return false;
    }
    match serde_json::to_string_pretty(&all) {
        Ok(json) => std::fs::write(choices_path(), json).is_ok(),
        Err(_) => false,
    }
}
/// `.ext`, lower case.
fn extension(path: &Path) -> Option<String> {
    path.extension()
        .map(|ext| format!(".{}", ext.to_string_lossy().to_lowercase()))
}

/// Run straight by ShellExecute, never through the picker: programs and shortcuts.
fn is_program(ext: &str) -> bool {
    matches!(
        ext,
        ".exe" | ".lnk" | ".url" | ".bat" | ".cmd" | ".com" | ".msi" | ".msc" | ".cpl"
            | ".scr" | ".appref-ms" | ".website"
    )
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn assoc(ext: &str, what: ASSOCSTR) -> Option<String> {
    let ext_w = wide(ext);
    let mut len = 0u32;
    unsafe {
        let _ = AssocQueryStringW(ASSOCF_NONE, what, PCWSTR(ext_w.as_ptr()), PCWSTR::null(), None, &mut len);
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u16; len as usize];
        AssocQueryStringW(
            ASSOCF_NONE,
            what,
            PCWSTR(ext_w.as_ptr()),
            PCWSTR::null(),
            Some(PWSTR(buf.as_mut_ptr())),
            &mut len,
        )
        .ok()
        .ok()?;
        let text = String::from_utf16_lossy(&buf[..(len as usize).saturating_sub(1)]);
        (!text.is_empty()).then_some(text)
    }
}

/// `Name_Version_Arch_Resource_PublisherId` (a `WindowsApps` folder) → `Name_PublisherId`.
fn family_of_full_name(full: &str) -> Option<String> {
    let parts: Vec<&str> = full.split('_').collect();
    match (parts.first(), parts.last()) {
        (Some(name), Some(publisher)) if parts.len() >= 5 && !publisher.is_empty() => {
            Some(format!("{name}_{publisher}"))
        }
        _ => None,
    }
}

/// Package family of an exe under `…\WindowsApps\<full name>\…`.
fn family_of_package_exe(exe: &Path) -> Option<String> {
    let mut parts = exe.components().map(|c| c.as_os_str().to_string_lossy().into_owned());
    parts.by_ref().find(|part| part.eq_ignore_ascii_case("WindowsApps"))?;
    family_of_full_name(&parts.next()?)
}

/// The execution alias of a package family; `prefer` = the exe name to pick among several.
fn alias_of_family(family: &str, prefer: Option<&str>) -> Option<PathBuf> {
    let dir = crate::known_folders::local_app_data()?
        .join("Microsoft")
        .join("WindowsApps")
        .join(family);
    let mut exes: Vec<PathBuf> = std::fs::read_dir(&dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        })
        .collect();
    exes.sort();
    if let Some(prefer) = prefer {
        if let Some(hit) = exes.iter().find(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case(prefer))
        }) {
            return Some(hit.clone());
        }
    }
    exes.into_iter().next()
}

fn run_exe(exe: &Path, file: &Path) -> bool {
    let args = format!("\"{}\"", file.display());
    let is_explorer = exe
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("explorer.exe"));
    // Explorer opens the file in a folder window (a .zip as a folder): `/n` keeps it from
    // taking the desktop over from LiteShell.
    let args = if is_explorer { format!("/n,{args}") } else { args };
    let ok = taskbar::open_cmd_checked(&exe.to_string_lossy(), Some(&args));
    if ok && is_explorer {
        crate::desktop::after_thin_explorer_launch();
    }
    logutil::info(&format!(
        "open_with: {} {} → {ok}",
        exe.display(),
        file.display()
    ));
    ok
}

/// Open a file LiteShell was asked to open (desktop, Files, Start). `false` = not handled
/// here — the caller does its plain ShellExecute.
pub fn open_file(path: &Path) -> bool {
    // Folders and shell namespace places («Кошик» = `shell:RecycleBinFolder`, «Мережа»,
    // `::{CLSID}`) are not files: no extension, but nothing to pick a program for.
    let raw = path.to_string_lossy();
    if path.is_dir() || raw.starts_with("shell:") || raw.starts_with("::") {
        return false;
    }
    let Some(ext) = extension(path) else {
        show_picker(path);
        return true;
    };
    if is_program(&ext) {
        return false;
    }
    match load_choices().remove(&ext) {
        Some(Choice::Exe { path: exe }) if exe.exists() => {
            if run_exe(&exe, path) {
                return true;
            }
        }
        Some(Choice::Handler { key }) => {
            if launch_by_key(path, &ext, &key) {
                return true;
            }
        }
        _ => {}
    }
    // A packaged default: its execution alias, else the picker. Explorer itself (a .zip as a
    // «Стиснута тека») is no package — the plain ShellExecute opens it.
    if let Some(aumid) = assoc(&ext, ASSOCSTR_APPID)
        .filter(|aumid| !aumid.eq_ignore_ascii_case("Microsoft.Windows.Explorer"))
    {
        let family = aumid.split('!').next().unwrap_or(&aumid);
        if let Some(alias) = alias_of_family(family, None) {
            logutil::info(&format!("open_with: {ext} default {aumid} via alias"));
            return run_exe(&alias, path);
        }
        // No alias (Photos, most Store apps): the shell's default verb starts it, as the
        // menu's «Відкрити» does; the picker only when that fails too.
        if crate::shell_ops::invoke_default_verb(path) {
            logutil::info(&format!("open_with: {ext} default {aumid} via its shell verb"));
            return true;
        }
        logutil::info(&format!("open_with: {ext} default {aumid} has no alias / verb — picker"));
        show_picker(path);
        return true;
    }
    // A .zip on Explorer's «Стиснута тека» opens an Explorer window: 7-Zip's own file
    // manager when it is installed (Files does not browse archives yet).
    if ext.eq_ignore_ascii_case(".zip") {
        if let Some(fm) = seven_zip_fm() {
            return run_exe(&fm, path);
        }
    }
    let no_handler = assoc(&ext, ASSOCSTR_EXECUTABLE).is_none()
        && assoc(&ext, ASSOCSTR_DELEGATEEXECUTE).is_none();
    // An archive nothing is set for: 7-Zip, which opens them all.
    if no_handler && is_archive(&ext) {
        return open_archive(path);
    }
    if no_handler {
        logutil::info(&format!("open_with: {ext} has no association — picker"));
        show_picker(path);
        return true;
    }
    false
}

/// Archives 7-Zip opens as folders (Files does not browse archives yet).
pub fn is_archive(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        ".zip" | ".7z" | ".rar" | ".tar" | ".gz" | ".tgz" | ".bz2" | ".tbz2" | ".xz" | ".txz"
            | ".zst" | ".lzma" | ".iso" | ".cab" | ".wim" | ".arj" | ".lzh" | ".z"
    )
}

/// Open an archive in 7-Zip File Manager; without 7-Zip, say where to get it (never an
/// Explorer window). `true` = handled.
pub fn open_archive(path: &Path) -> bool {
    match seven_zip_fm() {
        Some(fm) => run_exe(&fm, path),
        None => {
            logutil::info(&format!("open_with: {} — no 7-Zip", path.display()));
            crate::shell_ops::info_owned(
                None,
                &crate::loc::owned(
                    format!(
                        "Щоб відкрити архів «{}», встановіть 7-Zip (7-zip.org).",
                        path.file_name().unwrap_or_default().to_string_lossy()
                    ),
                    format!(
                        "To open the archive «{}», install 7-Zip (7-zip.org).",
                        path.file_name().unwrap_or_default().to_string_lossy()
                    ),
                ),
                crate::loc::t("Архів", "Archive"),
            );
            true
        }
    }
}

/// 7-Zip File Manager, where the installer puts it.
pub fn seven_zip_fm() -> Option<PathBuf> {
    ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"]
        .iter()
        .filter_map(std::env::var_os)
        .map(|dir| PathBuf::from(dir).join("7-Zip").join("7zFM.exe"))
        .find(|fm| fm.exists())
}

fn pwstr_text(text: PWSTR) -> String {
    if text.is_null() {
        return String::new();
    }
    let value = unsafe { text.to_string() }.unwrap_or_default();
    unsafe { CoTaskMemFree(Some(text.0 as *const _)) };
    value
}

fn enumerate(ext: &str) -> Vec<Handler> {
    let mut out: Vec<Handler> = Vec::new();
    // The full list does not flag the recommended ones (`IsRecommended` stays S_FALSE):
    // they come from a pass of their own, the rest after.
    for (filter, recommended) in [(ASSOC_FILTER_RECOMMENDED, true), (ASSOC_FILTER_NONE, false)] {
        enumerate_pass(ext, filter, recommended, &mut out);
    }
    out.sort_by(|a, b| {
        (!a.info.available, !a.info.recommended, a.info.name.to_lowercase()).cmp(&(
            !b.info.available,
            !b.info.recommended,
            b.info.name.to_lowercase(),
        ))
    });
    out
}

fn enumerate_pass(
    ext: &str,
    filter: windows::Win32::UI::Shell::ASSOC_FILTER,
    recommended: bool,
    out: &mut Vec<Handler>,
) {
    let ext_w = wide(ext);
    let Ok(list) = (unsafe { SHAssocEnumHandlers(PCWSTR(ext_w.as_ptr()), filter) }) else {
        return;
    };
    loop {
        let mut slot = [None];
        let mut fetched = 0u32;
        if unsafe { list.Next(&mut slot, Some(&mut fetched)) }.is_err() || fetched == 0 {
            break;
        }
        let Some(handler) = slot[0].take() else {
            break;
        };
        let key = unsafe { handler.GetName() }.map(pwstr_text).unwrap_or_default();
        let name = unsafe { handler.GetUIName() }.map(pwstr_text).unwrap_or_default();
        let exe = PathBuf::from(&key);
        let is_path = exe.is_absolute();
        let launch = match family_of_package_exe(&exe) {
            Some(family) => {
                let prefer = exe.file_name().map(|n| n.to_string_lossy().into_owned());
                alias_of_family(&family, prefer.as_deref())
                    .map_or(Launch::Unavailable, Launch::Alias)
            }
            None if is_path => Launch::Invoke,
            // A packaged app named, not pathed (Photos): no exe to find an alias by.
            None => Launch::Unavailable,
        };
        if name.is_empty() || out.iter().any(|h| h.key == key && h.info.name == name) {
            continue;
        }
        out.push(Handler {
            info: HandlerInfo {
                name,
                detail: if is_path { key.clone() } else { String::new() },
                recommended,
                available: !matches!(launch, Launch::Unavailable),
            },
            key,
            handler,
            launch,
        });
    }
}

/// The picker's rows for `path`; their order is what `launch` indexes.
pub fn handlers(path: &Path) -> Vec<HandlerInfo> {
    let list = extension(path).map(|ext| enumerate(&ext)).unwrap_or_default();
    let infos = list.iter().map(|h| h.info.clone()).collect();
    HANDLERS.with(|cell| *cell.borrow_mut() = list);
    infos
}

fn start(handler: &Handler, path: &Path) -> bool {
    match &handler.launch {
        Launch::Alias(alias) => run_exe(alias, path),
        Launch::Invoke => {
            // The handler names its exe: run it with the file. `IAssocHandler::Invoke` failed
            // here in sole-shell (7-Zip: «no application is associated», Explorer:
            // E_UNEXPECTED) and blocked the UI thread while it did.
            let exe = PathBuf::from(&handler.key);
            if exe.is_file() && run_exe(&exe, path) {
                return true;
            }
            let invoked = crate::shell_clipboard::data_object(&[path.to_path_buf()])
                .and_then(|data| unsafe { handler.handler.Invoke(&data) });
            logutil::info(&format!(
                "open_with: {} ({}) {} → {invoked:?}",
                handler.info.name,
                handler.key,
                path.display()
            ));
            invoked.is_ok()
        }
        Launch::Unavailable => false,
    }
}

fn launch_by_key(path: &Path, ext: &str, key: &str) -> bool {
    enumerate(ext)
        .iter()
        .find(|h| h.key == key)
        .is_some_and(|h| start(h, path))
}

/// Open `path` with row `index` of the last `handlers` list; `always` keeps the choice for
/// the extension.
pub fn launch(index: usize, path: &Path, always: bool) -> bool {
    HANDLERS.with(|cell| {
        let list = cell.borrow();
        let Some(handler) = list.get(index) else {
            return false;
        };
        let ok = start(handler, path);
        if ok && always {
            if let Some(ext) = extension(path) {
                let choice = match &handler.launch {
                    Launch::Alias(alias) => Choice::Exe {
                        path: alias.clone(),
                    },
                    _ => Choice::Handler {
                        key: handler.key.clone(),
                    },
                };
                save_choice(&ext, choice);
            }
        }
        ok
    })
}

/// Row `index` becomes the program for `path`'s type, the file is not opened: LiteShell's
/// own «Завжди», and Windows' default (`user_choice` — `IAssocHandler::MakeDefault` answers
/// `S_OK` and changes nothing). `true` when it was kept.
pub fn assign(index: usize, path: &Path) -> bool {
    let Some(ext) = extension(path) else {
        return false;
    };
    HANDLERS.with(|cell| {
        let list = cell.borrow();
        let Some(handler) = list.get(index) else {
            return false;
        };
        let choice = match &handler.launch {
            Launch::Alias(alias) => Choice::Exe { path: alias.clone() },
            Launch::Unavailable => return false,
            Launch::Invoke => Choice::Handler { key: handler.key.clone() },
        };
        save_choice(&ext, choice);
        let exe = PathBuf::from(&handler.key);
        let prog_id = match family_of_package_exe(&exe) {
            Some(family) => crate::user_choice::prog_id_for_family(&ext, &family),
            None if exe.is_absolute() => crate::user_choice::prog_id_for_exe(&ext, &exe),
            None => None,
        };
        let system = match prog_id {
            Some(prog_id) => crate::user_choice::set(&ext, &prog_id),
            None => Err(format!("no ProgId for {}", handler.key)),
        };
        logutil::info(&format!(
            "open_with: {ext} → {} (LiteShell); system default: {system:?}",
            handler.info.name
        ));
        true
    })
}

/// «Інша програма…» while assigning: the exe picked becomes the program for `path`'s type —
/// LiteShell's own and the system's (`Applications\<exe>`, as the system dialog makes it).
pub fn browse_assign(owner: Option<HWND>, path: &Path) -> bool {
    let (Some(ext), Some(exe)) = (extension(path), pick_exe(owner)) else {
        return false;
    };
    let system = crate::user_choice::prog_id_for_exe(&ext, &exe)
        .ok_or_else(|| "no ProgId".to_string())
        .and_then(|prog_id| crate::user_choice::set(&ext, &prog_id));
    logutil::info(&format!("open_with: {ext} → {} (LiteShell); system default: {system:?}", exe.display()));
    save_choice(&ext, Choice::Exe { path: exe });
    true
}

/// «Інша програма…»: pick an exe, open `path` with it.
pub fn browse(owner: Option<HWND>, path: &Path, always: bool) -> bool {
    let Some(exe) = pick_exe(owner) else {
        return false;
    };
    let ok = run_exe(&exe, path);
    if ok && always {
        if let Some(ext) = extension(path) {
            save_choice(&ext, Choice::Exe { path: exe });
        }
    }
    ok
}

fn pick_exe(owner: Option<HWND>) -> Option<PathBuf> {
    pick_exe_titled(owner, crate::loc::t("Відкрити за допомогою", "Open with"))
}

/// The system's open dialog for one `.exe` (`None` = cancelled).
pub(crate) fn pick_exe_titled(owner: Option<HWND>, title: &str) -> Option<PathBuf> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let name = wide(crate::loc::t("Програми", "Programs"));
        let spec = wide("*.exe");
        let filters = [COMDLG_FILTERSPEC {
            pszName: PCWSTR(name.as_ptr()),
            pszSpec: PCWSTR(spec.as_ptr()),
        }];
        let _ = dialog.SetFileTypes(&filters);
        let title = wide(title);
        let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
        dialog.Show(owner).ok()?;
        let item = dialog.GetResult().ok()?;
        let path = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let text = pwstr_text(path);
        (!text.is_empty()).then(|| PathBuf::from(text))
    }
}

// --- the system dialog -------------------------------------------------------------


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn family_comes_from_the_windowsapps_folder() {
        let exe = Path::new(
            r"C:\Program Files\WindowsApps\Microsoft.Paint_11.2605.81.0_x64__8wekyb3d8bbwe\PaintApp\mspaint.exe",
        );
        assert_eq!(
            family_of_package_exe(exe).as_deref(),
            Some("Microsoft.Paint_8wekyb3d8bbwe")
        );
        assert_eq!(family_of_package_exe(Path::new(r"C:\Windows\notepad.exe")), None);
        assert_eq!(family_of_full_name("Short_x64"), None);
    }

    #[test]
    fn archives_are_known_by_extension() {
        assert!(is_archive(".zip"));
        assert!(is_archive(".7Z"));
        assert!(is_archive(".iso"));
        assert!(!is_archive(".txt"));
        assert!(!is_archive(".docx"));
    }

    #[test]
    fn programs_skip_the_picker() {
        assert!(is_program(".exe"));
        assert!(is_program(".lnk"));
        assert!(!is_program(".bmp"));
        assert_eq!(extension(Path::new(r"C:\a\Pic.BMP")).as_deref(), Some(".bmp"));
        assert_eq!(extension(Path::new(r"C:\a\noext")), None);
    }

    #[test]
    fn choices_round_trip_as_json() {
        let mut all = HashMap::new();
        all.insert(".bmp".to_string(), Choice::Exe { path: PathBuf::from(r"C:\x\mspaint.exe") });
        all.insert(".txt".to_string(), Choice::Handler { key: "notepad".into() });
        let json = serde_json::to_string(&all).unwrap();
        let back: HashMap<String, Choice> = serde_json::from_str(&json).unwrap();
        assert!(matches!(back.get(".bmp"), Some(Choice::Exe { .. })));
        assert!(matches!(back.get(".txt"), Some(Choice::Handler { key }) if key == "notepad"));
    }
}
