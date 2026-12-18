//! When processes started: what tells a program a pane runs now from an agent that
//! reported from that pane before it.
//!
//! Read from `/proc` where there is one (Linux: `btime` in `/proc/stat`, plus each
//! process's `starttime` in `/proc/<pid>/stat`), else one `ps -o pid=,etime=` for
//! the rest (macOS, or a Linux without `/proc` mounted). A process neither can say
//! has no time, and nothing is judged by it.
//!
//! `ps` gives an age in whole seconds, so `now - etime` moves by a second between
//! two reads of one process. Each pid's start from `ps` is kept ([`Seen`]) and given
//! again while a read stays within [`JITTER`] of it, so one program reads as one
//! start, and a pane does not change on every read.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock, PoisonError};

use crate::Runner;

/// The clock ticks per second `/proc/<pid>/stat` counts `starttime` in: `USER_HZ`,
/// 100 on every Linux tde runs on (it is part of the kernel's user ABI, whatever
/// `CONFIG_HZ` is).
const USER_HZ: i64 = 100;

/// How far apart two reads of one process's start from `ps` can be: a second of
/// `etime`'s rounding, and one more for the clock read after `ps` ran.
const JITTER: i64 = 2;

/// How long a pid's start from `ps` is kept once no read names it.
const FORGET_AFTER: i64 = 600;

/// The starts `ps` gave, by pid: the start first read, and when the pid was last
/// read. Process-wide, since a daemon builds an adapter for each read.
#[derive(Debug, Default)]
struct Seen(Mutex<HashMap<String, (i64, i64)>>);

impl Seen {
    /// `pid`'s start, read as `at` at `now`: the one kept while `at` is within
    /// [`JITTER`] of it, else `at` (a pid used again by another process).
    fn steady(&self, pid: &str, at: i64, now: i64) -> i64 {
        let mut seen = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        seen.retain(|_, (_, last)| now - *last <= FORGET_AFTER);
        let kept = match seen.get(pid) {
            Some(&(was, _)) if (at - was).abs() <= JITTER => was,
            _ => at,
        };
        seen.insert(pid.to_owned(), (kept, now));
        kept
    }
}

/// When each of `pids` started, seconds since the Unix epoch, keyed by pid as
/// given. A pid that cannot be read is left out.
pub fn started<'a>(runner: &impl Runner, pids: &[&'a str]) -> HashMap<&'a str, i64> {
    started_reusing(runner, pids, &HashMap::new())
}

/// [`started`], taking the `/proc/<pid>/stat` lines in `stats` as read rather than
/// reading them again: a caller that has just read them for something else (tmux's
/// foreground groups, whose leader is often the pane's own shell) costs no second
/// read.
pub(crate) fn started_reusing<'a>(
    runner: &impl Runner,
    pids: &[&'a str],
    stats: &HashMap<&str, String>,
) -> HashMap<&'a str, i64> {
    static SEEN: OnceLock<Seen> = OnceLock::new();
    started_with(
        runner,
        pids,
        stats,
        SEEN.get_or_init(Seen::default),
        unix_now,
    )
}

fn started_with<'a>(
    runner: &impl Runner,
    pids: &[&'a str],
    stats: &HashMap<&str, String>,
    seen: &Seen,
    now: impl Fn() -> i64,
) -> HashMap<&'a str, i64> {
    let mut out = HashMap::new();
    if pids.is_empty() {
        return out;
    }
    let boot = runner.read("/proc/stat").ok().and_then(|s| btime(&s));
    let mut ask = Vec::new();
    for &pid in pids {
        let at = boot.and_then(|boot| {
            let start = match stats.get(pid) {
                Some(stat) => stat_starttime(stat)?,
                None => stat_starttime(&runner.read(&format!("/proc/{pid}/stat")).ok()?)?,
            };
            Some(boot + start / USER_HZ)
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
    let ages = ps_column(runner, "etime", &ask);
    let now = now();
    for (pid, etime) in ages {
        if let Some(secs) = elapsed(&etime) {
            out.insert(pid, seen.steady(pid, now - secs, now));
        }
    }
    out
}

/// One `ps -o pid=,<field>= -p <pids>`: each of `pids` `ps` printed, with its
/// `field`. The fallback where there is no `/proc` (macOS).
///
/// Read whatever `ps` printed, however it exited: one listed process that has
/// exited since (a BSD `ps` then exits 1) must not cost the others their values.
pub(crate) fn ps_column<'a>(
    runner: &impl Runner,
    field: &str,
    pids: &[&'a str],
) -> HashMap<&'a str, String> {
    let mut out = HashMap::new();
    if pids.is_empty() {
        return out;
    }
    let format = format!("pid=,{field}=");
    let Ok(ps) = runner.run("ps", &["-o", &format, "-p", &pids.join(",")]) else {
        return out;
    };
    for line in ps.stdout.lines() {
        let mut f = line.split_whitespace();
        let (Some(pid), Some(value)) = (f.next(), f.next()) else {
            continue;
        };
        if let Some(&pid) = pids.iter().find(|p| **p == pid) {
            out.insert(pid, value.to_owned());
        }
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

/// Field `n` of a `/proc/<pid>/stat` line, numbered as `proc(5)` numbers them (1 is
/// the pid, 2 the command): counted past the command, which is in parentheses and
/// may hold spaces or parentheses itself.
pub(crate) fn stat_field(stat: &str, n: usize) -> Option<&str> {
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_whitespace().nth(n.checked_sub(3)?)
}

/// A process's start in a `/proc/<pid>/stat` line, in clock ticks since boot: the
/// 22nd field.
fn stat_starttime(stat: &str) -> Option<i64> {
    stat_field(stat, 22)?.parse().ok()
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

    /// A stat line the caller has read is used as read: no second read of the file.
    #[test]
    fn a_stat_line_already_read_is_not_read_again() {
        let r = FixtureRunner::new().with_file("/proc/stat", "btime 1700000000\n");
        let stat = "42 (zsh) S 1 42 42 34817 42 4194304 0 0 0 0 0 0 0 0 20 0 1 0 500 0";
        let stats = HashMap::from([("42", stat.to_owned())]);
        let got = started_reusing(&r, &["42"], &stats);
        assert_eq!(got.get("42"), Some(&(1_700_000_000 + 5)));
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

    /// `ps` ages in whole seconds: a read a second later can say the same age, and
    /// the start must not move with it.
    #[test]
    fn two_ps_reads_a_second_apart_give_one_start() {
        let r = FixtureRunner::new().with(
            "ps -o pid=,etime= -p 7",
            CommandOutput::ok("    7       01:05\n"),
        );
        let seen = Seen::default();
        let first = started_with(&r, &["7"], &HashMap::new(), &seen, || 1_000);
        let second = started_with(&r, &["7"], &HashMap::new(), &seen, || 1_001);
        assert_eq!(first["7"], 935);
        assert_eq!(second["7"], 935);
    }

    /// A pid used again by a program started much later is that program's start.
    #[test]
    fn a_pid_used_again_reads_its_new_start() {
        let old = FixtureRunner::new().with(
            "ps -o pid=,etime= -p 7",
            CommandOutput::ok("    7       01:05\n"),
        );
        let new = FixtureRunner::new().with(
            "ps -o pid=,etime= -p 7",
            CommandOutput::ok("    7       00:03\n"),
        );
        let seen = Seen::default();
        assert_eq!(
            started_with(&old, &["7"], &HashMap::new(), &seen, || 1_000)["7"],
            935
        );
        assert_eq!(
            started_with(&new, &["7"], &HashMap::new(), &seen, || 1_100)["7"],
            1_097
        );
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
