//! When processes started: what tells a program a pane runs now from an agent that
//! reported from that pane before it.
//!
//! Read from `/proc` where there is one (Linux: `btime` in `/proc/stat`, plus each
//! process's `starttime` in `/proc/<pid>/stat`), else one `ps -o pid=,etime=` for
//! the rest (macOS, or a Linux without `/proc` mounted). A process neither can say
//! has no time, and nothing is judged by it.

use std::collections::HashMap;

use crate::Runner;

/// The clock ticks per second `/proc/<pid>/stat` counts `starttime` in: `USER_HZ`,
/// 100 on every Linux tde runs on (it is part of the kernel's user ABI, whatever
/// `CONFIG_HZ` is).
const USER_HZ: i64 = 100;

/// When each of `pids` started, seconds since the Unix epoch, keyed by pid as
/// given. A pid that cannot be read is left out.
pub fn started<'a>(runner: &impl Runner, pids: &[&'a str]) -> HashMap<&'a str, i64> {
    let mut out = HashMap::new();
    if pids.is_empty() {
        return out;
    }
    let boot = runner.read("/proc/stat").ok().and_then(|s| btime(&s));
    let mut ask = Vec::new();
    for &pid in pids {
        let at = boot.and_then(|boot| {
            let stat = runner.read(&format!("/proc/{pid}/stat")).ok()?;
            Some(boot + stat_starttime(&stat)? / USER_HZ)
        });
        match at {
            Some(at) => {
                out.insert(pid, at);
            }
            None => ask.push(pid),
        }
    }
    if ask.is_empty() {
        return out;
    }
    // Read whatever `ps` printed, however it exited: one listed process that has
    // exited since (a BSD `ps` then exits 1) must not cost the others their times.
    let Ok(ps) = runner.run("ps", &["-o", "pid=,etime=", "-p", &ask.join(",")]) else {
        return out;
    };
    let now = unix_now();
    for line in ps.stdout.lines() {
        let mut f = line.split_whitespace();
        let (Some(pid), Some(etime)) = (f.next(), f.next()) else {
            continue;
        };
        let (Some(&pid), Some(secs)) = (ask.iter().find(|p| **p == pid), elapsed(etime)) else {
            continue;
        };
        out.insert(pid, now - secs);
    }
    out
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or_default()
}

/// The boot time in `/proc/stat` (`btime <seconds>`).
fn btime(stat: &str) -> Option<i64> {
    stat.lines()
        .find_map(|l| l.strip_prefix("btime "))
        .and_then(|t| t.trim().parse().ok())
}

/// A process's start in a `/proc/<pid>/stat` line, in clock ticks since boot: the
/// 22nd field, counted past the command, which is in parentheses and may hold
/// spaces or parentheses itself.
fn stat_starttime(stat: &str) -> Option<i64> {
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_whitespace().nth(19)?.parse().ok()
}

/// `ps`'s `etime`, `[[dd-]hh:]mm:ss`, in seconds.
fn elapsed(etime: &str) -> Option<i64> {
    let (days, clock) = match etime.split_once('-') {
        Some((d, rest)) => (d.parse::<i64>().ok()?, rest),
        None => (0, etime),
    };
    let mut secs = 0;
    let mut parts = 0;
    for p in clock.split(':') {
        secs = secs * 60 + p.parse::<i64>().ok()?;
        parts += 1;
    }
    (2..=3).contains(&parts).then_some(days * 86_400 + secs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CommandOutput, FixtureRunner};

    #[test]
    fn reads_the_start_from_proc() {
        let r = FixtureRunner::new()
            .with_file("/proc/stat", "cpu  1 2 3\nbtime 1700000000\nprocesses 9\n")
            .with_file(
                "/proc/42/stat",
                "42 (my (odd) prog) S 1 42 42 34817 42 4194304 0 0 0 0 0 0 0 0 20 0 1 0 12345 0",
            );
        let got = started(&r, &["42"]);
        assert_eq!(got.get("42"), Some(&(1_700_000_000 + 123)));
    }

    /// No `/proc` (macOS): `ps`'s elapsed time, counted back from now.
    #[test]
    fn falls_back_to_ps_elapsed_time() {
        let r = FixtureRunner::new().with(
            "ps -o pid=,etime= -p 7,8,9",
            CommandOutput::ok("    7       01:05\n    8 1-02:03:04\n    9 garbage\n"),
        );
        let before = unix_now();
        let got = started(&r, &["7", "8", "9"]);
        let after = unix_now();
        let seven = got["7"];
        assert!((before - 65..=after - 65).contains(&seven), "{seven}");
        let eight = got["8"];
        let ago = 86_400 + 2 * 3600 + 3 * 60 + 4;
        assert!((before - ago..=after - ago).contains(&eight), "{eight}");
        assert!(!got.contains_key("9"));
    }

    #[test]
    fn a_gone_pid_costs_the_others_nothing() {
        let r = FixtureRunner::new().with(
            "ps -o pid=,etime= -p 7,8",
            CommandOutput {
                code: Some(1),
                stdout: "    7       01:05\n".into(),
                stderr: String::new(),
            },
        );
        let got = started(&r, &["7", "8"]);
        assert!(got.contains_key("7"), "{got:?}");
        assert!(!got.contains_key("8"));
    }

    #[test]
    fn nothing_to_say_is_no_time() {
        assert!(started(&FixtureRunner::new(), &["7"]).is_empty());
        assert!(started(&FixtureRunner::new(), &[]).is_empty());
    }

    #[test]
    fn elapsed_takes_every_ps_form() {
        assert_eq!(elapsed("00:07"), Some(7));
        assert_eq!(elapsed("10:00:01"), Some(36_001));
        assert_eq!(elapsed("2-00:00:00"), Some(172_800));
        assert_eq!(elapsed("7"), None);
        assert_eq!(elapsed("a:b"), None);
    }
}
