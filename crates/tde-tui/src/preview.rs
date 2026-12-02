//! Previews (decisions 18 and 27): what the portal shows of the row under the cursor.
//!
//! A project's preview is its VCS summary and the head of its README. A live
//! session, pane or agent shows its screen, captured through the multiplexer and
//! turned into styled lines by a [`Renderer`]. A `preview.<kind>.command` shows that
//! program's output instead. Every one of them is read on a worker thread through a
//! [`Previews`] source, with a deadline, so a keystroke never waits for one.
//!
//! [`PreviewState`] keeps the answers by what was asked ([`Want`]). A project's
//! answer is kept while the portal is open, so moving over a row again costs
//! nothing. A live screen changes, so its answer goes stale after [`LIVE_TTL`] or on
//! the snapshot tick ([`PreviewState::invalidate`]); the stale one stays on screen
//! while a fresh one is read. A live answer that lands after the cursor moved on is
//! dropped, not kept.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use tde_core::{ItemId, ProjectPreview, Vcs, VcsSummary};

use crate::renderer::{Ansi, Renderer, Styled};

/// Where previews come from. Called on a worker thread, never the UI thread: a
/// source may run `git`, a multiplexer or a command, or read a slow file system, and
/// should bound that itself.
pub trait Previews: Send + Sync {
    /// The preview of the project directory at `path`.
    fn project(&self, path: &str) -> ProjectPreview;

    /// What a live session's focused pane, or a pane, shows now, as terminal text
    /// with SGR escapes. `Err` says why there is none.
    fn screen(&self, target: &ItemId) -> Result<String, String> {
        let _ = target;
        Err("no screen capture here".to_owned())
    }

    /// The output of a `preview.<kind>.command`: a program and its arguments, never
    /// read by a shell. `Err` says why there is none.
    fn command(&self, argv: &[String]) -> Result<String, String> {
        let _ = argv;
        Err("preview commands do not run here".to_owned())
    }
}

/// [`Previews`] plus `Debug`, so [`crate::Portal`] can derive it.
pub trait PreviewsDebug: Previews + std::fmt::Debug {}
impl<T: Previews + std::fmt::Debug> PreviewsDebug for T {}

/// Invented previews for `--fake`: projects from their directory name, and made-up
/// screens for the sample sessions and agents. Never a capture of a real pane, and
/// never a command run.
#[derive(Debug, Clone, Copy, Default)]
pub struct SamplePreviews;

impl Previews for SamplePreviews {
    fn project(&self, path: &str) -> ProjectPreview {
        let name = path.rsplit('/').next().unwrap_or(path);
        ProjectPreview {
            vcs: Some(VcsSummary {
                vcs: Vcs::Git,
                branch: Some("main".to_owned()),
                ahead: Some(2),
                behind: Some(0),
                changes: 3,
            }),
            readme: vec![
                format!("# {name}"),
                String::new(),
                "A sample project for the screenshots.".to_owned(),
                String::new(),
                "## Build".to_owned(),
                "```sh".to_owned(),
                "export RUST_LOG=\"debug\"; cargo test -j 4  # every crate".to_owned(),
                "```".to_owned(),
            ],
            readme_name: Some("README.md".to_owned()),
        }
    }

    fn screen(&self, target: &ItemId) -> Result<String, String> {
        Ok(sample_screen(target.as_str()))
    }

    fn command(&self, _argv: &[String]) -> Result<String, String> {
        Err("--fake runs no preview command".to_owned())
    }
}

/// An invented screen for a sample pane, chosen by its id so each one differs.
fn sample_screen(id: &str) -> String {
    const R: &str = "\u{1b}[0m";
    const B: &str = "\u{1b}[1m";
    const G: &str = "\u{1b}[32m";
    const Y: &str = "\u{1b}[33m";
    const C: &str = "\u{1b}[36m";
    const D: &str = "\u{1b}[2m";
    const RED: &str = "\u{1b}[31m";
    // The sample pane or session name: `1`, `%3`, `api-refactor`.
    let key = id.rsplit(['/', ':']).next().unwrap_or(id);
    let lines: Vec<String> = if matches!(key, "1" | "api-refactor") {
        vec![
            format!("{B}Plan{R} split the v2 routes out of the router"),
            format!("{G}✓{R} moved handlers to {C}src/routes/v2.rs{R}"),
            format!("{G}✓{R} updated the route table"),
            format!("{Y}→{R} cleaning the build output"),
            String::new(),
            format!("{RED}{B}Allow this command?{R}"),
            format!("  {B}rm -rf dist/{R}"),
            String::new(),
            format!("  {B}1{R} yes   {B}2{R} yes, and do not ask again   {B}3{R} no"),
        ]
    } else if matches!(key, "%40" | "%41" | "old-flags") {
        // Left in a worktree that was removed: what it said last, long ago.
        vec![
            format!("{G}✓{R} replaced the flag parser with {C}clap{R}"),
            format!("{G}✓{R} merged, 31 tests pass"),
            String::new(),
            format!("{D}Worktree removed by workmux.{R}"),
            String::new(),
            format!("{C}>{R} "),
        ]
    } else if matches!(key, "%10" | "web") {
        vec![
            format!("{B}Draft{R} the routing ADR"),
            format!("{G}✓{R} read {C}docs/adr/{R}, 11 records"),
            format!("{G}✓{R} outlined the decision and its options"),
            String::new(),
            format!("{B}Which ADR number for this?{R}"),
            String::new(),
            format!("{C}>{R} "),
        ]
    } else if matches!(key, "%14" | "site-deploy") {
        vec![
            format!("{G}✓{R} built the site, 214 pages"),
            format!("{Y}→{R} deploying to staging"),
            String::new(),
            format!("{RED}{B}Bash command{R}"),
            format!("  {B}./scripts/deploy.sh --env staging --tag v2.4.1 --migrate --no-cache{R}"),
            String::new(),
            format!("{B}Do you want to proceed?{R}"),
            format!("{C}❯{R} 1. Yes"),
            "  2. Yes, and allow Bash commands during this session".to_owned(),
            "  3. No, and tell Claude what to do differently".to_owned(),
        ]
    } else if matches!(key, "%12" | "cli") {
        vec![
            format!("{B}Review{R} the UI parity pass"),
            format!("{G}✓{R} read the clipboard spec"),
            format!("{G}✓{R} compared the paste handlers"),
            format!("{Y}→{R} running the layout tests"),
            String::new(),
            format!("{C}>{R} "),
        ]
    } else if matches!(key, "%3" | "api-docs-sync") {
        vec![
            format!("{B}Synced the API docs{R}"),
            format!("{G}✓{R} 14 endpoints, 3 changed"),
            format!("{G}✓{R} examples regenerated"),
            String::new(),
            format!("{D}Wrote docs/api.md (212 lines){R}"),
            String::new(),
            // The input box and footer an agent's UI draws under its answer, as
            // Claude Code does (user and host invented). The nav's last lines skip
            // them and show the answer.
            format!("{D}{}{R}", "─".repeat(40)),
            format!("{C}❯{R} "),
            format!("{D}{}{R}", "─".repeat(40)),
            format!("  {D}user@my-host  ~/src/api  (main){R}"),
            format!("  {B}-- INSERT --{R} {D}⏵⏵ auto mode on (shift+tab to cycle){R}"),
        ]
    } else if matches!(key, "%1" | "api-gateway-tests") {
        vec![
            format!("{D}$ cargo test -p gateway{R}"),
            format!("   {G}Compiling{R} gateway v0.4.0"),
            format!("    {G}Finished{R} test profile in 4.1s"),
            "running 38 tests".to_owned(),
            format!("test routes::v2::lists ... {G}ok{R}"),
            format!("test routes::v2::limits ... {G}ok{R}"),
            format!("test auth::expired_token ... {Y}running{R}"),
        ]
    } else if matches!(key, "%7" | "billing-fix") {
        vec![
            format!("{B}Fix{R} invoice rounding to the cent"),
            format!("{G}✓{R} found the float sum in {C}totals.rs{R}"),
            format!("{Y}…{R} switching it to integer cents"),
            String::new(),
            format!("{D}Editing src/totals.rs{R}"),
        ]
    } else {
        vec![
            format!("{G}~/src/infra{R} on {C}master{R}"),
            format!("{B}${R} git status --short"),
            format!("{Y} M{R} nvim/init.lua"),
            format!("{B}${R} "),
        ]
    };
    lines.join("\n")
}

/// How long a preview may take before the portal stops waiting for it.
pub const DEADLINE: Duration = Duration::from_secs(5);

/// How long a live screen is shown before it is read again.
pub const LIVE_TTL: Duration = Duration::from_secs(2);

/// The most lines a screen or command preview keeps: its last ones.
pub const MAX_LINES: usize = 200;

/// How many previews are read at once. Holding `j` over many rows starts no more
/// than this; the rest wait for a free slot.
const IN_FLIGHT: usize = 3;

/// What a preview is of: the cache key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Want {
    /// A project's directory.
    Project(String),
    /// A live session's focused pane, or a pane.
    Screen(ItemId),
    /// A `preview.<kind>.command`, its placeholders filled in.
    Command {
        /// The program and its arguments.
        argv: Vec<String>,
        /// Whether it previews something live (a session, pane or agent), so it is
        /// read again like a screen. A project's or a conversation's command is read
        /// once.
        live: bool,
    },
}

impl Want {
    /// Whether the answer changes while the portal is open: a screen, or a
    /// command for a live kind.
    pub const fn live(&self) -> bool {
        match self {
            Self::Project(_) => false,
            Self::Screen(_) => true,
            Self::Command { live, .. } => *live,
        }
    }
}

/// A preview that was read.
#[derive(Debug, Clone, PartialEq)]
pub enum Shown {
    /// A project's VCS summary and README, and the README highlighted
    /// ([`crate::highlight::file`]), on the worker.
    Project(ProjectPreview, Vec<crate::highlight::Line>),
    /// A screen or a command's output, styled by the [`Renderer`].
    Lines(Vec<Styled>),
    /// Why there is none: no capture here, or the command failed.
    Failed(String),
}

/// What the portal has for a preview now.
#[derive(Debug, Clone, Copy)]
pub enum Preview<'a> {
    /// Being read on a worker thread.
    Loading,
    /// Read (a live one may be refreshing behind it).
    Ready(&'a Shown),
    /// The last good answer of a live preview whose latest read failed or timed
    /// out: shown, marked stale, and read again after [`LIVE_TTL`].
    Stale(&'a Shown),
    /// Not read within [`DEADLINE`]: a stalled file system or multiplexer, say.
    TimedOut,
}

#[derive(Debug)]
struct Done {
    shown: Shown,
    at: Instant,
    stale: bool,
    /// The latest read of it failed or timed out; `shown` is the last good one.
    failed: bool,
}

/// The source and what it has answered. Each preview is read on a worker thread
/// and the answer kept; the UI thread only looks.
#[derive(Debug)]
pub struct PreviewState {
    source: Option<Arc<dyn PreviewsDebug>>,
    renderer: Arc<dyn Renderer>,
    done: HashMap<Want, Done>,
    timed_out: HashSet<Want>,
    pending: HashMap<Want, Instant>,
    /// Every worker that has not answered yet, past its deadline or not. A hung
    /// multiplexer holds its thread; no second one is started for the same preview
    /// until it answers, so a wedged server costs one thread per row, not one per
    /// refresh.
    running: HashSet<Want>,
    wanted: Option<Want>,
    starved: bool,
    deadline: Duration,
    ttl: Duration,
    tx: Sender<(Want, Shown)>,
    rx: Receiver<(Want, Shown)>,
}

impl Default for PreviewState {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            source: None,
            renderer: Arc::new(Ansi),
            done: HashMap::new(),
            timed_out: HashSet::new(),
            pending: HashMap::new(),
            running: HashSet::new(),
            wanted: None,
            starved: false,
            deadline: DEADLINE,
            ttl: LIVE_TTL,
            tx,
            rx,
        }
    }
}

impl PreviewState {
    /// With a source.
    pub fn with(source: impl Previews + std::fmt::Debug + 'static) -> Self {
        Self {
            source: Some(Arc::new(source)),
            ..Self::default()
        }
    }

    /// Stop waiting for a preview after `deadline` instead of [`DEADLINE`].
    #[must_use]
    pub fn with_deadline(mut self, deadline: Duration) -> Self {
        self.deadline = deadline;
        self
    }

    /// Read a live screen again after `ttl` instead of [`LIVE_TTL`].
    #[must_use]
    pub fn with_ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }

    /// Style screens and command output with `renderer` instead of [`Ansi`].
    #[must_use]
    pub fn with_renderer(mut self, renderer: impl Renderer + 'static) -> Self {
        self.renderer = Arc::new(renderer);
        self
    }

    /// A second state over the same source, renderer, deadline and time to live,
    /// with nothing read yet: the portal's card reads its agent's screen through one,
    /// so it never takes the preview's slot.
    #[must_use]
    pub fn sibling(&self) -> Self {
        Self {
            source: self.source.clone(),
            renderer: Arc::clone(&self.renderer),
            deadline: self.deadline,
            ttl: self.ttl,
            ..Self::default()
        }
    }

    /// Whether there is a source at all.
    pub fn has_source(&self) -> bool {
        self.source.is_some()
    }

    /// Whether the caller should draw again soon: a read in flight, or the row under
    /// the cursor waiting for a free slot. Reads past their deadline do not count, so
    /// a stalled source does not keep the portal redrawing.
    pub fn busy(&self) -> bool {
        self.pending
            .values()
            .any(|since| since.elapsed() < self.deadline)
            || self.starved
    }

    /// How long until the live preview under the cursor should be read again, for
    /// the loop's next wake-up. `None` when it shows nothing live.
    pub fn due(&self) -> Option<Duration> {
        let want = self.wanted.as_ref().filter(|w| w.live())?;
        let d = self.done.get(want)?;
        Some(if d.stale {
            Duration::ZERO
        } else {
            self.ttl.saturating_sub(d.at.elapsed())
        })
    }

    /// Mark every live answer stale (the snapshot tick): the next look reads it
    /// again, showing the old one meanwhile. A live read that timed out is tried
    /// again. Projects are kept.
    pub fn invalidate(&mut self) {
        for (w, d) in &mut self.done {
            if w.live() {
                d.stale = true;
            }
        }
        self.timed_out.retain(|w| !w.live());
    }

    /// Take in finished reads and give up on the ones past their deadline, freeing
    /// their slots even while their threads stay blocked (a `stat` on a stalled
    /// network mount cannot be killed). Called once per frame, before any [`get`],
    /// whether or not the cursor is on a row with a preview. A live answer for a row
    /// the cursor has left is dropped: the next look reads it fresh.
    ///
    /// [`get`]: PreviewState::get
    pub fn tick(&mut self) {
        for (w, shown) in self.rx.try_iter() {
            self.pending.remove(&w);
            self.running.remove(&w);
            // A live answer for a preview not drawn last frame is dropped; an older
            // answer it would have replaced is kept, so coming back to the row (or
            // closing a card over it) shows that, not `Loading…`.
            if w.live() && self.wanted.as_ref() != Some(&w) {
                continue;
            }
            self.timed_out.remove(&w);
            // A failed refresh keeps the last good screen, marked stale.
            if let (Shown::Failed(_), Some(d)) = (&shown, self.done.get_mut(&w))
                && !matches!(d.shown, Shown::Failed(_))
            {
                d.at = Instant::now();
                d.stale = false;
                d.failed = true;
                continue;
            }
            self.done.insert(
                w,
                Done {
                    shown,
                    at: Instant::now(),
                    stale: false,
                    failed: false,
                },
            );
        }
        let deadline = self.deadline;
        let expired: Vec<Want> = self
            .pending
            .iter()
            .filter(|(_, since)| since.elapsed() >= deadline)
            .map(|(w, _)| w.clone())
            .collect();
        for w in expired {
            self.pending.remove(&w);
            match self.done.get_mut(&w) {
                // A refresh that timed out: keep the old answer, marked stale, and
                // try again after the TTL, not on the next frame.
                Some(d) => {
                    d.at = Instant::now();
                    d.stale = false;
                    d.failed = true;
                }
                None => {
                    self.timed_out.insert(w);
                }
            }
        }
        self.starved = false;
        // Only a preview drawn this frame is wanted: one the view stopped drawing
        // (hidden, too narrow, a card over it) asks for no refresh.
        self.wanted = None;
    }

    /// [`PreviewState::get`], except that an answer from before the last
    /// [`PreviewState::invalidate`] counts as not read: `Loading` until the read made
    /// since is in, and `Stale` while that read fails. For what must come from a
    /// screen read after something happened, such as a card's choices after an
    /// answer or after its message changed.
    pub fn get_fresh(&mut self, want: &Want) -> Option<Preview<'_>> {
        let stale = self.done.get(want).is_some_and(|d| d.stale);
        let shown = self.get(want)?;
        Some(if stale { Preview::Loading } else { shown })
    }

    /// The preview of `want`, the row under the cursor: what is known now. The first
    /// call starts reading it on a worker thread and answers [`Preview::Loading`]. A
    /// stale live answer is shown while a fresh one is read. Only the cursor's row
    /// asks, so it takes the first free slot. `None` with no source.
    pub fn get(&mut self, want: &Want) -> Option<Preview<'_>> {
        let source = self.source.clone()?;
        self.wanted = Some(want.clone());
        let refresh = self
            .done
            .get(want)
            .is_some_and(|d| want.live() && (d.stale || d.at.elapsed() >= self.ttl));
        let ask = !self.done.contains_key(want) && !self.timed_out.contains(want);
        if (refresh || ask) && !self.pending.contains_key(want) && !self.running.contains(want) {
            if self.pending.len() >= IN_FLIGHT {
                self.starved = true;
            } else {
                self.spawn(source, want.clone());
            }
        }
        if let Some(d) = self.done.get(want) {
            return Some(if d.failed {
                Preview::Stale(&d.shown)
            } else {
                Preview::Ready(&d.shown)
            });
        }
        // Past its deadline, or still held by a worker that is (a hung read is
        // never asked again until it answers).
        if self.timed_out.contains(want)
            || (self.running.contains(want) && !self.pending.contains_key(want))
        {
            return Some(Preview::TimedOut);
        }
        Some(Preview::Loading)
    }

    fn spawn(&mut self, source: Arc<dyn PreviewsDebug>, want: Want) {
        self.pending.insert(want.clone(), Instant::now());
        self.running.insert(want.clone());
        let tx = self.tx.clone();
        let renderer = self.renderer.clone();
        std::thread::spawn(move || {
            let lines = |r: Result<String, String>| match r {
                Ok(text) => Shown::Lines(renderer.render(&text, MAX_LINES)),
                Err(why) => Shown::Failed(why),
            };
            let shown = match &want {
                Want::Project(path) => {
                    let p = source.project(path);
                    let name = p.readme_name.as_deref().unwrap_or_default();
                    let readme = crate::highlight::file(&p.readme, name);
                    Shown::Project(p, readme)
                }
                Want::Screen(id) => lines(source.screen(id)),
                Want::Command { argv, .. } => lines(source.command(argv)),
            };
            // The portal may be gone, or have given up on it; a late project answer
            // is still kept for next time.
            let _ = tx.send((want, shown));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[derive(Debug)]
    struct Slow {
        asked: Arc<AtomicU32>,
        delay: Duration,
    }
    impl Previews for Slow {
        fn screen(&self, target: &ItemId) -> Result<String, String> {
            self.asked.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(self.delay);
            Ok(format!("{target} {}", self.asked.load(Ordering::SeqCst)))
        }
        fn project(&self, path: &str) -> ProjectPreview {
            self.asked.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(self.delay);
            ProjectPreview {
                vcs: None,
                readme: vec![path.to_owned()],
                readme_name: None,
            }
        }
    }

    fn slow(delay_ms: u64) -> (PreviewState, Arc<AtomicU32>) {
        let asked = Arc::new(AtomicU32::new(0));
        let s = PreviewState::with(Slow {
            asked: asked.clone(),
            delay: Duration::from_millis(delay_ms),
        });
        (s, asked)
    }

    fn p(path: &str) -> Want {
        Want::Project(path.to_owned())
    }

    /// One frame: tick, then ask for the cursor's row.
    fn frame<'a>(s: &'a mut PreviewState, path: &str) -> Option<Preview<'a>> {
        s.tick();
        s.get(&p(path))
    }

    fn wait_ready(s: &mut PreviewState, path: &str) {
        for _ in 0..200 {
            if matches!(frame(s, path), Some(Preview::Ready(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("never ready");
    }

    #[test]
    fn a_slow_source_does_not_block_the_caller_and_answers_loading_first() {
        let (mut s, _) = slow(300);
        let start = Instant::now();
        assert!(matches!(s.get(&p("/path/to/a")), Some(Preview::Loading)));
        assert!(start.elapsed() < Duration::from_millis(100), "get waited");
        assert!(s.busy());
        wait_ready(&mut s, "/path/to/a");
        assert!(!s.busy());
    }

    #[test]
    fn a_path_is_asked_once() {
        let (mut s, asked) = slow(20);
        s.get(&p("/path/to/a"));
        s.get(&p("/path/to/a"));
        wait_ready(&mut s, "/path/to/a");
        s.get(&p("/path/to/a"));
        assert_eq!(asked.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn holding_j_starts_no_more_than_a_few_reads_at_once() {
        let (mut s, asked) = slow(300);
        for i in 0..20 {
            s.get(&p(&format!("/path/to/p{i}")));
        }
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(asked.load(Ordering::SeqCst), IN_FLIGHT as u32);
        assert!(s.busy(), "the ones that waited must be looked at again");
    }

    #[test]
    fn a_read_that_outlasts_the_deadline_is_timed_out_and_a_late_answer_still_lands() {
        let (s, _) = slow(400);
        let mut s = s.with_deadline(Duration::from_millis(50));
        frame(&mut s, "/path/to/a");
        std::thread::sleep(Duration::from_millis(100));
        assert!(matches!(
            frame(&mut s, "/path/to/a"),
            Some(Preview::TimedOut)
        ));
        assert!(!s.busy());
        std::thread::sleep(Duration::from_millis(500));
        assert!(matches!(
            frame(&mut s, "/path/to/a"),
            Some(Preview::Ready(_))
        ));
    }

    /// Blocks on the paths it is told to, forever (a stalled mount); answers the rest.
    #[derive(Debug)]
    struct Hangs(Vec<&'static str>);
    impl Previews for Hangs {
        fn project(&self, path: &str) -> ProjectPreview {
            if self.0.contains(&path) {
                std::thread::sleep(Duration::from_secs(3600));
            }
            ProjectPreview::default()
        }
        fn screen(&self, target: &ItemId) -> Result<String, String> {
            if self.0.iter().any(|h| target.as_str() == *h) {
                std::thread::sleep(Duration::from_secs(3600));
            }
            Ok(String::new())
        }
    }

    #[test]
    fn hung_reads_free_their_slots_at_the_deadline_and_the_next_row_loads() {
        let mut s = PreviewState::with(Hangs(vec!["/nfs/a", "/nfs/b", "/nfs/c"]))
            .with_deadline(Duration::from_millis(80));
        for p in ["/nfs/a", "/nfs/b", "/nfs/c"] {
            frame(&mut s, p);
        }
        // Every slot is held: the fourth waits, and the portal keeps drawing.
        assert!(matches!(
            frame(&mut s, "/path/to/d"),
            Some(Preview::Loading)
        ));
        assert!(s.busy());
        // Past the deadline the hung reads give their slots up without being asked for
        // again (the cursor is on d now), and d is read.
        std::thread::sleep(Duration::from_millis(120));
        wait_ready(&mut s, "/path/to/d");
        s.tick();
        assert!(!s.busy(), "nothing left in flight: no redraw loop");
        assert!(matches!(frame(&mut s, "/nfs/a"), Some(Preview::TimedOut)));
        assert!(!s.busy());
    }

    #[test]
    fn a_stale_starved_flag_does_not_keep_the_portal_drawing() {
        let mut s = PreviewState::with(Hangs(vec!["/nfs/a", "/nfs/b", "/nfs/c"]))
            .with_deadline(Duration::from_millis(50));
        for p in ["/nfs/a", "/nfs/b", "/nfs/c", "/path/to/d"] {
            frame(&mut s, p);
        }
        assert!(s.busy());
        // The cursor leaves the projects: frames tick but ask for nothing.
        std::thread::sleep(Duration::from_millis(80));
        s.tick();
        assert!(!s.busy());
    }

    #[test]
    fn no_source_is_no_preview() {
        assert!(PreviewState::default().get(&p("/path/to/a")).is_none());
    }

    fn screen(id: &str) -> Want {
        Want::Screen(ItemId::new(id))
    }

    fn wait_screen(s: &mut PreviewState, w: &Want) -> String {
        for _ in 0..200 {
            s.tick();
            if let Some(Preview::Ready(Shown::Lines(l))) = s.get(w) {
                return l.iter().flatten().map(|sp| sp.content.as_ref()).collect();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("never ready");
    }

    #[test]
    fn a_screen_is_read_on_a_worker_and_rendered() {
        let (mut s, _) = slow(30);
        let w = screen("pane:host-a:tmux/%1");
        let start = Instant::now();
        assert!(matches!(s.get(&w), Some(Preview::Loading)));
        assert!(start.elapsed() < Duration::from_millis(20), "get waited");
        assert_eq!(wait_screen(&mut s, &w), "pane:host-a:tmux/%1 1");
    }

    #[test]
    fn a_live_screen_goes_stale_and_shows_the_old_one_while_it_is_read_again() {
        let (s, asked) = slow(80);
        let mut s = s.with_ttl(Duration::from_secs(3600));
        let w = screen("pane:host-a:tmux/%1");
        wait_screen(&mut s, &w);
        assert_eq!(s.due().map(|d| d > Duration::from_secs(60)), Some(true));
        s.invalidate();
        assert_eq!(s.due(), Some(Duration::ZERO));
        // Stale: still Ready (no Loading flash), and a fresh read started.
        assert!(matches!(s.get(&w), Some(Preview::Ready(_))));
        assert!(s.busy());
        // Frames: tick, then the view asks again for what it draws.
        for _ in 0..100 {
            s.tick();
            s.get(&w);
            if asked.load(Ordering::SeqCst) == 2 && !s.busy() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(wait_screen(&mut s, &w), "pane:host-a:tmux/%1 2");
    }

    #[test]
    fn a_projects_preview_is_never_stale() {
        let (mut s, asked) = slow(10);
        wait_ready(&mut s, "/path/to/a");
        s.invalidate();
        frame(&mut s, "/path/to/a");
        assert!(!s.busy());
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        assert_eq!(s.due(), None, "nothing live under the cursor");
    }

    #[test]
    fn a_live_answer_for_a_row_the_cursor_left_is_dropped() {
        let (mut s, _) = slow(60);
        let a = screen("pane:host-a:tmux/%1");
        let b = screen("pane:host-a:tmux/%2");
        s.get(&a);
        // The cursor moves on before the capture of a lands.
        s.get(&b);
        std::thread::sleep(Duration::from_millis(150));
        s.tick();
        assert!(matches!(s.get(&b), Some(Preview::Ready(_))));
        // a's answer was not kept: looking at it again reads it again.
        assert!(matches!(s.get(&a), Some(Preview::Loading)));
    }

    #[test]
    fn a_stalled_capture_times_out_without_blocking_and_is_not_asked_again_while_it_hangs() {
        let hung = "pane:host-a:tmux/%9";
        let mut s = PreviewState::with(Hangs(vec![hung])).with_deadline(Duration::from_millis(60));
        let w = screen(hung);
        let start = Instant::now();
        assert!(matches!(s.get(&w), Some(Preview::Loading)));
        assert!(start.elapsed() < Duration::from_millis(20));
        std::thread::sleep(Duration::from_millis(100));
        s.tick();
        assert!(matches!(s.get(&w), Some(Preview::TimedOut)));
        assert!(!s.busy(), "a hung capture does not keep the portal drawing");
        // The tick asks for live screens again, but this one's worker still hangs:
        // no second worker, and it still reads as timed out.
        s.invalidate();
        assert!(matches!(s.get(&w), Some(Preview::TimedOut)));
        assert!(s.pending.is_empty() && s.running.len() == 1);
    }

    /// Answers the first screen, then fails every one after (a pane that closed).
    #[derive(Debug)]
    struct FailsLater(AtomicU32);
    impl Previews for FailsLater {
        fn project(&self, _: &str) -> ProjectPreview {
            ProjectPreview::default()
        }
        fn screen(&self, _: &ItemId) -> Result<String, String> {
            if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                Ok("good".to_owned())
            } else {
                Err("gone".to_owned())
            }
        }
    }

    #[test]
    fn a_failed_refresh_keeps_the_last_good_screen_marked_stale() {
        let mut s = PreviewState::with(FailsLater(AtomicU32::new(0)));
        let w = screen("pane:host-a:tmux/%1");
        assert_eq!(wait_screen(&mut s, &w), "good");
        s.invalidate();
        s.get(&w);
        for _ in 0..200 {
            s.tick();
            if let Some(Preview::Stale(Shown::Lines(l))) = s.get(&w) {
                let t: String = l.iter().flatten().map(|sp| sp.content.as_ref()).collect();
                assert_eq!(t, "good");
                // Not read again on the next frame: after the TTL.
                assert!(!s.busy());
                assert!(s.due().is_some_and(|d| d > Duration::from_secs(1)));
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("never stale");
    }

    #[test]
    fn a_timed_out_refresh_keeps_the_last_good_screen_and_waits_for_the_ttl() {
        let hung = "pane:host-a:tmux/%9";
        let w = screen(hung);
        let mut s = PreviewState::with(Hangs(vec![])).with_deadline(Duration::from_millis(40));
        wait_screen(&mut s, &w);
        // Now the source hangs on it.
        s.source = Some(Arc::new(Hangs(vec![hung])));
        s.invalidate();
        s.get(&w);
        std::thread::sleep(Duration::from_millis(80));
        s.tick();
        assert!(matches!(s.get(&w), Some(Preview::Stale(_))));
        assert!(!s.busy(), "not asked again at once");
        assert!(s.pending.is_empty());
    }

    #[test]
    fn a_preview_not_drawn_this_frame_wants_no_refresh() {
        let (mut s, _) = slow(5);
        let w = screen("pane:host-a:tmux/%1");
        wait_screen(&mut s, &w);
        assert!(s.due().is_some());
        // A frame that draws no preview: tick, no get.
        s.tick();
        assert_eq!(s.due(), None);
    }

    /// Blocks forever on every screen and counts the workers that started.
    #[derive(Debug)]
    struct Wedged(Arc<AtomicU32>);
    impl Previews for Wedged {
        fn project(&self, _: &str) -> ProjectPreview {
            ProjectPreview::default()
        }
        fn screen(&self, _: &ItemId) -> Result<String, String> {
            self.0.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_secs(3600));
            Ok(String::new())
        }
    }

    #[test]
    fn a_wedged_multiplexer_holds_one_worker_per_row_not_one_per_refresh() {
        let started = Arc::new(AtomicU32::new(0));
        let mut s = PreviewState::with(Wedged(started.clone()))
            .with_deadline(Duration::from_millis(20))
            .with_ttl(Duration::from_millis(20));
        let w = screen("pane:host-a:tmux/%1");
        // Many refresh cycles with the cursor on the row: deadline, tick, TTL.
        for _ in 0..30 {
            s.tick();
            s.get(&w);
            s.invalidate();
            std::thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(
            started.load(Ordering::SeqCst),
            1,
            "one worker, still blocked"
        );
        assert!(matches!(s.get(&w), Some(Preview::TimedOut)));
        // Another row still gets its own worker.
        s.get(&screen("pane:host-a:tmux/%2"));
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(started.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_live_answer_landing_while_the_preview_is_not_drawn_keeps_the_old_one() {
        let (s, _) = slow(40);
        let mut s = s.with_ttl(Duration::from_secs(3600));
        let w = screen("pane:host-a:tmux/%1");
        wait_screen(&mut s, &w);
        s.invalidate();
        s.get(&w);
        // A card opens: frames tick but draw no preview while the refresh lands.
        for _ in 0..20 {
            s.tick();
            std::thread::sleep(Duration::from_millis(10));
        }
        // Closing it shows the old screen at once, not `Loading…`.
        assert!(matches!(s.get(&w), Some(Preview::Ready(_))));
    }

    #[test]
    fn only_live_kinds_commands_are_read_again() {
        let project = Want::Command {
            argv: vec!["git".to_owned(), "log".to_owned()],
            live: false,
        };
        assert!(!project.live());
        assert!(
            Want::Command {
                argv: vec![],
                live: true
            }
            .live()
        );
    }

    #[test]
    fn a_failed_capture_says_why() {
        let mut s = PreviewState::with(NoScreens);
        let w = screen("pane:host-a:tmux/%1");
        for _ in 0..200 {
            s.tick();
            if let Some(Preview::Ready(Shown::Failed(why))) = s.get(&w) {
                assert_eq!(why, "no screen capture here");
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("never answered");
    }

    #[derive(Debug)]
    struct NoScreens;
    impl Previews for NoScreens {
        fn project(&self, _: &str) -> ProjectPreview {
            ProjectPreview::default()
        }
    }

    #[test]
    fn the_sample_screens_are_invented_and_commands_never_run() {
        let s = SamplePreviews
            .screen(&ItemId::new("pane:host-b:1"))
            .expect("a sample");
        assert!(s.contains("rm -rf dist/"));
        assert!(SamplePreviews.command(&["true".to_owned()]).is_err());
    }

    #[test]
    fn the_sample_names_the_directory() {
        let p = SamplePreviews.project("/path/to/src/api");
        assert_eq!(p.readme[0], "# api");
        assert_eq!(p.vcs.expect("summary").line(), "main · ↑2 ↓0 · 3 changed");
    }

    /// The sample's done agent has an agent UI footer under its answer; the nav's
    /// last lines show the answer only, as its screenshot does.
    #[test]
    fn the_sample_footer_is_skipped_by_the_last_lines() {
        let screen = sample_screen("pane:host-a:%3");
        assert!(screen.contains("-- INSERT --") && screen.contains("user@my-host"));
        let plain: Vec<String> = screen
            .lines()
            .map(|l| {
                let mut out = String::new();
                let mut it = l.chars();
                while let Some(c) = it.next() {
                    if c == '\u{1b}' {
                        it.by_ref().find(|&c| c == 'm');
                    } else {
                        out.push(c);
                    }
                }
                out
            })
            .collect();
        assert_eq!(
            crate::nav::last_lines(&plain, 3),
            [
                "✓ 14 endpoints, 3 changed",
                "✓ examples regenerated",
                "Wrote docs/api.md (212 lines)",
            ]
        );
    }
}
