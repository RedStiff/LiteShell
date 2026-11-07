//! File clipboard the way Explorer uses it: an `IDataObject` with the shell's IDList array,
//! `CF_HDROP`, and the registered `Preferred DropEffect` word that tells Cut (move) from
//! Copy. Shared by the desktop (and later Files) for Ctrl+C / Ctrl+X / Ctrl+V.

use std::cell::Cell;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{GlobalFree, HGLOBAL, POINT};
use windows::Win32::System::Com::{
    CoTaskMemFree, IDataObject, DVASPECT_CONTENT, FORMATETC, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
};
use windows::Win32::System::DataExchange::{GetClipboardSequenceNumber, RegisterClipboardFormatW};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT,
};
use windows::Win32::System::Ole::{
    OleFlushClipboard, OleGetClipboard, OleInitialize, OleSetClipboard, ReleaseStgMedium,
    CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_MOVE,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    DragQueryFileW, SHCreateDataObject, SHParseDisplayName, CFSTR_PREFERREDDROPEFFECT, DROPFILES,
    HDROP,
};

use crate::logutil;

thread_local! {
    static OLE_READY: Cell<bool> = const { Cell::new(false) };
}

/// The OLE clipboard needs OLE on the calling thread. Never uninitialized: OLE's clipboard
/// window must outlive the call that put our data object on the clipboard.
fn ensure_ole() -> bool {
    OLE_READY.with(|ready| {
        if !ready.get() {
            // S_FALSE (already on, e.g. after CoInitializeEx STA) counts as ready.
            ready.set(unsafe { OleInitialize(None) }.is_ok());
        }
        ready.get()
    })
}

fn preferred_effect_format() -> u16 {
    unsafe { RegisterClipboardFormatW(CFSTR_PREFERREDDROPEFFECT) as u16 }
}

fn hglobal_format(cf: u16) -> FORMATETC {
    FORMATETC {
        cfFormat: cf,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0 as u32,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

/// `bytes` in a movable `HGLOBAL` (the caller hands it to `SetData` with ownership).
fn global_from_bytes(bytes: &[u8]) -> Option<HGLOBAL> {
    unsafe {
        let global = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len().max(1)).ok()?;
        let ptr = GlobalLock(global) as *mut u8;
        if ptr.is_null() {
            let _ = GlobalFree(Some(global));
            return None;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        let _ = GlobalUnlock(global);
        Some(global)
    }
}

/// `DROPFILES` header + double-null-terminated wide path list.
fn hdrop_bytes(paths: &[PathBuf]) -> Vec<u8> {
    let header = std::mem::size_of::<DROPFILES>();
    let drop_files = DROPFILES {
        pFiles: header as u32,
        pt: POINT::default(),
        fNC: false.into(),
        fWide: true.into(),
    };
    let mut bytes = Vec::with_capacity(header + 64 * paths.len());
    // SAFETY: DROPFILES is plain-old-data.
    bytes.extend_from_slice(unsafe {
        std::slice::from_raw_parts((&drop_files as *const DROPFILES).cast::<u8>(), header)
    });
    for path in paths {
        for unit in path.as_os_str().encode_wide() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(&[0, 0]);
    }
    bytes.extend_from_slice(&[0, 0]);
    bytes
}

fn set_hglobal(data: &IDataObject, cf: u16, bytes: &[u8]) -> windows::core::Result<()> {
    let global = global_from_bytes(bytes).ok_or_else(windows::core::Error::from_win32)?;
    let format = hglobal_format(cf);
    let medium = STGMEDIUM {
        tymed: TYMED_HGLOBAL.0 as u32,
        u: STGMEDIUM_0 { hGlobal: global },
        pUnkForRelease: std::mem::ManuallyDrop::new(None),
    };
    // fRelease = true: the data object owns the HGLOBAL from here on.
    let result = unsafe { data.SetData(&format, &medium, true) };
    if result.is_err() {
        unsafe {
            let _ = GlobalFree(Some(global));
        }
    }
    result
}

/// Absolute PIDL of `path`; freed by the caller with `CoTaskMemFree`.
pub(crate) fn parse_pidl(path: &Path) -> Option<*mut ITEMIDLIST> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
    unsafe { SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut pidl, 0, None) }.ok()?;
    (!pidl.is_null()).then_some(pidl)
}

/// The folder all `paths` are in, when they share one.
fn common_parent(paths: &[PathBuf]) -> Option<&Path> {
    let parent = paths.first()?.parent()?;
    paths
        .iter()
        .all(|p| p.parent().is_some_and(|q| q.as_os_str().eq_ignore_ascii_case(parent.as_os_str())))
        .then_some(parent)
}

/// Shell data object for `paths`, plus an explicit `CF_HDROP`. The IDList array is the
/// parent folder and one-level children, as Explorer's own: a reader that asks the parent
/// for the children's attributes (the RDP client copying folders) needs that form. Items
/// of different folders (user and Public Desktop) are relative to the desktop root.
fn build_data_object(paths: &[PathBuf]) -> windows::core::Result<IDataObject> {
    use windows::Win32::UI::Shell::ILFindLastID;
    let pidls: Vec<*mut ITEMIDLIST> = paths.iter().filter_map(|p| parse_pidl(p)).collect();
    let parent = common_parent(paths).and_then(parse_pidl);
    let children: Vec<*const ITEMIDLIST> = match parent {
        Some(_) => pidls.iter().map(|p| unsafe { ILFindLastID(*p) } as *const _).collect(),
        None => pidls.iter().map(|p| *p as *const _).collect(),
    };
    let data: windows::core::Result<IDataObject> = unsafe {
        SHCreateDataObject(
            parent.map(|p| p as *const ITEMIDLIST),
            (!children.is_empty()).then_some(&children[..]),
            None,
        )
    };
    for pidl in pidls.into_iter().chain(parent) {
        unsafe { CoTaskMemFree(Some(pidl as *const _)) };
    }
    let data = data?;
    // The shell object renders CF_HDROP from the IDList array lazily; set it outright so a
    // flushed clipboard always carries it.
    set_hglobal(&data, CF_HDROP.0, &hdrop_bytes(paths))?;
    Ok(data)
}

/// The same data object as Ctrl+C puts on the clipboard — for a shell drag (`SHDoDragDrop`).
pub fn data_object(paths: &[PathBuf]) -> windows::core::Result<IDataObject> {
    if !ensure_ole() {
        return Err(windows::core::Error::from_win32());
    }
    build_data_object(paths)
}

/// Put `paths` on the clipboard; `cut` marks them for a move (Explorer's Ctrl+X). The
/// clipboard is flushed at once, so the data outlives LiteShell.
pub fn set_files(paths: &[PathBuf], cut: bool) -> windows::core::Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    if !ensure_ole() {
        return Err(windows::core::Error::from_win32());
    }
    let data = build_data_object(paths)?;
    let effect: DROPEFFECT = if cut { DROPEFFECT_MOVE } else { DROPEFFECT_COPY };
    set_hglobal(&data, preferred_effect_format(), &effect.0.to_le_bytes())?;
    unsafe {
        OleSetClipboard(&data)?;
        if let Err(err) = OleFlushClipboard() {
            // Still on the clipboard as a live object — paste works while LiteShell runs.
            logutil::info(&format!("shell_clipboard: OleFlushClipboard failed: {err}"));
        }
    }
    Ok(())
}

fn hglobal_bytes(data: &IDataObject, cf: u16) -> Option<Vec<u8>> {
    unsafe {
        let mut medium = data.GetData(&hglobal_format(cf)).ok()?;
        let mut bytes = None;
        if medium.tymed == TYMED_HGLOBAL.0 as u32 {
            let global = medium.u.hGlobal;
            let ptr = GlobalLock(global) as *const u8;
            if !ptr.is_null() {
                bytes = Some(std::slice::from_raw_parts(ptr, GlobalSize(global)).to_vec());
                let _ = GlobalUnlock(global);
            }
        }
        ReleaseStgMedium(&mut medium);
        bytes
    }
}

fn hdrop_paths(data: &IDataObject) -> Vec<PathBuf> {
    unsafe {
        let Ok(mut medium) = data.GetData(&hglobal_format(CF_HDROP.0)) else {
            return Vec::new();
        };
        let mut paths = Vec::new();
        if medium.tymed == TYMED_HGLOBAL.0 as u32 {
            let hdrop = HDROP(medium.u.hGlobal.0);
            let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
            for i in 0..count {
                let needed = DragQueryFileW(hdrop, i, None);
                if needed == 0 {
                    continue;
                }
                let mut buf = vec![0u16; needed as usize + 1];
                let written = DragQueryFileW(hdrop, i, Some(&mut buf)) as usize;
                if written > 0 {
                    paths.push(PathBuf::from(String::from_utf16_lossy(&buf[..written])));
                }
            }
        }
        ReleaseStgMedium(&mut medium);
        paths
    }
}

/// Is `effect` a cut? A missing word, or COPY|MOVE (Explorer's "either"), counts as copy.
fn effect_is_cut(effect: Option<u32>) -> bool {
    effect.is_some_and(|e| e & DROPEFFECT_MOVE.0 != 0 && e & DROPEFFECT_COPY.0 == 0)
}

/// Files on the clipboard and whether they were cut (`true`) or copied.
pub fn get_files() -> Option<(Vec<PathBuf>, bool)> {
    if !ensure_ole() {
        return None;
    }
    // A clipboard manager (Windows clipboard history, PowerToys) opens the clipboard on
    // every change: for a moment it cannot be opened here (CLIPBRD_E_CANT_OPEN). Retry.
    let mut data = None;
    // Up to ~0.5 s: a monitor reading delay-rendered files can hold it that long.
    for attempt in 0..20 {
        match unsafe { OleGetClipboard() } {
            Ok(got) => {
                data = Some(got);
                break;
            }
            Err(_) if attempt < 19 => std::thread::sleep(std::time::Duration::from_millis(25)),
            Err(_) => {}
        }
    }
    let data = data?;
    let paths = hdrop_paths(&data);
    if paths.is_empty() {
        return None;
    }
    let effect = hglobal_bytes(&data, preferred_effect_format())
        .filter(|b| b.len() >= 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    Some((paths, effect_is_cut(effect)))
}

/// Empty the clipboard — Explorer does this after pasting cut files.
pub fn clear() {
    if ensure_ole() {
        unsafe {
            let _ = OleSetClipboard(None::<&IDataObject>);
        }
    }
}

/// Changes whenever any program changes the clipboard (ends a Cut's ghosted icons).
pub fn sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effect_word_decodes_like_explorer() {
        assert!(!effect_is_cut(None));
        assert!(!effect_is_cut(Some(DROPEFFECT_COPY.0)));
        assert!(effect_is_cut(Some(DROPEFFECT_MOVE.0)));
        assert!(!effect_is_cut(Some(DROPEFFECT_COPY.0 | DROPEFFECT_MOVE.0)));
    }

    #[test]
    fn common_parent_only_for_one_folder() {
        let p = |s: &str| PathBuf::from(s);
        assert_eq!(common_parent(&[p("C:\\x\\a"), p("C:\\X\\b")]), Some(Path::new("C:\\x")));
        assert_eq!(common_parent(&[p("C:\\x\\a"), p("C:\\y\\b")]), None);
        assert_eq!(common_parent(&[p("C:\\")]), None);
        assert_eq!(common_parent(&[]), None);
    }

    #[test]
    fn hdrop_bytes_are_wide_and_double_null_terminated() {
        let bytes = hdrop_bytes(&[PathBuf::from("C:\\a"), PathBuf::from("C:\\b")]);
        let header = std::mem::size_of::<DROPFILES>();
        let units: Vec<u16> = bytes[header..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let expected: Vec<u16> = "C:\\a\0C:\\b\0\0".encode_utf16().collect();
        assert_eq!(units, expected);
    }

    /// Real clipboard round-trip (overwrites, then empties, the user's clipboard). By hand
    /// only (`cargo test -- --ignored files_round_trip`): a clipboard monitor running beside
    /// it (LiteShell's own Win+V history, Windows' history) takes the clipboard over between
    /// the set and the get, and the run failed for no fault of the code.
    #[test]
    #[ignore]
    fn files_round_trip_through_clipboard() {
        let dir = std::env::temp_dir().join(format!("LiteShellClipTest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.txt");
        let b = dir.join("b folder");
        std::fs::write(&a, b"x").unwrap();
        std::fs::create_dir(&b).unwrap();
        let paths = vec![a, b];
        for cut in [true, false] {
            set_files(&paths, cut).unwrap();
            let (got, got_cut) = get_files().expect("files on clipboard");
            assert_eq!(got, paths);
            assert_eq!(got_cut, cut);
        }
        let before = sequence();
        clear();
        // Another program (a clipboard manager) may own the clipboard right after — what
        // matters is that our files are gone.
        assert!(get_files().is_none_or(|(got, _)| got != paths));
        assert_ne!(sequence(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
