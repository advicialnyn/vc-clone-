//! Processes that outlive the engine: it starts Applio in a session of its own, and llama-server does not end with it.

use std::time::Duration;

pub const END_IN: Duration = Duration::from_secs(5);

/// From now on a process whose parent ends becomes this one's child, so [`end_all`] finds it.
#[cfg(target_os = "linux")]
pub fn adopt() -> std::io::Result<()> {
    // SAFETY: only sets a flag of this process.
    match unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) } {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    }
}

/// Only Linux has this: elsewhere [`end_all`] misses a process whose parent has ended.
#[cfg(not(target_os = "linux"))]
pub fn adopt() -> std::io::Result<()> {
    Ok(())
}

/// Kills and reaps every process this one started, and theirs; false when one was left after `within`.
#[cfg(unix)]
pub fn end_all(within: Duration) -> bool {
    let until = std::time::Instant::now() + within;
    loop {
        let Ok(processes) = processes() else { return false };
        let left = descendants(&processes, std::process::id() as i32);
        if left.is_empty() {
            return true;
        }
        if until <= std::time::Instant::now() {
            return false;
        }
        for pid in left {
            // SAFETY: plain calls on a process found below this one; no status is written.
            unsafe {
                libc::kill(pid, libc::SIGKILL);
                libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG);
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(not(unix))]
pub fn end_all(_: Duration) -> bool {
    true
}

/// Each process and its parent.
#[cfg(target_os = "linux")]
fn processes() -> std::io::Result<Vec<(i32, i32)>> {
    let pids = std::fs::read_dir("/proc")?.flatten().filter_map(|entry| entry.file_name().to_str()?.parse().ok());
    // A process may end while this reads.
    Ok(pids.filter_map(|pid: i32| Some((pid, parent(&std::fs::read(format!("/proc/{pid}/stat")).ok()?)?))).collect())
}

/// The name before it, in brackets, can hold spaces and brackets of its own, and bytes that are no text.
#[cfg(any(target_os = "linux", all(unix, test)))]
fn parent(stat: &[u8]) -> Option<i32> {
    let after = stat.iter().rposition(|&byte| byte == b')')? + 1;
    std::str::from_utf8(&stat[after..]).ok()?.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(all(unix, not(target_os = "linux")))]
fn processes() -> std::io::Result<Vec<(i32, i32)>> {
    let ps =
        std::process::Command::new("ps").args(["-axo", "pid=,ppid="]).stdout(std::process::Stdio::piped()).spawn()?;
    let own = ps.id() as i32;
    let listed = String::from_utf8_lossy(&ps.wait_with_output()?.stdout).into_owned();
    let pair = |line: &str| {
        let mut numbers = line.split_whitespace().map(|number| number.parse().ok());
        Some((numbers.next()??, numbers.next()??))
    };
    Ok(listed.lines().filter_map(pair).filter(|&(pid, _)| pid != own).collect())
}

#[cfg(unix)]
fn descendants(processes: &[(i32, i32)], of: i32) -> Vec<i32> {
    let mut found = vec![of];
    let mut at = 0;
    while let Some(&parent) = found.get(at) {
        found.extend(processes.iter().filter(|&&(pid, its)| its == parent && pid != of).map(|&(pid, _)| pid));
        at += 1;
    }
    found.split_off(1)
}

#[cfg(all(test, unix))]
mod tests {
    use std::process::Command;

    use super::*;

    #[test]
    fn the_parent_is_read_after_any_name() {
        assert_eq!(parent(b"42 (python3) S 7 42 42 0 -1"), Some(7));
        assert_eq!(parent(b"42 (a) S 1 (b\xff) R 8 42"), Some(8));
        assert_eq!(parent(b"42"), None);
    }

    #[test]
    fn every_process_below_this_one_is_found_and_no_other() {
        let processes = [(1, 0), (5, 1), (9, 6), (6, 5), (7, 5), (8, 1)];
        let mut found = descendants(&processes, 5);
        found.sort();
        assert_eq!(found, [6, 7, 9]);
        assert!(descendants(&processes, 9).is_empty());
    }

    /// The only test of this program that starts processes: it ends all there are.
    #[test]
    #[expect(clippy::zombie_processes, reason = "end_all reaps them")]
    fn a_child_and_its_own_child_are_ended_and_reaped() {
        adopt().unwrap();
        let shell = Command::new("sh").args(["-c", "sleep 60 & sleep 60 & wait"]).spawn().unwrap();
        let below = || descendants(&processes().unwrap(), std::process::id() as i32);
        while below().len() < 3 {
            std::thread::sleep(Duration::from_millis(10));
        }
        let all = below();
        assert!(all.contains(&(shell.id() as i32)));
        assert!(end_all(END_IN));
        let left = processes().unwrap();
        assert!(all.iter().all(|pid| left.iter().all(|(there, _)| there != pid)), "{all:?}");
    }
}
