//! Projects on this machine (decisions 18, 19, 26): what `tde portal`, `snapshot`
//! and `jump` add to the multiplexer's items, `tde import sesh`, the persisted
//! frecency and the project preview's source.
//!
//! tde never writes the sesh config, the config file or zoxide's database. It
//! writes one file here, `frecency.json` in its own state directory.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use clap::{Args, Subcommand};
use tde_adapters::projects::{self, Sources};
use tde_adapters::{LocalHost, SystemRunner};
use tde_core::projects::{default_sesh_path, entries_yaml, resolve};
use tde_core::{Config, Item, ItemId, Profile, ProjectPreview};
use tde_store::FrecencyStore;
use tde_tui::{Frecency, MemoryFrecency, Previews};

/// What discovering projects gives beyond their items.
#[derive(Debug, Clone, Default)]
pub struct Found {
    /// zoxide's score by project, to seed frecency.
    pub scores: Vec<(ItemId, f64)>,
    /// The command to type into a new session, by its name and directory.
    pub startups: tde_adapters::mux::Startups,
}

/// Add the projects of this machine to `items`. Anything unreadable goes to `warn`
/// and the rest still loads.
pub fn add(
    config: &Config,
    config_path: &Path,
    items: &mut Vec<Item>,
    warn: &mut dyn FnMut(String),
) -> Result<Found> {
    let (found, more) = discover(config, config_path, warn)?;
    // A worktree or project the session links made is discovery's too: its copy wins.
    projects::link::yield_to(items, &more);
    items.extend(more);
    Ok(found)
}

/// [`add`]'s read, on its own: the projects of this machine, and what ranks and
/// starts them. For the portal, which reads it on a worker.
pub fn discover(
    config: &Config,
    config_path: &Path,
    warn: &mut dyn FnMut(String),
) -> Result<(Found, Vec<Item>)> {
    let host = LocalHost::new(SystemRunner, Profile::Personal).host_id()?;
    let home = dirs::home_dir();
    let found = projects::discover(
        &SystemRunner,
        &Sources {
            host: &host,
            profile: Profile::Personal,
            config: &config.projects,
            config_path,
            home: home.as_deref(),
        },
    );
    for w in found.warnings {
        warn(w);
    }
    Ok((
        Found {
            scores: found.scores,
            startups: found.startups,
        },
        found.items,
    ))
}

#[derive(Debug, Subcommand)]
pub enum ImportCommand {
    /// Print the sesh config's sessions as `projects.entries` YAML, to paste into
    /// the tde config. A session with no startup_command gets the default session's.
    /// tde reads sesh.toml and never writes it.
    Sesh(SeshArgs),
}

#[derive(Debug, Args)]
pub struct SeshArgs {
    /// The sesh config to read. Defaults to `projects.sesh_path`, then
    /// `sesh/sesh.toml` in the XDG config directory.
    #[arg(long, value_name = "PATH")]
    path: Option<PathBuf>,
}

pub fn import(cmd: &ImportCommand, config: &Config, config_path: &Path) -> Result<ExitCode> {
    let ImportCommand::Sesh(args) = cmd;
    let path = args
        .path
        .clone()
        .or_else(|| {
            config
                .projects
                .sesh_path
                .as_deref()
                .map(|p| resolve(p, config_path))
        })
        .or_else(default_sesh_path)
        .context("no sesh config path: pass --path")?;
    let sesh = projects::sesh::read(&SystemRunner, &path)?
        .with_context(|| format!("{}: no such file", path.display()))?;
    if sesh.skipped > 0 {
        eprintln!(
            "tde import sesh: {} without a name and a path skipped",
            if sesh.skipped == 1 {
                "1 session".to_owned()
            } else {
                format!("{} sessions", sesh.skipped)
            }
        );
    }
    for m in &sesh.rejected {
        eprintln!("tde import sesh: {m}, skipped");
    }
    if sesh.entries.is_empty() {
        eprintln!("tde import sesh: {} has no sessions", path.display());
        return Ok(ExitCode::SUCCESS);
    }
    let yaml = entries_yaml(&sesh.entries).map_err(anyhow::Error::msg)?;
    crate::emit(&yaml)?;
    Ok(ExitCode::SUCCESS)
}

/// Frecency that outlives the portal: the visits in `frecency.json`, plus zoxide's
/// score for each directory. A visit is written as it happens; when it cannot be
/// (a locked or unwritable file), the portal keeps going on what it has in memory
/// and [`Problems`] hands the reason back after it closes.
#[derive(Debug)]
pub struct PersistedFrecency {
    store: Option<FrecencyStore>,
    memory: MemoryFrecency,
    zoxide: HashMap<ItemId, f64>,
    problems: Problems,
}

/// What went wrong writing visits, collected while the portal owns the screen.
#[derive(Debug, Clone, Default)]
pub struct Problems(Arc<Mutex<Vec<String>>>);

impl Problems {
    fn push(&self, message: String) {
        if let Ok(mut m) = self.0.lock()
            && !m.contains(&message)
        {
            m.push(message);
        }
    }

    /// Everything recorded so far.
    pub fn take(&self) -> Vec<String> {
        self.0
            .lock()
            .map(|mut m| std::mem::take(&mut *m))
            .unwrap_or_default()
    }
}

/// The most zoxide adds to a row: under the weight of the oldest visit (0.25,
/// a week or more ago), so it is only ever a tiebreak.
pub const ZOXIDE_MAX: f64 = 0.2;

impl PersistedFrecency {
    /// Frecency that is never written: the sample data's.
    pub fn in_memory(memory: MemoryFrecency) -> Self {
        Self {
            store: None,
            memory,
            zoxide: HashMap::new(),
            problems: Problems::default(),
        }
    }

    /// Load the file at `path`, seeded with `scores`. A file that cannot be read is
    /// not replaced: the result then keeps visits in memory only, and says why.
    pub fn load(path: &Path, scores: Vec<(ItemId, f64)>) -> (Self, Problems, Option<String>) {
        let problems = Problems::default();
        let (f, warning) = Self::load_into(path, scores, problems.clone());
        (f, problems, warning)
    }

    /// [`PersistedFrecency::load`], its visit problems recorded in `problems`: the
    /// list of a frecency it replaces, so none recorded before is lost.
    pub fn load_into(
        path: &Path,
        scores: Vec<(ItemId, f64)>,
        problems: Problems,
    ) -> (Self, Option<String>) {
        let (store, memory, warning) = match FrecencyStore::load(path) {
            Ok(store) => {
                let memory = MemoryFrecency::from_visits(
                    store
                        .visits()
                        .map(|(id, v)| (ItemId::new(id), v.count, v.last)),
                );
                (Some(store), memory, None)
            }
            Err(e) => (
                None,
                MemoryFrecency::new(),
                Some(format!(
                    "frecency: {e}; this session's visits are not saved"
                )),
            ),
        };
        let mut zoxide: HashMap<ItemId, f64> = HashMap::new();
        for (id, s) in scores {
            *zoxide.entry(id).or_insert(0.0) += s;
        }
        // zoxide's raw scores run into the hundreds, and a visit is worth 4 within
        // the hour down to 0.25 after a week. Scale them so the best directory is
        // worth ZOXIDE_MAX, below the oldest visit: zoxide only orders rows never
        // opened here, and any visit outranks it (decision 26).
        let top = zoxide.values().copied().fold(0.0_f64, f64::max);
        if top > 0.0 {
            for v in zoxide.values_mut() {
                *v = *v / top * ZOXIDE_MAX;
            }
        }
        (
            Self {
                store,
                memory,
                zoxide,
                problems,
            },
            warning,
        )
    }
}

impl Frecency for PersistedFrecency {
    fn score(&self, id: &ItemId, now: i64) -> f64 {
        self.memory.score(id, now) + self.zoxide.get(id).copied().unwrap_or(0.0)
    }

    fn visit(&mut self, id: &ItemId, at: i64) {
        self.memory.visit(id, at);
        if let Some(store) = self.store.as_mut()
            && let Err(e) = store.visit(id.as_str(), at)
        {
            self.problems.push(format!("frecency: {e}"));
        }
    }
}

/// What each `git` or `jj` call of a preview may take, and how the README is read.
const PREVIEW_RUNNER: tde_adapters::BoundedRunner =
    tde_adapters::BoundedRunner::new(std::time::Duration::from_secs(2));

/// How long a preview command or a pane capture may run before it is killed.
const PREVIEW_DEADLINE: std::time::Duration = std::time::Duration::from_secs(2);

/// Where the portal's previews come from: this machine's `git` or `jj`, the README,
/// its multiplexer's pane captures and the configured preview commands; or the
/// invented ones for `--fake`, which capture nothing and run no command.
#[derive(Clone)]
pub enum PreviewSource {
    /// This machine, capturing through its multiplexer when it has one.
    System {
        /// The multiplexer to capture panes through, once it is known.
        mux: MuxSlot,
    },
    /// The sample data's.
    Sample,
}

impl std::fmt::Debug for PreviewSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::System { mux } => f.debug_struct("System").field("mux", mux).finish(),
            Self::Sample => f.write_str("Sample"),
        }
    }
}

/// A multiplexer to capture panes through.
type SharedMux = Arc<dyn tde_adapters::mux::Mux + Send + Sync>;

/// The multiplexer the previews capture panes through, set once: at once where it
/// is known, or by the portal's feed when its sessions say which one runs (an
/// installed one, read on a worker). A capture asked for before then waits for it
/// on the preview's worker, so the preview shows loading meanwhile.
#[derive(Clone, Default)]
pub struct MuxSlot(Arc<std::sync::OnceLock<Option<SharedMux>>>);

impl std::fmt::Debug for MuxSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0.get() {
            None => f.write_str("unknown"),
            Some(m) => write!(f, "{:?}", m.as_ref().map(|m| m.kind())),
        }
    }
}

/// How long a capture waits for the multiplexer to be known.
const SLOT_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

impl MuxSlot {
    /// The multiplexer is `kind` (none: no capture), on `host`. Only the first call
    /// counts.
    pub fn set(&self, kind: Option<tde_core::MuxKind>, host: tde_core::HostId) {
        let _ = self.0.set(kind.map(|k| {
            tde_adapters::mux::local_shared(
                k,
                PREVIEW_RUNNER_LIVE,
                host,
                Profile::Personal,
                tde_adapters::mux::Env::from_process(),
            )
        }));
    }

    /// The multiplexer once it is known, waiting up to `within` for it (on a
    /// worker, never the UI thread). `None`: still not known.
    fn wait(&self, within: std::time::Duration) -> Option<&Option<SharedMux>> {
        let start = std::time::Instant::now();
        loop {
            if let Some(m) = self.0.get() {
                return Some(m);
            }
            if start.elapsed() >= within {
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

impl PreviewSource {
    /// The source for a portal that shows sample data, or this machine with the
    /// multiplexer `kind` it runs in.
    pub fn of(fake: bool, kind: Option<tde_core::MuxKind>, host: tde_core::HostId) -> Self {
        if fake {
            return Self::Sample;
        }
        let mux = MuxSlot::default();
        mux.set(kind, host);
        Self::System { mux }
    }

    /// This machine, its multiplexer set later through the slot returned: by the
    /// portal's feed, once its sessions are read.
    pub fn later() -> (Self, MuxSlot) {
        let mux = MuxSlot::default();
        (Self::System { mux: mux.clone() }, mux)
    }
}

/// The runner pane captures and preview commands go through: each one is killed at
/// the deadline, so a stalled multiplexer or command frees its worker.
const PREVIEW_RUNNER_LIVE: tde_adapters::BoundedRunner =
    tde_adapters::BoundedRunner::new(PREVIEW_DEADLINE);

impl Previews for PreviewSource {
    fn project(&self, path: &str) -> ProjectPreview {
        match self {
            Self::System { .. } => projects::preview(&PREVIEW_RUNNER, Path::new(path)),
            Self::Sample => tde_tui::SamplePreviews.project(path),
        }
    }

    fn screen(&self, target: &ItemId) -> Result<String, String> {
        match self {
            Self::System { mux } => match mux.wait(SLOT_WAIT) {
                Some(Some(m)) => m.capture(target).map(|s| s.text).map_err(|e| e.to_string()),
                Some(None) => Err("no multiplexer to capture from".to_owned()),
                None => Err(tde_core::MuxError::StillLoading.to_string()),
            },
            Self::Sample => tde_tui::SamplePreviews.screen(target),
        }
    }

    fn command(&self, argv: &[String]) -> Result<String, String> {
        use tde_adapters::Runner as _;
        let Self::System { .. } = self else {
            return tde_tui::SamplePreviews.command(argv);
        };
        let (program, args) = argv.split_first().ok_or("an empty command")?;
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        PREVIEW_RUNNER_LIVE
            .stdout(program, &args)
            .map_err(|e| e.to_string())
    }
}

/// The frecency file in tde's state directory.
pub fn frecency_path() -> Result<PathBuf> {
    Ok(FrecencyStore::path_in(&tde_store::state_dir()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("tde-cli-frecency-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        dir.join("frecency.json")
    }

    fn id(s: &str) -> ItemId {
        ItemId::new(s)
    }

    #[test]
    fn visits_are_written_and_loaded_by_the_next_portal() {
        let path = scratch("roundtrip");
        let (mut f, problems, warning) = PersistedFrecency::load(&path, Vec::new());
        assert!(warning.is_none());
        f.visit(&id("project:example.com/team/api"), 1_000);
        assert!(problems.take().is_empty());
        let (again, _, _) = PersistedFrecency::load(&path, Vec::new());
        assert!(again.score(&id("project:example.com/team/api"), 1_100) > 0.0);
        assert_eq!(again.score(&id("project:example.com/team/web"), 1_100), 0.0);
    }

    #[test]
    fn zoxide_scores_add_to_visits_and_are_never_written() {
        let path = scratch("zoxide");
        let api = id("project:example.com/team/api");
        let (mut f, _, _) = PersistedFrecency::load(&path, vec![(api.clone(), 50.0)]);
        assert_eq!(
            f.score(&api, 1_000),
            ZOXIDE_MAX,
            "the best directory is the cap"
        );
        f.visit(&api, 1_000);
        assert_eq!(f.score(&api, 1_000), ZOXIDE_MAX + 4.0);
        let text = std::fs::read_to_string(&path).expect("file");
        assert!(!text.contains("50"), "{text}");
    }

    #[test]
    fn a_visit_outranks_any_zoxide_score_and_zoxide_orders_the_rest() {
        let path = scratch("order");
        let (hot, warm, visited) = (id("p:hot"), id("p:warm"), id("p:visited"));
        let (mut f, _, _) = PersistedFrecency::load(
            &path,
            vec![
                (hot.clone(), 900.0),
                (warm.clone(), 90.0),
                (visited.clone(), 1.0),
            ],
        );
        // Opened eight days ago: the smallest weight a visit has.
        let now = 1_000_000;
        f.visit(&visited, now - 8 * 24 * 3600);
        assert!(
            f.score(&visited, now) > f.score(&hot, now),
            "a visit beats the best zoxide score"
        );
        assert!(
            f.score(&hot, now) > f.score(&warm, now),
            "zoxide still orders the unvisited"
        );
        assert!(f.score(&hot, now) <= ZOXIDE_MAX);
    }

    #[test]
    fn a_corrupt_file_is_kept_and_visits_stay_in_memory() {
        let path = scratch("corrupt");
        std::fs::write(&path, "garbage").expect("write");
        let (mut f, problems, warning) = PersistedFrecency::load(&path, Vec::new());
        assert!(warning.expect("warned").contains("not saved"));
        f.visit(&id("a"), 10);
        assert!(f.score(&id("a"), 10) > 0.0, "this session still ranks it");
        assert!(
            problems.take().is_empty(),
            "nothing to report: it never tried"
        );
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "garbage");
    }

    #[test]
    fn a_write_that_fails_is_reported_once_after_the_portal() {
        let path = scratch("readonly");
        let (mut f, problems, _) = PersistedFrecency::load(&path, Vec::new());
        // The state directory is gone: the write fails, the portal goes on.
        let dir = path.parent().expect("dir").to_owned();
        std::fs::remove_dir_all(&dir).expect("remove");
        std::fs::write(&dir, "a file where the directory was").expect("block");
        f.visit(&id("a"), 10);
        f.visit(&id("b"), 11);
        assert!(f.score(&id("a"), 11) > 0.0);
        let p = problems.take();
        assert!(
            !p.is_empty() && p.iter().all(|m| m.starts_with("frecency:")),
            "{p:?}"
        );
        let _ = std::fs::remove_file(&dir);
    }
}
