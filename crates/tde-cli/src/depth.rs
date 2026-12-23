//! How many colors this run draws with, decided once at start.
//!
//! 256 colors is the floor. Truecolor is optional and used when it is detected:
//! `--colors` wins; inside tmux the answer is what tmux says the client terminal
//! has (`#{client_termfeatures}` naming `RGB`), because `COLORTERM` does not survive
//! SSH or `sudo`; anywhere else, or when tmux cannot be asked, it is `COLORTERM`.
//!
//! A bare `TERM` of `screen` or `tmux` draws at 256 like any other, but earns one
//! warning on stderr, before the TUI takes the screen: tmux with that `TERM` is
//! usually a missing `default-terminal`.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use tde_core::{Background, BackgroundSetting, BackgroundSource, ColorDepth};

use crate::ColorsArg;

/// How long tmux gets to answer. It is a local socket: a hang means a dead server.
const TMUX_TIMEOUT: Duration = Duration::from_millis(500);

/// What this run resolved, set by [`init`].
static DEPTH: OnceLock<ColorDepth> = OnceLock::new();

/// Where the depth came from, set with [`DEPTH`].
static DEPTH_SOURCE: OnceLock<DepthSource> = OnceLock::new();

/// The background `auto` resolved to this run, set by [`background`].
static BACKGROUND: OnceLock<(Option<Background>, BackgroundSource)> = OnceLock::new();

/// Resolve the depth for this run, once, and warn about a bare `TERM`. Call it
/// before a TUI starts. A second call changes nothing.
pub(crate) fn init(colors: Option<ColorsArg>) -> ColorDepth {
    settle(colors, true, true)
}

/// [`init`] without the warning: for a surface that is not the main TUI (the
/// follower, the which-key menu), where one line of stderr per run is noise.
pub(crate) fn init_quiet(colors: Option<ColorsArg>) -> ColorDepth {
    settle(colors, false, true)
}

/// [`init_quiet`] that never asks tmux: for `tde status`, which a status bar runs on
/// every refresh and must not spawn `tmux display-message` each time. Inside tmux it
/// reads `--colors` and `COLORTERM` only.
pub(crate) fn init_status(colors: Option<ColorsArg>) -> ColorDepth {
    settle(colors, false, false)
}

fn settle(colors: Option<ColorsArg>, warn: bool, ask: bool) -> ColorDepth {
    *DEPTH.get_or_init(|| {
        let env = |k: &str| std::env::var(k).ok();
        let (depth, source, warning) =
            resolve_with_source(colors, env, || ask.then(tmux_client_features).flatten());
        let _ = DEPTH_SOURCE.set(source);
        if let Some(w) = warning.filter(|_| warn) {
            eprintln!("{w}");
        }
        depth
    })
}

/// What decided the depth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DepthSource {
    /// `--colors`.
    Flag,
    /// What tmux says the client terminal has (`#{client_termfeatures}`).
    Tmux,
    /// `COLORTERM`.
    Colorterm,
    /// Nothing said truecolor: the 256-color floor.
    Floor,
}

impl DepthSource {
    /// Why the run draws at `depth`, in words for `tde theme --check`.
    pub(crate) const fn why(self, depth: ColorDepth) -> &'static str {
        match (self, depth) {
            (Self::Flag, _) => "--colors",
            (Self::Tmux, ColorDepth::TrueColor) => "tmux reports RGB for this client",
            (Self::Tmux, ColorDepth::Indexed256) => "tmux reports no RGB for this client",
            (Self::Colorterm, _) => "COLORTERM",
            (Self::Floor, _) => "no --colors, tmux RGB or COLORTERM=truecolor: the 256-color floor",
        }
    }
}

/// What this run resolved and why, once [`init`] (or a sibling) has run; else what
/// resolving now says.
pub(crate) fn depth_why(colors: Option<ColorsArg>) -> (ColorDepth, DepthSource) {
    let depth = settle(colors, false, true);
    let source = DEPTH_SOURCE.get().copied().unwrap_or(DepthSource::Floor);
    (depth, source)
}

/// The depth, and the warning to print, from `colors`, the environment `env` and a
/// way to ask tmux (`ask_tmux`, called only inside tmux and only without `--colors`).
#[cfg(test)]
pub(crate) fn resolve(
    colors: Option<ColorsArg>,
    env: impl Fn(&str) -> Option<String>,
    ask_tmux: impl FnOnce() -> Option<String>,
) -> (ColorDepth, Option<String>) {
    let (depth, _, warning) = resolve_with_source(colors, env, ask_tmux);
    (depth, warning)
}

/// [`resolve`], and what decided the depth.
pub(crate) fn resolve_with_source(
    colors: Option<ColorsArg>,
    env: impl Fn(&str) -> Option<String>,
    ask_tmux: impl FnOnce() -> Option<String>,
) -> (ColorDepth, DepthSource, Option<String>) {
    if let Some(c) = colors {
        return (c.into(), DepthSource::Flag, None);
    }
    let from_colorterm = || {
        let depth = ColorDepth::detect(&env);
        let source = if depth == ColorDepth::TrueColor {
            DepthSource::Colorterm
        } else {
            DepthSource::Floor
        };
        (depth, source)
    };
    let (depth, source) = if env("TMUX").is_some_and(|t| !t.is_empty()) {
        match ask_tmux() {
            Some(features) => (ColorDepth::from_tmux_features(&features), DepthSource::Tmux),
            None => from_colorterm(),
        }
    } else {
        from_colorterm()
    };
    let warning = env("TERM")
        .filter(|t| ColorDepth::is_bare_multiplexer_term(t))
        .map(|t| bare_term_warning(&t));
    (depth, source, warning)
}

fn bare_term_warning(term: &str) -> String {
    format!(
        "tde: warning: TERM={term} names no 256-color support; drawing at 256 colors anyway. \
         In tmux, set `set -g default-terminal tmux-256color` in tmux.conf \
         (outside tmux, use a 256-color TERM such as xterm-256color)"
    )
}

/// The terminal's background for `setting` (`theme.background`): `dark` and
/// `light` as they say, every call (a configure preview of a draft config may name
/// another than the file); `auto` from the environment (`COLORFGBG`, else dark
/// inside tmux and the terminal's own foreground outside it), read once a run
/// ([`BackgroundSetting::resolve`]).
pub(crate) fn background(setting: BackgroundSetting) -> Option<Background> {
    background_why(setting).0
}

/// [`background`], with where it came from: what `tde theme --check` reports, so
/// it lints the background the surfaces draw for, found the same way.
pub(crate) fn background_why(setting: BackgroundSetting) -> (Option<Background>, BackgroundSource) {
    background_with(setting, || {
        *BACKGROUND.get_or_init(|| BackgroundSetting::Auto.resolve_why(|k| std::env::var(k).ok()))
    })
}

/// [`background_why`], with `auto`'s answer from `auto`, asked only for `auto`.
fn background_with(
    setting: BackgroundSetting,
    auto: impl FnOnce() -> (Option<Background>, BackgroundSource),
) -> (Option<Background>, BackgroundSource) {
    match setting {
        BackgroundSetting::Auto => auto(),
        explicit => explicit.resolve_why(|_| None),
    }
}

/// `#{client_termfeatures}` of the tmux client this process runs in, or `None` when
/// tmux cannot be asked: not installed, a dead server, no client, or too slow.
fn tmux_client_features() -> Option<String> {
    ask_tmux(Command::new("tmux"), None)
}

/// Ask the tmux that `tmux` (with whatever server flags it carries) reaches, about
/// the client of `target` (default: the one this process runs in).
fn ask_tmux(mut tmux: Command, target: Option<&str>) -> Option<String> {
    tmux.args(["display-message", "-p"]);
    if let Some(t) = target {
        tmux.args(["-t", t]);
    }
    tmux.arg("#{client_termfeatures}");
    run_bounded(tmux, TMUX_TIMEOUT)
}

/// Run `cmd` and return its trimmed stdout, or `None` when it fails to start, exits
/// non-zero, prints nothing, or outlives `timeout` (it is then killed).
pub(crate) fn run_bounded(mut cmd: Command, timeout: Duration) -> Option<String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    if !status.success() {
        return None;
    }
    let mut out = String::new();
    child.stdout.take()?.read_to_string(&mut out).ok()?;
    let out = out.trim();
    (!out.is_empty()).then(|| out.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    fn never() -> Option<String> {
        panic!("tmux must not be asked");
    }

    /// An explicit `dark` or `light` is never cached: a later call with another
    /// setting (a configure preview of a draft) gets its own answer, and only `auto`
    /// reads the environment.
    #[test]
    fn only_auto_reads_the_cached_environment() {
        let auto = || (Some(Background::Dark), BackgroundSource::TmuxFallback);
        assert_eq!(
            background_with(BackgroundSetting::Light, || panic!("not asked")),
            (Some(Background::Light), BackgroundSource::Setting)
        );
        assert_eq!(
            background_with(BackgroundSetting::Dark, || panic!("not asked")),
            (Some(Background::Dark), BackgroundSource::Setting)
        );
        assert_eq!(
            background_with(BackgroundSetting::Auto, auto),
            (Some(Background::Dark), BackgroundSource::TmuxFallback)
        );
        // The process-wide one: after `auto` settled, `light` is still light.
        let first = background(BackgroundSetting::Auto);
        assert_eq!(
            background(BackgroundSetting::Light),
            Some(Background::Light)
        );
        assert_eq!(background(BackgroundSetting::Dark), Some(Background::Dark));
        assert_eq!(background(BackgroundSetting::Auto), first);
    }

    #[test]
    fn bare_term_resolves_to_256_and_xterm_too() {
        for term in ["tmux", "screen", "xterm", "linux", "vt100"] {
            let (d, _) = resolve(None, env(&[("TERM", term)]), never);
            assert_eq!(d, ColorDepth::Indexed256, "{term}");
        }
    }

    #[test]
    fn outside_tmux_colorterm_decides() {
        let (d, w) = resolve(
            None,
            env(&[("TERM", "xterm-256color"), ("COLORTERM", "truecolor")]),
            never,
        );
        assert_eq!((d, w), (ColorDepth::TrueColor, None));
    }

    #[test]
    fn inside_tmux_the_client_features_decide_over_colorterm() {
        let vars = [("TMUX", "/private/sock,1,0"), ("COLORTERM", "truecolor")];
        let (d, _) = resolve(None, env(&vars), || Some("256,bpaste".to_owned()));
        assert_eq!(d, ColorDepth::Indexed256, "tmux says no RGB");
        let vars = [("TMUX", "/private/sock,1,0")];
        let (d, _) = resolve(None, env(&vars), || Some("256,RGB".to_owned()));
        assert_eq!(d, ColorDepth::TrueColor, "RGB despite no COLORTERM (SSH)");
    }

    #[test]
    fn inside_tmux_a_failed_query_falls_back_to_colorterm() {
        let vars = [("TMUX", "/private/sock,1,0"), ("COLORTERM", "24bit")];
        let (d, _) = resolve(None, env(&vars), || None);
        assert_eq!(d, ColorDepth::TrueColor);
        let vars = [("TMUX", "/private/sock,1,0")];
        let (d, _) = resolve(None, env(&vars), || None);
        assert_eq!(d, ColorDepth::Indexed256);
    }

    #[test]
    fn colors_flag_wins_and_asks_nothing() {
        let vars = [("TMUX", "/private/sock,1,0"), ("TERM", "screen")];
        let (d, w) = resolve(Some(ColorsArg::Indexed256), env(&vars), never);
        assert_eq!((d, w), (ColorDepth::Indexed256, None));
        let (d, _) = resolve(Some(ColorsArg::TrueColor), env(&vars), never);
        assert_eq!(d, ColorDepth::TrueColor);
    }

    #[test]
    fn a_bare_screen_or_tmux_term_warns_with_the_fix() {
        for term in ["screen", "tmux"] {
            let (_, w) = resolve(None, env(&[("TERM", term)]), never);
            let w = w.expect(term);
            assert!(w.contains("default-terminal tmux-256color"), "{w}");
            assert!(w.contains(&format!("TERM={term}")), "{w}");
        }
        for term in [
            "tmux-256color",
            "screen-256color",
            "xterm",
            "xterm-256color",
        ] {
            let (_, w) = resolve(None, env(&[("TERM", term)]), never);
            assert_eq!(w, None, "{term}");
        }
    }

    #[test]
    fn run_bounded_kills_a_slow_command_and_reports_failures_as_none() {
        let mut sleepy = Command::new("sleep");
        sleepy.arg("5");
        let start = Instant::now();
        assert_eq!(run_bounded(sleepy, Duration::from_millis(100)), None);
        assert!(start.elapsed() < Duration::from_secs(2));
        assert_eq!(
            run_bounded(Command::new("/nonexistent/tde-test"), TMUX_TIMEOUT),
            None
        );
        let mut echo = Command::new("echo");
        echo.arg("256,RGB");
        assert_eq!(
            run_bounded(echo, Duration::from_secs(2)).as_deref(),
            Some("256,RGB")
        );
    }

    /// A private `-L` socket in a scratch dir: a client attached through a pty
    /// whose `terminal-features` name RGB reads as truecolor; the same session
    /// with no client attached, or no server at all, gives `None` (fall back).
    #[test]
    fn a_real_tmux_on_a_private_socket_answers_with_the_client_features() {
        let have = |p: &str| {
            Command::new(p)
                .arg("-V")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok()
        };
        if !have("tmux") || Command::new("script").arg("--version").output().is_err() {
            eprintln!("skipped: tmux or script is missing");
            return;
        }
        let dir = std::env::temp_dir().join(format!("tde-depth-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let sock = format!("tde-depth-{}", std::process::id());
        // Cleans up on every exit, a failed assert included.
        struct Cleanup<'a> {
            sock: &'a str,
            dir: &'a std::path::Path,
            client: Option<std::process::Child>,
        }
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                let _ = Command::new("tmux")
                    .args(["-L", self.sock, "-f", "/dev/null", "kill-server"])
                    .env("HOME", self.dir)
                    .env("TMUX_TMPDIR", self.dir)
                    .env_remove("TMUX")
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                if let Some(c) = self.client.as_mut() {
                    let _ = c.kill();
                    let _ = c.wait();
                }
                let _ = std::fs::remove_dir_all(self.dir);
            }
        }
        let mut cleanup = Cleanup {
            sock: &sock,
            dir: &dir,
            client: None,
        };
        let tmux = || {
            let mut c = Command::new("tmux");
            c.args(["-L", &sock, "-f", "/dev/null"])
                .env("HOME", &dir)
                .env("TMUX_TMPDIR", &dir)
                .env_remove("TMUX");
            c
        };
        let run = |args: &[&str]| {
            let st = tmux()
                .args(args)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .expect("tmux");
            assert!(st.success(), "tmux {args:?}");
        };

        // No server yet.
        assert_eq!(ask_tmux(tmux(), None), None);

        run(&["new-session", "-d", "-s", "a", "sleep 60"]);
        // A server and a session but no client: nothing to read, so fall back.
        assert_eq!(ask_tmux(tmux(), Some("a")), None);

        run(&["set", "-s", "terminal-features", "xterm*:RGB"]);
        let attach = format!("tmux -L {sock} -f /dev/null attach -t a");
        let client = Command::new("script")
            .args(["-qec", &attach, "/dev/null"])
            .env("TERM", "xterm-256color")
            .env("HOME", &dir)
            .env("TMUX_TMPDIR", &dir)
            .env_remove("TMUX")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("script");
        cleanup.client = Some(client);
        let mut features = None;
        for _ in 0..100 {
            features = ask_tmux(tmux(), Some("a"));
            if features.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let features = features.expect("a client attached");
        assert_eq!(
            ColorDepth::from_tmux_features(&features),
            ColorDepth::TrueColor
        );
    }

    /// `text` with each `#[cfg(test)]` item (a `mod tests { .. }`, a single fn, a
    /// `use`) blanked, line breaks kept so line numbers hold. Only the item after the
    /// attribute goes: production code after a mid-file test item stays.
    fn without_test_items(text: &str) -> String {
        let mut out = String::new();
        let mut rest = text;
        while let Some(at) = rest.find("#[cfg(test)]") {
            out.push_str(&rest[..at]);
            let after = &rest[at + "#[cfg(test)]".len()..];
            let end = match after.find(['{', ';']) {
                Some(i) if after.as_bytes()[i] == b';' => i + 1,
                Some(i) => {
                    let mut depth = 0usize;
                    let mut end = after.len();
                    for (j, c) in after[i..].char_indices() {
                        match c {
                            '{' => depth += 1,
                            '}' => {
                                depth -= 1;
                                if depth == 0 {
                                    end = i + j + 1;
                                    break;
                                }
                            }
                            _ => {}
                        }
                    }
                    end
                }
                None => after.len(),
            };
            let skipped = &rest[at..at + "#[cfg(test)]".len() + end];
            out.extend(skipped.chars().filter(|c| *c == '\n'));
            rest = &rest[at + "#[cfg(test)]".len() + end..];
        }
        out.push_str(rest);
        out
    }

    #[test]
    fn test_items_are_blanked_and_production_code_after_them_stays() {
        let src = "fn a() {}\n#[cfg(test)]\nmod tests {\n    fn t() { let _ = \"{}\"; }\n}\nfn prod() { Theme::from_config(x); }\n#[cfg(test)]\nuse x::y;\nfn more() {}\n";
        let out = without_test_items(src);
        assert_eq!(
            out.lines().count(),
            src.lines().count(),
            "line numbers hold"
        );
        assert!(out.contains("fn prod()"), "{out}");
        assert!(out.contains("fn more()"), "{out}");
        assert!(
            !out.contains("mod tests") && !out.contains("use x::y"),
            "{out}"
        );
    }

    /// A surface that builds its theme must apply the depth rule (hex colors to
    /// slots at 256), so none calls `Theme::from_config` bare. It goes through
    /// `terminal_theme`, or maps with `.for_depth(` in the same expression. The one
    /// exception is `tde theme`, the lint and the listing, which read the config's
    /// own colors against a palette, not what a terminal draws. An exception that no
    /// longer matches fails the test: it is stale.
    #[test]
    fn no_surface_builds_a_theme_without_the_depth_rule() {
        const EXCEPTIONS: [(&str, &str); 1] = [(
            "main.rs",
            "Theme::from_config_on(&config.theme, Some(drawn.unwrap_or(own)))",
        )];
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut bare = Vec::new();
        let mut used = [false; EXCEPTIONS.len()];
        for entry in std::fs::read_dir(&src).expect("src") {
            let path = entry.expect("entry").path();
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let name = path
                .file_name()
                .expect("name")
                .to_string_lossy()
                .into_owned();
            let text = std::fs::read_to_string(&path).expect("read");
            // Production code only: tests may build a bare theme.
            let code = without_test_items(&text);
            let lines: Vec<&str> = code.lines().collect();
            for (n, line) in lines.iter().enumerate() {
                // Both constructors: `from_config` knows no background, so a
                // surface must take `from_config_on` through `terminal_theme`.
                if !line.contains("Theme::from_config") {
                    continue;
                }
                let window = lines[n..lines.len().min(n + 3)].join(" ");
                let exception = EXCEPTIONS
                    .iter()
                    .position(|(f, l)| *f == name && line.trim() == *l);
                if let Some(i) = exception {
                    used[i] = true;
                } else if !window.contains(".for_depth(")
                    || !line.contains("Theme::from_config_on(")
                {
                    bare.push(format!("{name}:{}", n + 1));
                }
            }
        }
        assert!(
            bare.is_empty(),
            "Theme::from_config without .for_depth (use terminal_theme): {bare:?}"
        );
        assert!(
            used.iter().all(|u| *u),
            "a named exception no longer matches: {EXCEPTIONS:?} used {used:?}"
        );
    }

    #[test]
    fn the_depth_says_what_decided_it() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        let never = || -> Option<String> { panic!("tmux is not asked") };
        let src = |colors, e, ask: Option<&'static str>| {
            let (d, s, _) = resolve_with_source(colors, e, || ask.map(str::to_owned));
            (d, s)
        };
        assert_eq!(
            resolve_with_source(Some(ColorsArg::Indexed256), env(&[]), never).1,
            DepthSource::Flag
        );
        assert_eq!(
            src(None, env(&[("COLORTERM", "truecolor")]), None),
            (ColorDepth::TrueColor, DepthSource::Colorterm)
        );
        assert_eq!(
            src(None, env(&[]), None),
            (ColorDepth::Indexed256, DepthSource::Floor)
        );
        let tmux = &[("TMUX", "/tmp/sock,1,0")];
        assert_eq!(
            src(None, env(tmux), Some("256,RGB")),
            (ColorDepth::TrueColor, DepthSource::Tmux)
        );
        assert_eq!(
            src(None, env(tmux), Some("256,bpaste")),
            (ColorDepth::Indexed256, DepthSource::Tmux)
        );
        // Inside tmux that cannot be asked, COLORTERM decides.
        assert_eq!(
            src(None, env(&[("TMUX", "x"), ("COLORTERM", "24bit")]), None),
            (ColorDepth::TrueColor, DepthSource::Colorterm)
        );
        for (source, depth, words) in [
            (DepthSource::Flag, ColorDepth::Indexed256, "--colors"),
            (DepthSource::Tmux, ColorDepth::TrueColor, "tmux reports RGB"),
            (
                DepthSource::Tmux,
                ColorDepth::Indexed256,
                "tmux reports no RGB",
            ),
            (DepthSource::Colorterm, ColorDepth::TrueColor, "COLORTERM"),
            (
                DepthSource::Floor,
                ColorDepth::Indexed256,
                "256-color floor",
            ),
        ] {
            assert!(source.why(depth).contains(words), "{source:?}");
        }
    }
}
