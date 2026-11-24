//! The project preview (decision 27): a VCS summary, then the head of the README.
//!
//! The portal draws it in the pane beside the results when the row under the cursor
//! is a project. It asks a [`Previews`] source, which runs `git` or `jj` and reads
//! the README, and keeps each answer for as long as the portal is open, so moving
//! over a row again costs nothing and a redraw never touches the disk.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use tde_core::{ProjectPreview, Vcs, VcsSummary};

/// Where previews come from. Called on a worker thread, never the UI thread: a
/// source may run `git` or read a slow file system, and should bound that itself.
pub trait Previews: Send + Sync {
    /// The preview of the project directory at `path`.
    fn project(&self, path: &str) -> ProjectPreview;
}

/// [`Previews`] plus `Debug`, so [`crate::Portal`] can derive it.
pub trait PreviewsDebug: Previews + std::fmt::Debug {}
impl<T: Previews + std::fmt::Debug> PreviewsDebug for T {}

/// Invented previews for `--fake`: the same for every project, from its directory name.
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
                "Run the tests, then the linter.".to_owned(),
            ],
        }
    }
}

/// How long a preview may take before the portal stops waiting for it.
pub const DEADLINE: Duration = Duration::from_secs(5);

/// How many previews are read at once. Holding `j` over many projects starts no more
/// than this; the rest wait for a free slot.
const IN_FLIGHT: usize = 3;

/// What the portal has for a project's preview now.
#[derive(Debug, Clone, Copy)]
pub enum Preview<'a> {
    /// Being read on a worker thread.
    Loading,
    /// Read.
    Ready(&'a ProjectPreview),
    /// Not read within [`DEADLINE`]: a stalled file system, say.
    TimedOut,
}

/// The source and what it has answered. Each directory is read once, on a worker
/// thread, and the answer is kept; the UI thread only looks.
#[derive(Debug)]
pub struct PreviewState {
    source: Option<Arc<dyn PreviewsDebug>>,
    done: HashMap<String, ProjectPreview>,
    timed_out: HashSet<String>,
    pending: HashMap<String, Instant>,
    starved: bool,
    deadline: Duration,
    tx: Sender<(String, ProjectPreview)>,
    rx: Receiver<(String, ProjectPreview)>,
}

impl Default for PreviewState {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            source: None,
            done: HashMap::new(),
            timed_out: HashSet::new(),
            pending: HashMap::new(),
            starved: false,
            deadline: DEADLINE,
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

    /// Whether the caller should draw again soon: a read in flight, or the row under
    /// the cursor waiting for a free slot. Reads past their deadline do not count, so
    /// a stalled file system does not keep the portal redrawing.
    pub fn busy(&self) -> bool {
        self.pending
            .values()
            .any(|since| since.elapsed() < self.deadline)
            || self.starved
    }

    /// Take in finished reads and give up on the ones past their deadline, freeing
    /// their slots even while their threads stay blocked (a `stat` on a stalled
    /// network mount cannot be killed). Called once per frame, before any [`get`],
    /// whether or not the cursor is on a project.
    ///
    /// [`get`]: PreviewState::get
    pub fn tick(&mut self) {
        for (p, preview) in self.rx.try_iter() {
            self.pending.remove(&p);
            self.timed_out.remove(&p);
            self.done.insert(p, preview);
        }
        let deadline = self.deadline;
        let expired: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, since)| since.elapsed() >= deadline)
            .map(|(p, _)| p.clone())
            .collect();
        for p in expired {
            self.pending.remove(&p);
            self.timed_out.insert(p);
        }
        self.starved = false;
    }

    /// The preview of `path`, the row under the cursor: what is known now. The first
    /// call starts reading it on a worker thread and answers [`Preview::Loading`]. Only
    /// the cursor's row asks, so it takes the first free slot. `None` with no source.
    pub fn get(&mut self, path: &str) -> Option<Preview<'_>> {
        let source = self.source.clone()?;
        if let Some(p) = self.done.get(path) {
            return Some(Preview::Ready(p));
        }
        if self.timed_out.contains(path) {
            return Some(Preview::TimedOut);
        }
        if !self.pending.contains_key(path) {
            if self.pending.len() >= IN_FLIGHT {
                self.starved = true;
            } else {
                self.pending.insert(path.to_owned(), Instant::now());
                let tx = self.tx.clone();
                let owned = path.to_owned();
                std::thread::spawn(move || {
                    let preview = source.project(&owned);
                    // The portal may be gone, or have given up on it; a late answer
                    // is still kept for next time.
                    let _ = tx.send((owned, preview));
                });
            }
        }
        Some(Preview::Loading)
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
        fn project(&self, path: &str) -> ProjectPreview {
            self.asked.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(self.delay);
            ProjectPreview {
                vcs: None,
                readme: vec![path.to_owned()],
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

    /// One frame: tick, then ask for the cursor's row.
    fn frame<'a>(s: &'a mut PreviewState, path: &str) -> Option<Preview<'a>> {
        s.tick();
        s.get(path)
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
        assert!(matches!(s.get("/path/to/a"), Some(Preview::Loading)));
        assert!(start.elapsed() < Duration::from_millis(100), "get waited");
        assert!(s.busy());
        wait_ready(&mut s, "/path/to/a");
        assert!(!s.busy());
    }

    #[test]
    fn a_path_is_asked_once() {
        let (mut s, asked) = slow(20);
        s.get("/path/to/a");
        s.get("/path/to/a");
        wait_ready(&mut s, "/path/to/a");
        s.get("/path/to/a");
        assert_eq!(asked.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn holding_j_starts_no_more_than_a_few_reads_at_once() {
        let (mut s, asked) = slow(300);
        for i in 0..20 {
            s.get(&format!("/path/to/p{i}"));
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
        assert!(PreviewState::default().get("/path/to/a").is_none());
    }

    #[test]
    fn the_sample_names_the_directory() {
        let p = SamplePreviews.project("/path/to/src/api");
        assert_eq!(p.readme[0], "# api");
        assert_eq!(p.vcs.expect("summary").line(), "main · ↑2 ↓0 · 3 changed");
    }
}
