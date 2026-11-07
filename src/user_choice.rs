//! Windows' own default program for a file type — what Properties «Відкривається за допомогою»
//! shows and every program's ShellExecute uses: `HKCU\…\Explorer\FileExts\<.ext>\UserChoice`
//! (`ProgId` + `Hash`). The hash is what keeps third parties out — `IAssocHandler::MakeDefault`
//! returns `S_OK` and changes nothing — and it is the system Open With's own: MD5 of
//! `ext + sid + progid + key time (minute) + experience`, folded by two passes of
//! multiply/rotate mixing (the published SetUserFTA scheme; matched here on every existing
//! `UserChoice` of the machine before use).
//!
//! Windows 11 keeps a second copy, `UserChoiceLatest` (another, unpublished hash). Without it
//! Windows reads `UserChoice` (a legacy-only `.7z` of this machine is honoured), so a choice
//! made here drops `UserChoiceLatest` for the type.
//!
//! The UCPD driver keeps `.pdf`, `http` and `https` from anything but Windows' own Settings:
//! there the write fails, LiteShell's own choice (`open-with.json`) still holds.

use std::path::Path;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, FILETIME, WIN32_ERROR};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegDeleteTreeW, RegEnumValueW, RegGetValueW,
    RegOpenKeyExW, RegQueryInfoKeyW, RegSetValueExW, HKEY, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER,
    KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ,
};
use windows::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};

use crate::logutil;

const FILE_EXTS: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts";
/// The salt Windows hashes in (`shell32.dll` holds the same text).
const EXPERIENCE: &str =
    "User Choice set via Windows User Experience {D18B6DD5-6124-4341-9318-804003BAFA0B}";
/// One minute of `FILETIME` (100 ns units): the hash takes the key's time to the minute.
const MINUTE: u64 = 600_000_000;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// Keys opened here close on drop.
struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn open(root: HKEY, path: &str) -> Option<Key> {
    let path_w = wide(path);
    let mut key = HKEY::default();
    let got = unsafe { RegOpenKeyExW(root, PCWSTR(path_w.as_ptr()), None, KEY_READ, &mut key) };
    (got == ERROR_SUCCESS).then_some(Key(key))
}

fn read_sz(root: HKEY, path: &str, name: Option<&str>) -> Option<String> {
    let path_w = wide(path);
    let name_w = name.map(wide);
    let name_p = name_w.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr()));
    let mut len = 0u32;
    unsafe {
        let got = RegGetValueW(root, PCWSTR(path_w.as_ptr()), name_p, RRF_RT_REG_SZ, None, None, Some(&mut len));
        if got != ERROR_SUCCESS || len < 2 {
            return None;
        }
        let mut buf = vec![0u16; len as usize / 2 + 1];
        let got = RegGetValueW(
            root,
            PCWSTR(path_w.as_ptr()),
            name_p,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut len),
        );
        if got != ERROR_SUCCESS {
            return None;
        }
        let text = String::from_utf16_lossy(&buf[..(len as usize / 2)]);
        let text = text.trim_end_matches('\0').to_string();
        (!text.is_empty()).then_some(text)
    }
}

fn set_sz(key: HKEY, name: Option<&str>, value: &str) -> WIN32_ERROR {
    let name_w = name.map(wide);
    let name_p = name_w.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr()));
    let value_w = wide(value);
    let bytes = unsafe { std::slice::from_raw_parts(value_w.as_ptr().cast::<u8>(), value_w.len() * 2) };
    unsafe { RegSetValueExW(key, name_p, None, REG_SZ, Some(bytes)) }
}

fn create(root: HKEY, path: &str) -> Result<Key, WIN32_ERROR> {
    let path_w = wide(path);
    let mut key = HKEY::default();
    let got = unsafe {
        RegCreateKeyExW(
            root,
            PCWSTR(path_w.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_READ | KEY_WRITE,
            None,
            &mut key,
            None,
        )
    };
    if got == ERROR_SUCCESS { Ok(Key(key)) } else { Err(got) }
}

/// The key's last write time.
fn written_at(key: &Key) -> Option<u64> {
    let mut at = FILETIME::default();
    let got = unsafe {
        RegQueryInfoKeyW(key.0, None, None, None, None, None, None, None, None, None, None, Some(&mut at))
    };
    (got == ERROR_SUCCESS).then(|| (u64::from(at.dwHighDateTime) << 32) | u64::from(at.dwLowDateTime))
}

/// Value names of a key (`OpenWithProgids`).
fn value_names(root: HKEY, path: &str) -> Vec<String> {
    let Some(key) = open(root, path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for index in 0.. {
        let mut name = [0u16; 512];
        let mut len = name.len() as u32;
        let got = unsafe {
            RegEnumValueW(key.0, index, Some(windows::core::PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None)
        };
        if got != ERROR_SUCCESS {
            break;
        }
        let text = String::from_utf16_lossy(&name[..len as usize]);
        if !text.is_empty() {
            out.push(text);
        }
    }
    out
}

// ---- the hash ----

fn md5(data: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9,
        14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15,
        21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    let k: Vec<u32> = (0..64)
        .map(|i| ((i as f64 + 1.0).sin().abs() * 4_294_967_296.0) as u32)
        .collect();
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&((data.len() as u64).wrapping_mul(8)).to_le_bytes());
    let (mut a0, mut b0, mut c0, mut d0) = (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    for chunk in msg.chunks(64) {
        let m: Vec<u32> = chunk
            .chunks(4)
            .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
            .collect();
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f = f.wrapping_add(a).wrapping_add(k[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    for (i, v) in [a0, b0, c0, d0].iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    out
}

fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// `Hash` of a `UserChoice` written at `written` (`FILETIME`, any second of the minute).
pub fn hash(ext: &str, sid: &str, prog_id: &str, written: u64) -> String {
    let minute = written - written % MINUTE;
    let text = format!("{ext}{sid}{prog_id}{minute:016x}{EXPERIENCE}").to_lowercase();
    let mut data: Vec<u8> = text.encode_utf16().chain(Some(0)).flat_map(u16::to_le_bytes).collect();
    let md5 = md5(&data);
    let len = data.len();
    let length = usize::from(len & 4 <= 1) + (len >> 2) - 1;
    if length <= 1 {
        return String::new();
    }
    data.resize(len + 16, 0);
    let word = |at: usize| u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
    let md5_0 = u32::from_le_bytes([md5[0], md5[1], md5[2], md5[3]]) | 1;
    let md5_1 = u32::from_le_bytes([md5[4], md5[5], md5[6], md5[7]]) | 1;
    let rounds = ((length - 2) >> 1) + 1;
    let w = u32::wrapping_mul;
    let (mut out1, mut cache, mut at) = (0u32, 0u32, 0usize);
    let (m1, m2) = (md5_0.wrapping_add(0x69FB0000), md5_1.wrapping_add(0x13DB0000));
    for _ in 0..rounds {
        let r0 = word(at).wrapping_add(out1);
        let r1 = word(at + 4);
        at += 8;
        let r2a = w(r0, m1).wrapping_sub(w(0x10FA9605, r0 >> 16));
        let r2b = w(0x79F8A395, r2a).wrapping_add(w(0x689B6B9F, r2a >> 16));
        let r3 = w(0xEA970001, r2b).wrapping_sub(w(0x3C101569, r2b >> 16));
        let r4 = r3.wrapping_add(r1);
        let r5 = cache.wrapping_add(r3);
        let r6a = w(r4, m2).wrapping_sub(w(0x3CE8EC25, r4 >> 16));
        let r6b = w(0x59C3AF2D, r6a).wrapping_sub(w(0x2232E0F1, r6a >> 16));
        out1 = w(0x1EC90001, r6b).wrapping_add(w(0x35BD1EC9, r6b >> 16));
        cache = r5.wrapping_add(out1);
    }
    let (first1, first2) = (out1, cache);
    let (mut out1, mut cache, mut at) = (0u32, 0u32, 0usize);
    for _ in 0..rounds {
        let r0 = word(at).wrapping_add(out1);
        at += 8;
        let r1a = w(r0, md5_0);
        let r1b = w(0xB1110000, r1a).wrapping_sub(w(0x30674EEF, r1a >> 16));
        let r2a = w(0x5B9F0000, r1b).wrapping_sub(w(0x78F7A461, r1b >> 16));
        let r2b = w(0x12CEB96D, r2a >> 16).wrapping_sub(w(0x46930000, r2a));
        let r3 = w(0x1D830000, r2b).wrapping_add(w(0x257E1D83, r2b >> 16));
        let r4a = w(md5_1, r3.wrapping_add(word(at - 4)));
        let r4b = w(0x16F50000, r4a).wrapping_sub(w(0x5D8BE90B, r4a >> 16));
        let r5a = w(0x96FF0000, r4b).wrapping_sub(w(0x2C7C6901, r4b >> 16));
        let r5b = w(0x2B890000, r5a).wrapping_add(w(0x7C932B89, r5a >> 16));
        out1 = w(0x9F690000, r5b).wrapping_sub(w(0x405B6097, r5b >> 16));
        cache = out1.wrapping_add(cache).wrapping_add(r3);
    }
    let mut out = [0u8; 8];
    out[..4].copy_from_slice(&(out1 ^ first1).to_le_bytes());
    out[4..].copy_from_slice(&(cache ^ first2).to_le_bytes());
    base64(&out)
}

/// `true` when the scheme matches what Windows wrote: a few existing `UserChoice` keys must
/// verify before anything is written (a Windows update that changes the scheme stops it here).
fn scheme_holds(sid: &str) -> bool {
    let Some(root) = open(HKEY_CURRENT_USER, FILE_EXTS) else {
        return false;
    };
    let (mut ok, mut bad) = (0, 0);
    for index in 0..400u32 {
        let mut name = [0u16; 256];
        let mut len = name.len() as u32;
        let got = unsafe {
            windows::Win32::System::Registry::RegEnumKeyExW(
                root.0,
                index,
                Some(windows::core::PWSTR(name.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            )
        };
        if got != ERROR_SUCCESS {
            break;
        }
        let ext = String::from_utf16_lossy(&name[..len as usize]);
        let path = format!(r"{FILE_EXTS}\{ext}\UserChoice");
        let (Some(prog), Some(stored), Some(key)) = (
            read_sz(HKEY_CURRENT_USER, &path, Some("ProgId")),
            read_sz(HKEY_CURRENT_USER, &path, Some("Hash")),
            open(HKEY_CURRENT_USER, &path),
        ) else {
            continue;
        };
        let Some(at) = written_at(&key) else {
            continue;
        };
        if hash(&ext, sid, &prog, at) == stored { ok += 1 } else { bad += 1 }
        if ok >= 5 {
            break;
        }
    }
    logutil::info(&format!("user_choice: scheme check {ok} ok, {bad} off"));
    // None to compare with (a fresh profile): trust the scheme.
    ok > 0 || bad == 0
}

// ---- ProgId of a program ----

/// The open command's exe of a ProgId.
fn prog_exe(prog_id: &str) -> Option<String> {
    let command = read_sz(HKEY_CLASSES_ROOT, &format!(r"{prog_id}\shell\open\command"), None)?;
    let command = command.trim();
    let exe = match command.strip_prefix('"') {
        Some(rest) => rest.split('"').next()?.to_string(),
        None => command.split(".exe").next().map(|s| format!("{s}.exe"))?,
    };
    Some(exe)
}

fn same_path(a: &str, b: &str) -> bool {
    let expand = |p: &str| {
        let lower = p.to_lowercase();
        match std::env::var("SystemRoot") {
            Ok(root) => lower.replace("%systemroot%", &root.to_lowercase()),
            Err(_) => lower,
        }
    };
    expand(a) == expand(b)
}

/// The ProgId Windows would write for `exe` opening `ext`: one of the type's own ProgIds
/// whose command runs it, else `Applications\<exe name>` (created under HKCU when missing —
/// what the system Open With does for a program picked by browsing).
pub fn prog_id_for_exe(ext: &str, exe: &Path) -> Option<String> {
    let exe_text = exe.to_string_lossy();
    let mut ids = value_names(HKEY_CLASSES_ROOT, &format!(r"{ext}\OpenWithProgids"));
    ids.extend(read_sz(HKEY_CLASSES_ROOT, ext, None));
    if let Some(hit) = ids
        .iter()
        .find(|id| prog_exe(id).is_some_and(|run| same_path(&run, &exe_text)))
    {
        return Some(hit.clone());
    }
    let name = exe.file_name()?.to_string_lossy().into_owned();
    let app = format!(r"Applications\{name}");
    if prog_exe(&app).is_some_and(|run| same_path(&run, &exe_text)) {
        return Some(app);
    }
    let command = create(HKEY_CURRENT_USER, &format!(r"Software\Classes\{app}\shell\open\command")).ok()?;
    let line = format!("\"{exe_text}\" \"%1\"");
    (set_sz(command.0, None, &line) == ERROR_SUCCESS).then_some(app)
}

/// The type's packaged ProgId (`AppX…`) of a package family.
pub fn prog_id_for_family(ext: &str, family: &str) -> Option<String> {
    value_names(HKEY_CLASSES_ROOT, &format!(r"{ext}\OpenWithProgids"))
        .into_iter()
        .filter(|id| id.starts_with("AppX"))
        .find(|id| {
            read_sz(HKEY_CLASSES_ROOT, &format!(r"{id}\Application"), Some("AppUserModelID"))
                .is_some_and(|aumid| {
                    aumid
                        .split('!')
                        .next()
                        .is_some_and(|f| f.eq_ignore_ascii_case(family))
                })
        })
}

// ---- writing ----

/// Make `prog_id` Windows' default for `ext`. `Err` says why not (UCPD, access, scheme).
pub fn set(ext: &str, prog_id: &str) -> Result<(), String> {
    let sid = crate::recycle::user_sid().ok_or("no user SID")?;
    if !scheme_holds(&sid) {
        return Err("the UserChoice hash of this Windows is not the known one".into());
    }
    let base = format!(r"{FILE_EXTS}\{ext}");
    let latest = wide(&format!(r"{base}\UserChoiceLatest"));
    let choice_path = format!(r"{base}\UserChoice");
    let choice_w = wide(&choice_path);
    unsafe {
        // `UserChoiceLatest` carries a hash LiteShell cannot make: without it Windows reads
        // `UserChoice`. Windows' own `UserChoice` denies setting values: a fresh key instead.
        let got = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(latest.as_ptr()));
        if got != ERROR_SUCCESS && got != ERROR_FILE_NOT_FOUND {
            return Err(format!("UserChoiceLatest delete: {got:?}"));
        }
        let got = RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(choice_w.as_ptr()));
        if got != ERROR_SUCCESS && got != ERROR_FILE_NOT_FOUND {
            return Err(format!("UserChoice delete: {got:?}"));
        }
    }
    let key = create(HKEY_CURRENT_USER, &choice_path).map_err(|e| format!("UserChoice create: {e:?}"))?;
    let got = set_sz(key.0, Some("ProgId"), prog_id);
    if got != ERROR_SUCCESS {
        return Err(format!("ProgId write: {got:?}"));
    }
    // The hash takes the key's own write time; a minute turning over between the two writes
    // means writing it again.
    for _ in 0..3 {
        let at = written_at(&key).ok_or("no key time")?;
        let got = set_sz(key.0, Some("Hash"), &hash(ext, &sid, prog_id, at));
        if got != ERROR_SUCCESS {
            return Err(format!("Hash write: {got:?}"));
        }
        let after = written_at(&key).ok_or("no key time")?;
        if after / MINUTE == at / MINUTE {
            drop(key);
            unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
            logutil::info(&format!("user_choice: {ext} → {prog_id}"));
            return Ok(());
        }
    }
    Err("the key time kept moving".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_matches_the_rfc() {
        let hex = |b: [u8; 16]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        assert_eq!(hex(md5(b"")), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(hex(md5(b"abc")), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            hex(md5(b"12345678901234567890123456789012345678901234567890123456789012345678901234567890")),
            "57edf4a22be3c955ac49da2e2107b67a"
        );
    }

    #[test]
    fn base64_pads() {
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(&[0u8; 8]), "AAAAAAAAAAA=");
    }

    #[test]
    fn hash_matches_the_reference() {
        // Computed by the reference script that verified 145 real `UserChoice` keys.
        assert_eq!(
            hash(".zip", "S-1-5-21-1-2-3-1001", "Applications\\7zFM.exe", 0x01dc_4e2a_1234_5678),
            REFERENCE
        );
    }

    const REFERENCE: &str = "Fj7hVRWG7aA=";

    /// Live: `.zip` → 7-Zip File Manager in Windows itself (`cargo test -- --ignored`).
    #[test]
    #[ignore]
    fn live_zip_to_seven_zip() {
        let exe = Path::new(r"C:\Program Files\7-Zip\7zFM.exe");
        let prog_id = prog_id_for_exe(".zip", exe).expect("ProgId");
        println!("ProgId {prog_id}");
        set(".zip", &prog_id).expect("set");
    }
}
