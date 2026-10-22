//! Numbers for the bar's «Система» and «Кошик» modules: CPU and memory once a second, the
//! Recycle Bin's item count every few seconds. One worker, asleep (one check a second) while
//! neither module is on the bar; it wakes the UI only when a number it shows changes.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use windows::core::PCWSTR;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;
use windows::Win32::UI::Shell::{SHQueryRecycleBinW, SHQUERYRBINFO};

use crate::logutil;

const TICK: Duration = Duration::from_millis(1000);
/// The bin is queried every this many ticks (`SHQueryRecycleBinW` walks every drive's bin).
const RECYCLE_EVERY: u32 = 3;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stats {
    /// Busy share of all cores since the previous tick, whole percent.
    pub cpu: Option<u8>,
    pub ram_used_gb: f32,
    pub ram_total_gb: f32,
    /// Whole percent of physical memory in use.
    pub ram_pct: u8,
    /// Items in the Recycle Bin (all drives).
    pub recycle_items: Option<i64>,
    pub recycle_bytes: i64,
}

static STATS: Mutex<Stats> = Mutex::new(Stats {
    cpu: None,
    ram_used_gb: 0.0,
    ram_total_gb: 0.0,
    ram_pct: 0,
    recycle_items: None,
    recycle_bytes: 0,
});
static WANT_SYSTEM: AtomicBool = AtomicBool::new(false);
static WANT_RECYCLE: AtomicBool = AtomicBool::new(false);

pub fn current() -> Stats {
    *STATS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Which modules are on the bar now (the worker samples only what they show).
pub fn set_wanted(system: bool, recycle: bool) {
    WANT_SYSTEM.store(system, Ordering::Relaxed);
    WANT_RECYCLE.store(recycle, Ordering::Relaxed);
}

fn ft(t: FILETIME) -> u64 {
    (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)
}

/// Start the worker; `on_change` runs (on the worker) when a shown number changes.
pub fn start(on_change: impl Fn() + Send + 'static) {
    let spawned = std::thread::Builder::new()
        .name("liteshell-sysstat".into())
        .spawn(move || {
            let mut last_cpu: Option<(u64, u64)> = None;
            let mut tick: u32 = 0;
            loop {
                std::thread::sleep(TICK);
                let system = WANT_SYSTEM.load(Ordering::Relaxed);
                let recycle = WANT_RECYCLE.load(Ordering::Relaxed);
                if !system && !recycle {
                    last_cpu = None;
                    tick = 0;
                    continue;
                }
                let mut next = current();
                if system {
                    let (mut idle, mut kernel, mut user) =
                        (FILETIME::default(), FILETIME::default(), FILETIME::default());
                    if unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }
                        .is_ok()
                    {
                        // Kernel time includes idle time.
                        let total = ft(kernel) + ft(user);
                        let idle = ft(idle);
                        if let Some((last_total, last_idle)) = last_cpu {
                            let dt = total.saturating_sub(last_total);
                            if dt > 0 {
                                let busy = dt.saturating_sub(idle.saturating_sub(last_idle));
                                next.cpu = Some((busy * 100 / dt).min(100) as u8);
                            }
                        }
                        last_cpu = Some((total, idle));
                    }
                    let mut mem = MEMORYSTATUSEX {
                        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
                        ..Default::default()
                    };
                    if unsafe { GlobalMemoryStatusEx(&mut mem) }.is_ok() {
                        let gb = |b: u64| (b as f64 / (1024.0 * 1024.0 * 1024.0)) as f32;
                        next.ram_used_gb = gb(mem.ullTotalPhys - mem.ullAvailPhys);
                        next.ram_total_gb = gb(mem.ullTotalPhys);
                        next.ram_pct = mem.dwMemoryLoad.min(100) as u8;
                    }
                }
                if recycle && tick % RECYCLE_EVERY == 0 {
                    let mut info = SHQUERYRBINFO {
                        cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
                        ..Default::default()
                    };
                    match unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info) } {
                        Ok(()) => {
                            next.recycle_items = Some(info.i64NumItems);
                            next.recycle_bytes = info.i64Size;
                        }
                        Err(err) if next.recycle_items.is_some() => {
                            logutil::info(&format!("sysstat: recycle bin query failed: {err}"));
                        }
                        Err(_) => {}
                    }
                }
                tick = tick.wrapping_add(1);
                // RAM moves by bytes every tick — wake the UI only for what the chip shows.
                let shown = |s: &Stats| {
                    (s.cpu, (s.ram_used_gb * 10.0).round() as i32, s.recycle_items)
                };
                let changed = {
                    let mut state = STATS.lock().unwrap_or_else(|e| e.into_inner());
                    let changed = shown(&state) != shown(&next);
                    *state = next;
                    changed
                };
                if changed {
                    on_change();
                }
            }
        });
    if let Err(err) = spawned {
        logutil::error(&format!("sysstat: worker failed: {err}"));
    }
}
