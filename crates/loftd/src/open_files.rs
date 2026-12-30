// Added for Aere Agents.

//! How many files the daemon may have open.

/// Every agent at work is a few pipes and connections, and its thread a few
/// files more. A system that starts programs with room for 256 (macOS) or
/// 1,024 has none left for many agents.
#[cfg(any(unix, test))]
const WANTED: u64 = 8192;

/// Asks the system for [`WANTED`], where it gives less unasked. Where it
/// refuses, everything goes on with what there is.
#[cfg(unix)]
#[allow(unsafe_code)]
pub fn make_room() {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: both calls only read or write `limit`, which outlives them.
    unsafe {
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) == 0
            && let Some(more) = more_than(limit.rlim_cur, limit.rlim_max)
        {
            limit.rlim_cur = more;
            libc::setrlimit(libc::RLIMIT_NOFILE, &limit);
        }
    }
}

/// (Windows has no such limit.)
#[cfg(not(unix))]
pub fn make_room() {}

#[cfg(any(unix, test))]
fn more_than(now: u64, most: u64) -> Option<u64> {
    Some(WANTED.min(most)).filter(|wanted| *wanted > now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_asks_for_more_and_never_for_less() {
        assert_eq!(more_than(256, u64::MAX), Some(WANTED));
        assert_eq!(more_than(1024, 4096), Some(4096));
        assert_eq!(more_than(4096, 4096), None);
        assert_eq!(more_than(20_000, u64::MAX), None);
    }
}
