//! What the operating system knows: memory, processor time, and how busy the
//! machine was with other things while something was measured.

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use wasmtime::Result;
use wasmtime::error::ensure;

/// The machine's load from here to [`Load::since`].
pub struct Load {
    start: Instant,
    own: Duration,
    machine: Option<Ticks>,
}

/// In any unit, of all processors together.
#[derive(Clone, Copy)]
struct Ticks {
    busy: u64,
    all: u64,
}

impl Load {
    pub fn start() -> Self {
        Self {
            start: Instant::now(),
            own: process_time(),
            machine: machine_time(),
        }
    }

    /// Shares of the whole machine. What `busy` has over `own` is other
    /// programs' work, and a reason to doubt a slow result.
    pub fn since(&self) -> Value {
        let processors = std::thread::available_parallelism().map_or(1, usize::from) as f64;
        let own = (process_time() - self.own).as_secs_f64();
        let share = |part: f64| (1000.0 * part).round() / 10.0;
        let mut load =
            json!({ "own-percent": share(own / self.start.elapsed().as_secs_f64() / processors) });
        match (self.machine, machine_time()) {
            (Some(before), Some(after)) if after.all > before.all => {
                let busy = (after.busy - before.busy) as f64 / (after.all - before.all) as f64;
                load["busy-percent"] = json!(share(busy));
            }
            _ => {
                if let Some(average) = load_average() {
                    load["load-average"] = json!(average);
                }
            }
        }
        load
    }
}

#[cfg(windows)]
mod os {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentThread, GetProcessTimes, GetSystemTimes, GetThreadTimes,
    };

    use super::*;

    fn ticks(time: FILETIME) -> u64 {
        u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime)
    }

    /// Kernel and user time are the last two of the four a call fills in.
    fn spent(read: impl FnOnce(&mut [FILETIME; 4]) -> i32) -> Duration {
        let mut times = [FILETIME::default(); 4];
        if read(&mut times) == 0 {
            return Duration::ZERO;
        }
        Duration::from_nanos(100 * (ticks(times[2]) + ticks(times[3])))
    }

    pub fn process_time() -> Duration {
        spent(|[a, b, c, d]| {
            // SAFETY: the handle needs no closing; the pointers are valid.
            unsafe { GetProcessTimes(GetCurrentProcess(), a, b, c, d) }
        })
    }

    pub fn thread_time() -> Duration {
        spent(|[a, b, c, d]| {
            // SAFETY: as above.
            unsafe { GetThreadTimes(GetCurrentThread(), a, b, c, d) }
        })
    }

    pub(super) fn machine_time() -> Option<Ticks> {
        let [mut idle, mut kernel, mut user] = [FILETIME::default(); 3];
        // SAFETY: the pointers are valid.
        if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
            return None;
        }
        // The kernel's time counts the idle time too.
        let all = ticks(kernel) + ticks(user);
        Some(Ticks {
            busy: all - ticks(idle),
            all,
        })
    }

    pub fn load_average() -> Option<f64> {
        None
    }

    pub fn resident() -> Result<u64> {
        let mut counters = PROCESS_MEMORY_COUNTERS {
            cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            ..Default::default()
        };
        // SAFETY: the handle needs no closing, and `counters` is as long as
        // `cb` says.
        let read =
            unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) };
        ensure!(read != 0, "{}", std::io::Error::last_os_error());
        Ok(counters.WorkingSetSize as u64)
    }
}

#[cfg(unix)]
mod os {
    use super::*;

    fn clock(id: libc::clockid_t) -> Duration {
        let mut time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: the pointer is valid.
        if unsafe { libc::clock_gettime(id, &mut time) } != 0 {
            return Duration::ZERO;
        }
        Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
    }

    pub fn process_time() -> Duration {
        clock(libc::CLOCK_PROCESS_CPUTIME_ID)
    }

    pub fn thread_time() -> Duration {
        clock(libc::CLOCK_THREAD_CPUTIME_ID)
    }

    /// From `/proc/stat`, which macOS does not have.
    pub(super) fn machine_time() -> Option<Ticks> {
        let stat = std::fs::read_to_string("/proc/stat").ok()?;
        let line = stat.lines().next()?.strip_prefix("cpu ")?;
        // user nice system idle iowait irq softirq steal; the rest repeats.
        let times: Vec<u64> = line
            .split_whitespace()
            .take(8)
            .map(str::parse)
            .collect::<Result<_, _>>()
            .ok()?;
        let all: u64 = times.iter().sum();
        Some(Ticks {
            busy: all - times.get(3)? - times.get(4)?,
            all,
        })
    }

    pub fn load_average() -> Option<f64> {
        let mut average = 0.0;
        // SAFETY: the pointer is valid for the one value asked for.
        (unsafe { libc::getloadavg(&mut average, 1) } == 1).then_some(average)
    }

    pub fn resident() -> Result<u64> {
        let pid = std::process::id().to_string();
        let shown = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &pid])
            .output()?;
        ensure!(shown.status.success(), "ps failed");
        Ok(String::from_utf8(shown.stdout)?.trim().parse::<u64>()? * 1024)
    }
}

use os::{load_average, machine_time};
/// Bytes of memory this process has in RAM; processor time it, or the current
/// thread, has used.
pub use os::{process_time, resident, thread_time};
