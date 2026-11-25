//! Multiplexer bind files, read for `tde keys --check` and written as text by
//! `tde keys export` (decisions 20 and 27). tde never writes these files: dotfiles
//! holds the bind lines.
//!
//! The parsers are best effort. They read `bind-key` and `set -g prefix` from
//! `.tmux.conf`, and `rex.bind("...")` with a literal key from `keys.lua`. A
//! binding they cannot read (a key built at run time, a mode) is listed as skipped,
//! never guessed.

use std::fmt::Write as _;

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
}

/// What one bind file binds, as far as tde can tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MuxBinds {
    /// `tmux` or `rex`.
    pub mux: &'static str,
    /// The prefix keys (tmux's `prefix` and `prefix2`).
    pub prefix: Vec<Key>,
    /// Keys bound with no prefix.
    pub root: Vec<RootBind>,
    /// Lines that bind something tde could not read: line number and text.
    pub skipped: Vec<(usize, String)>,
    /// Read from the running multiplexer rather than a file (decision 57).
    pub live: bool,
}

/// Split a tmux command line into words, honouring quotes and stopping at `#`.
fn words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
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
                    out.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            (None, c) => {
                cur.push(c);
                started = true;
            }
        }
    }
    if started || !cur.is_empty() {
        out.push(cur);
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

/// Read a `.tmux.conf`.
pub fn parse_tmux(text: &str) -> MuxBinds {
    let mut out = MuxBinds {
        mux: "tmux",
        prefix: Vec::new(),
        root: Vec::new(),
        skipped: Vec::new(),
        live: false,
    };
    let mut prefix_set = false;
    for (i, raw) in text.lines().enumerate() {
        let line = i + 1;
        let w = words(raw.trim());
        let Some(cmd) = w.first() else { continue };
        match cmd.as_str() {
            "set" | "set-option" => {
                let mut it = w[1..].iter().skip_while(|a| a.starts_with('-'));
                let (Some(opt), Some(val)) = (it.next(), it.next()) else {
                    continue;
                };
                if opt == "prefix" || opt == "prefix2" {
                    if opt == "prefix" {
                        prefix_set = true;
                        out.prefix.retain(|_| false);
                    }
                    match tmux_key(val) {
                        Some(k) => out.prefix.push(k),
                        None if val == "None" => {}
                        None => out.skipped.push((line, raw.trim().to_owned())),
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
                if table != "root" {
                    continue;
                }
                match key.as_deref().and_then(tmux_key) {
                    Some(k) => out.root.push(RootBind {
                        key: k,
                        text: raw.trim().to_owned(),
                        line,
                    }),
                    None => out.skipped.push((line, raw.trim().to_owned())),
                }
            }
            _ => {}
        }
    }
    if !prefix_set && out.prefix.is_empty() {
        out.prefix.push(Key::Ctrl('b'));
    }
    out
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

/// Read a Rex `keys.lua` (or any Lua file that calls `rex.bind`).
pub fn parse_rex(text: &str) -> MuxBinds {
    let mut out = MuxBinds {
        mux: "rex",
        prefix: Vec::new(),
        root: Vec::new(),
        skipped: Vec::new(),
        live: false,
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
        let Some(at) = code.find("rex.bind(") else {
            continue;
        };
        let arg = &code[at + "rex.bind(".len()..];
        let Some((lit, whole)) = first_literal(arg) else {
            out.skipped.push((line, raw.trim().to_owned()));
            continue;
        };
        if !whole {
            out.skipped.push((line, raw.trim().to_owned()));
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
            continue;
        }
        // A key only the app sees (cmd+…) has no key here, and cannot collide.
        if let Some(k) = rex_key(&lit) {
            out.root.push(RootBind {
                key: k,
                text: raw.trim().to_owned(),
                line,
            });
        }
    }
    out
}

/// The live root table of a running multiplexer, as `Mux::root_keys`
/// reports it: `(keys, command)` pairs, in the multiplexer's own key notation.
/// A key tde cannot read is listed in `skipped` (line 0), not guessed at. There is
/// no prefix: the live prefix table is not read here.
pub fn live_binds(mux: &'static str, root: &[(String, String)]) -> MuxBinds {
    let parse = if mux == "rex" { rex_key } else { tmux_key };
    let mut out = MuxBinds {
        mux,
        prefix: Vec::new(),
        root: Vec::new(),
        skipped: Vec::new(),
        live: true,
    };
    for (keys, command) in root {
        let text = format!("{keys} {command}");
        match parse(keys) {
            Some(key) => out.root.push(RootBind { key, text, line: 0 }),
            None => out.skipped.push((0, text)),
        }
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
            });
        }
    }
    out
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

/// The popups the bind lines run. tmux does not expand formats in `-w` and `-h`, so
/// the bind line picks the size with `if-shell`: the whole window below 60 columns,
/// else 80% x 70% (decision 27).
const POPUP_FULL: &str = "display-popup -E -w 100% -h 100% -T 'tde · portal' 'tde portal'";
const POPUP_NORMAL: &str = "display-popup -E -w 80% -h 70% -T 'tde · portal' 'tde portal'";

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
        let seq: Vec<String> = keys.iter().map(|k| to_tmux(*k)).collect();
        let _ = writeln!(
            out,
            "bind-key {} if-shell -F \"#{{<:#{{client_width}},60}}\" \"{POPUP_FULL}\" \"{POPUP_NORMAL}\"",
            seq.join(" "),
        );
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
         -- tde_portal is your action that runs `tde portal --float`, which opens the\n         -- floating layer at 80% x 70% (the whole window below 60 columns).\n",
    );
    let p: Vec<String> = prefix.iter().map(|k| to_rex(*k)).collect();
    for keys in launch {
        let mut seq = p.clone();
        seq.extend(keys.iter().map(|k| to_rex(*k)));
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
        let _ = writeln!(
            out,
            "bind-key {} if-shell -F \"#{{<:#{{client_width}},60}}\" \
             \"display-popup -E -w 100% -h 100% -T 'tde · portal' {cmd}\" \
             \"display-popup -E -w 80% -h 70% -T 'tde · portal' {cmd}\"",
            to_tmux(keys[0]),
        );
    }
    Ok(out)
}

/// The `keys.lua` lines for the views with a `key`: the action `tde_portal_<name>`
/// runs `tde portal --float --view <name>`.
pub fn export_rex_views(prefix: &[Key], views: &[(String, Vec<Key>)]) -> String {
    let mut out = String::new();
    let p: Vec<String> = prefix.iter().map(|k| to_rex(*k)).collect();
    for (name, keys) in views {
        if !plain_name(name) {
            let _ = writeln!(
                out,
                "-- skipped view {name:?}: use letters, digits, - and _"
            );
            continue;
        }
        let mut seq = p.clone();
        seq.extend(keys.iter().map(|k| to_rex(*k)));
        let _ = writeln!(
            out,
            "rex.bind(\"{}\", \"tde_portal_{name}\") -- tde portal --float --view {name}",
            seq.join(">")
        );
    }
    out
}

/// A key as one tmux argument: tmux reads an unquoted `'`, `"`, `#` or `;` as syntax.
fn tmux_key_arg(k: Key) -> String {
    match k {
        Key::Char('"') => "'\"'".to_owned(),
        Key::Char('\'') => "\"'\"".to_owned(),
        Key::Char('#') => "\"#\"".to_owned(),
        Key::Char(';') => "\"\\;\"".to_owned(),
        other => to_tmux(other),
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
    let p: Vec<String> = prefix.iter().map(|k| to_rex(*k)).collect();
    for keys in jump {
        let _ = writeln!(
            out,
            "-- tde marks: prefix {} then a letter runs `tde jump <letter>`.",
            keys.iter()
                .map(|k| to_rex(*k))
                .collect::<Vec<_>>()
                .join(">")
        );
        for c in mark_letters() {
            let mut seq = p.clone();
            seq.extend(keys.iter().map(|k| to_rex(*k)));
            seq.push(to_rex(Key::Char(c)));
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

/// The `.tmux.conf` lines that show or hide the nav on `prefix <keys>` (decision
/// 42): one key binds it in the prefix table; two keys bind the first to a
/// `tde-nav` table and the second in it. They run `tde nav --toggle` for the client
/// that pressed the key. Empty `keys` prints nothing.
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
            let _ = writeln!(
                out,
                "bind-key {} switch-client -T tde-nav",
                tmux_key_arg(*first)
            );
            let _ = writeln!(out, "bind-key -T tde-nav {} {run}", tmux_key_arg(*second));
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
    let mut seq: Vec<String> = prefix.iter().map(|k| to_rex(*k)).collect();
    seq.extend(keys.iter().map(|k| to_rex(*k)));
    format!(
        "rex.bind(\"{}\", \"tde_nav\") -- tde nav --toggle\n",
        seq.join(">")
    )
}

/// The command that opens the portal on the first item that needs you: the launch
/// bind's popup, running `tde portal --attention`.
const ATTENTION_POPUP: &str = "if-shell -F \"#{<:#{client_width},60}\" \
     \"display-popup -E -w 100% -h 100% -T 'tde · attention' 'tde portal --attention'\" \
     \"display-popup -E -w 80% -h 70% -T 'tde · attention' 'tde portal --attention'\"";

/// The `.tmux.conf` lines that open the portal on the first item that needs you, on
/// `prefix <keys>` (story tde-attention-cycle): one key binds it in the prefix table.
/// Two keys bind the second in the `tde-nav` table when the first is the nav
/// toggle's (the default `a a` beside `a n`: one key table, never two binds of `a`),
/// else in a `tde-attention` table of its own. Empty `keys` prints nothing.
pub fn export_tmux_attention(nav: &[Key], keys: &[Key]) -> Result<String, KeyError> {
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
            let _ = writeln!(out, "bind-key {} {ATTENTION_POPUP}", tmux_key_arg(*one));
        }
        [first, second] => {
            let _ = writeln!(out, "{note}");
            let table = if nav.len() == 2 && nav[0] == *first {
                "tde-nav"
            } else {
                let _ = writeln!(
                    out,
                    "bind-key {} switch-client -T tde-attention",
                    tmux_key_arg(*first)
                );
                "tde-attention"
            };
            let _ = writeln!(
                out,
                "bind-key -T {table} {} {ATTENTION_POPUP}",
                tmux_key_arg(*second)
            );
        }
        _ => return Err(KeyError::Sequence(format_keys(keys))),
    }
    Ok(out)
}

/// The `keys.lua` line that opens the portal on the first item that needs you, on
/// `prefix <keys>`: the action `tde_attention` runs `tde portal --float --attention`;
/// dotfiles defines it beside `tde_portal`.
pub fn export_rex_attention(prefix: &[Key], keys: &[Key]) -> String {
    if keys.is_empty() {
        return String::new();
    }
    let mut seq: Vec<String> = prefix.iter().map(|k| to_rex(*k)).collect();
    seq.extend(keys.iter().map(|k| to_rex(*k)));
    format!(
        "rex.bind(\"{}\", \"tde_attention\") -- tde portal --float --attention\n",
        seq.join(">")
    )
}

/// The collisions as `tde keys --check` prints them: one line per tde key and
/// multiplexer binding, naming every context the key is bound in.
pub fn describe(found: &[Collision<'_>], file: &str) -> Vec<String> {
    let mut out: Vec<(String, Vec<&str>)> = Vec::new();
    for c in found {
        let at = if c.line == 0 {
            String::new()
        } else {
            format!(" ({file}:{})", c.line)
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
                "bind-key C-s if-shell -F \"#{<:#{client_width},60}\" \
                 \"display-popup -E -w 100% -h 100% -T 'tde · portal' 'tde portal'\" \
                 \"display-popup -E -w 80% -h 70% -T 'tde · portal' 'tde portal'\"\n"
            ),
            "{t}"
        );
        assert!(t.contains("bind-key S if-shell"), "{t}");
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
    }

    #[test]
    fn views_with_a_key_get_their_own_bind_line() {
        let views = vec![
            ("agents".to_owned(), vec![Key::Char('A')]),
            ("odd name".to_owned(), vec![Key::Char('o')]),
        ];
        let t = export_tmux_views(&views).expect("one key each");
        assert!(t.contains("bind-key A if-shell"), "{t}");
        assert!(t.contains("'tde portal --view agents'"), "{t}");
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
    fn the_nav_toggle_exports_as_a_key_table_for_two_keys() {
        let keys = parse_keys("a n").expect("keys");
        let t = export_tmux_nav(&keys).expect("tmux");
        assert!(t.contains("bind-key a switch-client -T tde-nav\n"), "{t}");
        assert!(
            t.contains(
                "bind-key -T tde-nav n run-shell -b \"tde nav --toggle --client '#{client_name}'\""
            ),
            "{t}"
        );
        let one = export_tmux_nav(&parse_keys("N").expect("key")).expect("tmux");
        assert!(one.contains("bind-key N run-shell"), "{one}");
        assert!(export_tmux_nav(&parse_keys("a b c").expect("keys")).is_err());
        assert_eq!(export_tmux_nav(&[]).expect("none"), "");
        let r = export_rex_nav(&parse_keys("C-b").expect("prefix"), &keys);
        assert_eq!(
            r,
            "rex.bind(\"ctrl+b>a>n\", \"tde_nav\") -- tde nav --toggle\n"
        );
    }

    #[test]
    fn the_attention_key_shares_the_nav_table_when_it_starts_with_the_same_key() {
        let nav = parse_keys("a n").expect("keys");
        let aa = parse_keys("a a").expect("keys");
        let t = export_tmux_attention(&nav, &aa).expect("tmux");
        // One `a` bind (the nav's): this adds only the second key, in its table.
        assert!(!t.contains("switch-client"), "{t}");
        assert!(t.contains("bind-key -T tde-nav a if-shell -F"), "{t}");
        assert!(t.contains("tde portal --attention"), "{t}");
        // A key of its own gets its own table; one key binds in the prefix table.
        let other = export_tmux_attention(&nav, &parse_keys("g a").expect("keys")).expect("tmux");
        assert!(
            other.contains("bind-key g switch-client -T tde-attention\n"),
            "{other}"
        );
        assert!(
            other.contains("bind-key -T tde-attention a if-shell"),
            "{other}"
        );
        let one = export_tmux_attention(&nav, &parse_keys("A").expect("key")).expect("tmux");
        assert!(one.contains("bind-key A if-shell"), "{one}");
        assert!(export_tmux_attention(&nav, &parse_keys("a b c").expect("keys")).is_err());
        assert_eq!(export_tmux_attention(&nav, &[]).expect("none"), "");
        let r = export_rex_attention(&parse_keys("C-b").expect("prefix"), &aa);
        assert_eq!(
            r,
            "rex.bind(\"ctrl+b>a>a\", \"tde_attention\") -- tde portal --float --attention\n"
        );
        assert_eq!(
            export_rex_attention(&parse_keys("C-b").expect("prefix"), &[]),
            ""
        );
    }
}
