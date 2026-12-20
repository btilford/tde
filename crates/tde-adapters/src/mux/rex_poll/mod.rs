//! The Rex poller: what tde reads of a Rex server again and again (its listings,
//! and each terminal block's process and title), batched, cached on disk for every
//! tde process on this machine to share ([`cache`]), one reader at a time, a
//! bounded number of `rex` processes, and backing off when Rex is slow or failing.
//!
//! [`RexPoller`] is the whole API: [`RexPoller::listing`], [`RexPoller::blocks`]
//! and [`RexPoller::changed`], each given the function that runs `rex` with some
//! arguments (with `-S` added for another server). It knows nothing of who shows
//! what it reads, so the nav, the status line and a daemon can all host it.
//!
//! - **Batch.** One `rex do -e` script ([`BATCH`]) reads every block. A Rex that
//!   cannot run it, or answers it with nothing but errors, gets `rex block call`
//!   per block, [`PARALLEL`] at a time.
//! - **Cache.** Listings stand [`cache::LISTING_TTL`], a block [`cache::BLOCK_TTL`],
//!   the focused block [`cache::FOCUSED_TTL`]. Only new or expired blocks are read.
//! - **One reader.** Reads take a lock. A process that finds it held keeps what is
//!   cached, or, with nothing cached, waits for the holder and takes its answers.
//! - **Back-off.** A read slower than [`cache::SLOW`], or failed, doubles every time
//!   to live of its kind up to [`cache::MAX_BACKOFF`] times; after a failure nothing
//!   of that kind is read for a while. A failed listing is answered with its error
//!   from the cache; blocks that could not be read are shown without a program.
//!   Listings and block reads back off apart: a block whose program just exited
//!   never fails a listing.
//!
//! So N navs cost about what one does.

mod cache;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::AdapterError;
pub(crate) use cache::FOCUSED_TTL;
pub use cache::RexCache;
pub(crate) use cache::default_dir;
use cache::{Cached, FOCUS_BACKOFF, LISTING_TTL, LOCK_WAIT, MAX_BACKOFF, Reads};

/// How many `rex block call` processes run at once, where Rex cannot run
/// [`BATCH`].
pub const PARALLEL: usize = 2;

/// One `rex do -e` script for every block's `process` and `title`: `blocks` is a
/// comma-separated list of `<session> <block>` pairs. It prints an object keyed by
/// block id, each with `process` and `title` (Rex's answers) or `error`. A script
/// talks to a session only once attached to it.
///
/// With `starts` (another server's blocks, whose processes tde cannot read) it also
/// runs one `ps -o pid=,etime=` on the server's own host, for every foreground pid
/// it read, through `rex.exec.session` (run in the session `-s` names), and returns
/// what it printed as `etime`, the server's `host_id` as `host`, and whether the
/// output was cut short (`etime_truncated`: truncated, or timed out). The `ps` gets
/// one second, well inside a daemon read's budget; any failure leaves `etime` out,
/// and the blocks have no start, as before. A block on another of the server's
/// hosts (`rex new --host`) has pids of that host, so only blocks whose `host_id` is
/// the server's take a start from it.
///
/// That the exec runs on the server's own host is checked, not assumed: before the
/// `ps` it prints a line `tde-boot <id>`, and the script returns the server's own as
/// `boot`, each read the same way (Linux's `boot_id`, else macOS's boot session
/// uuid). Ages count only when the two are the same ([`exec_boot`]); a server whose
/// script cannot read its own runs no `ps`.
pub const BATCH: &str = r#"local t = "com.superlogical.terminal"
local out, attached = {}, {}
for pair in string.gmatch(rex.args.blocks or "", "[^,]+") do
  local s, b = string.match(pair, "^(%S+) (%S+)$")
  if s and attached[s] == nil then
    local _, err = rex.session.attach{ session_id = s }
    attached[s] = err or true
  end
  if s then
    local r = {}
    if attached[s] ~= true then
      r.error = attached[s]
    else
      local a = { session_id = s, block_id = b, args = {} }
      r.process, r.error = rex.call(t .. ".process", a)
      if r.process then r.title = rex.call(t .. ".title", a) end
    end
    out[b] = r
  end
end
local okh, st = pcall(rex.call, "server.status")
local host = okh and type(st) == "table" and st.host_id
if rex.args.starts and type(host) == "string" then
  out.host = host
  local boot_id = "cat /proc/sys/kernel/random/boot_id 2>/dev/null"
    .. " || sysctl -n kern.bootsessionuuid 2>/dev/null"
  if type(io) == "table" then
    local okf, f = pcall(io.open, "/proc/sys/kernel/random/boot_id")
    if not (okf and f) then okf, f = pcall(io.popen, boot_id) end
    if okf and f then
      out.boot = string.match(f:read("*a") or "", "%S+")
      f:close()
    end
  end
  local pids = {}
  for _, r in pairs(out) do
    local v = r.process
    local p = type(v) == "table" and v.foreground
    if type(p) ~= "table" then p = type(v) == "table" and v.child end
    local pid = type(p) == "table" and tonumber(p.pid)
    if pid and pid > 0 and pid == math.floor(pid) then
      pids[#pids + 1] = string.format("%d", pid)
    end
  end
  if out.boot and #pids > 0 then
    local sh = 'echo "tde-boot $(' .. boot_id .. ')"; exec ps -o pid=,etime= -p "$1"'
    local ok, r = pcall(rex.exec.session,
      { "sh", "-c", sh, "sh", table.concat(pids, ",") },
      { timeout = 1, max_bytes = 65536 })
    if ok and type(r) == "table" and type(r.output) == "string" then
      out.etime = r.output
      out.etime_truncated = r.truncated == true or r.timed_out == true
    end
  end
end
return out"#;

/// Runs `rex` with these arguments and returns what it printed.
pub type Call<'a> = &'a (dyn Fn(&[&str]) -> Result<String, AdapterError> + Sync);

/// Now, seconds since the Unix epoch, on the clock a remote start is counted back
/// from: the caller's (the adapter's [`super::started::clock_now`]).
pub type Clock<'a> = &'a (dyn Fn() -> i64 + Sync);

/// What Rex said of one terminal block: its `process` and `title` answers, either
/// missing when the block could not say.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BlockInfo {
    /// `process`'s answer.
    pub process: Option<Value>,
    /// `title`'s answer.
    pub title: Option<Value>,
    /// When the foreground process started, seconds since the Unix epoch on this
    /// machine's clock: read on another server's host by [`BATCH`]'s `ps` (its
    /// elapsed time, counted back from the caller's [`Clock`] when the answer came),
    /// never on this machine's own server, where tde reads the process itself. A
    /// start, not an age, so a cached answer stays right.
    pub started: Option<i64>,
}

/// One terminal block: its session, its id and the host it runs on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockRef {
    /// The session it is in.
    pub session: String,
    /// The block.
    pub block: String,
    /// The `host_id` of the host its program runs on, as the window listing says:
    /// the server's own, or another of its hosts (`rex new --host`). `None` when the
    /// listing does not say, and then it takes no start from [`BATCH`]'s `ps`.
    pub host: Option<String>,
}

impl BlockRef {
    /// Whether it can go in [`BATCH`]'s list: no separator, space or slash (a first
    /// argument with a slash is taken for a script file).
    fn batchable(&self) -> bool {
        [&self.session, &self.block].iter().all(|id| {
            !id.is_empty() && !id.contains([',', '/', '\\']) && !id.chars().any(char::is_whitespace)
        })
    }
}

/// The poller of one Rex server. Without a cache it reads every time, still
/// batched and bounded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RexPoller {
    cache: Option<RexCache>,
    /// Whether a block read also asks the server's host when each foreground
    /// process started: another server's, whose processes are not on this machine.
    starts: bool,
}

impl RexPoller {
    /// A poller sharing its reads through `cache`.
    pub const fn new(cache: Option<RexCache>) -> Self {
        Self {
            cache,
            starts: false,
        }
    }

    /// The poller of another server, with a cache of its own. Its block reads also
    /// read when each foreground process started, on that server's host.
    #[must_use]
    pub fn for_server(&self, server: &str) -> Self {
        Self {
            cache: self.cache.as_ref().map(|c| c.for_server(server)),
            starts: true,
        }
    }

    /// `rex <args>`, a listing that only reads. From the cache while it is fresh;
    /// else read by one process at a time, the others keeping the last answer (or,
    /// with none, waiting for it). For `focus`, the back-off stretches the listing's
    /// time to live at most [`FOCUS_BACKOFF`] times, so a focus change shows soon.
    /// While Rex is backed off after a failure, the failure is answered without
    /// running `rex`.
    pub fn listing(
        &self,
        rex: Call<'_>,
        args: &[&str],
        focus: bool,
    ) -> Result<String, AdapterError> {
        let Some(c) = &self.cache else {
            return rex(args);
        };
        let cap = if focus { FOCUS_BACKOFF } else { MAX_BACKOFF };
        let stale = match c.listing(args, cap) {
            Cached::Fresh(out) => return Ok(out),
            Cached::Stale(out) => out,
        };
        if let Some(error) = c.quiet(Reads::Listings, LISTING_TTL, cap) {
            return Err(backed_off(error));
        }
        let lock = match c.lock_listings(Duration::ZERO) {
            Some(l) => Some(l),
            None => match stale {
                Some(out) => return Ok(out),
                None => c.lock_listings(LOCK_WAIT),
            },
        };
        // The holder may have just read it.
        if let Cached::Fresh(out) = c.listing(args, cap) {
            return Ok(out);
        }
        // Taken before `rex` runs: a change meanwhile drops the answer.
        let since = c.since();
        let started = Instant::now();
        let got = rex(args);
        match &got {
            Ok(out) => {
                c.keep_listing(args, out, since);
                c.record(Reads::Listings, started.elapsed(), None);
            }
            Err(e) => c.record(Reads::Listings, started.elapsed(), Some(e.to_string())),
        }
        drop(lock);
        got
    }

    /// The server changed (a new session, a rename, a switch): the listings are out
    /// of date, and so is any listing read now running. Call it before and after
    /// the change, so a read that starts during it is dropped too.
    pub fn changed(&self) {
        if let Some(c) = &self.cache {
            c.changed();
        }
    }

    /// The process, title or directory of `blocks` changed: their cached answers
    /// are dropped, so the next read asks Rex.
    pub fn blocks_changed(&self, blocks: &[&str]) {
        if let Some(c) = &self.cache {
            c.forget_blocks(blocks);
        }
    }

    /// Why this process read Rex without sharing its reads, if it did since last
    /// asked: the cache could not be locked (its directory cannot be written).
    pub fn take_unshared(&self) -> Option<String> {
        self.cache.as_ref().and_then(RexCache::take_unshared)
    }

    /// Rex's `process` and `title` answers for `blocks`, by block id. Blocks with
    /// a fresh cached answer are not read (`focused` ones expire sooner). The rest
    /// are read by one process at a time; another one keeps the expired answers
    /// meanwhile, and waits for blocks it has none for. A block Rex could not
    /// answer for has an empty [`BlockInfo`]. A start read on another server's host
    /// is counted back from `now`.
    pub fn blocks(
        &self,
        rex: Call<'_>,
        now: Clock<'_>,
        blocks: &[BlockRef],
        focused: &[String],
    ) -> HashMap<String, BlockInfo> {
        let starts = self.starts.then_some(now);
        let Some(c) = &self.cache else {
            return read_blocks(rex, &blocks.iter().collect::<Vec<_>>(), starts).0;
        };
        let ids: Vec<String> = blocks.iter().map(|b| b.block.clone()).collect();
        let mut plan = c.plan(&ids, focused);
        if plan.done() || c.quiet(Reads::Blocks, FOCUSED_TTL, MAX_BACKOFF).is_some() {
            plan.fresh.extend(plan.stale);
            return plan.fresh;
        }
        let lock = match c.lock_blocks(Duration::ZERO) {
            Some(l) => Some(l),
            None if plan.new.is_empty() => {
                plan.fresh.extend(plan.stale);
                return plan.fresh;
            }
            None => c.lock_blocks(LOCK_WAIT),
        };
        // What the last holder read is not read again.
        let mut plan = c.plan(&ids, focused);
        if lock.is_none() {
            // Waited out: the expired answers stand, the new blocks are read.
            plan.fresh.extend(std::mem::take(&mut plan.stale));
        }
        let mut infos = plan.fresh;
        let wanted: Vec<&BlockRef> = blocks
            .iter()
            .filter(|b| plan.new.contains(&b.block) || plan.stale.contains_key(&b.block))
            .collect();
        if wanted.is_empty() {
            return infos;
        }
        let started = Instant::now();
        let (read, failed) = read_blocks(rex, &wanted, starts);
        if failed {
            c.record(
                Reads::Blocks,
                started.elapsed(),
                Some("rex answered for no block".to_owned()),
            );
            infos.extend(plan.stale);
        } else {
            c.keep_blocks(&read);
            c.record(Reads::Blocks, started.elapsed(), None);
            infos.extend(read);
        }
        drop(lock);
        infos
    }
}

/// The error a backed-off read answers with: Rex's last one.
fn backed_off(error: String) -> AdapterError {
    AdapterError::Failed {
        program: "rex".to_owned(),
        code: None,
        stderr: format!("{error} (not asked again yet: Rex is backed off)"),
    }
}

/// Read `blocks`: one [`BATCH`] for them all (with `starts`, also when their
/// programs started, on that clock), else one call per block. Also whether Rex
/// answered for none of them.
fn read_blocks(
    rex: Call<'_>,
    blocks: &[&BlockRef],
    starts: Option<Clock<'_>>,
) -> (HashMap<String, BlockInfo>, bool) {
    let (batch, mut rest): (Vec<&BlockRef>, Vec<&BlockRef>) =
        blocks.iter().partition(|b| b.batchable());
    let mut read = HashMap::with_capacity(blocks.len());
    if !batch.is_empty() {
        match run_batch(rex, &batch, starts) {
            Some(got) => read.extend(got),
            None => rest.extend(batch),
        }
    }
    for chunk in rest.chunks(PARALLEL) {
        let got = std::thread::scope(|s| {
            let handles: Vec<_> = chunk
                .iter()
                .map(|b| s.spawn(move || (b.block.clone(), block_calls(rex, b))))
                .collect();
            handles
                .into_iter()
                .filter_map(|h| h.join().ok())
                .collect::<Vec<_>>()
        });
        read.extend(got);
    }
    let failed = !blocks.is_empty() && read.values().all(|i| i.process.is_none());
    (read, failed)
}

/// [`BATCH`] over `blocks`; `None` when Rex could not run it, or answered for none
/// of them (a script that cannot reach any session). With `starts`, the script runs
/// in the first block's session and reads when each block's program started,
/// counted back from that clock.
fn run_batch(
    rex: Call<'_>,
    blocks: &[&BlockRef],
    starts: Option<Clock<'_>>,
) -> Option<HashMap<String, BlockInfo>> {
    let list: Vec<String> = blocks
        .iter()
        .map(|b| format!("{} {}", b.session, b.block))
        .collect();
    let arg = format!("blocks={}", list.join(","));
    let session = blocks
        .first()
        .map(|b| b.session.as_str())
        .filter(|_| starts.is_some());
    let parse = |out: String| -> Option<serde_json::Map<String, Value>> {
        match serde_json::from_str(&out).ok()? {
            Value::Object(m) => Some(m),
            _ => None,
        }
    };
    let plain = || rex(&["do", "-e", BATCH, &arg]).ok().and_then(parse);
    // The session named for the `ps` may have ended since it was listed, or the
    // script failed: once more without it, and without starts.
    let v = match session {
        Some(s) => rex(&["do", "-s", s, "-e", BATCH, &arg, "starts=1"])
            .ok()
            .and_then(parse)
            .or_else(plain),
        None => plain(),
    }?;
    let host = v.get("host").and_then(Value::as_str);
    let truncated = v.get("etime_truncated").and_then(Value::as_bool) == Some(true);
    let boot = v.get("boot").and_then(Value::as_str);
    let ages = v
        .get("etime")
        .and_then(Value::as_str)
        .filter(|out| boot.is_some() && exec_boot(out) == boot)
        .map(|out| super::started::parse_etimes(out, truncated))
        .unwrap_or_default();
    // Read once, after the answer came, and only when there is an age to count.
    let now = starts.filter(|_| !ages.is_empty()).map(|now| now());
    let object = |x: Option<&Value>| x.filter(|x| x.is_object()).cloned();
    let read: HashMap<String, BlockInfo> = blocks
        .iter()
        .map(|b| {
            let entry = v.get(&b.block);
            let process = object(entry.and_then(|e| e.get("process")));
            let started = process
                .as_ref()
                .filter(|_| host.is_some() && b.host.as_deref() == host)
                .and_then(foreground_pid)
                .and_then(|pid| ages.get(&pid))
                .zip(now)
                .map(|(age, now)| now - age);
            let info = BlockInfo {
                process,
                title: object(entry.and_then(|e| e.get("title"))),
                started,
            };
            (b.block.clone(), info)
        })
        .collect();
    read.values().any(|i| i.process.is_some()).then_some(read)
}

/// The program a `process` answer names: its foreground process, else its child,
/// as [`BATCH`] picks them.
pub(super) fn foreground(process: &Value) -> Option<&Value> {
    process
        .get("foreground")
        .filter(|p| p.is_object())
        .or_else(|| process.get("child"))
}

/// The pid of the program a `process` answer names ([`foreground`]).
pub(super) fn foreground_pid(process: &Value) -> Option<u64> {
    foreground(process)?.get("pid")?.as_u64()
}

/// The boot id [`BATCH`]'s exec printed before its `ps` (`tde-boot <id>`): which
/// boot of which host the `ps` ran on. `None` when it printed none, or an empty one
/// (a host where neither way to read it works).
fn exec_boot(out: &str) -> Option<&str> {
    out.lines()
        .find_map(|l| l.trim().strip_prefix("tde-boot "))
        .map(str::trim)
        .filter(|id| !id.is_empty())
}

/// `rex block call` `process`, then `title`, for one block. A block that cannot say
/// (it just exited) has neither.
fn block_calls(rex: Call<'_>, b: &BlockRef) -> BlockInfo {
    let json = |m: &str| {
        rex(&["block", "call", "-s", &b.session, "-b", &b.block, m])
            .ok()
            .and_then(|o| serde_json::from_str::<Value>(&o).ok())
    };
    let Some(process) = json("process") else {
        return BlockInfo::default();
    };
    BlockInfo {
        process: Some(process),
        title: json("title"),
        started: None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn a_listing_read_that_spans_a_change_is_read_again() {
        let dir = std::env::temp_dir().join(format!("tde-rexpoller-{}-span", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let poller = RexPoller::new(Some(RexCache::new(&dir, None).with_clock(|| 1_000_000)));
        let reads = AtomicUsize::new(0);
        let args = ["ls", "--json", "--short=false"];
        let rex = |_: &[&str]| {
            // The first read starts before a change (another tde's new session)
            // and finishes after it.
            if reads.fetch_add(1, Ordering::SeqCst) == 0 {
                poller.changed();
                poller.changed();
                return Ok(r#"{"sessions": []}"#.to_owned());
            }
            Ok(r#"{"sessions": [{"session_id": "session:01"}]}"#.to_owned())
        };
        let first = poller.listing(&rex, &args, false).expect("first");
        assert!(first.contains("[]"), "the read itself is answered");
        let second = poller.listing(&rex, &args, false).expect("second");
        assert_eq!(reads.load(Ordering::SeqCst), 2, "its answer was not kept");
        assert!(second.contains("session:01"));
        poller.listing(&rex, &args, false).expect("third");
        assert_eq!(reads.load(Ordering::SeqCst), 2, "the second one was");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
