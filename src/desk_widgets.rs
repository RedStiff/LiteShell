//! Desktop widget (Seelen-style, native): clock, date, CPU, memory and network drawn by the
//! desktop window itself (GDI, its own paint pass) — no widget host, no WebView. One sample
//! a second from the cheapest counters there are: `GetSystemTimes` (CPU),
//! `GlobalMemoryStatusEx` (RAM), `GetIfTable2` (bytes in / out of the hardware interfaces).

use std::sync::Mutex;
use std::time::Instant;

use windows::Win32::Foundation::FILETIME;
use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;

use crate::loc;

/// Corner of the primary work area the widget sits in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    #[default]
    BottomRight,
}

/// How the widget looks and what it shows (`widgets.json`, Personalize → «Віджети»).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct WidgetStyle {
    pub corner: Corner,
    /// 0.6 … 2.5 × the icon font.
    pub scale: f32,
    /// GDI face name; empty = the desktop icon font.
    pub font: String,
    /// Clock weight: 300 light … 700 bold.
    pub clock_weight: i32,
    pub seconds: bool,
    pub show_date: bool,
    pub show_cpu: bool,
    pub show_ram: bool,
    pub show_net: bool,
    pub color: [u8; 3],
    /// Dark outline around the text (readable on any wallpaper).
    pub outline: bool,
    /// Backdrop behind the widget, 0 = none … 255 = solid.
    pub backdrop: u8,
}

impl Default for WidgetStyle {
    fn default() -> Self {
        Self {
            corner: Corner::BottomRight,
            scale: 1.0,
            font: String::new(),
            clock_weight: 300,
            seconds: false,
            show_date: true,
            show_cpu: true,
            show_ram: true,
            show_net: true,
            color: [255, 255, 255],
            outline: true,
            backdrop: 0,
        }
    }
}

static STYLE: Mutex<Option<WidgetStyle>> = Mutex::new(None);
/// Bumped on every style change (font cache key of the desktop).
pub static STYLE_GEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn style_path() -> std::path::PathBuf {
    crate::logutil::app_dir().join("widgets.json")
}

pub fn style() -> WidgetStyle {
    let mut slot = STYLE.lock().unwrap_or_else(|e| e.into_inner());
    slot.get_or_insert_with(|| {
        std::fs::read_to_string(style_path())
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    })
    .clone()
}

/// Apply and save; the desktop repaints the widget at once.
pub fn set_style(next: WidgetStyle) {
    if let Ok(text) = serde_json::to_string_pretty(&next) {
        let _ = std::fs::write(style_path(), text);
    }
    if let Ok(mut slot) = STYLE.lock() {
        *slot = Some(next);
    }
    STYLE_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    crate::desktop::widget_style_changed();
}

/// What the widget shows, already formatted.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WidgetText {
    pub time: String,
    pub date: String,
    pub stats: Vec<String>,
}

struct Sampler {
    cpu: Option<(u64, u64)>,
    net: Option<(u64, u64, Instant)>,
    cpu_pct: Option<f32>,
    net_rate: Option<(f64, f64)>,
}

static SAMPLER: Mutex<Sampler> = Mutex::new(Sampler {
    cpu: None,
    net: None,
    cpu_pct: None,
    net_rate: None,
});

fn ft(t: FILETIME) -> u64 {
    (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)
}

/// Take one sample (call about once a second) and give the text to draw.
pub fn sample() -> WidgetText {
    let mut s = SAMPLER.lock().unwrap_or_else(|e| e.into_inner());
    // CPU: busy share of (kernel + user) since the last sample; kernel includes idle.
    let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    if unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.is_ok() {
        let total = ft(kernel) + ft(user);
        let idle = ft(idle);
        if let Some((last_total, last_idle)) = s.cpu {
            let dt = total.saturating_sub(last_total);
            if dt > 0 {
                let busy = dt.saturating_sub(idle.saturating_sub(last_idle));
                s.cpu_pct = Some(busy as f32 * 100.0 / dt as f32);
            }
        }
        s.cpu = Some((total, idle));
    }
    // Network: bytes of the hardware interfaces that are up (no loopback / virtual ones).
    if let Some((rx, tx)) = hardware_octets() {
        let now = Instant::now();
        if let Some((last_rx, last_tx, at)) = s.net {
            let secs = now.duration_since(at).as_secs_f64();
            if secs > 0.2 {
                s.net_rate = Some((
                    rx.saturating_sub(last_rx) as f64 / secs,
                    tx.saturating_sub(last_tx) as f64 / secs,
                ));
            }
        }
        s.net = Some((rx, tx, now));
    }
    let look = style();
    let mut stats = Vec::new();
    if let Some(cpu) = s.cpu_pct.filter(|_| look.show_cpu) {
        stats.push(format!("{} {:.0} %", loc::t("ЦП", "CPU"), cpu.clamp(0.0, 100.0)));
    }
    let mut mem = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if look.show_ram && unsafe { GlobalMemoryStatusEx(&mut mem) }.is_ok() {
        let gb = |b: u64| b as f64 / (1024.0 * 1024.0 * 1024.0);
        stats.push(format!(
            "{} {:.1} / {:.1} {}",
            loc::t("ОЗП", "RAM"),
            gb(mem.ullTotalPhys - mem.ullAvailPhys),
            gb(mem.ullTotalPhys),
            loc::t("ГБ", "GB")
        ));
    }
    if let Some((down, up)) = s.net_rate.filter(|_| look.show_net) {
        stats.push(format!("↓ {}  ↑ {}", rate(down), rate(up)));
    }
    let (time, date) = now_text(look.seconds);
    let date = if look.show_date { date } else { String::new() };
    WidgetText { time, date, stats }
}

/// `840 Б/с`, `12,3 КБ/с`, `4,1 МБ/с`.
fn rate(bytes_per_sec: f64) -> String {
    let (value, unit) = if bytes_per_sec >= 1024.0 * 1024.0 {
        (bytes_per_sec / (1024.0 * 1024.0), loc::t("МБ/с", "MB/s"))
    } else if bytes_per_sec >= 1024.0 {
        (bytes_per_sec / 1024.0, loc::t("КБ/с", "KB/s"))
    } else {
        return format!("{:.0} {}", bytes_per_sec, loc::t("Б/с", "B/s"));
    };
    format!("{value:.1} {unit}")
}

fn hardware_octets() -> Option<(u64, u64)> {
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    unsafe {
        if GetIfTable2(&mut table).is_err() || table.is_null() {
            return None;
        }
        let count = (*table).NumEntries as usize;
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), count);
        let (mut rx, mut tx) = (0u64, 0u64);
        for row in rows {
            // Up (1) and a hardware interface (flag bit 0): Wi-Fi / Ethernet, not the
            // loopback, Hyper-V switches or filter layers counting the same bytes again.
            let hardware = row.InterfaceAndOperStatusFlags._bitfield & 1 != 0;
            if hardware && row.OperStatus.0 == 1 {
                rx += row.InOctets;
                tx += row.OutOctets;
            }
        }
        FreeMibTable(table as *const _);
        Some((rx, tx))
    }
}

/// `14:05` and the long local date (`четвер, 22 жовтня 2026 р.`).
fn now_text(seconds: bool) -> (String, String) {
    use windows::Win32::Globalization::{GetDateFormatEx, DATE_LONGDATE};
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let now = unsafe { GetLocalTime() };
    let time = if seconds {
        format!("{:02}:{:02}:{:02}", now.wHour, now.wMinute, now.wSecond)
    } else {
        format!("{:02}:{:02}", now.wHour, now.wMinute)
    };
    let mut buf = [0u16; 128];
    let len = unsafe {
        GetDateFormatEx(
            windows::core::PCWSTR::null(),
            DATE_LONGDATE,
            Some(&now),
            windows::core::PCWSTR::null(),
            Some(&mut buf),
            windows::core::PCWSTR::null(),
        )
    };
    let date = if len > 1 {
        String::from_utf16_lossy(&buf[..(len - 1) as usize])
    } else {
        String::new()
    };
    (time, date)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_pick_a_unit() {
        assert!(rate(500.0).starts_with("500 "));
        assert!(rate(12.0 * 1024.0).starts_with("12.0 "));
        assert!(rate(4.5 * 1024.0 * 1024.0).starts_with("4.5 "));
    }

    #[test]
    fn two_samples_give_cpu_and_memory() {
        let _ = sample();
        std::thread::sleep(std::time::Duration::from_millis(150));
        let text = sample();
        assert!(text.time.len() == 5 || text.time.len() == 8);
        assert!(!text.date.is_empty());
        assert!(text.stats.len() >= 2, "{:?}", text.stats);
    }
}
