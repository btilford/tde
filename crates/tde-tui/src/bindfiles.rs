//! Multiplexer bind files, read for `tde keys --check` and written as text by
//! `tde keys export` (decisions 20 and 27). tde never writes these files: dotfiles
//! holds the bind lines.
//!
//! The parsers are best effort. They read `bind-key` and `set -g prefix` from
//! `.tmux.conf` (and the files its `source-file` lines name, see [`read_tmux`]), and
//! `rex.bind("...")` with a literal key from `keys.lua`. A binding they cannot read
//! (a key built at run time, a mode) is listed as skipped, never guessed.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::keys::{Binding, Key, KeyError, Keymap, format_keys};

/// A key a multiplexer binds without its prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootBind {
    /// The key.
    pub key: Key,
    /// The line as written.
    pub text: String,
    /// The 1-based line number.
    pub line: usize,
    /// The file a `source-file` line read it from; `None` for the file itself.
    pub file: Option<String>,
}

/// A line tde did not check: the file it is in (`None` for the bind file itself),
/// its 1-based line number (0 for a live binding) and the line as written, or why.
pub type Skipped = (Option<String>, usize, String);

/// What one bind file binds, as far as tde can tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MuxBinds {
    /// `tmux` or `rex`.
    pub mux: &'static str,
    /// The prefix keys (tmux's `prefix` and `prefix2`).
    pub prefix: Vec<Key>,
    /// Keys bound with no prefix.
    pub root: Vec<RootBind>,
    /// Lines that bind something tde could not read, or a `source-file` it did not
    /// follow.
    pub skipped: Vec<Skipped>,
    /// Read from the running multiplexer rather than a file (decision 57).
    pub live: bool,
    /// The prefix table as it stands after the file (or live): what each key after
    /// the prefix runs now. For tmux a file starts from tmux's own defaults.
    pub table: Vec<PrefixBind>,
}

/// Where a prefix-table binding comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindSource {
    /// A line of the bind file, 1-based.
    Line(usize),
    /// A line of a file that the bind file reads with `source-file`: that file as
    /// shown, and the 1-based line.
    Sourced(String, usize),
    /// tmux's built-in default prefix table ([`TMUX_DEFAULT_PREFIX`]).
    Default,
    /// The running multiplexer.
    Live,
}

/// A key bound in the multiplexer's prefix table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrefixBind {
    /// tmux: the one key after the prefix. Rex: the whole sequence, prefix first,
    /// as `ctrl+b>c` is written.
    pub keys: Vec<Key>,
    /// What holds the key: the line as written, tmux's note for a default, or the
    /// live command.
    pub text: String,
    /// Where it comes from.
    pub source: BindSource,
    /// What the line does as tde, when its command is one `tde keys export` prints
    /// ([`tmux_sig`], [`rex_sig`]). It is the binding the export asks for, and so no
    /// collision, only while the current export binds the same on the same keys
    /// ([`Exports::own`]); otherwise it is a stale tde binding.
    pub tde: Option<String>,
}

/// tmux's built-in prefix table, the keys tde can bind, with tmux's own note for
/// each: from tmux 3.8, `tmux -f /dev/null list-keys -N -T prefix` on a fresh
/// server. Keys tde has no notation for (`DC`, `S-Up`, `M-Up`, `C-Up` ...) are left
/// out, since no tde key can collide with them. A newer tmux may add keys.
pub const TMUX_DEFAULT_PREFIX: &[(&str, &str)] = &[
    ("Tab", "Switch to a window"),
    ("Space", "Select next layout"),
    ("!", "Break pane to a new window"),
    ("\"", "Split window vertically"),
    ("#", "List all paste buffers"),
    ("$", "Rename current session"),
    ("%", "Split window horizontally"),
    ("&", "Kill current window"),
    ("'", "Prompt for window index to select"),
    ("(", "Switch to previous client"),
    (")", "Switch to next client"),
    ("*", "New floating pane"),
    (",", "Rename current window"),
    ("-", "Delete the most recent paste buffer"),
    (".", "Move the current window"),
    ("/", "Describe key binding"),
    ("0", "Select window 0"),
    ("1", "Select window 1"),
    ("2", "Select window 2"),
    ("3", "Select window 3"),
    ("4", "Select window 4"),
    ("5", "Select window 5"),
    ("6", "Select window 6"),
    ("7", "Select window 7"),
    ("8", "Select window 8"),
    ("9", "Select window 9"),
    (":", "Prompt for a command"),
    (";", "Move to the previously active pane"),
    ("<", "Display window menu"),
    ("=", "Choose a paste buffer from a list"),
    (">", "Display pane menu"),
    ("?", "List key bindings"),
    ("@", "Toggle pane between floating and tiled"),
    ("C", "Customize options"),
    ("D", "Choose and detach a client from a list"),
    ("E", "Spread panes out evenly"),
    ("L", "Switch to the last client"),
    ("M", "Clear the marked pane"),
    ("T", "Change the pane title"),
    ("[", "Enter copy mode"),
    ("]", "Paste the most recent paste buffer"),
    ("c", "Create a new window"),
    ("d", "Detach the current client"),
    ("f", "Search for a pane"),
    ("g", "Move a floating pane"),
    ("i", "Display window information"),
    ("l", "Select the previously current window"),
    ("m", "Toggle the marked pane"),
    ("n", "Select the next window"),
    ("o", "Select the next pane"),
    ("p", "Select the previous window"),
    ("q", "Display pane numbers"),
    ("r", "Redraw the current client"),
    ("s", "Choose a session from a list"),
    ("t", "Show a clock"),
    ("w", "Choose a window from a list"),
    ("x", "Kill the active pane"),
    ("z", "Zoom the active pane"),
    ("{", "Swap the active pane with the pane above"),
    ("}", "Swap the active pane with the pane below"),
    ("~", "Show messages"),
    ("PPage", "Enter copy mode and scroll up"),
    ("BTab", "Switch to a session"),
    ("Up", "Select the pane above the active pane"),
    ("Down", "Select the pane below the active pane"),
    ("Left", "Select the pane to the left of the active pane"),
    ("Right", "Select the pane to the right of the active pane"),
    ("M-1", "Set the even-horizontal layout"),
    ("M-2", "Set the even-vertical layout"),
    ("M-3", "Set the main-horizontal layout"),
    ("M-4", "Set the main-vertical layout"),
    ("M-5", "Select the tiled layout"),
    ("M-6", "Set the main-horizontal-mirrored layout"),
    ("M-7", "Set the main-vertical-mirrored layout"),
    ("M-n", "Select the next window with an alert"),
    ("M-o", "Rotate through the panes in reverse"),
    ("M-p", "Select the previous window with an alert"),
    ("C-b", "Send the prefix key"),
    ("C-o", "Rotate through the panes"),
    ("C-z", "Suspend the current client"),
];

/// What a tmux command does as tde, when it is one `tde keys export tmux` prints:
/// the tde command it runs without the client (`portal --view repos`, `nav
/// --toggle`), or `table tde-jump` for one that opens a key table the export
/// defines. `None` for any other command. The same bind reads the same whether it
/// comes from the rc file or from `tmux list-keys`, which quotes it its own way.
fn tmux_sig(cmd: &str) -> Option<String> {
    if let Some(at) = cmd.find("switch-client -T tde-") {
        let table: String = cmd[at + "switch-client -T ".len()..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        return Some(format!("table {table}"));
    }
    // The popup's title (`'tde · portal'`) comes before the command it runs.
    let at = [
        "tde portal",
        "tde jump",
        "tde nav",
        "tde cmd",
        "tde dash",
        "tde context",
        "tde keys",
    ]
    .iter()
    .filter_map(|t| cmd.find(t))
    .min()?;
    let rest = &cmd[at + "tde ".len()..];
    let end = rest.find(['\'', '"', '\\', ';']).unwrap_or(rest.len());
    let words: Vec<&str> = rest[..end]
        .split_whitespace()
        .take_while(|w| *w != "--client")
        .collect();
    Some(words.join(" "))
}

/// What a Rex action does as tde: the action itself when it is one `tde keys export
/// rex` names (`tde_portal`, `tde_jump_a`, `tde_nav` ...).
fn rex_sig(action: &str) -> Option<String> {
    action.starts_with("tde_").then(|| action.to_owned())
}

/// Bind `b` in `table`, replacing what held the same keys: the newest bind wins,
/// in tmux and in Rex.
fn upsert(table: &mut Vec<PrefixBind>, b: PrefixBind) {
    table.retain(|t| t.keys != b.keys);
    table.push(b);
}

/// tmux's default prefix table, before any rc file line.
fn tmux_defaults() -> Vec<PrefixBind> {
    TMUX_DEFAULT_PREFIX
        .iter()
        .filter_map(|(k, note)| {
            Some(PrefixBind {
                keys: vec![tmux_key(k)?],
                text: (*note).to_owned(),
                source: BindSource::Default,
                tde: None,
            })
        })
        .collect()
}

/// Split a tmux command line into words, honouring quotes and stopping at `#`.
fn words(line: &str) -> Vec<String> {
    words_quoted(line).into_iter().map(|(w, _)| w).collect()
}

/// [`words`], each with whether any of it was single-quoted: tmux expands `~` and
/// `$HOME` in a word only outside single quotes.
fn words_quoted(line: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    let mut single = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                started = true;
                single |= c == '\'';
            }
            (None, '\\') => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                    started = true;
                }
            }
            (None, '#') if !started && cur.is_empty() => break,
            (None, c) if c.is_whitespace() => {
                if started || !cur.is_empty() {
                    out.push((std::mem::take(&mut cur), single));
                    started = false;
                    single = false;
                }
            }
            (None, c) => {
                cur.push(c);
                started = true;
            }
        }
    }
    if started || !cur.is_empty() {
        out.push((cur, single));
    }
    out
}

/// A key in tmux's notation (`C-k`, `M-x`, `Escape`, `BTab`, `a`).
pub fn tmux_key(s: &str) -> Option<Key> {
    let named = [
        ("Escape", Key::Esc),
        ("Enter", Key::Enter),
        ("Tab", Key::Tab),
        ("BTab", Key::BackTab),
        ("BSpace", Key::Backspace),
        ("Space", Key::Char(' ')),
        ("Up", Key::Up),
        ("Down", Key::Down),
        ("Left", Key::Left),
        ("Right", Key::Right),
        ("PPage", Key::PageUp),
        ("PageUp", Key::PageUp),
        ("NPage", Key::PageDown),
        ("PageDown", Key::PageDown),
        ("Home", Key::Home),
        ("End", Key::End),
    ];
    if let Some((_, k)) = named.iter().find(|(n, _)| n.eq_ignore_ascii_case(s)) {
        return Some(*k);
    }
    if let Some(n) = s
        .strip_prefix(['F', 'f'])
        .and_then(|n| n.parse::<u8>().ok())
    {
        return (1..=12).contains(&n).then_some(Key::F(n));
    }
    let one = |rest: &str| -> Option<char> {
        if rest.eq_ignore_ascii_case("space") {
            return Some(' ');
        }
        let mut cs = rest.chars();
        match (cs.next(), cs.next()) {
            (Some(c), None) => Some(c.to_ascii_lowercase()),
            _ => None,
        }
    };
    if s.chars().count() > 2 {
        if let Some(rest) = s.strip_prefix("C-") {
            return one(rest).map(Key::Ctrl);
        }
        if let Some(rest) = s.strip_prefix("M-") {
            return one(rest).map(Key::Alt);
        }
        return None;
    }
    if let Some(rest) = s.strip_prefix('^') {
        return one(rest).map(Key::Ctrl);
    }
    let mut cs = s.chars();
    match (cs.next(), cs.next()) {
        (Some(c), None) => Some(Key::Char(c)),
        _ => None,
    }
}

/// Read a `.tmux.conf` from its text. A `source-file` line is not followed, since
/// there is no file to resolve its path from: [`read_tmux`] follows them.
pub fn parse_tmux(text: &str) -> MuxBinds {
    let mut st = TmuxParse::new();
    // With no file to follow from, reading cannot fail.
    let _ = st.text(text, None, None);
    st.finish()
}

/// How deep `source-file` lines are followed: a file this many files down is listed
/// as not checked rather than read.
pub const SOURCE_DEPTH: usize = 16;

/// Read the `.tmux.conf` at `path`, following its `source-file [-q] <path>` lines in
/// place. `~` (or `$HOME`) outside single quotes is `home`. A relative path is
/// resolved from the directory of the file that sources it: a best guess, since
/// tmux itself resolves it from its working directory. `source-file -F
/// '#{d:current_file}/…'` means the same to both, and is followed. A file already
/// being read (a cycle) and one more than [`SOURCE_DEPTH`] files down are listed as
/// not checked. A missing file is an error, as it is to tmux, unless the line says
/// `-q`. A glob is expanded in the last part of the path only; a path with any other
/// `$VAR` or `#{format}`, and a `source-file` inside another command (`if-shell`),
/// are listed as not checked. Plugins (TPM) bind their keys when they run, so only
/// the live tables show them.
pub fn read_tmux(path: &Path, home: Option<&Path>) -> Result<MuxBinds, String> {
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    let mut st = TmuxParse::new();
    let mut follow = Follow {
        root: path.display().to_string(),
        home,
        stack: vec![std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())],
        // Absolute, so `#{d:current_file}` and relative paths never start from an
        // empty directory (`--tmux tmux.conf`) or join it twice.
        dirs: vec![dir_of(
            &std::path::absolute(path).unwrap_or_else(|_| path.to_owned()),
        )],
    };
    st.text(&text, None, Some(&mut follow))?;
    Ok(st.finish())
}

/// What `source-file` needs to resolve and follow a path.
struct Follow<'a> {
    /// The bind file itself, as shown in an error.
    root: String,
    /// `~` and `$HOME`.
    home: Option<&'a Path>,
    /// The files being read, outermost first, as canonical paths: a cycle check.
    stack: Vec<PathBuf>,
    /// The directory of each, for relative paths.
    dirs: Vec<PathBuf>,
}

/// The `source-file` line being followed: where it is, as written, and its `-q`.
#[derive(Clone, Copy)]
struct SourceLine<'a> {
    /// The file it is in, `None` for the bind file itself.
    file: Option<&'a str>,
    /// Its 1-based line.
    line: usize,
    /// The line as written.
    raw: &'a str,
    /// `-q`: a missing file is not an error.
    quiet: bool,
}

/// One `.tmux.conf` read in progress, across the files it sources.
struct TmuxParse {
    out: MuxBinds,
    prefix_set: bool,
}

impl TmuxParse {
    fn new() -> Self {
        Self {
            out: MuxBinds {
                mux: "tmux",
                prefix: Vec::new(),
                root: Vec::new(),
                skipped: Vec::new(),
                live: false,
                table: tmux_defaults(),
            },
            prefix_set: false,
        }
    }

    fn finish(mut self) -> MuxBinds {
        if !self.prefix_set && self.out.prefix.is_empty() {
            self.out.prefix.push(Key::Ctrl('b'));
        }
        self.out
    }

    /// Apply one file's lines in order. `file` is the file as shown, `None` for the
    /// bind file itself.
    fn text(
        &mut self,
        text: &str,
        file: Option<&str>,
        mut follow: Option<&mut Follow<'_>>,
    ) -> Result<(), String> {
        let at = |line: usize| match file {
            Some(f) => BindSource::Sourced(f.to_owned(), line),
            None => BindSource::Line(line),
        };
        let skip = |out: &mut MuxBinds, line: usize, why: String| {
            out.skipped.push((file.map(str::to_owned), line, why));
        };
        for (i, raw) in text.lines().enumerate() {
            let line = i + 1;
            let w = words(raw.trim());
            let Some(cmd) = w.first() else { continue };
            let out = &mut self.out;
            match cmd.as_str() {
                "set" | "set-option" => {
                    let mut it = w[1..].iter().skip_while(|a| a.starts_with('-'));
                    let (Some(opt), Some(val)) = (it.next(), it.next()) else {
                        continue;
                    };
                    if opt == "prefix" || opt == "prefix2" {
                        if opt == "prefix" {
                            self.prefix_set = true;
                            out.prefix.retain(|_| false);
                        }
                        match tmux_key(val) {
                            Some(k) => out.prefix.push(k),
                            None if val == "None" => {}
                            None => skip(out, line, raw.trim().to_owned()),
                        }
                    }
                }
                "bind" | "bind-key" => {
                    let mut table = "prefix".to_owned();
                    let mut key = None;
                    let mut args = w[1..].iter();
                    while let Some(a) = args.next() {
                        match a.as_str() {
                            // A flag cluster, `-n` or `-rn` or `-rT root`: `n` is the
                            // root table, and `T` and `N` take the next word.
                            f if f.starts_with('-') && f.len() > 1 => {
                                for c in f[1..].chars() {
                                    match c {
                                        'n' => table = "root".to_owned(),
                                        'T' => table = args.next().cloned().unwrap_or_default(),
                                        'N' => {
                                            args.next();
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            k => {
                                key = Some(k.to_owned());
                                break;
                            }
                        }
                    }
                    if table == "prefix" {
                        // A key tde has no notation for cannot be one tde binds.
                        if let Some(k) = key.as_deref().and_then(tmux_key) {
                            let cmd: Vec<&str> = args.map(String::as_str).collect();
                            upsert(
                                &mut out.table,
                                PrefixBind {
                                    keys: vec![k],
                                    text: raw.trim().to_owned(),
                                    source: at(line),
                                    tde: tmux_sig(&cmd.join(" ")),
                                },
                            );
                        }
                        continue;
                    }
                    if table != "root" {
                        continue;
                    }
                    match key.as_deref().and_then(tmux_key) {
                        Some(k) => out.root.push(RootBind {
                            key: k,
                            text: raw.trim().to_owned(),
                            line,
                            file: file.map(str::to_owned),
                        }),
                        None => skip(out, line, raw.trim().to_owned()),
                    }
                }
                "unbind" | "unbind-key" => {
                    let mut table = "prefix".to_owned();
                    let mut all = false;
                    let mut key = None;
                    let mut args = w[1..].iter();
                    while let Some(a) = args.next() {
                        match a.as_str() {
                            f if f.starts_with('-') && f.len() > 1 => {
                                for c in f[1..].chars() {
                                    match c {
                                        'a' => all = true,
                                        'n' => table = "root".to_owned(),
                                        'T' => table = args.next().cloned().unwrap_or_default(),
                                        _ => {}
                                    }
                                }
                            }
                            k => {
                                key = Some(k.to_owned());
                                break;
                            }
                        }
                    }
                    if table != "prefix" {
                        continue;
                    }
                    if all {
                        out.table.clear();
                    } else if let Some(k) = key.as_deref().and_then(tmux_key) {
                        out.table.retain(|t| t.keys != [k]);
                    }
                }
                "source" | "source-file" => {
                    let Some(f) = follow.as_deref_mut() else {
                        continue;
                    };
                    let mut quiet = false;
                    let mut format = false;
                    let mut paths = Vec::new();
                    let mut unread = None;
                    let wq = words_quoted(raw.trim());
                    let mut args = wq[1..].iter();
                    while let Some((a, single)) = args.next() {
                        match a.as_str() {
                            fl if fl.starts_with('-') && fl.len() > 1 && paths.is_empty() => {
                                for c in fl[1..].chars() {
                                    match c {
                                        'q' => quiet = true,
                                        // `-n` parses the file and runs nothing.
                                        'n' => unread = Some("-n runs nothing"),
                                        'F' => format = true,
                                        't' => {
                                            args.next();
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            p => paths.push((p.to_owned(), *single)),
                        }
                    }
                    if let Some(why) = unread {
                        skip(out, line, format!("{}: not followed, {why}", raw.trim()));
                        continue;
                    }
                    for (p, single) in paths {
                        let written = p.clone();
                        let p = if format {
                            // The one format tde expands: the sourcing file's directory,
                            // which tmux and tde agree on.
                            match p.strip_prefix("#{d:current_file}") {
                                Some(rest) => {
                                    let dir = f.dirs.last().cloned().unwrap_or_default();
                                    format!("{}{rest}", dir.display())
                                }
                                None => p,
                            }
                        } else {
                            p
                        };
                        // Any other format is one tde cannot expand, quoted or not: a
                        // single-quoted path skips the check in `resolve_source`.
                        if format && p.contains("#{") {
                            self.out.skipped.push((
                                file.map(str::to_owned),
                                line,
                                format!(
                                    "{}: not followed, tde cannot resolve {written}",
                                    raw.trim()
                                ),
                            ));
                            continue;
                        }
                        let at = SourceLine {
                            file,
                            line,
                            raw: raw.trim(),
                            quiet,
                        };
                        // Single quotes keep `~` as written, with `-F` or without.
                        self.source(&p, single, &at, f)?;
                    }
                }
                // A `source-file` that another command runs (`if-shell ... "source-file
                // x"`) depends on that command: not followed, and said so.
                c if follow.is_some()
                    && !matches!(c, "bind" | "bind-key")
                    && w[1..]
                        .iter()
                        .any(|a| a.contains("source-file") || a.starts_with("source ")) =>
                {
                    skip(
                        out,
                        line,
                        format!("{}: not followed, source-file inside {c}", raw.trim()),
                    );
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Follow one `source-file` path: resolve it, expand a glob, and read each
    /// file in place.
    fn source(
        &mut self,
        path: &str,
        literal: bool,
        at: &SourceLine<'_>,
        f: &mut Follow<'_>,
    ) -> Result<(), String> {
        let SourceLine {
            file,
            line,
            raw,
            quiet,
        } = *at;
        let skip = |out: &mut MuxBinds, why: String| {
            out.skipped.push((
                file.map(str::to_owned),
                line,
                format!("{raw}: not followed, {why}"),
            ));
        };
        let Some(resolved) = resolve_source(path, literal, f) else {
            skip(&mut self.out, format!("tde cannot resolve {path}"));
            return Ok(());
        };
        let files = match glob_last(&resolved) {
            Some(Ok(found)) => found,
            Some(Err(why)) => {
                skip(&mut self.out, why);
                return Ok(());
            }
            None => vec![resolved],
        };
        let shown = file.unwrap_or(&f.root).to_owned();
        if files.is_empty() && !quiet {
            return Err(format!(
                "{path}: no such file (source-file at {shown}:{line})"
            ));
        }
        for p in files {
            // The cycle and depth checks come first: a file not followed is not read.
            let canon = std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
            if f.stack.contains(&canon) {
                skip(&mut self.out, format!("{} is already being read", tidy(&p)));
                continue;
            }
            if f.stack.len() > SOURCE_DEPTH {
                skip(
                    &mut self.out,
                    format!("more than {SOURCE_DEPTH} files deep"),
                );
                continue;
            }
            let text = match std::fs::read_to_string(&p) {
                Ok(t) => t,
                Err(_) if quiet => continue,
                Err(e) => {
                    return Err(format!(
                        "reading {} (source-file at {shown}:{line}): {e}",
                        tidy(&p)
                    ));
                }
            };
            f.stack.push(canon);
            f.dirs.push(dir_of(&p));
            let shown = tidy(&p);
            let read = self.text(&text, Some(&shown), Some(&mut *f));
            f.stack.pop();
            f.dirs.pop();
            read?;
        }
        Ok(())
    }
}

/// The directory a file is in, `.` for a bare file name.
fn dir_of(p: &Path) -> PathBuf {
    match p.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_owned(),
        _ => PathBuf::from("."),
    }
}

/// A path as `--check` shows it: without `.` parts, so never `././picker.conf`.
fn tidy(p: &Path) -> String {
    let t: PathBuf = p
        .components()
        .filter(|c| !matches!(c, std::path::Component::CurDir))
        .collect();
    if t.as_os_str().is_empty() {
        ".".to_owned()
    } else {
        t.display().to_string()
    }
}

/// A `source-file` path as a file: `~` and `$HOME` expanded, and a relative path
/// joined to the directory of the file that sources it (tmux would use its working
/// directory; see [`read_tmux`]). A `literal` (single-quoted) path is taken as
/// written, as tmux takes it. `None` for a path tde cannot resolve: one with any
/// other variable or a `#{format}`, or `~` with no home.
fn resolve_source(path: &str, literal: bool, f: &Follow<'_>) -> Option<PathBuf> {
    if literal {
        let p = PathBuf::from(path);
        return Some(if p.is_absolute() {
            p
        } else {
            f.dirs.last().cloned().unwrap_or_default().join(p)
        });
    }
    let home_rest = ["~/", "$HOME/", "${HOME}/"]
        .iter()
        .find_map(|p| path.strip_prefix(p));
    let p = match home_rest {
        Some(rest) => f.home?.join(rest),
        None if path == "~" => return None,
        None => PathBuf::from(path),
    };
    let s = p.to_string_lossy();
    if s.contains('$') || s.contains("#{") || s.starts_with('~') {
        return None;
    }
    if p.is_absolute() {
        Some(p)
    } else {
        Some(f.dirs.last().cloned().unwrap_or_default().join(p))
    }
}

/// The files a glob in the last part of `path` matches, sorted as tmux's glob(3)
/// sorts them. `None` when the path has no glob; an error for a glob in a directory.
fn glob_last(path: &Path) -> Option<Result<Vec<PathBuf>, String>> {
    let is_glob = |s: &str| s.contains(['*', '?', '[']);
    let name = path.file_name()?.to_string_lossy().into_owned();
    let dir = path.parent().unwrap_or(Path::new(""));
    if is_glob(&dir.to_string_lossy()) {
        return Some(Err(format!(
            "tde expands a glob only in the file name: {}",
            path.display()
        )));
    }
    if !is_glob(&name) {
        return None;
    }
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(Result::ok)
                .filter(|e| wildcard(&name, &e.file_name().to_string_lossy()))
                .map(|e| e.path())
                .collect()
        })
        .unwrap_or_default();
    found.sort();
    Some(Ok(found))
}

/// Whether `name` matches a shell wildcard of `*`, `?` and `[...]` classes. A
/// leading `.` is matched only by a leading `.`, as in glob(3).
fn wildcard(pat: &str, name: &str) -> bool {
    fn go(p: &[char], n: &[char]) -> bool {
        match p.split_first() {
            None => n.is_empty(),
            Some(('*', rest)) => (0..=n.len()).any(|i| go(rest, &n[i..])),
            Some(('?', rest)) => !n.is_empty() && go(rest, &n[1..]),
            Some(('[', rest)) => {
                let Some(close) = rest.iter().skip(1).position(|c| *c == ']').map(|i| i + 1) else {
                    return n.first() == Some(&'[') && go(rest, &n[1..]);
                };
                let Some(c) = n.first() else { return false };
                let (neg, class) = match rest[..close].split_first() {
                    Some(('!' | '^', cl)) => (true, cl),
                    _ => (false, &rest[..close]),
                };
                let mut hit = false;
                let mut i = 0;
                while i < class.len() {
                    if i + 2 < class.len() && class[i + 1] == '-' {
                        hit |= (class[i]..=class[i + 2]).contains(c);
                        i += 3;
                    } else {
                        hit |= class[i] == *c;
                        i += 1;
                    }
                }
                hit != neg && go(&rest[close + 1..], &n[1..])
            }
            Some((c, rest)) => n.first() == Some(c) && go(rest, &n[1..]),
        }
    }
    let p: Vec<char> = pat.chars().collect();
    let n: Vec<char> = name.chars().collect();
    if n.first() == Some(&'.') && p.first() != Some(&'.') {
        return false;
    }
    go(&p, &n)
}

/// A key in Rex's notation (`ctrl+k`, `alt+r`, `shift+s`, `space`). `None` for keys a
/// terminal program never sees (`cmd+…`) or cannot tell apart (`ctrl+shift+…`).
pub fn rex_key(s: &str) -> Option<Key> {
    let parts: Vec<&str> = s.split('+').collect();
    let (base, mods) = parts.split_last()?;
    let base = if base.is_empty() && s.ends_with('+') {
        "+"
    } else {
        base
    };
    let has = |m: &str| mods.iter().any(|x| x.eq_ignore_ascii_case(m));
    if has("cmd") || has("super") || (has("ctrl") && has("shift")) {
        return None;
    }
    let named = [
        ("escape", Key::Esc),
        ("esc", Key::Esc),
        ("enter", Key::Enter),
        ("return", Key::Enter),
        ("tab", Key::Tab),
        ("backspace", Key::Backspace),
        ("space", Key::Char(' ')),
        ("up", Key::Up),
        ("down", Key::Down),
        ("left", Key::Left),
        ("right", Key::Right),
        ("pageup", Key::PageUp),
        ("pagedown", Key::PageDown),
        ("home", Key::Home),
        ("end", Key::End),
    ];
    let lower = base.to_ascii_lowercase();
    let c = match named.iter().find(|(n, _)| *n == lower) {
        Some((_, Key::Char(c))) => *c,
        Some((_, Key::Tab)) if has("shift") => return Some(Key::BackTab),
        Some((_, k)) if mods.is_empty() => return Some(*k),
        Some(_) => return None,
        None => {
            let mut cs = base.chars();
            match (cs.next(), cs.next()) {
                (Some(c), None) => c,
                _ => return None,
            }
        }
    };
    if has("ctrl") {
        return Some(Key::Ctrl(c.to_ascii_lowercase()));
    }
    if has("alt") || has("opt") {
        return Some(Key::Alt(c.to_ascii_lowercase()));
    }
    if has("shift") {
        return c
            .is_ascii_alphabetic()
            .then(|| Key::Char(c.to_ascii_uppercase()));
    }
    Some(Key::Char(c))
}

/// The first string literal in `s`, and whether the argument is only that literal.
fn first_literal(s: &str) -> Option<(String, bool)> {
    let s = s.trim_start();
    let q = s.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let body = &s[1..];
    let end = body.find(q)?;
    let rest = body[end + 1..].trim_start();
    Some((
        body[..end].to_owned(),
        rest.starts_with(',') || rest.starts_with(')'),
    ))
}

/// A Rex sequence (`ctrl+b>a>n`) as keys, `None` if any key is one tde cannot read.
fn rex_keys(seq: &str) -> Option<Vec<Key>> {
    if seq.is_empty() {
        return None;
    }
    // `>` itself is a key only as the last one (`ctrl+b>>`).
    let (body, last_gt) = match seq.strip_suffix(">>") {
        Some(b) => (b, true),
        None => (seq, false),
    };
    let mut keys: Vec<Key> = body.split('>').map(rex_key).collect::<Option<_>>()?;
    if last_gt {
        keys.push(Key::Char('>'));
    }
    Some(keys)
}

/// Read a Rex `keys.lua` (or any Lua file that calls `rex.bind`).
///
/// Rex's prefix table is every sequence (`ctrl+b>c`). Its clients ship their own
/// default shortcuts, which differ by client and which neither this file nor `rex
/// keymap` shows, so only what the file binds is in the table: there is no Rex
/// counterpart of [`TMUX_DEFAULT_PREFIX`].
pub fn parse_rex(text: &str) -> MuxBinds {
    let mut out = MuxBinds {
        mux: "rex",
        prefix: Vec::new(),
        root: Vec::new(),
        skipped: Vec::new(),
        live: false,
        table: Vec::new(),
    };
    let add_prefix = |k: Key, out: &mut MuxBinds| {
        if !out.prefix.contains(&k) {
            out.prefix.push(k);
        }
    };
    for (i, raw) in text.lines().enumerate() {
        let line = i + 1;
        let code = raw.split("--").next().unwrap_or("");
        // `local P = "ctrl+b>"`: a prefix kept in a variable.
        if let Some((_, rhs)) = code.split_once('=')
            && let Some((lit, true)) = first_literal(&format!("{},", rhs.trim()))
            && let Some(p) = lit.strip_suffix('>')
            && !p.contains('>')
        {
            if let Some(k) = rex_key(p) {
                add_prefix(k, &mut out);
            }
            continue;
        }
        // `rex.unbind("ctrl+b>s")` takes a sequence back out of the table.
        if let Some(at) = code.find("rex.unbind(") {
            if let Some((lit, _)) = first_literal(&code[at + "rex.unbind(".len()..])
                && let Some(keys) = rex_keys(&lit)
            {
                out.table.retain(|t| t.keys != keys);
            }
            continue;
        }
        let Some(at) = code.find("rex.bind(") else {
            continue;
        };
        let arg = &code[at + "rex.bind(".len()..];
        let Some((lit, whole)) = first_literal(arg) else {
            out.skipped.push((None, line, raw.trim().to_owned()));
            continue;
        };
        if !whole {
            out.skipped.push((None, line, raw.trim().to_owned()));
            continue;
        }
        // `mode/key` binds only inside a mode.
        if lit.len() > 1 && lit.contains('/') {
            continue;
        }
        if let Some((first, _)) = lit.split_once('>') {
            if let Some(k) = rex_key(first) {
                add_prefix(k, &mut out);
            }
            // The action is the next argument: `"tde_portal"` and the like are tde's.
            let after = &arg[arg.find(&lit).map_or(0, |i| i + lit.len() + 1)..];
            let action = after
                .trim_start()
                .strip_prefix(',')
                .and_then(first_literal)
                .map(|(a, _)| a)
                .unwrap_or_default();
            if let Some(keys) = rex_keys(&lit) {
                upsert(
                    &mut out.table,
                    PrefixBind {
                        keys,
                        text: raw.trim().to_owned(),
                        source: BindSource::Line(line),
                        tde: rex_sig(&action),
                    },
                );
            }
            continue;
        }
        // A key only the app sees (cmd+…) has no key here, and cannot collide.
        if let Some(k) = rex_key(&lit) {
            out.root.push(RootBind {
                key: k,
                text: raw.trim().to_owned(),
                line,
                file: None,
            });
        }
    }
    out
}

/// The live root and prefix tables of a running multiplexer, as `Mux::bindings`
/// reports them: `(keys, command)` pairs, in the multiplexer's own key notation.
/// `prefix` keys are, for tmux, the key after the prefix (`c`), and for Rex the whole
/// sequence (`ctrl+b>c`). A root key tde cannot read is listed in `skipped` (line
/// 0), not guessed at; a prefix key tde cannot read is left out, since no tde bind
/// can take it. There is no prefix: the live prefix option is not read here.
pub fn live_binds(
    mux: &'static str,
    root: &[(String, String)],
    prefix: &[(String, String)],
) -> MuxBinds {
    let rex = mux == "rex";
    let parse = if rex { rex_key } else { tmux_key };
    let mut out = MuxBinds {
        mux,
        prefix: Vec::new(),
        root: Vec::new(),
        skipped: Vec::new(),
        live: true,
        table: Vec::new(),
    };
    for (keys, command) in root {
        let text = format!("{keys} {command}");
        match parse(keys) {
            Some(key) => out.root.push(RootBind {
                key,
                text,
                line: 0,
                file: None,
            }),
            None => out.skipped.push((None, 0, text)),
        }
    }
    for (keys, command) in prefix {
        let parsed = if rex {
            rex_keys(keys)
        } else {
            tmux_key(keys).map(|k| vec![k])
        };
        let Some(parsed) = parsed else { continue };
        let tde = if rex {
            rex_sig(command)
        } else {
            tmux_sig(command)
        };
        upsert(
            &mut out.table,
            PrefixBind {
                keys: parsed,
                text: format!("{keys} {command}"),
                source: BindSource::Live,
                tde,
            },
        );
    }
    out
}

/// A tde key that a multiplexer takes first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collision<'a> {
    /// The tde binding.
    pub binding: &'a Binding,
    /// The multiplexer.
    pub mux: &'static str,
    /// `prefix`, or the root binding's line as written.
    pub what: String,
    /// The bind file line, 0 for the default prefix.
    pub line: usize,
    /// The file a `source-file` line read the root binding from; `None` for the bind
    /// file itself.
    pub file: Option<String>,
    /// The multiplexer's prefix, rather than a key it binds without one.
    pub prefix: bool,
    /// The same collision as the live tables report it, when a bind file and the live
    /// server both hold it ([`merge_live`]): it is listed once, with both.
    pub also: Option<String>,
}

/// Every tde binding whose first key the multiplexer takes first: its prefix, or a
/// key it binds without the prefix.
pub fn collisions<'a>(keymap: &'a Keymap, binds: &MuxBinds) -> Vec<Collision<'a>> {
    let mut out = Vec::new();
    for b in keymap.bindings() {
        let first = b.keys[0];
        if binds.prefix.contains(&first) {
            out.push(Collision {
                binding: b,
                mux: binds.mux,
                what: format!("the {} prefix", binds.mux),
                line: 0,
                file: None,
                prefix: true,
                also: None,
            });
        }
        for r in binds.root.iter().filter(|r| r.key == first) {
            out.push(Collision {
                binding: b,
                mux: binds.mux,
                what: if binds.live {
                    format!("{} root (live): {}", binds.mux, r.text)
                } else {
                    r.text.clone()
                },
                line: r.line,
                file: r.file.clone(),
                prefix: false,
                also: None,
            });
        }
    }
    out
}

/// List a collision that a bind file and the live server both report once: each
/// file collision that the live tables also hold takes the live one as `also`, and
/// the live one is dropped from `live`. Only the same multiplexer's are matched.
pub fn merge_live(file: &mut [Collision<'_>], live: &mut Vec<Collision<'_>>) {
    for f in file.iter_mut() {
        let same = |l: &Collision<'_>| {
            l.mux == f.mux
                && l.prefix == f.prefix
                && l.binding.keys == f.binding.keys
                && l.binding.action == f.binding.action
                && l.binding.context == f.binding.context
        };
        if let Some(i) = live.iter().position(same) {
            f.also = Some(live.remove(i).what);
        }
    }
}

/// [`merge_live`] for the prefix-table collisions: the same tde keys, set by the
/// same config key, held at the same keys in the file and live.
pub fn merge_live_prefix(file: &mut [PrefixCollision], live: &mut Vec<PrefixCollision>) {
    for f in file.iter_mut() {
        let same = |l: &PrefixCollision| {
            l.mux == f.mux && l.keys == f.keys && l.by == f.by && l.held == f.held
        };
        if let Some(i) = live.iter().position(same) {
            let l = live.remove(i);
            f.also = Some(held_at(&l, ""));
        }
    }
}

/// The keys `tde keys export` binds, as the config sets them: each is the keys
/// after the prefix.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Exports {
    /// `keys.launch`.
    pub launch: Vec<Vec<Key>>,
    /// The views with a key, after the built-ins gave way.
    pub views: Vec<(String, Vec<Key>)>,
    /// `keys.jump`.
    pub jump: Vec<Vec<Key>>,
    /// `keys.nav_toggle`.
    pub nav_toggle: Vec<Key>,
    /// `keys.attention`.
    pub attention: Vec<Key>,
    /// `keys.dash`.
    pub dash: Vec<Key>,
    /// `keys.context_toggle`.
    pub context_toggle: Vec<Key>,
    /// The command line's key, `:` (decision 22): `prefix :` in Rex and tmux alike.
    /// In tmux, tmux's own prompt moves to `prefix M-:`.
    pub command: Vec<Key>,
    /// Your actions that have a `key`, bound after `prefix <sub> x` ([`ACTIONS_TABLE`]):
    /// `keys.global`, each action's `key` and its `bind:` with no scope or `global`.
    pub actions: Vec<(String, Key)>,
    /// Your actions on a key with no prefix, in the root table (`keys.root`, a
    /// `bind:` with scope `root`), each with the config entry that set it.
    pub root: Vec<(String, Key, String)>,
    /// Your actions' keys inside tde's surfaces (portal, nav, sidebar), for `tde keys`,
    /// the key menu and `--check`; not exported.
    pub inside: Vec<tde_core::custom_actions::binds::Bound>,
    /// Your actions in the nav's and the sidebar's menus (`menus.nav`,
    /// `menus.context`, `menu: [nav]`). Those surfaces draw no menu yet: the key
    /// menu lists them, as `:run <name>` there.
    pub menu_only: Vec<(tde_core::custom_actions::binds::Surface, String)>,
}

/// The tmux key table `prefix <sub> x` switches to: one bind per action with a
/// `key`, each running `tde run <name>` on the pane it was pressed in.
pub const ACTIONS_TABLE: &str = "tde-actions";

/// The key tmux's own command prompt moves to when tde takes `prefix :`.
pub const TMUX_PROMPT: Key = Key::Alt(':');

/// Whether `t` is tmux's own command prompt on `:`, which the export moves to
/// `prefix M-:`, or that prompt on `M-:` where the export puts it: tde's to take
/// or its own, never a collision. Any other binding on either key is.
fn moved_prompt(command: &[Key], t: &PrefixBind) -> bool {
    let plain = || {
        let w = words(&t.text);
        w.last().is_some_and(|c| c == "command-prompt")
            && !w
                .iter()
                .any(|x| x.starts_with('-') && x != "-T" && x != "-N")
    };
    match t.keys.as_slice() {
        [k] if command == [*k] => t.source == BindSource::Default || plain(),
        [k] if *k == TMUX_PROMPT && !command.is_empty() => plain(),
        _ => false,
    }
}

impl Exports {
    /// What the export binds in the multiplexer's prefix table, each with the
    /// config key that sets it. tmux binds one key after the prefix, so a two-key
    /// nav toggle binds its first key (to open the `tde-nav` table), and an
    /// attention key that shares that first key binds nothing more there. Rex binds
    /// whole sequences, `prefix` first.
    pub fn prefix_keys(&self, mux: &str, prefix: &[Key]) -> Vec<(String, Vec<Key>)> {
        let mut all: Vec<(String, Vec<Key>)> = Vec::new();
        all.extend(
            self.launch
                .iter()
                .map(|k| ("keys.launch".to_owned(), k.clone())),
        );
        all.push(("keys.nav_toggle".to_owned(), self.nav_toggle.clone()));
        let shares_nav = self.nav_toggle.len() == 2
            && self.attention.len() == 2
            && self.nav_toggle[0] == self.attention[0];
        if mux == "rex" || !shares_nav {
            all.push(("keys.attention".to_owned(), self.attention.clone()));
        }
        // The dashboard's first key opens a table another bind already opened.
        if mux == "rex" || dash_table(&self.nav_toggle, &self.attention, &self.dash).is_none() {
            all.push(("keys.dash".to_owned(), self.dash.clone()));
        }
        if mux == "rex"
            || context_table(
                &self.nav_toggle,
                &self.attention,
                &self.dash,
                &self.context_toggle,
            )
            .is_none()
        {
            all.push((
                "keys.context_toggle".to_owned(),
                self.context_toggle.clone(),
            ));
        }
        all.extend(
            self.views
                .iter()
                .map(|(n, k)| (format!("views.{n}.key"), k.clone())),
        );
        all.extend(
            self.jump
                .iter()
                .map(|k| ("keys.jump".to_owned(), k.clone())),
        );
        all.push(("tde cmd".to_owned(), self.command.clone()));
        // Rex binds the sub-prefix's own keys as sequences of their own; tmux binds
        // them in the table the nav toggle's first key already opens.
        if mux == "rex"
            && let Some(sub) = self.sub_prefix()
        {
            for s in SUB_KEYS.iter().filter(|s| self.sub_key_live(s.kind)) {
                all.push(("tde sub-prefix".to_owned(), vec![sub, Key::Char(s.key)]));
            }
        }
        if mux == "tmux" && !self.command.is_empty() {
            all.push(("tmux prompt".to_owned(), vec![TMUX_PROMPT]));
        }
        all.into_iter()
            .filter(|(_, k)| !k.is_empty())
            .map(|(by, k)| {
                let keys = if mux == "rex" {
                    prefix.iter().chain(k.iter()).copied().collect()
                } else {
                    vec![k[0]]
                };
                (by, keys)
            })
            .collect()
    }

    /// The `.tmux.conf` lines `tde keys export tmux` prints, with `note` (comment
    /// lines) after the attention bind. An error names the config key whose keys
    /// tmux cannot bind.
    pub fn tmux_text(&self, note: &str) -> Result<String, (&'static str, KeyError)> {
        Ok(export_tmux(&self.launch).map_err(|e| ("keys.launch", e))?
            + &export_tmux_nav(&self.nav_toggle).map_err(|e| ("keys.nav_toggle", e))?
            + &export_tmux_attention(&self.nav_toggle, &self.attention)
                .map_err(|e| ("keys.attention", e))?
            + &export_tmux_dash(&self.nav_toggle, &self.attention, &self.dash)
                .map_err(|e| ("keys.dash", e))?
            + &export_tmux_context(
                &self.nav_toggle,
                &self.attention,
                &self.dash,
                &self.context_toggle,
            )
            .map_err(|e| ("keys.context_toggle", e))?
            + &export_tmux_sub(self)
            + &export_tmux_root(&self.root)
            + note
            + &export_tmux_views(&self.views).map_err(|e| ("views.<name>.key", e))?
            + &export_tmux_jump(&self.jump).map_err(|e| ("keys.jump", e))?
            + &export_tmux_cmd(&self.command).map_err(|e| ("tde cmd", e))?)
    }

    /// The `prefix s` session picker without tde's own control session: tmux's
    /// default bind (`choose-tree -Zs`) with a filter on [`CONTROL_FILTER`]. Printed
    /// after [`Exports::tmux_text`], and only when the export binds no `prefix s`
    /// of its own.
    pub fn tmux_session_picker(&self) -> String {
        if self
            .own("tmux", &[])
            .iter()
            .any(|(keys, _)| keys.as_slice() == [Key::Char('s')])
        {
            return String::new();
        }
        format!(
            "# tmux's session picker (prefix s) without tde's control session `_tde`.\n\
             bind-key s choose-tree -Zs -f '{CONTROL_FILTER}'\n"
        )
    }

    /// The `keys.lua` lines `tde keys export rex` prints after `prefix`, with `note`
    /// after the attention bind.
    pub fn rex_text(&self, prefix: &[Key], note: &str) -> String {
        export_rex(prefix, &self.launch)
            + &export_rex_nav(prefix, &self.nav_toggle)
            + &export_rex_attention(prefix, &self.attention)
            + &export_rex_dash(prefix, &self.dash)
            + &export_rex_context(prefix, &self.context_toggle)
            + &export_rex_sub(prefix, self)
            + &export_rex_root(
                &self.root,
                self.actions.is_empty() || self.sub_prefix().is_none(),
            )
            + note
            + &export_rex_views(prefix, &self.views)
            + &export_rex_jump(prefix, &self.jump)
            + &export_rex_cmd(prefix, &self.command)
    }

    /// What the current export binds in the prefix table: each bind's keys and
    /// what it does as tde ([`PrefixBind::tde`]). A tde line in a bind file or live
    /// table is the export's own only when it is in this list; any other is stale.
    /// Empty for tmux when tmux cannot bind the config's keys (a sequence).
    pub fn own(&self, mux: &str, prefix: &[Key]) -> Vec<(Vec<Key>, String)> {
        let binds = if mux == "rex" {
            parse_rex(&self.rex_text(prefix, ""))
        } else {
            match self.tmux_text("") {
                Ok(t) => parse_tmux(&t),
                Err(_) => return Vec::new(),
            }
        };
        binds
            .table
            .into_iter()
            .filter(|t| matches!(t.source, BindSource::Line(_)))
            .filter_map(|t| Some((t.keys, t.tde?)))
            .collect()
    }
}

/// A key tde's export binds in the prefix table that something else holds now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrefixCollision {
    /// The multiplexer.
    pub mux: &'static str,
    /// tde's keys, as in [`Exports::prefix_keys`].
    pub keys: Vec<Key>,
    /// The config key that sets them (`keys.jump`).
    pub by: String,
    /// The keys that hold it: for Rex a sequence the tde keys start, or one that
    /// starts them.
    pub held: Vec<Key>,
    /// What holds the key now.
    pub what: String,
    /// Where that binding comes from.
    pub source: BindSource,
    /// A tde line that the current export no longer binds on these keys: an older
    /// export, or one for another config.
    pub stale: bool,
    /// The same collision as the live table reports it ([`merge_live_prefix`]).
    pub also: Option<String>,
}

/// Every key the export binds in the prefix table that the table already gives to
/// something that is not tde's own export line. `own` is what the current export
/// binds ([`Exports::own`]): a tde line that is not in it is a stale tde binding,
/// and collides like any other. For Rex a sequence also collides with one it
/// starts, or that starts it (`ctrl+b>a` and `ctrl+b>a>n`).
pub fn prefix_collisions(
    exports: &[(String, Vec<Key>)],
    own: &[(Vec<Key>, String)],
    binds: &MuxBinds,
) -> Vec<PrefixCollision> {
    let mut out = Vec::new();
    // The command line's key, which in tmux moves tmux's own prompt to `M-:`.
    let command: Vec<Key> = exports
        .iter()
        .find(|(by, _)| by == "tde cmd")
        .map(|(_, k)| k.clone())
        .unwrap_or_default();
    for (by, keys) in exports {
        for t in &binds.table {
            let n = keys.len().min(t.keys.len());
            if keys[..n] != t.keys[..n] {
                continue;
            }
            if binds.mux == "tmux" && moved_prompt(&command, t) {
                continue;
            }
            let stale = match &t.tde {
                Some(sig) if own.iter().any(|(k, s)| *k == t.keys && s == sig) => continue,
                Some(_) => true,
                None => false,
            };
            out.push(PrefixCollision {
                mux: binds.mux,
                keys: keys.clone(),
                by: by.clone(),
                held: t.keys.clone(),
                what: t.text.clone(),
                source: t.source.clone(),
                stale,
                also: None,
            });
        }
    }
    out
}

/// What holds a prefix key and where it comes from, as `--check` prints it.
fn held_at(c: &PrefixCollision, file: &str) -> String {
    let what = if c.stale {
        format!("a stale tde binding: {}", c.what)
    } else {
        c.what.clone()
    };
    match &c.source {
        BindSource::Line(n) => format!("{what} ({file}:{n})"),
        BindSource::Sourced(f, n) => format!("{what} ({f}:{n})"),
        BindSource::Default => format!("{} default: {what}", c.mux),
        BindSource::Live => format!("{} prefix (live): {what}", c.mux),
    }
}

/// The prefix-table collisions as `tde keys --check` prints them: the key, the
/// config key that binds it, what holds it now and where that comes from.
pub fn describe_prefix(found: &[PrefixCollision], file: &str) -> Vec<String> {
    found
        .iter()
        .map(|c| {
            let keys = if c.mux == "tmux" {
                format!("prefix {}", format_keys(&c.keys))
            } else {
                format_keys(&c.keys)
            };
            let also = c
                .also
                .as_ref()
                .map(|a| format!("; also {a}"))
                .unwrap_or_default();
            format!(
                "{keys:<10} {:<16} collides with {}{also}",
                c.by,
                held_at(c, file)
            )
        })
        .collect()
}

/// A key in tmux's notation, for export.
pub fn to_tmux(k: Key) -> String {
    match k {
        Key::Char(' ') => "Space".to_owned(),
        Key::Char(c) => c.to_string(),
        Key::Ctrl(c) => format!("C-{c}"),
        Key::Alt(c) => format!("M-{c}"),
        Key::Esc => "Escape".to_owned(),
        Key::Enter => "Enter".to_owned(),
        Key::Tab => "Tab".to_owned(),
        Key::BackTab => "BTab".to_owned(),
        Key::Backspace => "BSpace".to_owned(),
        Key::Up => "Up".to_owned(),
        Key::Down => "Down".to_owned(),
        Key::Left => "Left".to_owned(),
        Key::Right => "Right".to_owned(),
        Key::PageUp => "PPage".to_owned(),
        Key::PageDown => "NPage".to_owned(),
        Key::Home => "Home".to_owned(),
        Key::End => "End".to_owned(),
        Key::F(n) => format!("F{n}"),
        Key::Other => String::new(),
    }
}

/// A key in Rex's notation, for export. Keys are unshifted: `S` is `shift+s`.
pub fn to_rex(k: Key) -> String {
    match k {
        Key::Char(' ') => "space".to_owned(),
        Key::Char(c) if c.is_ascii_uppercase() => format!("shift+{}", c.to_ascii_lowercase()),
        Key::Char(c) => c.to_string(),
        Key::Ctrl(' ') => "ctrl+space".to_owned(),
        Key::Ctrl(c) => format!("ctrl+{c}"),
        Key::Alt(c) => format!("alt+{c}"),
        Key::Esc => "escape".to_owned(),
        Key::BackTab => "shift+tab".to_owned(),
        Key::PageUp => "pageup".to_owned(),
        Key::PageDown => "pagedown".to_owned(),
        other => other.to_string(),
    }
}

/// A key in Rex's notation inside a Lua string of `keys.lua` ([`to_rex`]): `"` and
/// `\` escaped, so `alt+"` stays one string.
fn lua_key(k: Key) -> String {
    to_rex(k).replace('\\', "\\\\").replace('"', "\\\"")
}

/// The tmux filter that hides tde's control session (`_tde`, marked
/// `@tde-control 1`) from a session picker: `choose-tree -f`, sesh, a sessionizer.
pub const CONTROL_FILTER: &str = "#{?@tde-control,0,1}";

/// The tmux condition every exported popup sizes by: the client is narrower than 60
/// columns. It must be numeric (`#{e|<|:...}`): tmux's plain `#{<:...}` compares
/// strings, so `100` sorts before `60` and a 100-column client would get the phone
/// size. Every bind builds its popup through [`sized_popup`], so no site can drift
/// back to the string form.
pub const NARROW_CLIENT: &str = "#{e|<|:#{client_width},60}";

/// The popup a bind line runs. tmux does not expand formats in `-w` and `-h`, so the
/// bind line picks the size with `if-shell` on [`NARROW_CLIENT`]: the whole window
/// running `narrow` below 60 columns, else 80% x 70% running `wide` (decision 27).
/// `narrow` and `wide` are tmux-quoted commands (`'tde portal'`).
fn sized_popup(title: &str, narrow: &str, wide: &str) -> String {
    format!(
        "if-shell -F \"{NARROW_CLIENT}\" \
         \"display-popup -E -w 100% -h 100% -T '{title}' {narrow}\" \
         \"display-popup -E -w 80% -h 70% -T '{title}' {wide}\""
    )
}

/// [`sized_popup`] for a surface that follows its client: `narrow` and `wide` get
/// `--client #{client_name}`, the client that pressed the key, so the surface
/// switches and follows that client rather than the one tmux would pick. tmux does
/// not expand formats in a popup's command, so the whole popup runs through
/// `run-shell -C`, which expands them once (the width test too) and then runs it.
/// A client's name has no spaces or quotes (`/dev/pts/3`, `client-123`).
fn client_popup(title: &str, narrow: &str, wide: &str) -> String {
    let with = |cmd: &str| format!("{} --client #{{client_name}}'", cmd.trim_end_matches('\''));
    let popup = sized_popup(title, &with(narrow), &with(wide)).replace('"', "\\\"");
    format!("run-shell -C \"{popup}\"")
}

/// The `.tmux.conf` lines that open the portal on `prefix <launch>`. tmux binds
/// one key after the prefix, so a sequence (`g g`) is refused.
pub fn export_tmux(launch: &[Vec<Key>]) -> Result<String, KeyError> {
    if let Some(seq) = launch.iter().find(|k| k.len() != 1) {
        return Err(KeyError::Sequence(format_keys(seq)));
    }
    let mut out = String::from(
        "# tde key bindings for .tmux.conf, printed by `tde keys export tmux`.\n\
         # tde never writes this file: keep these lines in your dotfiles.\n",
    );
    for keys in launch {
        let popup = client_popup("tde · portal", "'tde portal'", "'tde portal'");
        let _ = writeln!(out, "bind-key {} {popup}", tmux_key_arg(keys[0]));
    }
    Ok(out)
}

/// The `keys.lua` lines that open the portal on `prefix <launch>`. They name the
/// action `tde_portal`, which runs `tde portal` in a floating layer; dotfiles
/// defines it beside its other popups.
pub fn export_rex(prefix: &[Key], launch: &[Vec<Key>]) -> String {
    let mut out = String::from(
        "-- tde key bindings for keys.lua, printed by `tde keys export rex`.\n\
         -- tde never writes this file: keep these lines in your dotfiles.\n\
         -- tde_portal is your action that runs `tde portal --float`, which opens the\n         -- floating layer at 80% x 70% (the whole window below 60 columns). Pass it\n         -- `--client ` .. ctx.client_id, so the portal follows the client that pressed\n         -- the key.\n",
    );
    let p: Vec<String> = prefix.iter().map(|k| lua_key(*k)).collect();
    for keys in launch {
        let mut seq = p.clone();
        seq.extend(keys.iter().map(|k| lua_key(*k)));
        let _ = writeln!(out, "rex.bind(\"{}\", \"tde_portal\")", seq.join(">"));
    }
    out
}

/// Whether a view name can go into a bind line as it is: letters, digits, `-` and
/// `_`. Another name is skipped with a comment rather than quoted for two parsers.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The first key that two exported binds share, as a message: a second bind of a
/// key silently replaces the first in tmux and Rex. `launch` opens the default view.
pub fn duplicate_bind(launch: &[Vec<Key>], views: &[(String, Vec<Key>)]) -> Option<String> {
    duplicate_bind_all(launch, views, &[])
}

/// [`duplicate_bind`], with `keys.jump` too: a key that starts a jump cannot also
/// open the portal, and a key listed twice is one bind replacing the other.
pub fn duplicate_bind_all(
    launch: &[Vec<Key>],
    views: &[(String, Vec<Key>)],
    jump: &[Vec<Key>],
) -> Option<String> {
    let mut seen: Vec<(String, String)> = launch
        .iter()
        .map(|k| (format_keys(k), "keys.launch".to_owned()))
        .collect();
    for (i, (k, _)) in seen.iter().enumerate() {
        if seen[..i].iter().any(|(o, _)| o == k) {
            return Some(format!("{k} is in keys.launch twice"));
        }
    }
    for (name, keys) in views {
        let k = format_keys(keys);
        if let Some((_, by)) = seen.iter().find(|(o, _)| *o == k) {
            return Some(format!("views.{name}.key: {k} is already bound by {by}"));
        }
        seen.push((k, format!("views.{name}.key")));
    }
    for (i, keys) in jump.iter().enumerate() {
        let k = format_keys(keys);
        if jump[..i].iter().any(|o| format_keys(o) == k) {
            return Some(format!("{k} is in keys.jump twice"));
        }
        if let Some((_, by)) = seen.iter().find(|(o, _)| *o == k) {
            return Some(format!("keys.jump: {k} is already bound by {by}"));
        }
    }
    None
}

/// The `.tmux.conf` lines that open `tde portal --view <name>` on `prefix <key>`, one
/// per view with a `key`. Like [`export_tmux`], one key after the prefix.
pub fn export_tmux_views(views: &[(String, Vec<Key>)]) -> Result<String, KeyError> {
    if let Some((_, seq)) = views.iter().find(|(_, k)| k.len() != 1) {
        return Err(KeyError::Sequence(format_keys(seq)));
    }
    let mut out = String::new();
    for (name, keys) in views {
        if !plain_name(name) {
            let _ = writeln!(out, "# skipped view {name:?}: use letters, digits, - and _");
            continue;
        }
        let cmd = format!("'tde portal --view {name}'");
        let popup = client_popup("tde · portal", &cmd, &cmd);
        let _ = writeln!(out, "bind-key {} {popup}", tmux_key_arg(keys[0]));
    }
    Ok(out)
}

/// The `keys.lua` lines for the views with a `key`: the action `tde_portal_<name>`
/// runs `tde portal --float --view <name>`.
pub fn export_rex_views(prefix: &[Key], views: &[(String, Vec<Key>)]) -> String {
    let mut out = String::new();
    let p: Vec<String> = prefix.iter().map(|k| lua_key(*k)).collect();
    for (name, keys) in views {
        if !plain_name(name) {
            let _ = writeln!(
                out,
                "-- skipped view {name:?}: use letters, digits, - and _"
            );
            continue;
        }
        let mut seq = p.clone();
        seq.extend(keys.iter().map(|k| lua_key(*k)));
        let _ = writeln!(
            out,
            "rex.bind(\"{}\", \"tde_portal_{name}\") -- tde portal --float --view {name} --client <ctx.client_id>",
            seq.join(">")
        );
    }
    out
}

/// A key as one tmux argument: tmux reads an unquoted `'`, `"`, `#`, `;`, `$`, `~`,
/// `{`, `}` or `\` as syntax, alone or after a modifier (`M-;`, `C-#`). Single
/// quotes keep the rest literal (in double quotes `$` and `\` still expand); `;` is
/// escaped, as tmux's own manual writes it.
pub fn tmux_key_arg(k: Key) -> String {
    let name = to_tmux(k);
    let Some(last) = name.chars().last() else {
        return name;
    };
    let head = &name[..name.len() - last.len_utf8()];
    match last {
        '"' | '$' | '~' | '{' | '}' | '\\' => format!("'{name}'"),
        '\'' | '#' => format!("\"{name}\""),
        ';' => format!("\"{head}\\;\""),
        _ => name,
    }
}

/// Every mark letter a jump bind covers: `a`-`z`, then `A`-`Z`.
fn mark_letters() -> impl Iterator<Item = char> {
    ('a'..='z').chain('A'..='Z')
}

/// The `.tmux.conf` lines that jump to a bookmark on `prefix <jump> <letter>`
/// (decision 33): the key opens a key table, and each letter in it runs
/// `tde jump <letter>`. Like [`export_tmux`], one key after the prefix.
pub fn export_tmux_jump(jump: &[Vec<Key>]) -> Result<String, KeyError> {
    if let Some(seq) = jump.iter().find(|k| k.len() != 1) {
        return Err(KeyError::Sequence(format_keys(seq)));
    }
    let mut out = String::new();
    for keys in jump {
        let _ = writeln!(
            out,
            "# tde marks: prefix {} then a letter runs `tde jump <letter>`.",
            format_keys(keys)
        );
        let _ = writeln!(
            out,
            "bind-key {} switch-client -T tde-jump",
            tmux_key_arg(keys[0])
        );
    }
    if !jump.is_empty() {
        for c in mark_letters() {
            let _ = writeln!(
                out,
                "bind-key -T tde-jump {c} run-shell -b \"tde jump {c} --client '#{{client_name}}'\""
            );
        }
    }
    Ok(out)
}

/// The `keys.lua` lines that jump to a bookmark on `prefix <jump> <letter>`: the
/// action `tde_jump_<letter>` runs `tde jump <letter>`; dotfiles defines them
/// beside `tde_portal`.
pub fn export_rex_jump(prefix: &[Key], jump: &[Vec<Key>]) -> String {
    let mut out = String::new();
    let p: Vec<String> = prefix.iter().map(|k| lua_key(*k)).collect();
    for keys in jump {
        let _ = writeln!(
            out,
            "-- tde marks: prefix {} then a letter runs `tde jump <letter>`.",
            keys.iter()
                .map(|k| lua_key(*k))
                .collect::<Vec<_>>()
                .join(">")
        );
        for c in mark_letters() {
            let mut seq = p.clone();
            seq.extend(keys.iter().map(|k| lua_key(*k)));
            seq.push(lua_key(Key::Char(c)));
            let action = if c.is_ascii_uppercase() {
                format!("tde_jump_upper_{}", c.to_ascii_lowercase())
            } else {
                format!("tde_jump_{c}")
            };
            let _ = writeln!(
                out,
                "rex.bind(\"{}\", \"{action}\") -- tde jump {c}",
                seq.join(">")
            );
        }
    }
    out
}

/// The tmux command `prefix a b` runs: back to the nav the last go left.
const BACK_RUN: &str = "run-shell -b \"tde nav --back --client '#{client_name}'\"";

/// The tmux key table the nav toggle's first key (the sub-prefix) opens: every
/// key tde binds after `prefix a` is bound in it, and the which-key replays into it.
pub const NAV_TABLE: &str = "tde-nav";

/// The tmux user options `tde keys --which-key` leaves the chosen key in: this
/// prefix, then the pid of the client that pressed the sub-prefix, so two clients
/// never read each other's key (tmux has no client-scoped options). The bind line
/// unsets it on the way in and after the replay.
pub const WHICH_KEY_OPTION: &str = "@tde-key-";

/// A key as the which-key leaves it for the replay: the argument(s) after
/// `send-keys -K`, read by tmux after the option is substituted into the command.
/// A printable ASCII character is its hex code (`-H 27`), so no character needs
/// quoting; any other key is its tmux name, quoted (`'C-d'`, `"M-'"`): `send-keys
/// -H 04` would not match a `C-d` bind. `None` for a key tde never binds.
pub fn which_key_replay(k: Key) -> Option<String> {
    match k {
        Key::Other => None,
        Key::Char(c) if c.is_ascii_graphic() => Some(format!("-H {:x}", u32::from(c))),
        k => {
            let name = to_tmux(k);
            Some(if name.contains('\'') {
                format!("\"{name}\"")
            } else {
                format!("'{name}'")
            })
        }
    }
}

/// What the sub-prefix key runs in tmux (decision 46, P13): a borderless strip
/// along the bottom running `tde keys --which-key`, which waits for one key and
/// leaves it in this client's [`WHICH_KEY_OPTION`]. `display-popup` holds the rest
/// of the list until the popup closes, so the key is then replayed in the
/// [`NAV_TABLE`] table, exactly as if it had been typed after the prefix key: the
/// table's binds stay the one place each key is defined.
///
/// The outer `run-shell -C` expands `#{client_pid}` once, into every option name;
/// `##{` survives that as `#{`, for the inner `if-shell -F` and `run-shell -C` to
/// read the value after the popup closed. `-EE` keeps the popup open when `tde
/// keys --which-key` fails, so its error stays on screen; a cancel exits 0 and
/// closes it.
fn which_key_action() -> String {
    popup_then_run(
        |opt| {
            format!(
                "display-popup -B -EE -w 100% -h {WHICH_KEY_ROWS} -y S \
                 'tde keys --which-key --tmux-option {opt}'"
            )
        },
        &format!("switch-client -T {NAV_TABLE} ; "),
        |value| format!("send-keys -K {value}"),
    )
}

/// What `prefix a x` runs in tmux: the which-key again, listing your actions' keys
/// (`tde keys --which-key --actions`), then the chosen key replayed in the
/// [`ACTIONS_TABLE`] table, where each runs `tde run <name>` on the pane.
fn actions_which_key_action() -> String {
    popup_then_run(
        |opt| {
            format!(
                "display-popup -B -EE -w 100% -h {WHICH_KEY_ROWS} -y S \
                 'tde keys --which-key --actions --tmux-option {opt}'"
            )
        },
        &format!("switch-client -T {ACTIONS_TABLE} ; "),
        |value| format!("send-keys -K {value}"),
    )
}

impl Exports {
    /// Your actions after `prefix <sub> x`, as which-key lists them.
    pub fn action_entries(&self) -> Vec<SubEntry> {
        self.actions
            .iter()
            .map(|(name, key)| SubEntry {
                key: *key,
                label: format!("run {name}"),
                live: true,
            })
            .collect()
    }
}

/// The `.tmux.conf` lines for your actions' root keys: each runs `tde run <name>`
/// on the pane it was pressed in, with no prefix.
pub fn export_tmux_root(root: &[(String, Key, String)]) -> String {
    if root.is_empty() {
        return String::new();
    }
    let mut out = "# tde actions with no prefix (keys.root): the key no longer reaches the pane.\n"
        .to_owned();
    for (name, key, _) in root {
        let _ = writeln!(
            out,
            "bind-key -n {} run-shell -b \"tde run {name} --target '#{{pane_id}}'\"",
            tmux_key_arg(*key)
        );
    }
    out
}

/// The `keys.lua` lines for the same keys ([`export_tmux_root`]): each names the
/// `tde_run_<name>` action, with how to define one when `how` (no `prefix a x`
/// line printed it already).
pub fn export_rex_root(root: &[(String, Key, String)], how: bool) -> String {
    if root.is_empty() {
        return String::new();
    }
    let mut out = "-- tde actions with no prefix (keys.root)\n".to_owned();
    for (name, key, _) in root {
        let _ = writeln!(
            out,
            "rex.bind(\"{}\", \"{}\") -- tde run {name}",
            lua_key(*key),
            rex_action_name(name)
        );
    }
    if how {
        out.push_str(REX_RUN_ACTION);
    }
    out
}

/// Your actions' keys the multiplexer takes first, as `tde keys --check` prints
/// them: a root key (`keys.root`) that something else binds there too, and a key
/// inside a surface that the multiplexer's root table or prefix holds, so tde
/// never receives it. tde's own export line for the same action is no collision.
/// Each is `(who, line)`: `who` is the key and the entry, the same for the bind
/// file and the live table, so a caller can list a collision once.
pub fn action_collisions(exports: &Exports, binds: &MuxBinds, file: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let keys = exports
        .root
        .iter()
        .map(|(name, key, by)| (name.as_str(), *key, by.as_str(), true))
        .chain(
            exports
                .inside
                .iter()
                .map(|b| (b.action.as_str(), b.key, b.entry.as_str(), false)),
        );
    for (name, key, by, root) in keys {
        let shown = if binds.mux == "tmux" {
            to_tmux(key)
        } else {
            to_rex(key)
        };
        let who = format!("{shown} {by}");
        if binds.prefix.contains(&key) {
            out.push((
                who.clone(),
                format!(
                    "{shown:<10} {by:<16} collides with the {} prefix",
                    binds.mux
                ),
            ));
        }
        let own = |text: &str| root && text.contains(&format!("tde run {name} "));
        let own_rex = |text: &str| root && text.contains(&format!("\"{}\"", rex_action_name(name)));
        for r in binds.root.iter().filter(|r| r.key == key) {
            if own(&r.text) || own_rex(&r.text) {
                continue;
            }
            let at = match (&r.file, r.line) {
                _ if binds.live => format!("{} root (live): {}", binds.mux, r.text),
                (Some(f), n) => format!("{} ({f}:{n})", r.text),
                (None, 0) => r.text.clone(),
                (None, n) => format!("{} ({file}:{n})", r.text),
            };
            out.push((
                who.clone(),
                format!("{shown:<10} {by:<16} collides with {at}"),
            ));
        }
    }
    out
}

/// The skeleton the which-key's and the key menu's bind lines share: `run-shell
/// -C` unsets this client's [`WHICH_KEY_OPTION`], runs `popup(option)` (the popup
/// that leaves its answer in the option), then, if the popup left one, `lead` and
/// `run(value)` in an inner `run-shell -C`, which unsets the option after.
///
/// The outer `run-shell -C` expands `#{client_pid}` once, into every option name;
/// `##{` survives that as `#{`, so the value is read after the popup closed.
fn popup_then_run(
    popup: impl FnOnce(&str) -> String,
    lead: &str,
    run: impl FnOnce(&str) -> String,
) -> String {
    let opt = format!("{WHICH_KEY_OPTION}#{{client_pid}}");
    // The option's value, read after the popup: `##{` is `#{` once expanded.
    let value = format!("##{{{opt}}}");
    format!(
        "run-shell -C \"set-option -gu {opt} ; {} ; \
         if-shell -F '{value}' '{lead}run-shell -C \\\"{} ; set-option -gu {opt}\\\"'\"",
        popup(&opt),
        run(&value),
    )
}

/// The which-key popup's height in rows: its grid in two columns (below 60
/// columns), with the box and the footer.
pub const WHICH_KEY_ROWS: u16 = 10;

/// The `.tmux.conf` lines that show or hide the nav on `prefix <keys>` (decision
/// 42): one key binds it in the prefix table; two keys bind the first to tde's
/// which-key ([`which_key_action`]), which replays the next key in a `tde-nav`
/// table, and the second key in that table. They run `tde nav --toggle` for the client
/// that pressed the key, and `b` in that table runs `tde nav --back` (unless the
/// toggle's own second key is `b`). Empty `keys` prints nothing.
pub fn export_tmux_nav(keys: &[Key]) -> Result<String, KeyError> {
    let run = "run-shell -b \"tde nav --toggle --client '#{client_name}'\"";
    let mut out = String::new();
    match keys {
        [] => {}
        [one] => {
            let _ = writeln!(
                out,
                "# tde nav: prefix {} shows or hides the nav (`tde nav --toggle`).",
                format_keys(keys)
            );
            let _ = writeln!(out, "bind-key {} {run}", tmux_key_arg(*one));
        }
        [first, second] => {
            let _ = writeln!(
                out,
                "# tde nav: prefix {} shows or hides the nav (`tde nav --toggle`).",
                format_keys(keys)
            );
            // The first key opens tde's which-key, then replays the key it read in
            // the `tde-nav` table (decision 46, P13).
            let _ = writeln!(
                out,
                "# tde which-key: prefix {} shows the keys that can follow (`tde keys --which-key`).",
                format_keys(&keys[..1])
            );
            let _ = writeln!(
                out,
                "bind-key {} {}",
                tmux_key_arg(*first),
                which_key_action()
            );
            let _ = writeln!(
                out,
                "bind-key -T {NAV_TABLE} {} {run}",
                tmux_key_arg(*second)
            );
            // `b` beside it goes back to the nav a go (`o`) left (`tde nav --back`).
            if let Some(back) = nav_back_key(keys) {
                let _ = writeln!(
                    out,
                    "# tde nav: prefix {} {back} goes back to the nav after a go (`tde nav --back`).",
                    format_keys(&keys[..1])
                );
                let _ = writeln!(
                    out,
                    "bind-key -T {NAV_TABLE} {} {BACK_RUN}",
                    tmux_key_arg(back)
                );
            }
        }
        _ => return Err(KeyError::Sequence(format_keys(keys))),
    }
    Ok(out)
}

/// The `keys.lua` line that shows or hides the nav on `prefix <keys>`: the action
/// `tde_nav` runs `tde nav --toggle`; dotfiles defines it beside `tde_portal`.
pub fn export_rex_nav(prefix: &[Key], keys: &[Key]) -> String {
    if keys.is_empty() {
        return String::new();
    }
    let mut seq: Vec<String> = prefix.iter().map(|k| lua_key(*k)).collect();
    seq.extend(keys.iter().map(|k| lua_key(*k)));
    format!(
        "rex.bind(\"{}\", \"tde_nav\") -- tde nav --toggle --client <ctx.client_id>\n",
        seq.join(">")
    )
}

/// The command that opens the portal on the first item that needs you: the launch
/// bind's popup, running `tde portal --attention`.
fn attention_popup() -> String {
    let cmd = "'tde portal --attention'";
    client_popup("tde · attention", cmd, cmd)
}

/// The `.tmux.conf` lines that open the portal on the first item that needs you, on
/// `prefix <keys>` (story tde-attention-cycle): one key binds it in the prefix table.
/// Two keys bind the second in the `tde-nav` table when the first is the nav
/// toggle's (the default `a a` beside `a n`: one key table, never two binds of `a`),
/// else in a `tde-attention` table of its own. Empty `keys` prints nothing.
pub fn export_tmux_attention(nav: &[Key], keys: &[Key]) -> Result<String, KeyError> {
    let popup = attention_popup();
    let note = format!(
        "# tde attention: prefix {} opens the portal on the first item that needs you \
         (`tde portal --attention`); ]a and [a step through the rest.",
        format_keys(keys)
    );
    let mut out = String::new();
    match keys {
        [] => {}
        [one] => {
            let _ = writeln!(out, "{note}");
            let _ = writeln!(out, "bind-key {} {popup}", tmux_key_arg(*one));
        }
        [first, second] => {
            let _ = writeln!(out, "{note}");
            let table = attention_table(nav, keys).unwrap_or_else(|| {
                let _ = writeln!(
                    out,
                    "bind-key {} switch-client -T tde-attention",
                    tmux_key_arg(*first)
                );
                "tde-attention"
            });
            let _ = writeln!(out, "bind-key -T {table} {} {popup}", tmux_key_arg(*second));
        }
        _ => return Err(KeyError::Sequence(format_keys(keys))),
    }
    Ok(out)
}

/// The key table a two-key attention bind goes in when the nav toggle already
/// opened its first key: [`NAV_TABLE`] (the default `a a` beside `a n`). `None`
/// when it needs a table of its own.
fn attention_table(nav: &[Key], keys: &[Key]) -> Option<&'static str> {
    match (nav, keys) {
        ([n, _], [first, _]) if n == first => Some(NAV_TABLE),
        _ => None,
    }
}

/// The key a two-key nav toggle's table binds to `tde nav --back`: `b`, unless the
/// toggle's own second key is `b`.
fn nav_back_key(nav: &[Key]) -> Option<Key> {
    match nav {
        [_, second] if *second != Key::Char('b') => Some(Key::Char('b')),
        _ => None,
    }
}

/// The `keys.lua` line that opens the portal on the first item that needs you, on
/// `prefix <keys>`: the action `tde_attention` runs `tde portal --float --attention`;
/// dotfiles defines it beside `tde_portal`.
pub fn export_rex_attention(prefix: &[Key], keys: &[Key]) -> String {
    if keys.is_empty() {
        return String::new();
    }
    let mut seq: Vec<String> = prefix.iter().map(|k| lua_key(*k)).collect();
    seq.extend(keys.iter().map(|k| lua_key(*k)));
    format!(
        "rex.bind(\"{}\", \"tde_attention\") -- tde portal --float --attention --client <ctx.client_id>\n",
        seq.join(">")
    )
}

/// The command that opens the dashboard: a popup the size the float placement
/// gives a surface (80% x 70%, the whole window below 60 columns),
/// running `tde dash`, or `tde dash --full`, the phone's layout, when it is narrow.
fn dash_popup() -> String {
    client_popup("tde · dash", "'tde dash --full'", "'tde dash'")
}

/// The key table a two-key dashboard bind goes in when another bind already opened
/// its first key: `tde-nav` beside the nav toggle (`a d` beside `a n`), else
/// `tde-attention` beside a two-key attention key that has a table of its own.
/// `None` when the dashboard's first key needs a table, or a bind, of its own.
fn dash_table(nav: &[Key], attention: &[Key], keys: &[Key]) -> Option<&'static str> {
    let [first, _] = keys else {
        return None;
    };
    if nav.len() == 2 && nav[0] == *first {
        Some(NAV_TABLE)
    } else if attention.len() == 2 && attention[0] == *first {
        Some("tde-attention")
    } else {
        None
    }
}

/// The `.tmux.conf` lines that open the dashboard in a popup on `prefix <keys>`:
/// one key binds it in the prefix table; two keys bind the second in the table the
/// nav toggle or the attention key opened for the same first key (the default `a d`
/// beside `a n` and `a a`: one `a` table), else in a `tde-dash` table of its own.
/// Empty `keys` prints nothing.
pub fn export_tmux_dash(nav: &[Key], attention: &[Key], keys: &[Key]) -> Result<String, KeyError> {
    let popup = dash_popup();
    let note = format!(
        "# tde dash: prefix {} opens the dashboard in a popup (`tde dash`; \
         `tde dash --full` below 60 columns).",
        format_keys(keys)
    );
    let mut out = String::new();
    match keys {
        [] => {}
        [one] => {
            let _ = writeln!(out, "{note}");
            let _ = writeln!(out, "bind-key {} {popup}", tmux_key_arg(*one));
        }
        [first, second] => {
            let _ = writeln!(out, "{note}");
            let table = dash_table(nav, attention, keys).unwrap_or_else(|| {
                let _ = writeln!(
                    out,
                    "bind-key {} switch-client -T tde-dash",
                    tmux_key_arg(*first)
                );
                "tde-dash"
            });
            let _ = writeln!(out, "bind-key -T {table} {} {popup}", tmux_key_arg(*second));
        }
        _ => return Err(KeyError::Sequence(format_keys(keys))),
    }
    Ok(out)
}

/// The `keys.lua` line that opens the dashboard on `prefix <keys>`: the action
/// `tde_dash` runs `tde dash` in a float; dotfiles defines it beside `tde_portal`.
pub fn export_rex_dash(prefix: &[Key], keys: &[Key]) -> String {
    if keys.is_empty() {
        return String::new();
    }
    let mut seq: Vec<String> = prefix.iter().map(|k| lua_key(*k)).collect();
    seq.extend(keys.iter().map(|k| lua_key(*k)));
    format!(
        "rex.bind(\"{}\", \"tde_dash\") -- tde dash in a float, --client <ctx.client_id>\n",
        seq.join(">")
    )
}

/// The key table a two-key sidebar toggle goes in when another bind already opened
/// its first key: the table of the first of the nav toggle (`tde-nav`), the
/// attention key (`tde-attention`) and the dashboard key (`tde-dash`) that is two
/// keys starting with it. The default `a c` goes beside `a n` in `tde-nav`. `None`
/// when the toggle's first key needs a table, or a bind, of its own.
fn context_table(
    nav: &[Key],
    attention: &[Key],
    dash: &[Key],
    keys: &[Key],
) -> Option<&'static str> {
    let [first, _] = keys else {
        return None;
    };
    [
        (nav, NAV_TABLE),
        (attention, "tde-attention"),
        (dash, "tde-dash"),
    ]
    .into_iter()
    .find(|(k, _)| k.len() == 2 && k[0] == *first)
    .map(|(_, table)| table)
}

/// The `.tmux.conf` lines that show or hide the context sidebar on `prefix <keys>`:
/// one key binds it in the prefix table; two keys bind the second in the table
/// another tde bind opened for the same first key ([`context_table`]), else in a
/// `tde-context` table of its own. They run `tde context --toggle` for the client
/// that pressed the key. Empty `keys` prints nothing.
pub fn export_tmux_context(
    nav: &[Key],
    attention: &[Key],
    dash: &[Key],
    keys: &[Key],
) -> Result<String, KeyError> {
    let run = "run-shell -b \"tde context --toggle --client '#{client_name}'\"";
    let note = format!(
        "# tde context: prefix {} shows or hides the context sidebar \
         (`tde context --toggle`).",
        format_keys(keys)
    );
    let mut out = String::new();
    match keys {
        [] => {}
        [one] => {
            let _ = writeln!(out, "{note}");
            let _ = writeln!(out, "bind-key {} {run}", tmux_key_arg(*one));
        }
        [first, second] => {
            let _ = writeln!(out, "{note}");
            let table = context_table(nav, attention, dash, keys).unwrap_or_else(|| {
                let _ = writeln!(
                    out,
                    "bind-key {} switch-client -T tde-context",
                    tmux_key_arg(*first)
                );
                "tde-context"
            });
            let _ = writeln!(out, "bind-key -T {table} {} {run}", tmux_key_arg(*second));
        }
        _ => return Err(KeyError::Sequence(format_keys(keys))),
    }
    Ok(out)
}

/// The `keys.lua` line that shows or hides the context sidebar on `prefix <keys>`:
/// the action `tde_context` runs `tde context --toggle`; dotfiles defines it beside
/// `tde_nav`.
pub fn export_rex_context(prefix: &[Key], keys: &[Key]) -> String {
    if keys.is_empty() {
        return String::new();
    }
    let mut seq: Vec<String> = prefix.iter().map(|k| lua_key(*k)).collect();
    seq.extend(keys.iter().map(|k| lua_key(*k)));
    format!(
        "rex.bind(\"{}\", \"tde_context\") -- tde context --toggle\n",
        seq.join(">")
    )
}

/// The `.tmux.conf` lines for the command line (decision 22): `prefix <keys>` runs
/// `tde cmd --open` for the client that pressed it, and tmux's own command prompt
/// moves to `prefix M-:`. Empty `keys` prints nothing.
pub fn export_tmux_cmd(keys: &[Key]) -> Result<String, KeyError> {
    let mut out = String::new();
    match keys {
        [] => {}
        [one] => {
            let _ = writeln!(
                out,
                "# tde command line: prefix {} opens it along the bottom (`tde cmd --open`); \
                 tmux's own prompt moves to prefix M-:.",
                format_keys(keys)
            );
            let _ = writeln!(
                out,
                "bind-key {} run-shell -b \"tde cmd --open --client '#{{client_name}}'\"",
                tmux_key_arg(*one)
            );
            let _ = writeln!(out, "bind-key {} command-prompt", to_tmux(TMUX_PROMPT));
        }
        _ => return Err(KeyError::Sequence(format_keys(keys))),
    }
    Ok(out)
}

/// The `keys.lua` line for the command line: `prefix <keys>` runs the action
/// `tde_cmd`, which dotfiles defines as a one-line split along the bottom running
/// `tde cmd`. Rex has no command prompt of its own to move.
pub fn export_rex_cmd(prefix: &[Key], keys: &[Key]) -> String {
    if keys.is_empty() {
        return String::new();
    }
    let mut seq: Vec<String> = prefix.iter().map(|k| lua_key(*k)).collect();
    seq.extend(keys.iter().map(|k| lua_key(*k)));
    format!(
        "rex.bind(\"{}\", \"tde_cmd\") -- tde cmd: the command line\n",
        seq.join(">")
    )
}

/// What one of tde's own keys after the sub-prefix opens ([`SUB_KEYS`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubKind {
    /// The portal (`tde portal`), when `keys.launch` binds it.
    Portal,
    /// A mark, then its letter (`tde jump <letter>`), when `keys.jump` binds it.
    Mark,
    /// The command line (`tde cmd --open`).
    Command,
    /// `tde observe`, which asks for the service.
    Observe,
    /// Your actions (`actions:`), then the action's `key` (`tde run <name>`), when
    /// one has a key.
    Actions,
    /// The suggested action (`on:`): `tde run --suggested`, what the status bar
    /// shows beside `!`. The built-in `tde:suggested`.
    Suggested,
    /// Every key, searchable (`tde keys --menu` in a popup or float).
    Keys,
}

/// One of tde's own keys after the sub-prefix: the key, which-key's label for it,
/// and what it opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubKey {
    /// The key after the sub-prefix.
    pub key: char,
    /// What which-key, `tde keys` and the export comments call it.
    pub label: &'static str,
    /// What it opens.
    pub kind: SubKind,
}

/// The keys tde binds after the sub-prefix besides its configured ones (decision
/// 46, P13), in which-key's order: the first [`SUB_KEYS_LEAD`] come before the
/// configured keys, the rest after. A configured two-key bind that shares the
/// sub-prefix may not use them ([`Exports::check_sub_keys`]).
pub const SUB_KEYS: [SubKey; 7] = [
    SubKey {
        key: 'p',
        label: "portal",
        kind: SubKind::Portal,
    },
    SubKey {
        key: '\'',
        label: "jump to mark",
        kind: SubKind::Mark,
    },
    SubKey {
        key: ':',
        label: "command line",
        kind: SubKind::Command,
    },
    SubKey {
        key: 'o',
        label: "observe",
        kind: SubKind::Observe,
    },
    SubKey {
        key: 'x',
        label: "actions",
        kind: SubKind::Actions,
    },
    SubKey {
        key: '!',
        label: "suggested action",
        kind: SubKind::Suggested,
    },
    SubKey {
        key: '?',
        label: "all keys",
        kind: SubKind::Keys,
    },
];

/// How many of [`SUB_KEYS`] which-key shows before the configured keys (SurfKeys:
/// `p ' :` on the first row).
const SUB_KEYS_LEAD: usize = 3;

/// One key after the sub-prefix as which-key and `tde keys` list it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubEntry {
    /// The key after the sub-prefix.
    pub key: Key,
    /// What it does.
    pub label: String,
    /// Whether the export binds it: a key that is not live is listed muted and
    /// does nothing.
    pub live: bool,
}

/// The label of the nav's back key in the [`NAV_TABLE`] table.
const BACK_LABEL: &str = "back to the nav";

impl Exports {
    /// The sub-prefix key (decision 46): the first of a two-key nav toggle, whose
    /// table the which-key replays into. `None` when the nav toggle is one key.
    pub fn sub_prefix(&self) -> Option<Key> {
        match self.nav_toggle.as_slice() {
            [first, _] => Some(*first),
            _ => None,
        }
    }

    /// Whether the export binds one of [`SUB_KEYS`].
    const fn sub_key_live(&self, kind: SubKind) -> bool {
        match kind {
            SubKind::Portal => !self.launch.is_empty(),
            SubKind::Mark => !self.jump.is_empty(),
            SubKind::Command => !self.command.is_empty(),
            SubKind::Actions => !self.actions.is_empty(),
            SubKind::Observe | SubKind::Keys | SubKind::Suggested => true,
        }
    }

    /// The configured keys the export binds in the [`NAV_TABLE`] table, each with
    /// its label: the nav toggle's second key, the attention, dashboard and
    /// context keys that share its first key, and the nav's back key `b`. The
    /// table choice is the export's own ([`attention_table`], [`dash_table`],
    /// [`context_table`], [`nav_back_key`]), so the which-key lists exactly what
    /// tmux binds there.
    fn nav_table_keys(&self) -> Vec<(Key, &'static str)> {
        let [_, toggle] = self.nav_toggle.as_slice() else {
            return Vec::new();
        };
        let in_nav = |table: Option<&str>, keys: &[Key]| match keys {
            [_, k] if table == Some(NAV_TABLE) => Some(*k),
            _ => None,
        };
        let mut out = vec![(*toggle, "toggle nav")];
        out.extend(
            in_nav(
                context_table(
                    &self.nav_toggle,
                    &self.attention,
                    &self.dash,
                    &self.context_toggle,
                ),
                &self.context_toggle,
            )
            .map(|k| (k, "toggle context")),
        );
        out.extend(
            in_nav(
                dash_table(&self.nav_toggle, &self.attention, &self.dash),
                &self.dash,
            )
            .map(|k| (k, "dashboard")),
        );
        out.extend(
            in_nav(
                attention_table(&self.nav_toggle, &self.attention),
                &self.attention,
            )
            .map(|k| (k, "next needs you")),
        );
        // A configured key on `b` is bound after the back key, so it wins in tmux.
        if let Some(b) = nav_back_key(&self.nav_toggle)
            && !out.iter().any(|(k, _)| *k == b)
        {
            out.push((b, BACK_LABEL));
        }
        out
    }

    /// Everything after the sub-prefix, in which-key's order (SurfKeys): tde's own
    /// keys ([`SUB_KEYS`]) around the configured keys of the [`NAV_TABLE`] table.
    /// Every key the export binds in that table is here and live, so which-key
    /// replays every one of them. Empty when the nav toggle is one key.
    pub fn sub_entries(&self) -> Vec<SubEntry> {
        if self.sub_prefix().is_none() {
            return Vec::new();
        }
        let own = |s: &SubKey| SubEntry {
            key: Key::Char(s.key),
            label: s.label.to_owned(),
            live: self.sub_key_live(s.kind),
        };
        let (lead, tail) = SUB_KEYS.split_at(SUB_KEYS_LEAD);
        // With no action keyed, `x` is not shown at all: there is nothing to come.
        let tail = tail
            .iter()
            .filter(|s| s.kind != SubKind::Actions || self.sub_key_live(s.kind));
        lead.iter()
            .map(own)
            .chain(
                self.nav_table_keys()
                    .into_iter()
                    .map(|(key, label)| SubEntry {
                        key,
                        label: label.to_owned(),
                        live: true,
                    }),
            )
            .chain(tail.map(own))
            .collect()
    }

    /// The sub-prefix's own keys ([`SUB_KEYS`]) are tde's: a configured two-key
    /// bind that starts with the sub-prefix may not take one (decision 46), and
    /// every key in the [`NAV_TABLE`] table must be one the which-key can replay
    /// ([`which_key_replay`]). The error names the config key.
    pub fn check_sub_keys(&self) -> Result<(), String> {
        let Some(sub) = self.sub_prefix() else {
            return Ok(());
        };
        for (name, keys) in [
            ("keys.nav_toggle", &self.nav_toggle),
            ("keys.attention", &self.attention),
            ("keys.dash", &self.dash),
            ("keys.context_toggle", &self.context_toggle),
        ] {
            let [first, second] = keys.as_slice() else {
                continue;
            };
            if *first != sub {
                continue;
            }
            if let Some(own) = SUB_KEYS.iter().find(|s| Key::Char(s.key) == *second) {
                return Err(format!(
                    "{name}: {} is the sub-prefix's {} key",
                    format_keys(keys),
                    own.label
                ));
            }
            if which_key_replay(*second).is_none() {
                return Err(format!(
                    "{name}: {} cannot be replayed by the which-key after prefix {sub}",
                    format_keys(keys)
                ));
            }
        }
        Ok(())
    }
}

/// The tmux command one of [`SUB_KEYS`] runs in the [`NAV_TABLE`] table, `None`
/// for one with nothing to run. `tde observe` runs bare, so it asks for the service,
/// in a popup sized like the portal's, the phone's layout (`--full`) when the popup
/// is the whole window.
fn tmux_sub_action(kind: SubKind) -> Option<String> {
    match kind {
        SubKind::Portal => Some(client_popup("tde · portal", "'tde portal'", "'tde portal'")),
        SubKind::Mark => Some("switch-client -T tde-jump".to_owned()),
        SubKind::Command => {
            Some("run-shell -b \"tde cmd --open --client '#{client_name}'\"".to_owned())
        }
        SubKind::Observe => Some(sized_popup(
            "tde · observe",
            "'tde observe --full'",
            "'tde observe'",
        )),
        SubKind::Actions => Some(format!("switch-client -T {ACTIONS_TABLE}")),
        // Left running (`-b`): the action opens beside the pane the key was
        // pressed in, on the suggestion's own row.
        SubKind::Suggested => {
            Some("run-shell -b \"tde run --suggested --beside '#{pane_id}'\"".to_owned())
        }
        SubKind::Keys => Some(key_menu_action()),
    }
}

/// The tmux bind of one action's key in [`ACTIONS_TABLE`]: `tde run` on the pane the
/// keys were pressed in, left running (`-b`) so its popup or split opens on its own.
/// An action's name is letters, digits, `-` and `_`, so it needs no quoting.
fn tmux_action_bind(name: &str, key: Key) -> String {
    format!(
        "bind-key -T {ACTIONS_TABLE} {} run-shell -b \"tde run {name} --target '#{{pane_id}}'\"",
        tmux_key_arg(key)
    )
}

/// The Rex action name `prefix <sub> x <key>` names for action `name`.
fn rex_action_name(name: &str) -> String {
    format!("tde_run_{}", name.replace('-', "_"))
}

/// What `prefix a ?` runs in tmux: the key menu (`tde keys --menu`, P5) in a
/// borderless popup (the menu draws its own frame), the whole window below 60
/// columns and 80% x 70% above. Enter in the menu leaves
/// the tmux commands that replay the chosen key in this client's
/// [`WHICH_KEY_OPTION`], and they run once the popup has closed: a key that opens
/// a popup of its own (the portal) could not open it over this one.
///
/// As in [`which_key_action`], the outer `run-shell -C` expands the formats once:
/// `#{client_pid}` into the option's name, and the width test into the popup's size
/// (`display-popup` reads `-w` and `-h` as they are). `##{` survives as `#{`, read
/// after the popup closed. `-EE` keeps the popup open when `tde keys --menu` fails.
pub fn key_menu_action() -> String {
    popup_then_run(
        |opt| {
            format!(
                "display-popup -B -EE -w #{{?{NARROW_CLIENT},100%,80%}} \
                 -h #{{?{NARROW_CLIENT},100%,70%}} 'tde keys --menu --tmux-option {opt}'"
            )
        },
        "",
        str::to_owned,
    )
}

/// The header comment of the sub-prefix's lines, from [`SUB_KEYS`]: the keys the
/// export binds, each with its label.
fn sub_header(e: &Exports, sub: Key, lead: &str) -> String {
    let keys: Vec<String> = SUB_KEYS
        .iter()
        .filter(|s| e.sub_key_live(s.kind))
        .map(|s| format!("{} {}", s.key, s.label))
        .collect();
    format!(
        "{lead} tde sub-prefix: prefix {sub} then {}.\n",
        keys.join(", ")
    )
}

/// The `.tmux.conf` lines for the keys after the sub-prefix that are not config
/// keys of their own ([`SUB_KEYS`]), in the [`NAV_TABLE`] table the which-key
/// replays into. Nothing when the nav toggle is one key.
pub fn export_tmux_sub(exports: &Exports) -> String {
    let Some(sub) = exports.sub_prefix() else {
        return String::new();
    };
    let mut out = sub_header(exports, sub, "#");
    for s in &SUB_KEYS {
        // `x` shows which-key again, over your actions' keys, when every one of
        // them can be chosen there and replayed; else it opens their table as it is
        // (an action on `C-g` would only cancel the which-key).
        let which = (s.kind == SubKind::Actions
            && exports
                .actions
                .iter()
                .all(|(_, k)| which_key_replay(*k).is_some() && !crate::whichkey::cancels(*k)))
        .then(actions_which_key_action);
        if exports.sub_key_live(s.kind)
            && let Some(action) = which.or_else(|| tmux_sub_action(s.kind))
        {
            let _ = writeln!(
                out,
                "bind-key -T {NAV_TABLE} {} {action}",
                tmux_key_arg(Key::Char(s.key))
            );
        }
    }
    for (name, key) in &exports.actions {
        let _ = writeln!(out, "{}", tmux_action_bind(name, *key));
    }
    out
}

/// The `keys.lua` lines for the same keys ([`export_tmux_sub`]): sequences after
/// `prefix <sub>` naming the actions the other lines name, and `tde_keys`, which
/// runs `tde keys --menu` in a float. Rex shows no which-key of tde's: a key that starts
/// a sequence cannot also run an action.
pub fn export_rex_sub(prefix: &[Key], exports: &Exports) -> String {
    let Some(sub) = exports.sub_prefix() else {
        return String::new();
    };
    let mut head: Vec<String> = prefix.iter().map(|k| lua_key(*k)).collect();
    head.push(lua_key(sub));
    let mut out = sub_header(exports, sub, "--");
    for s in SUB_KEYS.iter().filter(|s| exports.sub_key_live(s.kind)) {
        let mut seq = head.clone();
        seq.push(lua_key(Key::Char(s.key)));
        let seq = seq.join(">");
        match s.kind {
            SubKind::Portal => {
                let _ = writeln!(out, "rex.bind(\"{seq}\", \"tde_portal\")");
            }
            SubKind::Mark => {
                for c in mark_letters() {
                    let action = if c.is_ascii_uppercase() {
                        format!("tde_jump_upper_{}", c.to_ascii_lowercase())
                    } else {
                        format!("tde_jump_{c}")
                    };
                    let _ = writeln!(
                        out,
                        "rex.bind(\"{seq}>{}\", \"{action}\") -- tde jump {c}",
                        lua_key(Key::Char(c))
                    );
                }
            }
            SubKind::Command => {
                let _ = writeln!(
                    out,
                    "rex.bind(\"{seq}\", \"tde_cmd\") -- tde cmd: the command line"
                );
            }
            SubKind::Keys => {
                let _ = writeln!(
                    out,
                    "rex.bind(\"{seq}\", \"tde_keys\") -- tde keys --menu in a float"
                );
                out.push_str(REX_KEYS_ACTION);
            }
            SubKind::Observe => {
                let _ = writeln!(
                    out,
                    "rex.bind(\"{seq}\", \"tde_observe\") -- tde observe in a float"
                );
                out.push_str(REX_OBSERVE_ACTION);
            }
            SubKind::Suggested => {
                let _ = writeln!(
                    out,
                    "rex.bind(\"{seq}\", \"tde_suggested\") -- tde run --suggested"
                );
                out.push_str(REX_SUGGESTED_ACTION);
            }
            SubKind::Actions => {
                for (name, key) in &exports.actions {
                    let _ = writeln!(
                        out,
                        "rex.bind(\"{seq}>{}\", \"{}\") -- tde run {name}",
                        lua_key(*key),
                        rex_action_name(name)
                    );
                }
                out.push_str(REX_RUN_ACTION);
            }
        }
    }
    out
}

/// How to define the `tde_run_<name>` actions `prefix a x <key>` names in Rex, as a
/// comment after their binds, like [`REX_KEYS_ACTION`]: each opens a floating layer
/// running `tde run <name> --here`, on the layer's own directory.
pub const REX_RUN_ACTION: &str = "\
-- each tde_run_<name> is yours to define in keys.lua; for an action named lazygit:
-- rex.action({
--   name = \"tde_run_lazygit\",
--   title = \"tde: run lazygit\",
--   run = function(ctx)
--     rex.session.new_layer({
--       bounds = { 0.1, 0.15, 0.8, 0.7 },
--       focus = true,
--       layout = { block = {
--         flavor = \"com.superlogical.terminal.shell\",
--         label = \"tde · lazygit\",
--         options = { command = { \"tde\", \"run\", \"lazygit\", \"--here\" } },
--       } },
--     })
--   end,
-- })
";

/// The `tde_suggested` action `prefix a !` names in Rex, as a comment after its
/// bind, like [`REX_KEYS_ACTION`]: the suggested action run in a floating layer,
/// `--here`, the way [`REX_RUN_ACTION`] runs one of yours.
pub const REX_SUGGESTED_ACTION: &str = "\
-- tde_suggested is yours to define in keys.lua, exactly this:
-- rex.action({
--   name = \"tde_suggested\",
--   title = \"tde: run the suggested action\",
--   run = function(ctx)
--     rex.session.new_layer({
--       bounds = { 0.1, 0.15, 0.8, 0.7 },
--       focus = true,
--       layout = { block = {
--         flavor = \"com.superlogical.terminal.shell\",
--         label = \"tde · suggested\",
--         options = { command = { \"tde\", \"run\", \"--suggested\", \"--here\" } },
--       } },
--     })
--   end,
-- })
";

/// The `tde_observe` action `prefix a o` names in Rex, as a comment after its
/// bind, like [`REX_KEYS_ACTION`]: `tde observe` in a floating layer the size of
/// the portal's float. It asks for the service, and `⏎` on a source opens it in a
/// pane beside.
pub const REX_OBSERVE_ACTION: &str = "\
-- tde_observe is yours to define in keys.lua, exactly this:
-- rex.action({
--   name = \"tde_observe\",
--   title = \"tde: observe a service\",
--   run = function(ctx)
--     rex.session.new_layer({
--       bounds = { 0.1, 0.15, 0.8, 0.7 },
--       focus = true,
--       layout = { block = {
--         flavor = \"com.superlogical.terminal.shell\",
--         label = \"tde · observe\",
--         options = { command = { \"tde\", \"observe\" } },
--       } },
--     })
--   end,
-- })
";

/// The `tde_keys` action `prefix a ?` names in Rex, as a comment after its bind:
/// tde never writes `keys.lua`, so the action is the user's to define, and this is
/// all it takes. It opens `tde keys --menu` in a floating layer the size of the
/// portal's float; the menu hides that layer before it runs a key, so the key acts
/// on the pane the float was opened over.
pub const REX_KEYS_ACTION: &str = "\
-- tde_keys is yours to define in keys.lua, exactly this:
-- rex.action({
--   name = \"tde_keys\",
--   title = \"tde: every key\",
--   run = function(ctx)
--     rex.session.new_layer({
--       bounds = { 0.1, 0.15, 0.8, 0.7 },
--       focus = true,
--       layout = { block = {
--         flavor = \"com.superlogical.terminal.shell\",
--         label = \"tde · keys\",
--         options = { command = { \"tde\", \"keys\", \"--menu\" } },
--       } },
--     })
--   end,
-- })
";

/// The collisions as `tde keys --check` prints them: one line per tde key and
/// multiplexer binding, naming every context the key is bound in.
pub fn describe(found: &[Collision<'_>], file: &str) -> Vec<String> {
    let mut out: Vec<(String, Vec<&str>)> = Vec::new();
    for c in found {
        let at = match (&c.file, c.line) {
            (_, 0) => String::new(),
            (Some(f), n) => format!(" ({f}:{n})"),
            (None, n) => format!(" ({file}:{n})"),
        };
        let at = match &c.also {
            Some(a) => format!("{at}; also {a}"),
            None => at,
        };
        let head = format!(
            "{:<8} {:<16}",
            format_keys(&c.binding.keys),
            c.binding.action.name()
        );
        let tail = format!("collides with {}{at}", c.what);
        let key = format!("{head}\u{0}{tail}");
        match out.iter_mut().find(|(k, _)| *k == key) {
            Some((_, ctx)) => ctx.push(c.binding.context.name()),
            None => out.push((key, vec![c.binding.context.name()])),
        }
    }
    out.into_iter()
        .map(|(k, ctx)| {
            let (head, tail) = k.split_once('\u{0}').unwrap_or((&k, ""));
            format!("{head} {:<14} {tail}", ctx.join(", "))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::{Action, Context};

    #[test]
    fn the_control_filter_names_the_control_option() {
        assert_eq!(
            CONTROL_FILTER,
            format!(
                "#{{?{},0,1}}",
                tde_adapters::mux::tmux_control::CONTROL_OPTION
            )
        );
    }

    const TMUX: &str = r#"
# a fixture, not anyone's real config
set -g prefix C-a
unbind C-b
bind-key -n C-k select-pane -U   # navigator
bind -n M-x run-shell "echo hi"
bind-key -T root F2 new-window
bind-key -T copy-mode-vi v send -X begin-selection
bind r source-file ~/.tmux.conf
bind -N "a note" -r h resize-pane -L
bind -rn C-l select-pane -R
bind -n "C-odd key" display hi
"#;

    const REX: &str = r#"
local P = "ctrl+b>"
local function bind(k, action) rex.bind(P .. k, action) end
bind("c", "client.tab.new")
rex.bind("ctrl+b>d", "client.detach")
rex.bind("ctrl+j", "smart_focus") -- root
rex.bind("cmd+k", "clear")
rex.bind("alt+r", "client.config.reload")
rex.bind("ctrl+shift+v", "pane.paste")
rex.bind("resize/left", "pane.resize")
for _, k in ipairs({ "h", "l" }) do rex.bind("ctrl+" .. k, "focus") end
"#;

    #[test]
    fn tmux_prefix_root_keys_and_skips() {
        let b = parse_tmux(TMUX);
        assert_eq!(b.prefix, vec![Key::Ctrl('a')]);
        let keys: Vec<Key> = b.root.iter().map(|r| r.key).collect();
        assert_eq!(
            keys,
            vec![Key::Ctrl('k'), Key::Alt('x'), Key::F(2), Key::Ctrl('l')]
        );
        assert_eq!(b.root[0].line, 5);
        assert_eq!(b.skipped.len(), 1, "{:?}", b.skipped);
        assert_eq!(parse_tmux("").prefix, vec![Key::Ctrl('b')]);
    }

    #[test]
    fn rex_prefix_root_keys_and_skips() {
        let b = parse_rex(REX);
        assert_eq!(b.prefix, vec![Key::Ctrl('b')]);
        let keys: Vec<Key> = b.root.iter().map(|r| r.key).collect();
        assert_eq!(keys, vec![Key::Ctrl('j'), Key::Alt('r')]);
        // `P .. k` and `"ctrl+" .. k` are built at run time.
        assert_eq!(b.skipped.len(), 2, "{:?}", b.skipped);
    }

    #[test]
    fn collisions_name_the_tde_key_and_the_mux_line() {
        // The presets bind none of C-h/j/k/l, so a user who wants them says so.
        let mut cfg = tde_core::keys::KeysConfig {
            preset: tde_core::KeyPreset::Fzf,
            ..Default::default()
        };
        for ctx in [&mut cfg.normal, &mut cfg.insert] {
            ctx.insert("C-k".to_owned(), "tde:actions".to_owned());
        }
        cfg.insert.insert("C-j".to_owned(), "tde:down".to_owned());
        let map = Keymap::from_config(&cfg).expect("keymap");
        let tmux = parse_tmux(TMUX);
        let found = collisions(&map, &tmux);
        let has = |k: Key, a: Action| {
            found
                .iter()
                .any(|c| c.binding.keys[0] == k && c.binding.action == a)
        };
        assert!(
            has(Key::Ctrl('a'), Action::ModeAll),
            "fzf C-a is the tmux prefix here"
        );
        assert!(has(Key::Ctrl('k'), Action::Actions));
        let line = found
            .iter()
            .find(|c| c.binding.keys[0] == Key::Ctrl('k'))
            .map(|c| c.line);
        assert_eq!(line, Some(5));
        let rex = collisions(&map, &parse_rex(REX));
        assert!(
            rex.iter()
                .any(|c| c.binding.action == Action::Down && c.binding.context == Context::Insert)
        );
        assert!(collisions(&Keymap::default(), &parse_rex("")).is_empty());
        let lines = describe(&found, "tmux.conf");
        let ck: Vec<&String> = lines.iter().filter(|l| l.starts_with("C-k ")).collect();
        assert_eq!(ck.len(), 1, "{lines:?}");
        assert!(
            ck[0].contains("normal, insert") && ck[0].contains("(tmux.conf:5)"),
            "{}",
            ck[0]
        );
    }

    #[test]
    fn export_prints_bind_lines_under_the_prefix() {
        let launch = vec![vec![Key::Ctrl('s')], vec![Key::Char('S')]];
        let t = export_tmux(&launch).expect("one key each");
        assert_eq!(
            export_tmux(&[vec![Key::Char('g'), Key::Char('g')]]),
            Err(KeyError::Sequence("g g".to_owned()))
        );
        assert!(
            t.contains(
                "bind-key C-s run-shell -C \"if-shell -F \\\"#{e|<|:#{client_width},60}\\\" \
                 \\\"display-popup -E -w 100% -h 100% -T 'tde · portal' \
                 'tde portal --client #{client_name}'\\\" \
                 \\\"display-popup -E -w 80% -h 70% -T 'tde · portal' \
                 'tde portal --client #{client_name}'\\\"\"\n"
            ),
            "{t}"
        );
        assert!(t.contains("bind-key S run-shell -C"), "{t}");
        let r = export_rex(&[Key::Ctrl('b')], &launch);
        assert!(
            r.contains("rex.bind(\"ctrl+b>ctrl+s\", \"tde_portal\")"),
            "{r}"
        );
        assert!(
            r.contains("rex.bind(\"ctrl+b>shift+s\", \"tde_portal\")"),
            "{r}"
        );
        // What export prints, check reads back.
        assert!(parse_tmux(&t).root.is_empty());
        assert!(parse_rex(&r).root.is_empty());
    }

    #[test]
    fn tmux_words_honour_quotes_and_comments() {
        assert_eq!(
            words(r#"bind -n "C-k" run 'a b' # c"#),
            vec!["bind", "-n", "C-k", "run", "a b"]
        );
        assert_eq!(words("# only a comment"), Vec::<String>::new());
        assert_eq!(
            words_quoted(r#"source-file '~/a' "~/b" ~/c"#),
            vec![
                ("source-file".to_owned(), false),
                ("~/a".to_owned(), true),
                ("~/b".to_owned(), false),
                ("~/c".to_owned(), false),
            ]
        );
    }

    #[test]
    fn views_with_a_key_get_their_own_bind_line() {
        let views = vec![
            ("agents".to_owned(), vec![Key::Char('A')]),
            ("odd name".to_owned(), vec![Key::Char('o')]),
        ];
        let t = export_tmux_views(&views).expect("one key each");
        assert!(t.contains("bind-key A run-shell -C"), "{t}");
        assert!(
            t.contains("'tde portal --view agents --client #{client_name}'"),
            "{t}"
        );
        assert!(t.contains("# skipped view \"odd name\""), "{t}");
        assert!(!t.contains("bind-key o"), "{t}");
        assert_eq!(
            export_tmux_views(&[("a".to_owned(), vec![Key::Char('g'), Key::Char('g')])]),
            Err(KeyError::Sequence("g g".to_owned()))
        );
        let r = export_rex_views(&[Key::Ctrl('b')], &views);
        assert!(
            r.contains("rex.bind(\"ctrl+b>shift+a\", \"tde_portal_agents\")"),
            "{r}"
        );
        assert!(parse_tmux(&t).root.is_empty());
    }

    #[test]
    fn a_key_bound_twice_is_found() {
        let launch = vec![vec![Key::Ctrl('s')], vec![Key::Char('S')]];
        let view = |n: &str, k: Key| (n.to_owned(), vec![k]);
        assert_eq!(duplicate_bind(&launch, &[view("a", Key::Char('A'))]), None);
        assert_eq!(
            duplicate_bind(&launch, &[view("a", Key::Char('S'))]).as_deref(),
            Some("views.a.key: S is already bound by keys.launch")
        );
        assert_eq!(
            duplicate_bind(&[], &[view("a", Key::Char('A')), view("b", Key::Char('A'))]).as_deref(),
            Some("views.b.key: A is already bound by views.a.key")
        );
        assert!(duplicate_bind(&[vec![Key::Char('x')], vec![Key::Char('x')]], &[]).is_some());
    }
}

#[cfg(test)]
mod prefix_tests {
    use super::*;
    use crate::keys::parse_keys;

    fn keys(s: &str) -> Vec<Key> {
        parse_keys(s).expect("keys")
    }

    /// The default config's exports: `C-s`, the built-in views, `'`, `a n`, `a a`,
    /// `a d`.
    fn defaults() -> Exports {
        Exports {
            launch: vec![keys("C-s")],
            views: vec![("sessions".to_owned(), keys("S"))],
            jump: vec![keys("'")],
            nav_toggle: keys("a n"),
            attention: keys("a a"),
            dash: keys("a d"),
            context_toggle: keys("a c"),
            command: vec![Key::Char(':')],
            actions: Vec::new(),
            root: Vec::new(),
            inside: Vec::new(),
            menu_only: Vec::new(),
        }
    }

    #[test]
    fn the_tmux_defaults_hold_the_keys_tde_can_bind() {
        let t = tmux_defaults();
        let has = |k: Key| {
            t.iter()
                .any(|b| b.keys == [k] && b.source == BindSource::Default)
        };
        assert!(has(Key::Char('\'')));
        assert!(has(Key::Char('s')));
        assert!(has(Key::Char('"')));
        assert!(!has(Key::Char('S')), "S is not a tmux default");
        // Every entry parses: one that did not would be a silent hole.
        assert_eq!(t.len(), TMUX_DEFAULT_PREFIX.len());
    }

    #[test]
    fn tmux_exports_bind_one_key_and_share_the_nav_table() {
        let got = defaults().prefix_keys("tmux", &keys("C-b"));
        let shown: Vec<(String, String)> = got
            .iter()
            .map(|(by, k)| (by.clone(), format_keys(k)))
            .collect();
        let want: Vec<(String, String)> = [
            ("keys.launch", "C-s"),
            ("keys.nav_toggle", "a"),
            ("views.sessions.key", "S"),
            ("keys.jump", "'"),
            ("tde cmd", ":"),
            ("tmux prompt", "M-:"),
        ]
        .iter()
        .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
        .collect();
        assert_eq!(shown, want);
        let rex = defaults().prefix_keys("rex", &keys("C-b"));
        assert!(
            rex.iter()
                .any(|(by, k)| by == "keys.attention" && *k == keys("C-b a a"))
        );
    }

    #[test]
    fn the_rc_file_rebinds_and_unbinds_over_the_defaults() {
        let b = parse_tmux("bind S run sesh\nunbind s\nbind -T prefix x display hi\n");
        let at = |k: Key| b.table.iter().find(|t| t.keys == [k]);
        assert_eq!(
            at(Key::Char('S')).map(|t| t.source.clone()),
            Some(BindSource::Line(1))
        );
        assert!(at(Key::Char('s')).is_none());
        assert_eq!(
            at(Key::Char('x')).map(|t| t.source.clone()),
            Some(BindSource::Line(3))
        );
        assert_eq!(
            at(Key::Char('\'')).map(|t| t.source.clone()),
            Some(BindSource::Default)
        );
        // `-n` and other tables leave the prefix table alone; `-a` empties it.
        let b = parse_tmux("unbind -n \"'\"\nunbind -T copy-mode c\n");
        assert_eq!(b.table.len(), TMUX_DEFAULT_PREFIX.len());
        assert!(parse_tmux("unbind -a\n").table.is_empty());
    }

    #[test]
    fn tde_takes_tmux_s_colon_and_moves_its_prompt_but_a_user_s_own_binding_collides() {
        let ex = defaults().prefix_keys("tmux", &keys("C-b"));
        let own = defaults().own("tmux", &keys("C-b"));
        let on_colon = |b: &MuxBinds| -> Vec<String> {
            prefix_collisions(&ex, &own, b)
                .into_iter()
                .filter(|c| c.by == "tde cmd" || c.by == "tmux prompt")
                .map(|c| format!("{} {}", c.by, c.what))
                .collect()
        };
        // tmux's own prompt on `:`, as a default or written out, is tde's to move.
        assert!(on_colon(&parse_tmux("")).is_empty());
        assert!(on_colon(&parse_tmux("bind-key : command-prompt\n")).is_empty());
        // The export's own lines: `:` runs `tde cmd`, `M-:` is tmux's prompt.
        let text = defaults().tmux_text("").expect("export");
        assert!(
            text.contains("bind-key : run-shell -b \"tde cmd --open"),
            "{text}"
        );
        assert!(text.contains("bind-key M-: command-prompt\n"), "{text}");
        assert!(prefix_collisions(&ex, &own, &parse_tmux(&text)).is_empty());
        // Anything else a user binds on either key collides.
        let user = parse_tmux(
            "bind : display hi\nbind M-: choose-tree\nbind-key : command-prompt -p go\n",
        );
        assert_eq!(
            on_colon(&user),
            [
                "tde cmd bind-key : command-prompt -p go",
                "tmux prompt bind M-: choose-tree",
            ]
        );
        // Rex has no prompt of its own: its `:` is the action tde_cmd.
        let rex = defaults().rex_text(&keys("C-b"), "");
        assert!(rex.contains("rex.bind(\"ctrl+b>:\", \"tde_cmd\")"), "{rex}");
    }

    #[test]
    fn prefix_collisions_skip_tde_s_own_lines() {
        let ex = defaults().prefix_keys("tmux", &keys("C-b"));
        let user = parse_tmux("bind S run sesh\n");
        let own = defaults().own("tmux", &keys("C-b"));
        let found = prefix_collisions(&ex, &own, &user);
        let by: Vec<&str> = found.iter().map(|c| c.by.as_str()).collect();
        assert_eq!(by, vec!["views.sessions.key", "keys.jump"]);
        let lines = describe_prefix(&found, "tmux.conf");
        assert!(lines[0].starts_with("prefix S "), "{lines:?}");
        assert!(
            lines[0].ends_with("collides with bind S run sesh (tmux.conf:1)"),
            "{lines:?}"
        );
        assert!(lines[1].ends_with("tmux default: Prompt for window index to select"));
        let own_lines = export_tmux_jump(&[keys("'")]).expect("jump")
            + &export_tmux_views(&[("sessions".to_owned(), keys("S"))]).expect("views")
            + &export_tmux_nav(&keys("a n")).expect("nav");
        let lines = parse_tmux(&own_lines);
        assert!(prefix_collisions(&ex, &own, &lines).is_empty());
    }

    #[test]
    fn rex_sequences_collide_with_the_sequences_they_start() {
        let ex = defaults().prefix_keys("rex", &keys("C-b"));
        let b = parse_rex(
            "rex.bind(\"ctrl+b>a\", \"mine\")\nrex.bind(\"ctrl+b>a>x\", \"deeper\")\n\
             rex.bind(\"ctrl+b>shift+s\", \"tde_portal_sessions\")\n",
        );
        let own = defaults().own("rex", &keys("C-b"));
        let found = prefix_collisions(&ex, &own, &b);
        // `ctrl+b>a` is under `a n`, `a a`, `a d`, `a c` and the sub-prefix's own
        // `a p`, `a '`, `a :`, `a o`, `a !` and `a ?`; `a x` is under none.
        let by: Vec<&str> = found.iter().map(|c| c.by.as_str()).collect();
        assert_eq!(
            by,
            vec![
                "keys.nav_toggle",
                "keys.attention",
                "keys.dash",
                "keys.context_toggle",
                "tde sub-prefix",
                "tde sub-prefix",
                "tde sub-prefix",
                "tde sub-prefix",
                "tde sub-prefix",
                "tde sub-prefix"
            ]
        );
        assert!(found.iter().all(|c| c.source == BindSource::Line(1)));
        let b = parse_rex("rex.bind(\"ctrl+b>a\", \"mine\")\nrex.unbind(\"ctrl+b>a\")\n");
        assert!(b.table.is_empty());
        assert_eq!(
            rex_keys("ctrl+b>>"),
            Some(vec![Key::Ctrl('b'), Key::Char('>')])
        );
        assert_eq!(rex_keys("ctrl+b>cmd+x"), None);
    }

    #[test]
    fn live_prefix_keys_are_read_in_each_notation() {
        let pair = |k: &str, c: &str| (k.to_owned(), c.to_owned());
        let t = live_binds(
            "tmux",
            &[],
            &[
                pair("S", "display-popup -E sesh"),
                pair("'", "switch-client -T tde-jump"),
                pair("S-Up", "refresh-client -U 10"),
            ],
        );
        assert_eq!(t.table.len(), 2, "S-Up has no tde notation");
        assert!(t.table.iter().all(|b| b.source == BindSource::Live));
        assert_eq!(t.table[1].tde.as_deref(), Some("table tde-jump"));
        assert_eq!(t.table[0].tde, None);
        let r = live_binds("rex", &[], &[pair("ctrl+b>shift+s", "tde_portal_sessions")]);
        assert_eq!(r.table[0].keys, keys("C-b S"));
        assert_eq!(r.table[0].tde.as_deref(), Some("tde_portal_sessions"));
    }
}

#[cfg(test)]
mod followup_tests {
    use super::*;
    use crate::keys::parse_keys;

    fn keys(s: &str) -> Vec<Key> {
        parse_keys(s).expect("keys")
    }

    fn defaults() -> Exports {
        Exports {
            launch: vec![keys("C-s")],
            views: vec![("sessions".to_owned(), keys("S"))],
            jump: vec![keys("'")],
            nav_toggle: keys("a n"),
            attention: keys("a a"),
            dash: keys("a d"),
            context_toggle: keys("a c"),
            command: vec![Key::Char(':')],
            actions: Vec::new(),
            root: Vec::new(),
            inside: Vec::new(),
            menu_only: Vec::new(),
        }
    }

    #[test]
    fn the_session_picker_hides_the_control_session_unless_s_is_taken() {
        let e = defaults();
        assert_eq!(
            e.tmux_session_picker(),
            "# tmux's session picker (prefix s) without tde's control session `_tde`.\n\
             bind-key s choose-tree -Zs -f '#{?@tde-control,0,1}'\n"
        );
        let mut taken = defaults();
        taken.launch = vec![vec![Key::Char('s')]];
        assert_eq!(taken.tmux_session_picker(), "");
    }

    #[test]
    fn every_exported_width_test_is_numeric() {
        let t = defaults().tmux_text("").expect("tmux");
        // tmux's string compares (`#{<:100,60}` is 1) on any number, in any form.
        for op in ["<", ">", "<=", ">=", "==", "!="] {
            assert!(!t.contains(&format!("#{{{op}:")), "{op}: {t}");
        }
        // One popup per launch key, view, attention, dash, and the sub-prefix's
        // portal and observe: each sizes by the one numeric condition. The key menu's popup
        // sizes by it inside its `run-shell -C`, for width and height. The only
        // other `if-shell`s are the which-key's and the key menu's replays, which
        // test their own option.
        // The surfaces' popups pass their client through `run-shell -C`: quoted
        // once more.
        let popups = t
            .matches(&format!("if-shell -F \"{NARROW_CLIENT}\""))
            .count()
            + t.matches(&format!("if-shell -F \\\"{NARROW_CLIENT}\\\""))
                .count();
        assert_eq!(popups, 6, "{t}");
        assert_eq!(
            t.matches(&format!("#{{?{NARROW_CLIENT},")).count(),
            2,
            "{t}"
        );
        assert_eq!(t.matches("if-shell -F").count(), popups + 2, "{t}");
        assert!(
            t.contains(&format!(
                "if-shell -F '##{{{WHICH_KEY_OPTION}#{{client_pid}}}}'"
            )),
            "{t}"
        );
        assert_eq!(NARROW_CLIENT, "#{e|<|:#{client_width},60}");
    }

    #[test]
    fn a_tde_command_reads_the_same_from_the_rc_file_and_from_list_keys() {
        let popup = "if-shell -F \"#{e|<|:#{client_width},60}\" \
             \"display-popup -E -w 100% -h 100% -T 'tde · portal' 'tde portal --view repos'\" \
             \"display-popup -E -w 80% -h 70% -T 'tde · portal' 'tde portal --view repos'\"";
        assert_eq!(tmux_sig(popup).as_deref(), Some("portal --view repos"));
        assert_eq!(
            tmux_sig("run-shell \"tde portal --view repos\"").as_deref(),
            Some("portal --view repos")
        );
        assert_eq!(
            tmux_sig("run-shell -b \"tde nav --toggle --client '#{client_name}'\"").as_deref(),
            Some("nav --toggle")
        );
        assert_eq!(tmux_sig(BACK_RUN.trim_end()).as_deref(), Some("nav --back"));
        assert_eq!(
            tmux_sig("switch-client -T tde-jump").as_deref(),
            Some("table tde-jump")
        );
        assert_eq!(tmux_sig("display-popup -E sesh"), None);
        assert_eq!(rex_sig("tde_nav").as_deref(), Some("tde_nav"));
        assert_eq!(rex_sig("client.tab.new"), None);
    }

    #[test]
    fn the_export_s_own_binds_are_what_it_prints_on_each_key() {
        let own = defaults().own("tmux", &keys("C-b"));
        let has = |k: &str, sig: &str| own.iter().any(|(ks, s)| *ks == keys(k) && s == sig);
        assert!(has("C-s", "portal"), "{own:?}");
        assert!(has("S", "portal --view sessions"), "{own:?}");
        assert!(has("'", "table tde-jump"), "{own:?}");
        assert!(has("a", "table tde-nav"), "{own:?}");
        let rex = defaults().own("rex", &keys("C-b"));
        assert!(
            rex.iter()
                .any(|(k, s)| *k == keys("C-b a n") && s == "tde_nav")
        );
        assert!(
            rex.iter()
                .any(|(k, s)| *k == keys("C-b ' q") && s == "tde_jump_q")
        );
        // tmux cannot bind a sequence after the prefix: nothing is its own then.
        let seq = Exports {
            launch: vec![keys("g g")],
            ..defaults()
        };
        assert!(seq.own("tmux", &keys("C-b")).is_empty());
    }

    #[test]
    fn a_stale_tde_line_is_a_collision_that_says_so() {
        // Story tde-keys-check-followups: `S` opens another view than the export's.
        let ex = defaults().prefix_keys("tmux", &keys("C-b"));
        let own = defaults().own("tmux", &keys("C-b"));
        let rc = parse_tmux("unbind \"'\"\nbind S run-shell \"tde portal --view repos\"\n");
        let found = prefix_collisions(&ex, &own, &rc);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].stale);
        let lines = describe_prefix(&found, "tmux.conf");
        assert!(
            lines[0].contains("views.sessions.key")
                && lines[0].contains(
                    "collides with a stale tde binding: bind S run-shell \"tde portal --view repos\" (tmux.conf:2)"
                ),
            "{lines:?}"
        );
        // The same command the export binds is its own, however it is written.
        let rc = parse_tmux("unbind \"'\"\nbind S run-shell \"tde portal --view sessions\"\n");
        assert!(prefix_collisions(&ex, &own, &rc).is_empty());
        // A tde line on a key the export binds to something else is stale too.
        let rc = parse_tmux("unbind \"'\"\nbind S switch-client -T tde-jump\n");
        assert!(prefix_collisions(&ex, &own, &rc)[0].stale);

        let ex = defaults().prefix_keys("rex", &keys("C-b"));
        let own = defaults().own("rex", &keys("C-b"));
        let lua = parse_rex("rex.bind(\"ctrl+b>shift+s\", \"tde_portal_repos\")\n");
        let found = prefix_collisions(&ex, &own, &lua);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].stale && found[0].by == "views.sessions.key");
        let lua = parse_rex("rex.bind(\"ctrl+b>shift+s\", \"tde_portal_sessions\")\n");
        assert!(prefix_collisions(&ex, &own, &lua).is_empty());
    }

    #[test]
    fn a_collision_in_the_file_and_live_is_listed_once_with_both() {
        let ex = defaults().prefix_keys("tmux", &keys("C-b"));
        let own = defaults().own("tmux", &keys("C-b"));
        let file = parse_tmux("unbind \"'\"\nbind S display-popup -E sesh\n");
        let pair = |k: &str, c: &str| (k.to_owned(), c.to_owned());
        let live = live_binds(
            "tmux",
            &[pair("C-k", "select-pane -U")],
            &[pair("S", "display-popup -E sesh"), pair("c", "new-window")],
        );
        let mut f = prefix_collisions(&ex, &own, &file);
        let mut l = prefix_collisions(&ex, &own, &live);
        merge_live_prefix(&mut f, &mut l);
        assert!(l.is_empty(), "{l:?}");
        let lines = describe_prefix(&f, "tmux.conf");
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0].ends_with(
                "collides with bind S display-popup -E sesh (tmux.conf:2); also tmux prefix (live): S display-popup -E sesh"
            ),
            "{lines:?}"
        );

        let mut cfg = tde_core::keys::KeysConfig::default();
        cfg.normal
            .insert("C-k".to_owned(), "tde:actions".to_owned());
        let map = Keymap::from_config(&cfg).expect("keymap");
        let file = parse_tmux("bind -n C-k select-pane -U\n");
        let mut f = collisions(&map, &file);
        let mut l = collisions(&map, &live);
        assert_eq!((f.len(), l.len()), (1, 1));
        merge_live(&mut f, &mut l);
        assert!(l.is_empty());
        let lines = describe(&f, "tmux.conf");
        assert!(
            lines[0].ends_with(
                "collides with bind -n C-k select-pane -U (tmux.conf:1); also tmux root (live): C-k select-pane -U"
            ),
            "{lines:?}"
        );
        // Another multiplexer's live table is not the same collision.
        let mut l = collisions(&map, &live_binds("rex", &[pair("ctrl+k", "focus")], &[]));
        let mut f = collisions(&map, &file);
        merge_live(&mut f, &mut l);
        assert_eq!(l.len(), 1);
        assert!(f[0].also.is_none());
    }

    #[test]
    fn source_globs_match_like_the_shell() {
        assert!(wildcard("*.conf", "a.conf"));
        assert!(!wildcard("*.conf", "a.conf.bak"));
        assert!(!wildcard("*.conf", ".hidden.conf"));
        assert!(wildcard("?-[a-c].conf", "1-b.conf"));
        assert!(!wildcard("?-[!a-c].conf", "1-b.conf"));
        assert!(wildcard("plain", "plain"));
    }

    #[test]
    fn source_paths_resolve_from_the_sourcing_file_and_home() {
        let home = Path::new("/path/to/home");
        let f = Follow {
            root: "tmux.conf".to_owned(),
            home: Some(home),
            stack: Vec::new(),
            dirs: vec![PathBuf::from("/path/to/tmux")],
        };
        assert_eq!(
            resolve_source("~/a.conf", false, &f),
            Some(PathBuf::from("/path/to/home/a.conf"))
        );
        assert_eq!(
            resolve_source("$HOME/a.conf", false, &f),
            Some(PathBuf::from("/path/to/home/a.conf"))
        );
        assert_eq!(
            resolve_source("conf.d/b.conf", false, &f),
            Some(PathBuf::from("/path/to/tmux/conf.d/b.conf"))
        );
        assert_eq!(
            resolve_source("$XDG_CONFIG_HOME/tmux/c.conf", false, &f),
            None
        );
        assert_eq!(resolve_source("#{d:current_file}/c.conf", false, &f), None);
        // Single-quoted, tmux takes `~` as written.
        assert_eq!(
            resolve_source("~/a.conf", true, &f),
            Some(PathBuf::from("/path/to/tmux/~/a.conf"))
        );
        let no_home = Follow { home: None, ..f };
        assert_eq!(resolve_source("~/a.conf", false, &no_home), None);
    }
}

#[cfg(test)]
mod jump_tests {
    use super::*;
    use crate::keys::parse_keys;

    #[test]
    fn tmux_jump_opens_a_key_table_with_a_line_per_letter() {
        let out = export_tmux_jump(&[parse_keys("'").expect("keys")]).expect("keys");
        assert!(
            out.contains("bind-key \"'\" switch-client -T tde-jump\n"),
            "{out}"
        );
        assert!(out.contains(
            "bind-key -T tde-jump a run-shell -b \"tde jump a --client '#{client_name}'\"\n"
        ));
        assert!(out.contains(
            "bind-key -T tde-jump Z run-shell -b \"tde jump Z --client '#{client_name}'\"\n"
        ));
        assert_eq!(out.matches("-T tde-jump").count(), 53);
        assert_eq!(export_tmux_jump(&[]).expect("keys"), "");
        assert!(export_tmux_jump(&[parse_keys("g g").expect("keys")]).is_err());
    }

    #[test]
    fn jump_keys_are_checked_against_the_portal_binds_and_each_other() {
        let q = parse_keys("'").expect("keys");
        let s = parse_keys("S").expect("keys");
        let launch = std::slice::from_ref(&s);
        assert_eq!(
            duplicate_bind_all(launch, &[], std::slice::from_ref(&q)),
            None
        );
        assert_eq!(
            duplicate_bind_all(launch, &[], std::slice::from_ref(&s)).as_deref(),
            Some("keys.jump: S is already bound by keys.launch")
        );
        assert_eq!(
            duplicate_bind_all(&[], &[], &[q.clone(), q]).as_deref(),
            Some("' is in keys.jump twice")
        );
    }

    #[test]
    fn rex_jump_names_an_action_per_letter_with_shift_for_capitals() {
        let prefix = parse_keys("C-b").expect("keys");
        let out = export_rex_jump(&prefix, &[parse_keys("'").expect("keys")]);
        assert!(
            out.contains("rex.bind(\"ctrl+b>'>a\", \"tde_jump_a\")"),
            "{out}"
        );
        assert!(
            out.contains("rex.bind(\"ctrl+b>'>shift+q\", \"tde_jump_upper_q\")"),
            "{out}"
        );
        assert_eq!(out.matches("rex.bind").count(), 52);
    }

    #[test]
    fn syntax_keys_are_quoted_for_tmux() {
        assert_eq!(tmux_key_arg(Key::Char('"')), "'\"'");
        assert_eq!(tmux_key_arg(Key::Char('#')), "\"#\"");
        assert_eq!(tmux_key_arg(Key::Char('j')), "j");
    }

    #[test]
    fn the_sub_prefix_binds_portal_marks_command_and_keys_in_the_a_table() {
        let k = |s: &str| parse_keys(s).expect("keys");
        let e = Exports {
            launch: vec![k("C-s")],
            jump: vec![k("'")],
            nav_toggle: k("a n"),
            attention: k("a a"),
            dash: k("a d"),
            context_toggle: k("a c"),
            command: k(":"),
            ..Exports::default()
        };
        let labels: Vec<String> = e
            .sub_entries()
            .iter()
            .map(|s| format!("{} {}", s.key, s.label))
            .collect();
        assert_eq!(
            labels,
            [
                "p portal",
                "' jump to mark",
                ": command line",
                "n toggle nav",
                "c toggle context",
                "d dashboard",
                "a next needs you",
                "b back to the nav",
                "o observe",
                "! suggested action",
                "? all keys",
            ]
        );
        // The header comment is generated from the labels, not retyped.
        assert!(
            export_tmux_sub(&e).starts_with(
                "# tde sub-prefix: prefix a then p portal, ' jump to mark, : command line, o observe, ! suggested action, ? all keys.\n"
            ),
            "{}",
            export_tmux_sub(&e)
        );
        let t = export_tmux_sub(&e);
        // `!` runs the suggested action on its own row, beside the pane it was
        // pressed in.
        assert!(
            t.contains(
                "bind-key -T tde-nav ! run-shell -b \"tde run --suggested --beside '#{pane_id}'\"\n"
            ),
            "{t}"
        );
        let r = export_rex_sub(&parse_keys("C-b").expect("prefix"), &e);
        assert!(
            r.contains("rex.bind(\"ctrl+b>a>!\", \"tde_suggested\")"),
            "{r}"
        );
        assert!(t.contains("bind-key -T tde-nav p run-shell -C"), "{t}");
        assert!(t.contains("'tde portal --client #{client_name}'"), "{t}");
        assert!(
            t.contains("bind-key -T tde-nav \"'\" switch-client -T tde-jump\n"),
            "{t}"
        );
        assert!(
            t.contains("bind-key -T tde-nav : run-shell -b \"tde cmd --open"),
            "{t}"
        );
        // `?` opens the key menu, and runs what Enter chose once the popup closed.
        assert!(
            t.contains(
                "bind-key -T tde-nav ? run-shell -C \"set-option -gu @tde-key-#{client_pid} ; "
            ),
            "{t}"
        );
        assert!(
            t.contains("'tde keys --menu --tmux-option @tde-key-#{client_pid}'"),
            "{t}"
        );
        assert!(!t.contains("less -S"), "{t}");
        // `o` runs `tde observe` bare, which asks for the service, in a popup sized
        // like the portal's: the phone's layout when the popup is the whole window.
        assert!(t.contains("bind-key -T tde-nav o if-shell"), "{t}");
        assert!(
            t.contains("-T 'tde · observe' 'tde observe --full'\" \"display-popup"),
            "{t}"
        );
        assert!(t.contains("-T 'tde · observe' 'tde observe'\"\n"), "{t}");
        assert!(!t.contains("is kept for"), "{t}");
        let r = export_rex_sub(&k("C-b"), &e);
        assert!(
            r.contains("rex.bind(\"ctrl+b>a>p\", \"tde_portal\")"),
            "{r}"
        );
        assert!(
            r.contains("rex.bind(\"ctrl+b>a>'>x\", \"tde_jump_x\")"),
            "{r}"
        );
        assert!(r.contains("rex.bind(\"ctrl+b>a>:\", \"tde_cmd\")"), "{r}");
        assert!(r.contains("rex.bind(\"ctrl+b>a>?\", \"tde_keys\")"), "{r}");
        assert!(
            r.contains("rex.bind(\"ctrl+b>a>o\", \"tde_observe\")"),
            "{r}"
        );
        assert!(r.contains(REX_OBSERVE_ACTION), "{r}");
        assert!(
            REX_OBSERVE_ACTION.lines().all(|l| l.starts_with("-- ")),
            "every line a Lua comment: {REX_OBSERVE_ACTION}"
        );
        assert!(REX_OBSERVE_ACTION.contains("command = { \"tde\", \"observe\" }"));
        // The action it names is the user's, and the export says exactly what to add.
        assert!(r.contains(REX_KEYS_ACTION), "{r}");
        assert!(
            REX_KEYS_ACTION.lines().all(|l| l.starts_with("-- ")),
            "every line a Lua comment: {REX_KEYS_ACTION}"
        );
        assert!(REX_KEYS_ACTION.contains("command = { \"tde\", \"keys\", \"--menu\" }"));
        // The whole export reads back as tde's own: no collision with itself.
        let own = e.own("tmux", &k("C-b"));
        assert!(own.iter().any(|(keys, _)| *keys == k("a")), "{own:?}");
        // A one-key nav toggle has no sub-prefix.
        let one = Exports {
            nav_toggle: k("N"),
            ..e
        };
        assert!(one.sub_entries().is_empty());
        assert_eq!(export_tmux_sub(&one), "");
    }

    /// The keys `tmux_text` binds in the [`NAV_TABLE`] table, read back from it.
    fn nav_table_bound(e: &Exports) -> Vec<Key> {
        let t = e.tmux_text("").expect("tmux");
        t.lines()
            .map(words)
            .filter(|w| w.len() > 3 && w[0] == "bind-key" && w[1] == "-T" && w[2] == NAV_TABLE)
            .map(|w| tmux_key(&w[3]).unwrap_or_else(|| panic!("key {:?}", w[3])))
            .collect()
    }

    #[test]
    fn every_key_the_export_binds_in_the_nav_table_is_replayed_by_the_which_key() {
        use crate::whichkey::{Outcome, WhichKey};
        let k = |s: &str| parse_keys(s).expect("keys");
        // The defaults, and a configuration that moves the dashboard to a C-d and
        // the attention key to `a x`: keys only the config names.
        let defaults = Exports {
            launch: vec![k("C-s")],
            jump: vec![k("'")],
            nav_toggle: k("a n"),
            attention: k("a a"),
            dash: k("a d"),
            context_toggle: k("a c"),
            command: k(":"),
            ..Exports::default()
        };
        let configured = Exports {
            attention: k("a z"),
            dash: k("a C-d"),
            ..defaults.clone()
        };
        for e in [defaults, configured.clone()] {
            let bound = nav_table_bound(&e);
            let sub = e.sub_prefix().expect("sub-prefix");
            let entries = e.sub_entries();
            for key in &bound {
                let mut w = WhichKey::new(sub.to_string(), entries.clone());
                assert_eq!(w.key(*key), Outcome::Chosen(*key), "{key} in {entries:?}");
                assert!(which_key_replay(*key).is_some(), "{key}");
            }
            // And nothing live in the which-key that the table does not bind.
            for entry in entries.iter().filter(|s| s.live) {
                assert!(bound.contains(&entry.key), "{entry:?} not in {bound:?}");
            }
            assert!(
                bound.contains(&Key::Char('b')),
                "the nav's back key: {bound:?}"
            );
        }
        let bound = nav_table_bound(&configured);
        assert!(bound.contains(&Key::Char('z')), "{bound:?}");
        assert!(bound.contains(&Key::Ctrl('d')), "{bound:?}");
        assert!(configured.check_sub_keys().is_ok());
    }

    #[test]
    fn the_which_key_replays_a_character_as_hex_and_any_other_key_by_its_tmux_name() {
        assert_eq!(which_key_replay(Key::Char('n')).as_deref(), Some("-H 6e"));
        assert_eq!(which_key_replay(Key::Char('\'')).as_deref(), Some("-H 27"));
        assert_eq!(which_key_replay(Key::Char(';')).as_deref(), Some("-H 3b"));
        // `send-keys -K -H 04` does not reach a `C-d` bind: the name does.
        assert_eq!(which_key_replay(Key::Ctrl('d')).as_deref(), Some("'C-d'"));
        assert_eq!(which_key_replay(Key::Alt('\'')).as_deref(), Some("\"M-'\""));
        assert_eq!(which_key_replay(Key::Char(' ')).as_deref(), Some("'Space'"));
        assert_eq!(which_key_replay(Key::F(5)).as_deref(), Some("'F5'"));
        assert_eq!(which_key_replay(Key::Other), None);
    }

    #[test]
    fn a_configured_key_after_the_sub_prefix_may_not_take_one_of_tde_s_own() {
        let k = |s: &str| parse_keys(s).expect("keys");
        let e = Exports {
            nav_toggle: k("a n"),
            dash: k("a p"),
            ..Exports::default()
        };
        assert_eq!(
            e.check_sub_keys(),
            Err("keys.dash: a p is the sub-prefix's portal key".to_owned())
        );
        // Under another first key it is not after the sub-prefix at all.
        let e = Exports {
            dash: k("g p"),
            ..e
        };
        assert_eq!(e.check_sub_keys(), Ok(()));
    }

    #[test]
    fn the_nav_toggle_exports_as_a_key_table_for_two_keys() {
        let keys = parse_keys("a n").expect("keys");
        let t = export_tmux_nav(&keys).expect("tmux");
        // The first key opens tde's which-key, which replays the next key there.
        let a = t
            .lines()
            .find(|l| l.starts_with("bind-key a "))
            .expect("which-key bind");
        // One option per client, named by its pid in the outer `run-shell -C`; the
        // popup stays open on a failure (`-EE`) so its error can be read.
        assert!(
            a.starts_with("bind-key a run-shell -C \"set-option -gu @tde-key-#{client_pid} ; "),
            "{a}"
        );
        assert!(
            a.contains("display-popup -B -EE ")
                && a.contains("'tde keys --which-key --tmux-option @tde-key-#{client_pid}'"),
            "{a}"
        );
        assert!(
            a.contains("if-shell -F '##{@tde-key-#{client_pid}}' 'switch-client -T tde-nav ; ")
                && a.contains("send-keys -K ##{@tde-key-#{client_pid}} ; "),
            "{a}"
        );
        assert!(
            t.contains(
                "bind-key -T tde-nav n run-shell -b \"tde nav --toggle --client '#{client_name}'\""
            ),
            "{t}"
        );
        assert!(
            t.contains(
                "bind-key -T tde-nav b run-shell -b \"tde nav --back --client '#{client_name}'\"\n"
            ),
            "{t}"
        );
        let nb = export_tmux_nav(&parse_keys("a b").expect("keys")).expect("tmux");
        assert!(!nb.contains("--back"), "b is the toggle there: {nb}");
        let one = export_tmux_nav(&parse_keys("N").expect("key")).expect("tmux");
        assert!(one.contains("bind-key N run-shell"), "{one}");
        assert!(!one.contains("--back"), "no table to put it in: {one}");
        assert!(export_tmux_nav(&parse_keys("a b c").expect("keys")).is_err());
        assert_eq!(export_tmux_nav(&[]).expect("none"), "");
        let r = export_rex_nav(&parse_keys("C-b").expect("prefix"), &keys);
        assert_eq!(
            r,
            "rex.bind(\"ctrl+b>a>n\", \"tde_nav\") -- tde nav --toggle --client <ctx.client_id>\n"
        );
    }

    #[test]
    fn the_attention_key_shares_the_nav_table_when_it_starts_with_the_same_key() {
        let nav = parse_keys("a n").expect("keys");
        let aa = parse_keys("a a").expect("keys");
        let t = export_tmux_attention(&nav, &aa).expect("tmux");
        // One `a` bind (the nav's): this adds only the second key, in its table.
        assert!(!t.contains("switch-client"), "{t}");
        assert!(t.contains("bind-key -T tde-nav a run-shell -C"), "{t}");
        assert!(t.contains("tde portal --attention"), "{t}");
        // A key of its own gets its own table; one key binds in the prefix table.
        let other = export_tmux_attention(&nav, &parse_keys("g a").expect("keys")).expect("tmux");
        assert!(
            other.contains("bind-key g switch-client -T tde-attention\n"),
            "{other}"
        );
        assert!(
            other.contains("bind-key -T tde-attention a run-shell -C"),
            "{other}"
        );
        let one = export_tmux_attention(&nav, &parse_keys("A").expect("key")).expect("tmux");
        assert!(one.contains("bind-key A run-shell -C"), "{one}");
        assert!(export_tmux_attention(&nav, &parse_keys("a b c").expect("keys")).is_err());
        assert_eq!(export_tmux_attention(&nav, &[]).expect("none"), "");
        let r = export_rex_attention(&parse_keys("C-b").expect("prefix"), &aa);
        assert_eq!(
            r,
            "rex.bind(\"ctrl+b>a>a\", \"tde_attention\") -- tde portal --float --attention --client <ctx.client_id>\n"
        );
        assert_eq!(
            export_rex_attention(&parse_keys("C-b").expect("prefix"), &[]),
            ""
        );
    }

    #[test]
    fn the_dash_key_shares_the_a_table_and_opens_a_popup() {
        let nav = parse_keys("a n").expect("keys");
        let aa = parse_keys("a a").expect("keys");
        let ad = parse_keys("a d").expect("keys");
        let t = export_tmux_dash(&nav, &aa, &ad).expect("tmux");
        // The nav's `a` table: no second bind of `a`.
        assert!(!t.contains("switch-client"), "{t}");
        assert!(t.contains("bind-key -T tde-nav d run-shell -C"), "{t}");
        // A numeric width test: the string form `#{<:...}` says 100 < 60.
        assert!(t.contains("\\\"#{e|<|:#{client_width},60}\\\""), "{t}");
        assert!(!t.contains("#{<:"), "{t}");
        assert!(t.contains("display-popup -E -w 80% -h 70%"), "{t}");
        assert!(
            t.contains("'tde dash --client #{client_name}'")
                && t.contains("'tde dash --full --client #{client_name}'"),
            "{t}"
        );
        // Beside an attention key with a table of its own, and on its own.
        let g = parse_keys("g a").expect("keys");
        let gd = parse_keys("g d").expect("keys");
        let beside = export_tmux_dash(&nav, &g, &gd).expect("tmux");
        assert!(beside.contains("bind-key -T tde-attention d"), "{beside}");
        let own = export_tmux_dash(&nav, &aa, &parse_keys("x d").expect("keys")).expect("tmux");
        assert!(
            own.contains("bind-key x switch-client -T tde-dash\n"),
            "{own}"
        );
        let one = export_tmux_dash(&nav, &aa, &parse_keys("D").expect("key")).expect("tmux");
        assert!(one.contains("bind-key D run-shell -C"), "{one}");
        assert!(export_tmux_dash(&nav, &aa, &parse_keys("a b c").expect("keys")).is_err());
        assert_eq!(export_tmux_dash(&nav, &aa, &[]).expect("none"), "");
        assert_eq!(
            export_rex_dash(&parse_keys("C-b").expect("prefix"), &ad),
            "rex.bind(\"ctrl+b>a>d\", \"tde_dash\") -- tde dash in a float, --client <ctx.client_id>\n"
        );
        // It reads back as the export's own, from the rc file and from list-keys.
        let bind = t.lines().last().unwrap_or_default();
        assert_eq!(tmux_sig(bind).as_deref(), Some("dash --full"));
    }

    #[test]
    fn the_context_toggle_shares_the_a_table_and_runs_the_toggle() {
        let k = |s: &str| parse_keys(s).expect("keys");
        let (nav, aa, ad) = (k("a n"), k("a a"), k("a d"));
        let t = export_tmux_context(&nav, &aa, &ad, &k("a c")).expect("tmux");
        assert!(
            t.contains(
                "bind-key -T tde-nav c run-shell -b \"tde context --toggle --client \
                 '#{client_name}'\"\n"
            ),
            "{t}"
        );
        assert!(
            !t.contains("switch-client"),
            "the nav opened the table: {t}"
        );
        // Beside a dashboard key with a table of its own.
        let t = export_tmux_context(&nav, &aa, &k("x d"), &k("x c")).expect("tmux");
        assert!(t.contains("bind-key -T tde-dash c "), "{t}");
        // A table of its own, and one key in the prefix table.
        let own = export_tmux_context(&nav, &aa, &ad, &k("y c")).expect("tmux");
        assert!(
            own.contains("bind-key y switch-client -T tde-context\n"),
            "{own}"
        );
        assert!(own.contains("bind-key -T tde-context c "), "{own}");
        let one = export_tmux_context(&nav, &aa, &ad, &k("C")).expect("tmux");
        assert!(one.contains("bind-key C run-shell"), "{one}");
        let bind = t.lines().last().unwrap_or_default();
        assert_eq!(tmux_sig(bind).as_deref(), Some("context --toggle"));
        assert!(export_tmux_context(&nav, &aa, &ad, &k("a b c")).is_err());
        assert_eq!(export_tmux_context(&nav, &aa, &ad, &[]).expect("none"), "");
        assert_eq!(
            export_rex_context(&k("C-b"), &k("a c")),
            "rex.bind(\"ctrl+b>a>c\", \"tde_context\") -- tde context --toggle\n"
        );
    }

    #[test]
    fn the_dash_key_is_in_the_prefix_table_only_where_it_opens_one() {
        let e = Exports {
            launch: Vec::new(),
            views: Vec::new(),
            jump: Vec::new(),
            nav_toggle: parse_keys("a n").expect("keys"),
            attention: parse_keys("a a").expect("keys"),
            dash: parse_keys("a d").expect("keys"),
            context_toggle: parse_keys("a c").expect("keys"),
            command: Vec::new(),
            actions: Vec::new(),
            root: Vec::new(),
            inside: Vec::new(),
            menu_only: Vec::new(),
        };
        let by = |mux: &str| -> Vec<String> {
            e.prefix_keys(mux, &parse_keys("C-b").expect("prefix"))
                .into_iter()
                .map(|(by, _)| by)
                .collect()
        };
        // tmux: the nav's `a` holds the table; Rex binds each whole sequence.
        assert_eq!(by("tmux"), ["keys.nav_toggle"]);
        // Rex: with no launch, jump or command key, the sub-prefix adds only `a o`,
        // `a !` and `a ?`.
        assert_eq!(
            by("rex"),
            [
                "keys.nav_toggle",
                "keys.attention",
                "keys.dash",
                "keys.context_toggle",
                "tde sub-prefix",
                "tde sub-prefix",
                "tde sub-prefix"
            ]
        );
        let own = Exports {
            dash: parse_keys("D").expect("key"),
            ..e
        };
        assert!(
            own.prefix_keys("tmux", &[])
                .iter()
                .any(|(by, k)| by == "keys.dash" && *k == parse_keys("D").expect("key"))
        );
    }

    #[test]
    fn prefix_a_x_then_an_actions_key_runs_it_and_shows_only_with_one() {
        let k = |s: &str| parse_keys(s).expect("keys");
        let plain = Exports {
            nav_toggle: k("a n"),
            ..Exports::default()
        };
        assert!(
            plain.sub_entries().iter().all(|e| e.key != Key::Char('x')),
            "no action keyed: x is not offered"
        );
        assert!(!export_tmux_sub(&plain).contains(ACTIONS_TABLE));
        // `x` is the sub-prefix's own key, actions or not.
        let taken = Exports {
            attention: k("a x"),
            ..plain.clone()
        };
        assert!(taken.check_sub_keys().is_err());
        let e = Exports {
            actions: vec![
                ("lazygit".to_owned(), Key::Char('g')),
                ("pr-review".to_owned(), Key::Char('r')),
            ],
            ..plain
        };
        assert!(
            e.sub_entries()
                .iter()
                .any(|s| s.key == Key::Char('x') && s.live && s.label == "actions")
        );
        let t = export_tmux_sub(&e);
        // `x` shows which-key over the actions' keys, then replays the key in
        // their table.
        let x = t
            .lines()
            .find(|l| l.starts_with("bind-key -T tde-nav x "))
            .expect("x bound");
        assert!(
            x.contains("'tde keys --which-key --actions --tmux-option @tde-key-#{client_pid}'"),
            "{x}"
        );
        assert!(
            x.contains("switch-client -T tde-actions ; run-shell -C"),
            "{x}"
        );
        assert_eq!(
            e.action_entries()
                .iter()
                .map(|s| (s.key.to_string(), s.label.as_str()))
                .collect::<Vec<_>>(),
            [
                ("g".to_owned(), "run lazygit"),
                ("r".to_owned(), "run pr-review")
            ]
        );
        assert!(
            t.contains(
                "bind-key -T tde-actions r run-shell -b \"tde run pr-review --target '#{pane_id}'\"\n"
            ),
            "{t}"
        );
        let r = export_rex_sub(&k("C-b"), &e);
        assert!(
            r.contains("rex.bind(\"ctrl+b>a>x>r\", \"tde_run_pr_review\") -- tde run pr-review"),
            "{r}"
        );
        assert!(r.contains(REX_RUN_ACTION), "{r}");
        assert!(REX_RUN_ACTION.lines().all(|l| l.starts_with("-- ")));
    }

    #[test]
    fn an_action_key_tmux_cannot_replay_opens_its_table_without_which_key() {
        let e = Exports {
            nav_toggle: parse_keys("a n").expect("keys"),
            actions: vec![("odd".to_owned(), Key::Other)],
            ..Exports::default()
        };
        let t = export_tmux_sub(&e);
        assert!(
            t.contains("bind-key -T tde-nav x switch-client -T tde-actions\n"),
            "{t}"
        );
    }

    #[test]
    fn an_action_on_a_which_key_cancel_key_opens_its_table_without_which_key() {
        // Esc, C-c and C-g close the which-key: an action on one could never be
        // chosen there, so `x` opens the actions' table directly.
        for key in [Key::Esc, Key::Ctrl('c'), Key::Ctrl('g')] {
            let e = Exports {
                nav_toggle: parse_keys("a n").expect("keys"),
                actions: vec![
                    ("lazygit".to_owned(), Key::Char('g')),
                    ("odd".to_owned(), key),
                ],
                ..Exports::default()
            };
            let t = export_tmux_sub(&e);
            assert!(
                t.contains("bind-key -T tde-nav x switch-client -T tde-actions\n"),
                "{key}: {t}"
            );
            assert!(!t.contains("--which-key --actions"), "{key}: {t}");
        }
    }

    /// Every character tmux reads as syntax, alone and after each modifier.
    fn syntax_keys() -> Vec<Key> {
        let mut out = Vec::new();
        for c in ['\'', '"', '#', ';', '$', '~', '{', '}', '\\'] {
            out.extend([Key::Char(c), Key::Alt(c), Key::Ctrl(c)]);
        }
        out
    }

    #[test]
    fn modified_syntax_keys_are_one_tmux_argument() {
        for key in syntax_keys() {
            let root = vec![("lazygit".to_owned(), key, String::new())];
            let text = export_tmux_root(&root);
            let read = parse_tmux(&text);
            assert_eq!(
                read.root.iter().map(|r| r.key).collect::<Vec<_>>(),
                [key],
                "{key}: {text}"
            );
            let e = Exports {
                nav_toggle: parse_keys("a n").expect("keys"),
                actions: vec![("lazygit".to_owned(), key)],
                ..Exports::default()
            };
            let line = export_tmux_sub(&e)
                .lines()
                .find(|l| l.starts_with("bind-key -T tde-actions "))
                .map(str::to_owned)
                .expect("action bind");
            let w = words(&line);
            assert_eq!(tmux_key(&w[3]), Some(key), "{key}: {line}");
            assert_eq!(w[4], "run-shell", "{key}: {line}");
        }
    }

    #[test]
    fn rex_keys_are_escaped_inside_their_lua_string() {
        let root = vec![
            ("q".to_owned(), Key::Alt('"'), String::new()),
            ("b".to_owned(), Key::Alt('\\'), String::new()),
        ];
        let r = export_rex_root(&root, false);
        assert!(r.contains(r#"rex.bind("alt+\"", "tde_run_q")"#), "{r}");
        assert!(r.contains(r#"rex.bind("alt+\\", "tde_run_b")"#), "{r}");
        let e = Exports {
            nav_toggle: parse_keys("a n").expect("keys"),
            actions: vec![("q".to_owned(), Key::Char('"'))],
            ..Exports::default()
        };
        let r = export_rex_sub(&parse_keys("C-b").expect("keys"), &e);
        assert!(
            r.contains(r#"rex.bind("ctrl+b>a>x>\"", "tde_run_q")"#),
            "{r}"
        );
    }

    #[test]
    fn root_keys_bind_with_no_prefix_in_tmux_and_rex() {
        let root = vec![(
            "lazygit".to_owned(),
            Key::Alt('g'),
            "keys.root.M-g".to_owned(),
        )];
        let t = export_tmux_root(&root);
        assert!(
            t.contains("bind-key -n M-g run-shell -b \"tde run lazygit --target '#{pane_id}'\"\n"),
            "{t}"
        );
        let r = export_rex_root(&root, true);
        assert!(
            r.contains("rex.bind(\"alt+g\", \"tde_run_lazygit\") -- tde run lazygit"),
            "{r}"
        );
        assert!(r.contains(REX_RUN_ACTION));
        assert!(!export_rex_root(&root, false).contains(REX_RUN_ACTION));
        assert!(export_tmux_root(&[]).is_empty());
        // The whole export carries them.
        let e = Exports {
            root,
            ..Exports::default()
        };
        assert!(e.tmux_text("").expect("text").contains("bind-key -n M-g"));
        assert!(e.rex_text(&[Key::Ctrl('b')], "").contains("\"alt+g\""));
    }

    #[test]
    fn check_reports_action_keys_the_multiplexer_takes_first() {
        let binds = parse_tmux(
            "bind -n M-g display-popup lazygit\n\
             bind -n M-r run-shell -b \"tde run review --target '#{pane_id}'\"\n\
             bind -n G new-window\n",
        );
        let bound =
            |scope, key, action: &str, entry: &str| tde_core::custom_actions::binds::Bound {
                scope,
                key,
                action: action.to_owned(),
                override_default: true,
                entry: entry.to_owned(),
            };
        use tde_core::custom_actions::binds::Scope;
        let e = Exports {
            root: vec![
                (
                    "lazygit".to_owned(),
                    Key::Alt('g'),
                    "keys.root.M-g".to_owned(),
                ),
                (
                    "review".to_owned(),
                    Key::Alt('r'),
                    "keys.root.M-r".to_owned(),
                ),
            ],
            inside: vec![bound(Scope::Nav, Key::Char('G'), "lazygit", "keys.nav.G")],
            ..Exports::default()
        };
        let got: Vec<String> = action_collisions(&e, &binds, "tmux.conf")
            .into_iter()
            .map(|(_, l)| l)
            .collect();
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(
            got[0].starts_with("M-g        keys.root.M-g    collides with bind -n M-g display-popup lazygit (tmux.conf:1)"),
            "{got:?}"
        );
        assert!(
            got[1].contains("keys.nav.G") && got[1].contains("new-window"),
            "{got:?}"
        );
    }
}
