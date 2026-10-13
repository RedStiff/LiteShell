//! Web links open in the user's default browser — not in Edge only because a
//! `microsoft-edge:` link or an `msedge.exe <url>` shortcut says so.
//! `settings.redirect_edge_to_default_browser` (default on) turns it off.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::{w, Interface, PCWSTR, PWSTR};
use windows::Win32::System::Com::{
    CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ,
};
use windows::Win32::UI::Shell::{
    AssocQueryStringW, IShellLinkW, ShellLink, ASSOCF_IS_PROTOCOL, ASSOCSTR_COMMAND,
};

use crate::logutil;
use crate::taskbar;

const EDGE_SCHEMES: [&str; 2] = ["microsoft-edge:", "msedge:"];
const EDGE_EXE: &str = "msedge.exe";

static REDIRECT: AtomicBool = AtomicBool::new(true);

pub fn set_redirect_enabled(on: bool) {
    REDIRECT.store(on, Ordering::Relaxed);
}

fn redirect_enabled() -> bool {
    REDIRECT.load(Ordering::Relaxed)
}

/// Hook for `shell_ops::open_special_uri`: `uri` is a web link (plain, behind an Edge
/// scheme, or the argument of a `.lnk` to `msedge.exe`) and went to the default browser.
pub fn open_redirected(uri: &str) -> bool {
    if !redirect_enabled() {
        return false;
    }
    let url = web_url(uri).or_else(|| {
        let (target, args) = lnk_target_and_args(uri)?;
        edge_command_url(&target, &args)
    });
    url.is_some_and(|url| open_url(&url))
}

/// Hook for `taskbar::open_cmd*`: `msedge.exe <url>` opens `<url>` in the default browser.
pub fn open_edge_command_redirected(file: &str, params: &str) -> bool {
    redirect_enabled() && edge_command_url(file, params).is_some_and(|url| open_url(&url))
}

/// The web address behind `uri`: an `http(s)` link itself, or the one an Edge scheme wraps
/// (`microsoft-edge:https://…`, `microsoft-edge:?…&url=https%3A%2F%2F…`).
pub fn web_url(uri: &str) -> Option<String> {
    let uri = uri.trim();
    if is_http(uri) {
        return Some(uri.to_string());
    }
    let rest = EDGE_SCHEMES
        .iter()
        .find_map(|scheme| strip_prefix_ignore_case(uri, scheme))?
        .trim();
    if is_http(rest) {
        return Some(rest.to_string());
    }
    let query = rest.strip_prefix('?').unwrap_or(rest);
    query
        .split('&')
        .filter_map(|pair| strip_prefix_ignore_case(pair, "url="))
        .map(percent_decode)
        .find(|url| is_http(url))
}

/// `msedge.exe` started with a page to show → that page. App windows (`--app=`,
/// `--app-id=`: installed sites / PWAs) are Edge's own and stay there.
pub fn edge_command_url(file: &str, params: &str) -> Option<String> {
    let leaf = Path::new(file.trim().trim_matches('"')).file_name()?;
    if !leaf.to_string_lossy().eq_ignore_ascii_case(EDGE_EXE) {
        return None;
    }
    let tokens: Vec<&str> = params
        .split_whitespace()
        .map(|token| token.trim_matches('"'))
        .collect();
    if tokens
        .iter()
        .any(|token| has_prefix_ignore_case(token, "--app"))
    {
        return None;
    }
    tokens.into_iter().find_map(web_url)
}

fn is_http(text: &str) -> bool {
    has_prefix_ignore_case(text, "http://") || has_prefix_ignore_case(text, "https://")
}

fn has_prefix_ignore_case(text: &str, prefix: &str) -> bool {
    strip_prefix_ignore_case(text, prefix).is_some()
}

fn strip_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let hex = (bytes[index] == b'%')
            .then(|| text.get(index + 1..index + 3))
            .flatten()
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match hex {
            Some(byte) => {
                out.push(byte);
                index += 3;
            }
            None => {
                out.push(bytes[index]);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `(exe, parameters)` for `url` from an `open` command template of the `http` handler
/// (`"C:\…\chrome.exe" --single-argument %1`).
fn command_for_url(template: &str, url: &str) -> Option<(String, String)> {
    let template = template.trim();
    let (exe, rest) = if let Some(quoted) = template.strip_prefix('"') {
        let end = quoted.find('"')?;
        (&quoted[..end], &quoted[end + 1..])
    } else {
        let lower = template.to_ascii_lowercase();
        let end = lower.find(".exe").map(|at| at + 4)?;
        (&template[..end], &template[end..])
    };
    if exe.is_empty() {
        return None;
    }
    // The address becomes part of a command line: nothing in it may end an argument.
    let url = url.replace('"', "%22").replace(' ', "%20");
    let rest = rest.trim();
    let params = if rest.contains("%1") {
        rest.replace("%1", &url)
    } else if rest.contains("%L") {
        rest.replace("%L", &url)
    } else if rest.is_empty() {
        url
    } else {
        format!("{rest} {url}")
    };
    Some((exe.to_string(), params))
}

/// `open` command of the default `http` handler (UserChoice ProgId). `None` for a handler
/// without a command line (packaged browser) — the caller lets the shell resolve the link.
fn default_http_command() -> Option<String> {
    unsafe {
        let mut len = 0u32;
        let _ = AssocQueryStringW(
            ASSOCF_IS_PROTOCOL,
            ASSOCSTR_COMMAND,
            w!("http"),
            w!("open"),
            None,
            &mut len,
        );
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u16; len as usize];
        AssocQueryStringW(
            ASSOCF_IS_PROTOCOL,
            ASSOCSTR_COMMAND,
            w!("http"),
            w!("open"),
            Some(PWSTR(buf.as_mut_ptr())),
            &mut len,
        )
        .ok()
        .ok()?;
        let end = buf.iter().position(|&unit| unit == 0).unwrap_or(buf.len());
        let command = String::from_utf16_lossy(&buf[..end]);
        (!command.trim().is_empty()).then_some(command)
    }
}

fn open_url(url: &str) -> bool {
    if let Some((exe, params)) =
        default_http_command().and_then(|command| command_for_url(&command, url))
    {
        if taskbar::open_cmd_raw(&exe, &params) {
            logutil::info(&format!("browser: default handler {exe}"));
            return true;
        }
    }
    // No command-line handler: the shell's own association lookup.
    taskbar::open_uri_raw(url)
}

/// Target and arguments of a `.lnk`; `None` for anything else.
fn lnk_target_and_args(path: &str) -> Option<(String, String)> {
    if !path.to_ascii_lowercase().ends_with(".lnk") {
        return None;
    }
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let persist: IPersistFile = link.cast().ok()?;
        persist.Load(PCWSTR(wide.as_ptr()), STGM_READ).ok()?;
        let mut target = [0u16; 1024];
        link.GetPath(&mut target, std::ptr::null_mut(), 0).ok()?;
        let mut args = [0u16; 2048];
        link.GetArguments(&mut args).ok()?;
        let text = |buf: &[u16]| {
            let end = buf.iter().position(|&unit| unit == 0).unwrap_or(buf.len());
            String::from_utf16_lossy(&buf[..end])
        };
        Some((text(&target), text(&args)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edge_schemes_unwrap_to_the_web_address() {
        assert_eq!(
            web_url("microsoft-edge:https://www.bing.com/search?q=hi").as_deref(),
            Some("https://www.bing.com/search?q=hi")
        );
        assert_eq!(
            web_url("MSEDGE:http://example.com").as_deref(),
            Some("http://example.com")
        );
        assert_eq!(
            web_url("microsoft-edge:?launchContext1=x&url=https%3A%2F%2Fexample.com%2Fa%20b")
                .as_deref(),
            Some("https://example.com/a b")
        );
        assert_eq!(
            web_url("https://example.com").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(web_url("microsoft-edge:"), None);
        assert_eq!(web_url("ms-settings:display"), None);
        assert_eq!(web_url(r"C:\docs\a.txt"), None);
    }

    #[test]
    fn edge_with_a_page_redirects_but_app_windows_stay() {
        let edge = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe";
        assert_eq!(
            edge_command_url(edge, "--profile-directory=Default https://example.com").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            edge_command_url("msedge.exe", "--single-argument \"microsoft-edge:http://a.b\"")
                .as_deref(),
            Some("http://a.b")
        );
        assert_eq!(edge_command_url(edge, ""), None);
        assert_eq!(edge_command_url(edge, "--inprivate"), None);
        assert_eq!(
            edge_command_url(edge, "--app=https://example.com https://example.com"),
            None
        );
        assert_eq!(edge_command_url(edge, "--app-id=abcdef"), None);
        assert_eq!(
            edge_command_url(r"C:\chrome.exe", "https://example.com"),
            None
        );
    }

    #[test]
    fn handler_template_takes_the_address() {
        assert_eq!(
            command_for_url(
                r#""C:\Program Files\Google\Chrome\Application\chrome.exe" --single-argument %1"#,
                "https://example.com/?q=1"
            ),
            Some((
                r"C:\Program Files\Google\Chrome\Application\chrome.exe".to_string(),
                "--single-argument https://example.com/?q=1".to_string()
            ))
        );
        assert_eq!(
            command_for_url(
                r#""C:\Program Files\Mozilla Firefox\firefox.exe" -osint -url "%1""#,
                "https://example.com"
            ),
            Some((
                r"C:\Program Files\Mozilla Firefox\firefox.exe".to_string(),
                r#"-osint -url "https://example.com""#.to_string()
            ))
        );
        assert_eq!(
            command_for_url(r"C:\b\browser.exe", "https://example.com"),
            Some((
                r"C:\b\browser.exe".to_string(),
                "https://example.com".to_string()
            ))
        );
        assert_eq!(command_for_url("", "https://example.com"), None);
    }

    #[test]
    fn address_cannot_break_out_of_its_argument() {
        let (_, params) = command_for_url(
            r#""C:\f\firefox.exe" -url "%1""#,
            r#"https://example.com/" --profile "x y"#,
        )
        .unwrap();
        assert_eq!(
            params,
            r#"-url "https://example.com/%22%20--profile%20%22x%20y""#
        );
    }
}
