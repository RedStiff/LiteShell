//! UI strings: Ukrainian if the Windows UI language is Ukrainian, otherwise English.

use windows::Win32::Globalization::GetUserDefaultUILanguage;

pub fn is_ukrainian() -> bool {
    let lang = unsafe { GetUserDefaultUILanguage() };
    (lang & 0x3ff) == 0x22
}

pub fn t<'a>(uk: &'a str, en: &'a str) -> &'a str {
    if is_ukrainian() { uk } else { en }
}
