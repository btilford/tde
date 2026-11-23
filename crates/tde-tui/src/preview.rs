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

    /// Whether something is still being read, so the caller should look again soon.
    pub fn busy(&self) -> bool {
        !self.pending.is_empty() || self.starved
    }

    /// The preview of `path`: what is known now. The first call starts reading it on
    /// a worker thread and answers [`Preview::Loading`]. `None` with no source.
    pub fn get(&mut self, path: &str) -> Option<Preview<'_>> {
        let source = self.source.clone()?;
        for (p, preview) in self.rx.try_iter() {
            self.pending.remove(&p);
            self.timed_out.remove(&p);
            self.done.insert(p, preview);
        }
        self.starved = false;
        if !self.done.contains_key(path) {
            if self.timed_out.contains(path) {
                return Some(Preview::TimedOut);
            }
            match self.pending.get(path) {
                Some(since) if since.elapsed() >= self.deadline => {
                    self.pending.remove(path);
                    self.timed_out.insert(path.to_owned());
                    return Some(Preview::TimedOut);
                }
                Some(_) => {}
                None if self.pending.len() >= IN_FLIGHT => self.starved = true,
                None => {
                    self.pending.insert(path.to_owned(), Instant::now());
                    let tx = self.tx.clone();
                    let owned = path.to_owned();
                    std::thread::spawn(move || {
                        let preview = source.project(&owned);
                        // The portal may be gone; nobody to tell.
                        let _ = tx.send((owned, preview));
                    });
                }
            }
        }
        Some(match self.done.get(path) {
            Some(p) => Preview::Ready(p),
            None => Preview::Loading,
        })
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

    fn wait_ready(s: &mut PreviewState, path: &str) {
        for _ in 0..200 {
            if matches!(s.get(path), Some(Preview::Ready(_))) {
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
        s.get("/path/to/a");
        std::thread::sleep(Duration::from_millis(100));
        assert!(matches!(s.get("/path/to/a"), Some(Preview::TimedOut)));
        assert!(!s.busy());
        std::thread::sleep(Duration::from_millis(500));
        assert!(matches!(s.get("/path/to/a"), Some(Preview::Ready(_))));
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
