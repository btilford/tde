//! The nav's preview float on tmux and Rex, and "go" and "back" (story
//! tde-nav-float-preview).
//!
//! A tmux popup takes the keyboard and cannot be updated in place, so the float is
//! a pane (tmux) or a floating layer (Rex) the nav owns, opened with no focus
//! change, running a follower: `tde nav --follow <order file>`.
//!
//! - **Driving.** The nav writes the row to show into the order file ([`order_json`],
//!   written whole and renamed into place, so the follower never reads half of it):
//!   the pane to mirror and the header. It writes only when its cursor settles on a
//!   new row or that row's header changes, never per tick. The follower reads the
//!   file every [`tde_tui::run::FOLLOW_TICK`], captures the pane on a worker (one
//!   capture at a time, again every [`tde_tui::peek::REFRESH`]) and draws.
//! - **Cleanup.** The nav closes the float on its key, on `Esc`, on focus loss, on a
//!   go and when it exits (the driver's `Drop`): `kill-pane` or `session.close_layer`,
//!   then the file goes. A nav that is killed outright cannot do that, so the
//!   follower exits by itself as soon as the order file is gone or the nav's process
//!   (its pid, in the file) is, removing the file in the second case: the pane or
//!   layer closes with it.
//! - **Go and back.** A go records the nav's own pane in `<state dir>/nav-back`;
//!   `tde nav --back` switches the client to it, through the same multiplexer
//!   adapter a jump uses.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use serde_json::{Value, json};
use tde_adapters::mux::place;
use tde_adapters::{Runner, SystemRunner};
use tde_core::{EntityKind, ItemId, State};
use tde_tui::Order;
use tde_tui::peek::{Answer, Head, PeekHost, Spot, Words};

use crate::split;

/// The narrowest a preview pane split off the nav's own pane may be.
const MIN_FLOAT_COLS: u16 = 30;

/// The order file of the nav with process id `pid`, in tde's state directory.
pub(crate) fn order_path(pid: u32) -> Result<PathBuf> {
    Ok(tde_store::state_dir()?
        .join("nav-float")
        .join(format!("{pid}.json")))
}

/// Where a go records the nav's pane, for `tde nav --back`.
pub(crate) fn back_path() -> Result<PathBuf> {
    Ok(tde_store::state_dir()?.join("nav-back"))
}

/// The order: the nav's process id, and the row to show, if any.
pub(crate) fn order_json(nav_pid: u32, spot: Option<&Spot>) -> String {
    let spot = spot.map(|s| {
        let (answer, text, tail) = match &s.head.answer {
            Answer::Said(t) => ("said", Some(t.head.as_str()), t.tail.as_deref()),
            Answer::Asks(q) => ("asks", q.as_deref(), None),
            Answer::Screen => ("screen", None, None),
            Answer::Pending => ("pending", None, None),
            Answer::Nothing => ("nothing", None, None),
        };
        json!({
            "pane": s.pane.as_str(),
            "kind": s.head.kind,
            "name": s.head.name,
            "program": s.head.program,
            "state": s.head.state,
            "age": s.head.age,
            "answer": answer,
            "said": text,
            "said_tail": tail,
        })
    });
    json!({ "nav_pid": nav_pid, "spot": spot }).to_string()
}

/// An order back from its JSON: the nav's pid and the row. `None` for anything
/// else, which the follower treats as nothing new.
pub(crate) fn parse_order(text: &str) -> Option<(u32, Option<Spot>)> {
    let v: Value = serde_json::from_str(text).ok()?;
    let pid = u32::try_from(v.get("nav_pid")?.as_u64()?).ok()?;
    let s = v.get("spot")?;
    if s.is_null() {
        return Some((pid, None));
    }
    let str_of = |k: &str| s.get(k).and_then(Value::as_str).map(str::to_owned);
    let kind: EntityKind = serde_json::from_value(s.get("kind")?.clone()).ok()?;
    let state: Option<State> = serde_json::from_value(s.get("state")?.clone()).ok()?;
    let answer = match s.get("answer")?.as_str()? {
        "said" => Answer::Said(Words {
            head: str_of("said")?,
            tail: str_of("said_tail"),
        }),
        "asks" => Answer::Asks(str_of("said")),
        "screen" => Answer::Screen,
        "pending" => Answer::Pending,
        "nothing" => Answer::Nothing,
        _ => return None,
    };
    Some((
        pid,
        Some(Spot {
            pane: ItemId::new(str_of("pane")?),
            head: Head {
                kind,
                name: str_of("name")?,
                // An order from a build before it: the kind's glyph.
                program: str_of("program"),
                state,
                age: str_of("age").unwrap_or_default(),
                answer,
            },
        }),
    ))
}

/// Write `text` to `path` whole: a sibling file renamed over it.
pub(crate) fn write_whole(path: &Path, text: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    // This process's own temp file: two writers never share one.
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
}

/// Whether the process `pid` still runs. Where that cannot be asked, yes: the
/// order file going is then the only sign.
fn alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        use nix::errno::Errno;
        use nix::sys::signal::kill;
        use nix::unistd::Pid;
        let Ok(raw) = i32::try_from(pid) else {
            return false;
        };
        // Signal 0 checks only; EPERM is a process that runs as someone else.
        !matches!(kill(Pid::from_raw(raw), None), Err(Errno::ESRCH))
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        true
    }
}

/// The follower's side of the order file: what to show, or that the nav is gone.
#[derive(Debug)]
pub(crate) struct Orders {
    path: PathBuf,
    shown: Option<Spot>,
}

impl Orders {
    pub(crate) const fn new(path: PathBuf) -> Self {
        Self { path, shown: None }
    }

    /// The order now: [`Order::Gone`] once the file is gone or the nav's process
    /// is; [`Order::Show`] for a row not shown yet; else [`Order::Keep`].
    pub(crate) fn next(&mut self) -> Order {
        let Ok(text) = std::fs::read_to_string(&self.path) else {
            return Order::Gone;
        };
        let Some((pid, spot)) = parse_order(&text) else {
            return Order::Keep;
        };
        if !alive(pid) {
            // Its nav was killed and cannot clean up: the follower does.
            let _ = std::fs::remove_file(&self.path);
            return Order::Gone;
        }
        match spot {
            Some(s) if self.shown.as_ref() != Some(&s) => {
                self.shown = Some(s.clone());
                Order::Show(s)
            }
            // The nav took the row back: its pane is not read any more.
            None if self.shown.take().is_some() => Order::Clear,
            _ => Order::Keep,
        }
    }
}

/// The variables the follower gets from the nav, so it reads and draws what the
/// nav does (the same home, state directory, daemon and colors): `split-window -e`, since a new
/// pane gets the tmux server's environment, not the nav's. Every pane tde opens gets them
/// ([`crate::split::Tmux::open`], Rex's blocks), and one that runs tde itself
/// [`SURFACE_ONLY`] too.
pub(crate) const PASSED_ON: [&str; 8] = [
    "HOME",
    // The color depth the nav guessed from, when no --colors says it.
    "COLORTERM",
    "XDG_CONFIG_HOME",
    "XDG_STATE_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "TDE_STATE_DIR",
    "TDE_CONFIG",
];

/// Passed on only to a pane that runs tde itself ([`runs_tde`]): the daemon that
/// opened the nav, when one did (`nav.every_window`). A pane running the user's
/// command (`tde observe`'s, the pager of `tde cmd`) never gets it: a `cargo test`
/// or another tde there would talk to that daemon, not to the one its own state
/// directory names.
pub(crate) const SURFACE_ONLY: [&str; 1] = [tde_daemon::SOCKET_VAR];

/// Whether `argv` runs this tde binary, as [`crate::split::tde_argv`] makes it.
pub(crate) fn runs_tde(argv: &[String]) -> bool {
    let Some(first) = argv.first() else {
        return false;
    };
    std::env::current_exe().is_ok_and(|exe| exe.display().to_string() == *first)
}

/// The variables a pane gets: [`PASSED_ON`], and [`SURFACE_ONLY`] when it runs
/// tde.
pub(crate) fn passed_on(tde: bool) -> impl Iterator<Item = &'static str> {
    PASSED_ON
        .into_iter()
        .chain(SURFACE_ONLY.into_iter().filter(move |_| tde))
}

/// `-e` arguments for `split-window` of a pane running `argv`: each of
/// [`passed_on`] this process has.
pub(crate) fn passed_on_args(argv: &[String]) -> Vec<String> {
    passed_on_args_from(runs_tde(argv), |k| std::env::var(k).ok())
}

fn passed_on_args_from(tde: bool, var: impl Fn(&str) -> Option<String>) -> Vec<String> {
    let mut a = Vec::new();
    for k in passed_on(tde) {
        if let Some(v) = var(k).filter(|v| !v.is_empty()) {
            a.extend(["-e".to_owned(), format!("{k}={v}")]);
        }
    }
    a
}

/// One pane of a `list-panes` listing, with its edges.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Geo {
    id: String,
    left: u32,
    right: u32,
    top: u32,
    bottom: u32,
}

/// The `list-panes` format [`parse_geo`] reads.
const GEO: &str = "#{pane_id} #{pane_left} #{pane_right} #{pane_top} #{pane_bottom}";

fn parse_geo(text: &str) -> Vec<Geo> {
    text.lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            let id = f.next()?.to_owned();
            let mut n = || f.next()?.parse::<u32>().ok();
            Some(Geo {
                id,
                left: n()?,
                right: n()?,
                top: n()?,
                bottom: n()?,
            })
        })
        .collect()
}

/// Where the float's pane splits off, so it lands right beside the nav, as
/// `split-window` arguments before the command: the pane beside the nav is halved
/// (the float takes its side next to the nav), and a nav alone across its window
/// gives the float all but its own [`tde_core::layout::Surface::Nav`] width. Never a
/// focus change (`-d`).
fn split_place(panes: &[Geo], nav: &str, nav_cols: u16) -> Result<Vec<String>> {
    let Some(n) = panes.iter().find(|p| p.id == nav) else {
        bail!("the nav's pane {nav} is not in its window");
    };
    let beside = |p: &&Geo| p.top <= n.bottom && p.bottom >= n.top;
    let first = |mut v: Vec<&Geo>| {
        v.sort_by_key(|p| p.top);
        v.first().map(|p| p.id.clone())
    };
    let right = first(
        panes
            .iter()
            .filter(beside)
            .filter(|p| p.left == n.right + 2)
            .collect(),
    );
    let left = first(
        panes
            .iter()
            .filter(beside)
            .filter(|p| p.right + 2 == n.left)
            .collect(),
    );
    let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
    if let Some(r) = right {
        return Ok(s(&[
            "split-window",
            "-h",
            "-b",
            "-d",
            "-l",
            "50%",
            "-t",
            &r,
        ]));
    }
    if let Some(l) = left {
        return Ok(s(&["split-window", "-h", "-d", "-l", "50%", "-t", &l]));
    }
    let width = n.right - n.left + 1;
    let room = width.saturating_sub(u32::from(nav_cols) + 1);
    if room < u32::from(MIN_FLOAT_COLS) {
        bail!(
            "the nav's pane is {width} columns: a preview beside it needs {}",
            u32::from(nav_cols) + 1 + u32::from(MIN_FLOAT_COLS)
        );
    }
    Ok(s(&[
        "split-window",
        "-h",
        "-d",
        "-l",
        &room.to_string(),
        "-t",
        nav,
    ]))
}

/// The float on tmux: a pane split off beside the nav with no focus change,
/// marked as tde's own (`@tde-nav` = `float:<nav pane>`, so it is never a row and
/// `tde nav --toggle` closes it with the nav), running the follower.
pub(crate) struct TmuxPeek {
    tmux: split::Tmux,
    nav: String,
    argv: Vec<String>,
    file: PathBuf,
    pane: Option<String>,
}

impl TmuxPeek {
    /// A float for the nav in tmux pane `nav`, its follower started as `argv`
    /// (`… nav --follow <file>`) and driven through `file`.
    pub(crate) const fn new(
        tmux: split::Tmux,
        nav: String,
        argv: Vec<String>,
        file: PathBuf,
    ) -> Self {
        Self {
            tmux,
            nav,
            argv,
            file,
            pane: None,
        }
    }

    fn try_open(&mut self) -> Result<()> {
        // The order first: a follower that finds no file exits at once.
        write_whole(&self.file, &order_json(std::process::id(), None))?;
        let panes = parse_geo(&self.tmux.run(&["list-panes", "-t", &self.nav, "-F", GEO])?);
        let nav_cols = tde_core::layout::Surface::Nav.default_size();
        let mut a = split_place(&panes, &self.nav, nav_cols)?;
        a.extend(["-P", "-F", "#{pane_id}"].map(str::to_owned));
        a.extend(passed_on_args(&self.argv));
        a.extend(place::tmux_argv(&self.argv));
        let a: Vec<&str> = a.iter().map(String::as_str).collect();
        let id = self.tmux.run(&a)?.trim().to_owned();
        self.pane = Some(id.clone());
        let mark = format!("float:{}", self.nav);
        self.tmux.set_mark(&id, tde_core::marks::NAV, Some(&mark))?;
        // A pane left open after its follower exits would be an orphan.
        self.tmux
            .run(&["set-option", "-p", "-t", &id, "remain-on-exit", "off"])?;
        Ok(())
    }
}

impl PeekHost for TmuxPeek {
    fn open(&mut self) -> Result<(), String> {
        self.try_open().map_err(|e| {
            self.close();
            format!("{e:#}")
        })
    }

    fn show(&mut self, spot: Option<&Spot>) -> Result<(), String> {
        write_whole(&self.file, &order_json(std::process::id(), spot)).map_err(|e| format!("{e:#}"))
    }

    fn close(&mut self) {
        if let Some(p) = self.pane.take() {
            let _ = self.tmux.kill(&p);
        }
        let _ = std::fs::remove_file(&self.file);
    }
}

/// The floating layer's place in the window, as `[x, y, w, h]` fractions: right of
/// a nav along the left edge, most of the window's height.
pub(crate) const REX_BOUNDS: [f64; 4] = [0.3, 0.02, 0.68, 0.96];

/// The arguments of Rex's `session.new_layer` for the float: a terminal running
/// the follower, and `focus: false`, so the nav keeps the keyboard.
pub(crate) fn rex_float_layer(argv: &[String], session: &str) -> String {
    json!({
        "session_id": session,
        "bounds": REX_BOUNDS,
        "focus": false,
        "layout": { "block": {
            "flavor": "com.superlogical.terminal.shell",
            "label": "tde · preview",
            "options": { "command": argv },
        }},
    })
    .to_string()
}

/// The float on Rex: a floating layer opened without focus
/// (`session.new_layer`), closed with `session.close_layer`.
pub(crate) struct RexPeek {
    session: String,
    argv: Vec<String>,
    file: PathBuf,
    layer: Option<String>,
}

impl RexPeek {
    pub(crate) const fn new(session: String, argv: Vec<String>, file: PathBuf) -> Self {
        Self {
            session,
            argv,
            file,
            layer: None,
        }
    }

    fn try_open(&mut self) -> Result<()> {
        write_whole(&self.file, &order_json(std::process::id(), None))?;
        let args = rex_float_layer(&self.argv, &self.session);
        let out = SystemRunner.stdout(
            "rex",
            &[
                "api",
                "call",
                "-s",
                &self.session,
                "session.new_layer",
                &args,
            ],
        )?;
        let v: Value = serde_json::from_str(&out).context("rex session.new_layer")?;
        let layer = v
            .get("layer_id")
            .and_then(Value::as_str)
            .context("rex session.new_layer named no layer")?;
        self.layer = Some(layer.to_owned());
        Ok(())
    }
}

impl PeekHost for RexPeek {
    fn open(&mut self) -> Result<(), String> {
        self.try_open().map_err(|e| {
            self.close();
            format!("{e:#}")
        })
    }

    fn show(&mut self, spot: Option<&Spot>) -> Result<(), String> {
        write_whole(&self.file, &order_json(std::process::id(), spot)).map_err(|e| format!("{e:#}"))
    }

    fn close(&mut self) {
        if let Some(layer) = self.layer.take() {
            let args = json!({ "session_id": self.session, "layer_id": layer }).to_string();
            let _ = SystemRunner.stdout(
                "rex",
                &[
                    "api",
                    "call",
                    "-s",
                    &self.session,
                    "session.close_layer",
                    &args,
                ],
            );
        }
        let _ = std::fs::remove_file(&self.file);
    }
}

/// Why zellij has no float: its floating panes take focus when they open.
pub(crate) const ZELLIJ_WHY: &str = "zellij's floating panes take focus when they open, and the \
     preview must leave it on the nav: use tmux or Rex, or the phone layout (--full)";

/// Why there is no float off a multiplexer.
pub(crate) const NO_MUX_WHY: &str =
    "not inside tmux or Rex: the preview opens beside the nav in one";

#[cfg(test)]
mod tests {
    use super::*;

    /// A pane opened for the user's command gets the home, state and config, never
    /// the daemon that opened the nav; one running tde gets that too.
    #[test]
    fn only_a_pane_running_tde_gets_the_daemon() {
        let var = |k: &str| match k {
            "TDE_SOCKET" => Some("/path/to/run/tde.sock".to_owned()),
            "TDE_STATE_DIR" => Some("/path/to/state".to_owned()),
            _ => None,
        };
        assert_eq!(
            passed_on_args_from(true, var),
            [
                "-e",
                "TDE_STATE_DIR=/path/to/state",
                "-e",
                "TDE_SOCKET=/path/to/run/tde.sock"
            ]
        );
        assert_eq!(
            passed_on_args_from(false, var),
            ["-e", "TDE_STATE_DIR=/path/to/state"]
        );
        let exe = std::env::current_exe().expect("exe").display().to_string();
        assert!(runs_tde(&[exe, "nav".to_owned()]));
        assert!(!runs_tde(&["cargo".to_owned(), "test".to_owned()]));
        assert!(!runs_tde(&[]));
    }

    fn spot(answer: Answer) -> Spot {
        Spot {
            pane: ItemId::new("pane:host-a:tmux/%3"),
            head: Head {
                kind: EntityKind::Agent,
                name: "web/claude".to_owned(),
                program: Some("claude".to_owned()),
                state: Some(State::Done),
                age: "5m".to_owned(),
                answer,
            },
        }
    }

    #[test]
    fn an_order_reads_back_as_it_was_written() {
        for a in [
            Answer::Said(Words {
                head: "Docs are synced. \"Three\" changed.".to_owned(),
                tail: Some("All 42 pass. Push it?".to_owned()),
            }),
            Answer::Said("short".into()),
            Answer::Asks(Some("Allow ./scripts/deploy.sh".to_owned())),
            Answer::Asks(None),
            Answer::Screen,
            Answer::Pending,
            Answer::Nothing,
        ] {
            let s = spot(a);
            assert_eq!(parse_order(&order_json(42, Some(&s))), Some((42, Some(s))));
        }
        assert_eq!(parse_order(&order_json(7, None)), Some((7, None)));
        assert_eq!(parse_order("{\"nav_pid\": 7"), None, "half a file");
    }

    /// An order without the agent's program (one a build before it wrote), or with
    /// it null, still reads: the header falls back to the kind's glyph.
    #[test]
    fn an_order_without_a_program_still_reads() {
        let s = spot(Answer::Screen);
        let written: Value = serde_json::from_str(&order_json(42, Some(&s))).expect("json");
        assert_eq!(written["spot"]["program"], "claude");
        let mut without = written.clone();
        without["spot"]
            .as_object_mut()
            .expect("an object")
            .remove("program");
        let mut null = written;
        null["spot"]["program"] = Value::Null;
        for v in [without, null] {
            let (pid, spot) = parse_order(&v.to_string()).expect("it reads");
            let spot = spot.expect("a spot");
            assert_eq!(pid, 42);
            assert_eq!(spot.head.program, None, "{v}");
            assert_eq!(spot.head.name, s.head.name);
            assert_eq!(spot.head.answer, Answer::Screen);
        }
    }

    fn geo(id: &str, left: u32, right: u32) -> Geo {
        Geo {
            id: id.to_owned(),
            left,
            right,
            top: 0,
            bottom: 29,
        }
    }

    #[test]
    fn the_float_splits_off_beside_the_nav_and_never_takes_focus() {
        // nav | work: the work pane's left half, next to the nav.
        let panes = [geo("%1", 0, 33), geo("%2", 35, 179)];
        assert_eq!(
            split_place(&panes, "%1", 34).expect("place"),
            ["split-window", "-h", "-b", "-d", "-l", "50%", "-t", "%2"]
        );
        // work | nav: the work pane's right half.
        let panes = [geo("%2", 0, 144), geo("%1", 146, 179)];
        assert_eq!(
            split_place(&panes, "%1", 34).expect("place"),
            ["split-window", "-h", "-d", "-l", "50%", "-t", "%2"]
        );
        // The nav alone: all but its own width.
        let panes = [geo("%1", 0, 129)];
        assert_eq!(
            split_place(&panes, "%1", 34).expect("place"),
            ["split-window", "-h", "-d", "-l", "95", "-t", "%1"]
        );
        // Too narrow for both.
        let e = split_place(&[geo("%1", 0, 49)], "%1", 34).expect_err("narrow");
        assert!(e.to_string().contains("needs 65"), "{e}");
        assert!(split_place(&panes, "%9", 34).is_err());
    }

    #[test]
    fn the_rex_layer_opens_without_focus() {
        let argv = ["tde".to_owned(), "nav".to_owned()];
        let v: Value = serde_json::from_str(&rex_float_layer(&argv, "s1")).expect("json");
        assert_eq!(v["focus"], json!(false));
        assert_eq!(v["session_id"], json!("s1"));
        assert_eq!(v["layout"]["block"]["options"]["command"], json!(argv));
    }

    #[test]
    fn the_follower_exits_once_its_order_file_is_gone() {
        let dir = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../target/peek-orders"
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("1.json");
        let mut o = Orders::new(path.clone());
        assert_eq!(o.next(), Order::Gone, "no file");
        write_whole(&path, &order_json(std::process::id(), None)).expect("write");
        assert_eq!(o.next(), Order::Keep);
        let s = spot(Answer::Screen);
        write_whole(&path, &order_json(std::process::id(), Some(&s))).expect("write");
        assert_eq!(o.next(), Order::Show(s));
        assert_eq!(o.next(), Order::Keep, "shown once");
        // The row went away: the follower clears it once, and reads its pane no more.
        write_whole(&path, &order_json(std::process::id(), None)).expect("write");
        assert_eq!(o.next(), Order::Clear);
        assert_eq!(o.next(), Order::Keep);
        // A nav that no longer runs: a child that has exited and been reaped.
        write_whole(&path, &order_json(gone_pid(), None)).expect("write");
        assert_eq!(o.next(), Order::Gone);
        assert!(!path.exists(), "the follower removes a dead nav's order");
        assert_eq!(o.next(), Order::Gone);
        let left: Vec<_> = std::fs::read_dir(&dir).expect("dir").collect();
        assert!(left.is_empty(), "no temp file left: {left:?}");
    }

    /// The pid of a child that has exited and been reaped: `kill(pid, 0)` answers
    /// `ESRCH` for it, the case `alive` is for. A pid the kernel reuses within the
    /// test is the only way it could run again.
    fn gone_pid() -> u32 {
        let mut child = std::process::Command::new(std::env::current_exe().expect("exe"))
            .arg("--list")
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("spawn");
        let pid = child.id();
        child.wait().expect("wait");
        pid
    }

    /// `alive` asks the kernel: this process runs, a reaped child does not, and a
    /// pid past `i32` is no process at all.
    #[test]
    fn alive_tells_a_running_process_from_a_gone_one() {
        assert!(alive(std::process::id()));
        #[cfg(unix)]
        {
            assert!(!alive(gone_pid()), "a reaped child answers ESRCH");
            assert!(!alive(u32::MAX), "past i32: no process");
        }
    }
}
