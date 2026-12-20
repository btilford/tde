//! When processes started: what tells a program a pane runs now from an agent that
//! reported from that pane before it.
//!
//! Read from `/proc` where there is one (Linux: `btime` in `/proc/stat`, plus each
//! process's `starttime` in `/proc/<pid>/stat`), else one `ps -o pid=,etime=` for
//! the rest (macOS, or a Linux without `/proc` mounted). A process neither can say
//! has no time, and nothing is judged by it.
//!
//! A clock step moves `btime`: the kernel keeps the boot time on the wall clock, so
//! a step forward makes every process read as started that much later, after an
//! agent's last event stamped with the clock before the step, and a live agent
//! would lose its row. So starts are counted from the earliest `btime` this process
//! has read of that boot ([`Boot`], keyed by `boot_id`): never later than the
//! process's start on any clock in force since, so a step can only keep a stale
//! status a while longer, never drop a live one. That holds while one process keeps
//! reading (the daemon): a process started after a step reads the new `btime`.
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
    fn steady_start(&self, pid: &str, at: i64, now: i64) -> i64 {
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

/// The earliest boot time (`btime`) this process has read of each boot, keyed by
/// that boot's `/proc/sys/kernel/random/boot_id`: what `/proc` starts are counted
/// from, so a clock step never moves them later. Process-wide, like [`Seen`]; keyed
/// so that another machine's `/proc` (a runner over ssh) or a reboot never mixes
/// with this one's.
#[derive(Debug, Default)]
struct Boot(Mutex<HashMap<String, i64>>);

impl Boot {
    /// `btime` as `runner` reads it now, or an earlier one read before of the same
    /// boot. A boot with no `boot_id` to read is not remembered: `btime` as read.
    fn earliest(&self, runner: &impl Runner) -> Option<i64> {
        let btime = runner.read("/proc/stat").ok().and_then(|s| btime(&s))?;
        let Some(id) = runner
            .read("/proc/sys/kernel/random/boot_id")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
        else {
            return Some(btime);
        };
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let earliest = kept.get(&id).map_or(btime, |k| (*k).min(btime));
        kept.insert(id, earliest);
        Some(earliest)
    }
}

/// The start of `pid` on another Rex server, `server`, read there by its own `ps`
/// as `at` ([`clock_now`] less the age `ps` gave): kept steady across reads
/// ([`Seen`]), keyed by server and pid, and forgotten on the clock `runner` reads,
/// which a step does not move.
pub(crate) fn remote(server: &str, pid: u64, at: i64, runner: &impl Runner) -> i64 {
    seen().steady_start(&format!("{server} {pid}"), at, clock_now(runner))
}

fn seen() -> &'static Seen {
    static SEEN: OnceLock<Seen> = OnceLock::new();
    SEEN.get_or_init(Seen::default)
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
    started_with(
        runner,
        pids,
        stats,
        Clocks {
            seen: seen(),
            boot: boot(),
            now: unix_now,
        },
    )
}

fn boot() -> &'static Boot {
    static BOOT: OnceLock<Boot> = OnceLock::new();
    BOOT.get_or_init(Boot::default)
}

/// Now, seconds since the Unix epoch, on the clock [`started`] counts `/proc`
/// starts on: the earliest `btime` read ([`Boot`]) plus the time since boot
/// (`/proc/uptime`, which counts suspend too). A clock step does not move it, so a
/// start counted back from it (another Rex server's `ps` age) stays where it was
/// read before the step. Where there is no `/proc` (macOS), the wall clock.
pub(crate) fn clock_now(runner: &impl Runner) -> i64 {
    clock_now_with(runner, boot())
}

fn clock_now_with(runner: &impl Runner, boot: &Boot) -> i64 {
    let up = runner.read("/proc/uptime").ok().and_then(|s| uptime(&s));
    match (up.and_then(|_| boot.earliest(runner)), up) {
        (Some(b), Some(up)) => b + up,
        _ => unix_now(),
    }
}

/// The whole seconds since boot in `/proc/uptime` (`<seconds>.<fraction> <idle>`).
fn uptime(s: &str) -> Option<i64> {
    let secs = s.split_whitespace().next()?;
    let whole = secs.split_once('.').map_or(secs, |(w, _)| w);
    parse_u32_digits(whole)
}

/// What [`started_with`] keeps between reads, and its clock: process-wide, or a
/// test's own.
struct Clocks<'s, F> {
    seen: &'s Seen,
    boot: &'s Boot,
    now: F,
}

fn started_with<'a>(
    runner: &impl Runner,
    pids: &[&'a str],
    stats: &HashMap<&str, String>,
    clocks: Clocks<'_, impl Fn() -> i64>,
) -> HashMap<&'a str, i64> {
    let Clocks { seen, boot, now } = clocks;
    let mut out = HashMap::new();
    if pids.is_empty() {
        return out;
    }
    let boot = boot.earliest(runner);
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
            out.insert(pid, seen.steady_start(pid, now - secs, now));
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

/// `ps -o pid=,etime=`'s output as each pid's age in seconds. Lines that do not
/// read as a pid and an age are left out (a terminal's output can hold others).
/// `truncated` output (cut short, or the command timed out) loses its last line,
/// which may end mid-age (`1-06:2` would read as two seconds).
pub(crate) fn parse_etimes(out: &str, truncated: bool) -> HashMap<u64, i64> {
    let mut lines: Vec<&str> = out.lines().collect();
    if truncated {
        lines.pop();
    }
    lines
        .into_iter()
        .filter_map(|line| {
            let mut f = line.split_whitespace();
            let pid = u64::try_from(parse_u32_digits(f.next()?)?).ok()?;
            let age = elapsed(f.next()?)?;
            f.next().is_none().then_some((pid, age))
        })
        .collect()
}

pub(crate) fn unix_now() -> i64 {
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

/// `ps`'s `etime`, `[[dd-]hh:]mm:ss`, in seconds. It can come from another host's
/// terminal, so only ASCII digits are taken (no sign), and a value that does not
/// fit is none.
fn elapsed(etime: &str) -> Option<i64> {
    let (days, clock) = match etime.split_once('-') {
        Some((d, rest)) => (parse_u32_digits(d)?, rest),
        None => (0, etime),
    };
    let mut secs: i64 = 0;
    let mut parts = 0;
    for p in clock.split(':') {
        secs = secs.checked_mul(60)?.checked_add(parse_u32_digits(p)?)?;
        parts += 1;
    }
    if !(2..=3).contains(&parts) {
        return None;
    }
    days.checked_mul(86_400)?.checked_add(secs)
}

/// A run of ASCII digits that fits a `u32`, as a number.
fn parse_u32_digits(s: &str) -> Option<i64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u32>().ok().map(i64::from)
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
        let (seen, boot) = (Seen::default(), Boot::default());
        let first = started_with(&r, &["7"], &HashMap::new(), clocks(&seen, &boot, 1_000));
        let second = started_with(&r, &["7"], &HashMap::new(), clocks(&seen, &boot, 1_001));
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
        let (seen, boot) = (Seen::default(), Boot::default());
        assert_eq!(
            started_with(&old, &["7"], &HashMap::new(), clocks(&seen, &boot, 1_000))["7"],
            935
        );
        assert_eq!(
            started_with(&new, &["7"], &HashMap::new(), clocks(&seen, &boot, 1_100))["7"],
            1_097
        );
    }

    fn clocks<'s>(seen: &'s Seen, boot: &'s Boot, now: i64) -> Clocks<'s, impl Fn() -> i64> {
        Clocks {
            seen,
            boot,
            now: move || now,
        }
    }

    fn proc(btime: i64) -> FixtureRunner {
        FixtureRunner::new()
            .with_file("/proc/stat", &format!("btime {btime}\n"))
            .with_file("/proc/sys/kernel/random/boot_id", "boot-1\n")
            .with_file(
                "/proc/42/stat",
                "42 (claude) S 1 42 42 34817 42 0 0 0 0 0 0 0 0 0 20 0 1 0 1000 0",
            )
    }

    /// The clock steps an hour forward after the agent's first event: `btime` moves
    /// with it, and the agent read against the new one would have started an hour
    /// after the event it sent. Its start stays where it was read before the step.
    #[test]
    fn a_forward_clock_step_never_moves_a_start_later() {
        let (seen, boot) = (Seen::default(), Boot::default());
        let none = HashMap::new();
        let before = started_with(
            &proc(1_700_000_000),
            &["42"],
            &none,
            clocks(&seen, &boot, 0),
        );
        assert_eq!(before["42"], 1_700_000_010);
        let after = started_with(
            &proc(1_700_003_600),
            &["42"],
            &none,
            clocks(&seen, &boot, 0),
        );
        assert_eq!(
            after["42"], 1_700_000_010,
            "read against the btime before the step"
        );
    }

    /// A step back moves `btime` earlier: starts are read against it, earlier
    /// still, never later than on the clock before.
    #[test]
    fn a_backward_clock_step_reads_from_the_new_btime() {
        let (seen, boot) = (Seen::default(), Boot::default());
        let none = HashMap::new();
        started_with(
            &proc(1_700_000_000),
            &["42"],
            &none,
            clocks(&seen, &boot, 0),
        );
        let after = started_with(
            &proc(1_699_996_400),
            &["42"],
            &none,
            clocks(&seen, &boot, 0),
        );
        assert_eq!(after["42"], 1_699_996_410);
    }

    /// Another boot (another machine's `/proc` read over ssh, or a reboot) keeps a
    /// `btime` of its own; one with no `boot_id` is read as it is.
    #[test]
    fn each_boot_keeps_its_own_btime() {
        let (seen, boot) = (Seen::default(), Boot::default());
        let none = HashMap::new();
        started_with(
            &proc(1_700_000_000),
            &["42"],
            &none,
            clocks(&seen, &boot, 0),
        );
        let other = FixtureRunner::new()
            .with_file("/proc/stat", "btime 1800000000\n")
            .with_file("/proc/sys/kernel/random/boot_id", "boot-2\n")
            .with_file(
                "/proc/42/stat",
                "42 (claude) S 1 42 42 34817 42 0 0 0 0 0 0 0 0 0 20 0 1 0 1000 0",
            );
        let got = started_with(&other, &["42"], &none, clocks(&seen, &boot, 0));
        assert_eq!(got["42"], 1_800_000_010);
        let unkeyed = FixtureRunner::new()
            .with_file("/proc/stat", "btime 1800000000\n")
            .with_file(
                "/proc/42/stat",
                "42 (claude) S 1 42 42 34817 42 0 0 0 0 0 0 0 0 0 20 0 1 0 1000 0",
            );
        let got = started_with(&unkeyed, &["42"], &none, clocks(&seen, &boot, 0));
        assert_eq!(got["42"], 1_800_000_010);
    }

    #[test]
    fn etimes_parse_from_a_terminals_output() {
        let out = " 7       01:05\r\n    8 1-02:03:04\nmotd text here\n9 garbage\n-3 00:01\n";
        let got = parse_etimes(out, false);
        assert_eq!(got.get(&7), Some(&65));
        assert_eq!(got.get(&8), Some(&(86_400 + 2 * 3600 + 3 * 60 + 4)));
        assert_eq!(got.len(), 2);
    }

    /// Output cut short loses its last line: `1-06:2` is the start of an age, not
    /// two seconds.
    #[test]
    fn a_cut_output_loses_its_last_line() {
        let out = "    7       01:05\n    8  1-06:2";
        assert_eq!(
            parse_etimes(out, false).get(&8),
            Some(&(86_400 + 6 * 60 + 2))
        );
        let got = parse_etimes(out, true);
        assert_eq!(got.get(&7), Some(&65));
        assert!(!got.contains_key(&8));
    }

    /// The clock [`clock_now`] gives does not move with a step: `btime` jumps, the
    /// time since boot does not.
    #[test]
    fn the_start_clock_does_not_move_with_a_step() {
        let boot = Boot::default();
        let at = |btime: i64, up: &str| {
            let r = FixtureRunner::new()
                .with_file("/proc/stat", &format!("btime {btime}\n"))
                .with_file("/proc/sys/kernel/random/boot_id", "boot-1\n")
                .with_file("/proc/uptime", up);
            clock_now_with(&r, &boot)
        };
        assert_eq!(at(1_700_000_000, "100.57 300.00\n"), 1_700_000_100);
        // An hour's step forward, five seconds later.
        assert_eq!(at(1_700_003_600, "105.01 301.00\n"), 1_700_000_105);
        let none = clock_now_with(&FixtureRunner::new(), &boot);
        assert!(
            (unix_now() - 1..=unix_now()).contains(&none),
            "no /proc: the wall clock"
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
        assert_eq!(elapsed("1--5:00"), None, "no sign");
        assert_eq!(elapsed("-5:00"), None);
        assert_eq!(elapsed("+1:00"), None);
        assert_eq!(elapsed("99999999999-00:00"), None, "past u32");
        let max = u32::MAX;
        assert_eq!(
            elapsed(&format!("{max}-00:00")),
            Some(i64::from(max) * 86_400)
        );
        assert!(
            elapsed(&format!("{max}:{max}:{max}")).is_some(),
            "no overflow"
        );
    }
}
