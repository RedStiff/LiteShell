//! UI strings: Ukrainian if the Windows UI language is Ukrainian, otherwise English.

use windows::Win32::Globalization::GetUserDefaultUILanguage;

pub fn is_ukrainian() -> bool {
    let lang = unsafe { GetUserDefaultUILanguage() };
    (lang & 0x3ff) == 0x22
}

pub fn t<'a>(uk: &'a str, en: &'a str) -> &'a str {
    if is_ukrainian() { uk } else { en }
}

/// Owned UTF-16Z string for Win32 APIs (`AppendMenuW`, `MessageBoxW`, …).
pub fn wide(uk: &str, en: &str) -> Vec<u16> {
    t(uk, en).encode_utf16().chain(std::iter::once(0)).collect()
}

/// Format with `loc::t` placeholders already resolved (caller formats both locales).
pub fn owned(uk: String, en: String) -> String {
    if is_ukrainian() { uk } else { en }
}
