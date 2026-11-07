//! Numbers for the bar's «Система» and «Кошик» modules: CPU and memory once a second while
//! that chip is shown, the Recycle Bin's item count when the bin changes (the desktop's shell
//! notification pokes the worker; a minute's check as a safety net). One worker, asleep on a
//! condition variable while neither module is on the bar; it wakes the UI only when a number
//! it shows changes.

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
/// The bin's safety-net check without a notification (`SHQueryRecycleBinW` walks every
/// drive's bin).
const RECYCLE_SAFETY: Duration = Duration::from_secs(60);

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
/// «Look again»: the modules changed, or the bin did (`poke_recycle`).
static WAKE: (Mutex<bool>, std::sync::Condvar) = (Mutex::new(false), std::sync::Condvar::new());
static RECYCLE_DIRTY: AtomicBool = AtomicBool::new(true);

fn wake() {
    let (lock, cvar) = &WAKE;
    *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
    cvar.notify_one();
}

/// The Recycle Bin (or the desktop) changed: count the bin again.
pub fn poke_recycle() {
    if WANT_RECYCLE.load(Ordering::Relaxed) {
        RECYCLE_DIRTY.store(true, Ordering::Relaxed);
        wake();
    }
}

/// Sleep up to `limit` (`None` = until woken).
fn sleep_until_woken(limit: Option<Duration>) {
    let (lock, cvar) = &WAKE;
    let mut woken = lock.lock().unwrap_or_else(|e| e.into_inner());
    if !*woken {
        woken = match limit {
            Some(d) => cvar.wait_timeout(woken, d).map(|(g, _)| g).unwrap_or_else(|e| e.into_inner().0),
            None => cvar.wait(woken).unwrap_or_else(|e| e.into_inner()),
        };
    }
    *woken = false;
}

pub fn current() -> Stats {
    *STATS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Which modules are on the bar now (the worker samples only what they show).
pub fn set_wanted(system: bool, recycle: bool) {
    WANT_SYSTEM.store(system, Ordering::Relaxed);
    let was = WANT_RECYCLE.swap(recycle, Ordering::Relaxed);
    if recycle && !was {
        RECYCLE_DIRTY.store(true, Ordering::Relaxed);
    }
    wake();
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
            let mut recycle_at = std::time::Instant::now();
            loop {
                let system = WANT_SYSTEM.load(Ordering::Relaxed);
                let recycle = WANT_RECYCLE.load(Ordering::Relaxed);
                // CPU needs a tick a second; the bin only its notifications (and the safety net).
                sleep_until_woken(if system {
                    Some(TICK)
                } else if recycle {
                    Some(RECYCLE_SAFETY.saturating_sub(recycle_at.elapsed()).max(Duration::from_millis(100)))
                } else {
                    None
                });
                let system = WANT_SYSTEM.load(Ordering::Relaxed);
                let recycle = WANT_RECYCLE.load(Ordering::Relaxed);
                if !system {
                    last_cpu = None;
                }
                if !system && !recycle {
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
                let bin_due = recycle_at.elapsed() >= RECYCLE_SAFETY;
                if recycle && (RECYCLE_DIRTY.swap(false, Ordering::Relaxed) || bin_due) {
                    recycle_at = std::time::Instant::now();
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
