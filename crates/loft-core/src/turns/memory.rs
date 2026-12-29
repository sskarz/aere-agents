// Added for Aere Agents.
//! Whether this computer is short on memory: what the system itself says
//! (macOS), else that little of it can still be had (Linux and Windows).
//! Where the system doesn't say, it isn't.

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn is_short_of_memory() -> bool {
    // 1: normal, 2: warning, 4: critical. (macOS warns its programs one by
    // one, and doesn't tell each of them when it is over: this is what it
    // goes by itself.)
    let mut level: libc::c_int = 0;
    let mut size = size_of::<libc::c_int>();
    // SAFETY: the name ends with a zero, `level` has room for the `size` bytes
    // that are asked for, and both outlive the call. Nothing is set.
    let said = unsafe {
        libc::sysctlbyname(
            c"kern.memorystatus_vm_pressure_level".as_ptr(),
            (&raw mut level).cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    said == 0 && level >= 2
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub fn is_short_of_memory() -> bool {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut memory = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `memory` says how long it is, and outlives the call.
    let said = unsafe { GlobalMemoryStatusEx(&raw mut memory) };
    said != 0 && is_little(memory.ullAvailPhys, memory.ullTotalPhys)
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn is_short_of_memory() -> bool {
    std::fs::read_to_string("/proc/meminfo").is_ok_and(|said| is_short(&said))
}

/// By Linux' `/proc/meminfo`.
#[cfg(any(test, not(any(target_os = "macos", windows))))]
fn is_short(meminfo: &str) -> bool {
    let bytes = |name: &str| {
        let line = meminfo.lines().find_map(|line| {
            let (its, value) = line.split_once(':')?;
            (its == name).then_some(value)
        })?;
        let number: u64 = line.split_whitespace().next()?.parse().ok()?;
        number.checked_mul(1024)
    };
    match (bytes("MemAvailable"), bytes("MemTotal")) {
        (Some(left), Some(all)) => is_little(left, all),
        _ => false,
    }
}

/// Less than a tenth of it (2 GB on a big computer), or than what about one
/// agent needs.
#[cfg(any(test, not(target_os = "macos")))]
fn is_little(left: u64, all: u64) -> bool {
    const MB: u64 = 1024 * 1024;
    left < (all / 10).min(2048 * MB).max((400 * MB).min(all / 4))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_is_short_when_little_of_it_is_left() {
        const GB: u64 = 1024 * 1024 * 1024;
        const MB: u64 = 1024 * 1024;
        for (all, least) in [
            (64 * GB, 2 * GB),
            (16 * GB, 16 * GB / 10),
            (2 * GB, 400 * MB),
            (GB, 256 * MB),
        ] {
            assert!(!is_little(least, all), "{all}");
            assert!(is_little(least - 1, all), "{all}");
        }
    }

    #[test]
    fn linux_says_how_much_is_left() {
        let said = |left: u64| {
            format!(
                "MemTotal:       16000000 kB\nMemFree:          100000 kB\nMemAvailable:    {left} kB\n\
                 Buffers:               0 kB\n"
            )
        };
        assert!(is_short(&said(1_599_999)));
        assert!(!is_short(&said(1_600_000)));
        // An old one doesn't say, and nonsense says nothing.
        for unknown in [
            "",
            "MemTotal: 16000000 kB\nMemFree: 1 kB\n",
            "MemTotal: 1 kB\nMemAvailable: lots\n",
            "MemTotal: 18446744073709551615 kB\nMemAvailable: 1 kB\n",
        ] {
            assert!(!is_short(unknown), "{unknown}");
        }
    }

    /// Whatever it says, the system is asked without harm.
    #[test]
    fn this_computer_is_asked() {
        let _ = is_short_of_memory();
    }
}
