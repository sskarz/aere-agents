//! The processes of this account, to end what a command left that was cut off.

#![allow(unsafe_code)]

use std::ffi::CStr;
#[cfg(target_os = "linux")]
use std::path::Path;

/// The name of this account. `None`: it has none, or there is no `sshd` to let anybody in with.
pub fn account() -> Option<String> {
    if !crate::Session::is_possible() {
        return None;
    }
    let mut room = vec![0; 16 * 1024];
    // SAFETY: a `passwd` is numbers and pointers, for which zero is fine.
    let mut said: libc::passwd = unsafe { std::mem::zeroed() };
    let mut found = std::ptr::null_mut();
    // SAFETY: all four live until the call is over, and `room` is as long as it says.
    let failed = unsafe {
        libc::getpwuid_r(
            libc::getuid(),
            &raw mut said,
            room.as_mut_ptr(),
            room.len(),
            &raw mut found,
        )
    };
    if failed != 0 || found.is_null() || said.pw_name.is_null() {
        return None;
    }
    // SAFETY: it points into `room`, at a text that ends in a zero.
    let name = unsafe { CStr::from_ptr(said.pw_name) };
    Some(name.to_str().ok()?.to_owned())
}

/// What `ssh`, whose helper this process is, was called with after the machine: the command, for the person to read. `None`: a shell, or it
/// can't be known.
pub fn asked_of() -> Option<String> {
    after_the_machine(arguments(std::os::unix::process::parent_id())?)
}

/// Its options come before the machine: the ones that take a word of their own are known, and so the first word that isn't one's is it.
fn after_the_machine(words: Vec<String>) -> Option<String> {
    const TAKE_A_WORD: &str = "BbcDEeFIiJLlmOoPpQRSWw";
    let mut words = words.into_iter().skip(1);
    while let Some(word) = words.next() {
        let Some(options) = word.strip_prefix('-').filter(|rest| !rest.is_empty()) else {
            break;
        };
        // "-F file", "-Ffile", "-vF file".
        if (options
            .char_indices()
            .find(|(_, c)| TAKE_A_WORD.contains(*c)))
        .is_some_and(|(at, c)| at + c.len_utf8() == options.len())
        {
            words.next();
        }
    }
    let command = words.collect::<Vec<_>>().join(" ");
    let command = command.strip_prefix("-- ").unwrap_or(&command);
    (!command.trim().is_empty()).then(|| command.to_owned())
}

#[cfg(target_os = "linux")]
fn arguments(pid: u32) -> Option<Vec<String>> {
    let text = std::fs::read(Path::new("/proc").join(pid.to_string()).join("cmdline")).ok()?;
    let words = text.strip_suffix(b"\0")?.split(|byte| *byte == 0);
    Some(
        words
            .map(|word| String::from_utf8_lossy(word).into_owned())
            .collect(),
    )
}

/// The environment that follows them isn't looked at.
#[cfg(target_os = "macos")]
fn arguments(pid: u32) -> Option<Vec<String>> {
    let mut name = [
        libc::CTL_KERN,
        libc::KERN_PROCARGS2,
        i32::try_from(pid).ok()?,
    ];
    let mut size = 0;
    let none = std::ptr::null_mut();
    // SAFETY: without a buffer it only says how long the answer is, in `size`.
    if unsafe { libc::sysctl(name.as_mut_ptr(), 3, none, &raw mut size, none, 0) } != 0 {
        return None;
    }
    let mut said = vec![0_u8; size];
    let to = said.as_mut_ptr().cast();
    // SAFETY: `said` is `size` bytes long.
    if unsafe { libc::sysctl(name.as_mut_ptr(), 3, to, &raw mut size, none, 0) } != 0 {
        return None;
    }
    said.truncate(size);
    // How many there are, the program's path, some zeros, then each with a zero behind it.
    let (count, rest) = said.split_first_chunk::<4>()?;
    let count = usize::try_from(i32::from_ne_bytes(*count)).ok()?;
    let path = rest.iter().position(|byte| *byte == 0)?;
    let first = path + rest[path..].iter().position(|byte| *byte != 0)?;
    let words = rest[first..].split(|byte| *byte == 0).take(count);
    Some(
        words
            .map(|word| String::from_utf8_lossy(word).into_owned())
            .collect(),
    )
}

/// A process, told from a later one with the same number.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Process {
    pub pid: i32,
    parent: i32,
    group: i32,
    began: u64,
    pub is_sshd: bool,
}

impl PartialEq for Process {
    fn eq(&self, other: &Self) -> bool {
        self.pid == other.pid && self.began == other.began
    }
}

/// What `pid` started, and what that started, and so on.
pub(crate) fn under(pid: i32) -> Vec<Process> {
    let list = list();
    let mut found: Vec<Process> = Vec::new();
    let mut parents = vec![pid];
    while !parents.is_empty() {
        let next: Vec<_> = (list.iter())
            .filter(|one| parents.contains(&one.parent) && !found.contains(one))
            .copied()
            .collect();
        parents = next.iter().map(|one| one.pid).collect();
        found.extend(next);
    }
    found
}

/// Those of `left` that are still there, and what they started since. Whatever they are called by then: a program can call itself `sshd` too.
pub(crate) fn kill(left: &[Process]) {
    if left.is_empty() {
        return;
    }
    let still: Vec<_> = (list().into_iter())
        .filter(|one| left.contains(one))
        .collect();
    for one in &still {
        for later in under(one.pid) {
            send(later.pid, libc::SIGKILL);
        }
        send(one.pid, libc::SIGKILL);
    }
}

/// Adds what those of `left` started since, also by one that was gone before anybody looked: that is still of its group. Whether any is still
/// there.
pub(crate) fn look_again(left: &mut Vec<Process>) -> bool {
    // (What starts while the list is made can be missing in it, and whoever started it be gone: "none" counts once it was said twice.)
    !left.is_empty() && (look_once(left) || look_once(left))
}

fn look_once(left: &mut Vec<Process>) -> bool {
    let list = list();
    loop {
        let is_new = |one: &&Process| {
            let of_ours = |it: &Process| it.pid == one.parent && list.contains(it);
            let of_group = |it: &Process| it.group == it.pid && !it.is_sshd && it.pid == one.group;
            !left.contains(one) && left.iter().any(|it| of_ours(it) || of_group(it))
        };
        let new: Vec<_> = list.iter().filter(is_new).copied().collect();
        if new.is_empty() {
            return list.iter().any(|one| left.contains(one));
        }
        left.extend(new);
    }
}

pub(crate) fn send(pid: i32, signal: i32) {
    // Never 0 or less: those are groups.
    if pid > 1 {
        // SAFETY: `kill` takes two numbers and touches no memory of ours.
        unsafe { libc::kill(pid, signal) };
    }
}

#[cfg(target_os = "linux")]
fn list() -> Vec<Process> {
    let Ok(folder) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let one = |entry: std::io::Result<std::fs::DirEntry>| {
        let pid = entry.ok()?.file_name().to_str()?.parse().ok()?;
        let text = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
        read(pid, &String::from_utf8_lossy(&text))
    };
    folder.filter_map(one).collect()
}

/// "12 (name) S 1 …": the name can hold anything, brackets too.
#[cfg(target_os = "linux")]
fn read(pid: i32, stat: &str) -> Option<Process> {
    let (_, rest) = stat.split_once('(')?;
    let (name, rest) = rest.rsplit_once(')')?;
    let rest: Vec<&str> = rest.split_ascii_whitespace().collect();
    // One that ended and waits to be heard of runs no more.
    if *rest.first()? == "Z" {
        return None;
    }
    Some(Process {
        pid,
        parent: rest.get(1)?.parse().ok()?,
        group: rest.get(2)?.parse().ok()?,
        began: rest.get(19)?.parse().ok()?,
        is_sshd: name.starts_with("sshd"),
    })
}

#[cfg(target_os = "macos")]
fn list() -> Vec<Process> {
    // SAFETY: a null buffer asks only how many there are.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    // Some may start in between.
    let mut pids = vec![0_i32; usize::try_from(count).unwrap_or(0) + 64];
    let size = i32::try_from(size_of_val(pids.as_slice())).unwrap_or(0);
    // SAFETY: `pids` is `size` bytes long and holds plain numbers.
    let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) };
    pids.truncate(usize::try_from(count).unwrap_or(0));
    pids.into_iter().filter_map(read).collect()
}

/// `None`: it is gone, or somebody else's.
#[cfg(target_os = "macos")]
fn read(pid: i32) -> Option<Process> {
    const SIZE: i32 = size_of::<libc::proc_bsdinfo>() as i32;
    // SAFETY: a `proc_bsdinfo` is plain numbers, for which zero is fine.
    let mut said: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let to = (&raw mut said).cast();
    // SAFETY: `to` is `SIZE` bytes that live until the call is over.
    let got = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, to, SIZE) };
    // SAFETY: it takes nothing and can't fail.
    if got != SIZE || said.pbi_uid != unsafe { libc::getuid() } || said.pbi_status == libc::SZOMB {
        return None;
    }
    let is_sshd = (said.pbi_comm.iter().zip(b"sshd")).all(|(said, wanted)| *said as u8 == *wanted);
    Some(Process {
        pid,
        parent: i32::try_from(said.pbi_ppid).ok()?,
        group: i32::try_from(said.pbi_pgid).ok()?,
        began: said.pbi_start_tvsec * 1_000_000 + said.pbi_start_tvusec,
        is_sshd,
    })
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{after_the_machine, read};

    #[test]
    fn a_command_is_what_follows_the_machine() {
        for (called, command) in [
            ("ssh -F /a/config mac-mini npm test", Some("npm test")),
            ("ssh -F/a -vp 22 -T sam@mac-mini -- ls -l", Some("ls -l")),
            ("ssh -F /a mac-mini", None),
            ("ssh -F /a", None),
            ("ssh", None),
        ] {
            let words = called.split(' ').map(str::to_owned).collect();
            assert_eq!(after_the_machine(words).as_deref(), command, "{called}");
        }
    }

    #[test]
    fn a_name_can_hold_anything() {
        let rest = "7 7 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 4242 0";
        let one = read(12, &format!("12 (a) S 1 ) x) S 5 {rest}")).unwrap();
        assert_eq!((one.parent, one.began, one.is_sshd), (5, 4242, false));
        assert!(
            read(12, &format!("12 (sshd: sam) S 5 {rest}"))
                .unwrap()
                .is_sshd
        );
        assert!(read(12, &format!("12 (a) Z 5 {rest}")).is_none());
        assert!(read(12, "12 (a) S 5").is_none());
        assert!(read(12, "").is_none());
    }
}
