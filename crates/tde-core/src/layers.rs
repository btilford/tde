//! Layered config: `config.yaml` plus `config.d/*.yaml` (decision 56).
//!
//! Files apply in order: `config.yaml` first (optional), then every `*.yaml` in
//! `config.d/` beside it, in file-name order. Each file is checked strictly on its
//! own ([`Config::parse`]), so an error names that file, line and column.
//!
//! One file alone is exactly [`Config::parse`] of that file. Several files are
//! merged as YAML nodes that keep each scalar's source text and style, re-emitted as
//! YAML and typed through the same strict parser. So `0x1F`, `007`, `.inf` or a huge
//! integer mean the same whether or not a value was merged: nothing passes through an
//! intermediate number type.
//!
//! Merge rules:
//!
//! - maps merge key by key;
//! - scalars and plain lists replace what came before;
//! - lists named in [`NAMED_LISTS`] merge by each entry's `name`: an entry with a
//!   known name replaces that entry whole, a new name is appended.
//!
//! Which lists are named-entry lists is declared in [`NAMED_LISTS`], never guessed
//! from the data; a test fails when the schema has a list of named entries that is
//! not declared there.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use serde_saphyr::granit_parser::{Event, Parser, ScalarStyle, Span, Tag};

use crate::config::{Config, ConfigError, parse_strict};

/// Dotted paths of the named-entry lists, such as `"mux.layouts"`. Add a field's
/// path here when its type is a list of entries that each carry a `name`.
pub const NAMED_LISTS: &[&str] = &[
    "lenses",
    "groups",
    "tickets.sources",
    "bookmarks",
    "projects.entries",
    "observe.sources",
    "observe.providers",
    "actions",
];

/// The name of the drop-in directory, beside `config.yaml`.
pub const DROP_IN_DIR: &str = "config.d";

/// The merged config and where each value came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Layered {
    /// The effective config.
    pub config: Config,
    /// The files read, in the order they were applied.
    pub files: Vec<PathBuf>,
    origins: Origins,
}

/// Where a value or a named entry was set: its file, and the 1-based line and
/// column it starts at there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Origin {
    pub(crate) file: PathBuf,
    pub(crate) line: u64,
    pub(crate) column: u64,
}

impl Layered {
    /// The effective config as a plain value, defaults filled in.
    pub fn value(&self) -> Value {
        serde_json::to_value(&self.config).unwrap_or(Value::Null)
    }

    /// The file that set `path` (`theme.accent`, `mux.layouts[dev]`), or `None` when
    /// the value is the built-in default.
    pub fn origin(&self, path: &str) -> Option<&Path> {
        self.origins.get(path).map(|o| o.file.as_path())
    }

    /// The effective config as YAML. With `origins`, each value carries a trailing
    /// comment naming the file that set it, or `default`.
    pub fn render(&self, origins: bool) -> String {
        let mut out = String::new();
        let value = self.value();
        if let Value::Object(map) = &value {
            if map.is_empty() {
                out.push_str("{}\n");
            }
            self.render_map(map, "", 0, origins, &mut out);
        }
        out
    }

    fn comment(&self, path: &str, origins: bool) -> String {
        if !origins {
            return String::new();
        }
        match self.origin(path) {
            Some(p) => format!("  # {}", p.display()),
            None => "  # default".to_owned(),
        }
    }

    fn render_map(
        &self,
        map: &Map<String, Value>,
        prefix: &str,
        depth: usize,
        origins: bool,
        out: &mut String,
    ) {
        let pad = "  ".repeat(depth);
        for (key, value) in map {
            let path = join(prefix, key);
            match value {
                Value::Object(inner) if !inner.is_empty() => {
                    out.push_str(&format!("{pad}{}:\n", scalar(key)));
                    self.render_map(inner, &path, depth + 1, origins, out);
                }
                Value::Array(items)
                    if NAMED_LISTS.contains(&path.as_str()) && !items.is_empty() =>
                {
                    out.push_str(&format!("{pad}{}:\n", scalar(key)));
                    for item in items {
                        let name = item.get("name").and_then(Value::as_str).unwrap_or("");
                        let c = self.comment(&format!("{path}[{name}]"), origins);
                        out.push_str(&format!("{pad}- {}{c}\n", flow(item)));
                    }
                }
                _ => {
                    let c = self.comment(&path, origins);
                    out.push_str(&format!("{pad}{}: {}{c}\n", scalar(key), flow(value)));
                }
            }
        }
    }
}

/// Load `config.yaml` at `path` plus `config.d/*.yaml` beside it. Nothing present
/// gives the defaults.
pub fn load(path: &Path) -> Result<Layered, ConfigError> {
    let (config, files, origins) = load_typed::<Config>(path, NAMED_LISTS)?;
    config.validate_with(|k| origins.get(k), path)?;
    Ok(Layered {
        config,
        files,
        origins,
    })
}

type Origins = BTreeMap<String, Origin>;

/// The origins of one file's text, `path`, as [`load`] records them: what
/// [`Config::parse`] names a line and column with when a check after the parse
/// fails. Empty when the text does not parse as YAML (the strict parse says why).
pub(crate) fn origins_of(text: &str, path: &Path) -> Origins {
    let mut origins = Origins::new();
    if let Ok(root) = tree(text, 0, path, false) {
        record(&root, "", &[path.to_owned()], &mut origins, NAMED_LISTS);
    }
    origins
}

/// [`load`] for any strict config type, with its named-entry lists. Generic so the
/// merge can be tested through real files against a type that has a named list.
fn load_typed<T: DeserializeOwned + Default>(
    path: &Path,
    named: &[&str],
) -> Result<(T, Vec<PathBuf>, Origins), ConfigError> {
    let files = discover(path)?;
    let mut texts = Vec::with_capacity(files.len());
    let mut typed = Vec::with_capacity(files.len());
    for file in &files {
        let text = std::fs::read_to_string(file).map_err(|source| ConfigError::Io {
            path: file.clone(),
            source,
        })?;
        // Strict per file, so the error carries this file's line and column.
        typed.push(parse_strict::<T>(&text, file)?);
        texts.push(text);
    }

    let mut origins = Origins::new();
    match files.len() {
        0 => Ok((T::default(), files, origins)),
        1 => {
            // One file is exactly that file's strict parse; the tree only supplies
            // the origins and never changes the value.
            if let Ok(root) = tree(&texts[0], 0, &files[0], false) {
                record(&root, "", &files, &mut origins, named);
            }
            let config = typed.pop().unwrap_or_default();
            Ok((config, files, origins))
        }
        _ => {
            let mut merged = Node::Map(Vec::new(), Pos::default());
            for (i, text) in texts.iter().enumerate() {
                let layer = tree(text, i, &files[i], true)?;
                merge(&mut merged, layer, "", &files, &mut origins, named);
            }
            let emitted = emit(&merged);
            let config =
                parse_strict::<T>(&emitted.text, path).map_err(|e| emitted.relocate(e, &files))?;
            Ok((config, files, origins))
        }
    }
}

/// `config.yaml` (when present) then the drop-ins, in the order they apply.
fn discover(path: &Path) -> Result<Vec<PathBuf>, ConfigError> {
    let mut files = Vec::new();
    // Only a missing file is absent: a directory, a dangling symlink or an
    // unreadable file is an error, reported when it is read.
    match std::fs::symlink_metadata(path) {
        Ok(_) => files.push(path.to_owned()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(source) => {
            return Err(ConfigError::Io {
                path: path.to_owned(),
                source,
            });
        }
    }
    files.extend(drop_ins(&path.with_file_name(DROP_IN_DIR))?);
    Ok(files)
}

/// The `*.yaml` files in `dir`, by file name. A missing directory is empty.
/// Dotfiles (editor swap files and the like) and other extensions are skipped. A
/// `*.yml` file, a `*.yaml` that is not a regular file, and an entry that cannot be
/// inspected (a dangling symlink) are errors naming that entry.
fn drop_ins(dir: &Path) -> Result<Vec<PathBuf>, ConfigError> {
    let io_err = |source: io::Error| ConfigError::Io {
        path: dir.to_owned(),
        source,
    };
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(io_err(e)),
    };
    let mut found = Vec::new();
    for entry in entries {
        let path = entry.map_err(io_err)?.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with('.') {
            continue;
        }
        if path.extension() == Some("yml".as_ref()) {
            return Err(ConfigError::Merge {
                message: format!(
                    "{}: drop-ins must end in .yaml, not .yml; rename the file",
                    path.display()
                ),
            });
        }
        if path.extension() != Some("yaml".as_ref()) {
            continue;
        }
        // Follows symlinks, so a dangling one is an error naming the link.
        let meta = std::fs::metadata(&path).map_err(|source| ConfigError::Io {
            path: path.clone(),
            source,
        })?;
        if !meta.is_file() {
            return Err(ConfigError::Merge {
                message: format!("{}: not a regular file", path.display()),
            });
        }
        found.push(path);
    }
    found.sort();
    Ok(found)
}

// ── The text-preserving YAML tree ─────────────────────────────────────────────

/// Where a node starts: the index of its file and the 1-based line and column, in
/// the same convention as the parser's errors.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Pos {
    file: usize,
    line: u64,
    col: u64,
}

/// A scalar as written: its text after escape processing, its style (plain or
/// not decides how it resolves) and its tag.
#[derive(Debug, Clone)]
struct Scalar {
    text: String,
    style: ScalarStyle,
    tag: Option<String>,
    at: Pos,
}

#[derive(Debug, Clone)]
enum Node {
    Map(Vec<(Scalar, Node)>, Pos),
    Seq(Vec<Node>, Pos),
    Scalar(Scalar),
}

impl Node {
    fn pos(&self) -> Pos {
        match self {
            Self::Map(_, p) | Self::Seq(_, p) => *p,
            Self::Scalar(s) => s.at,
        }
    }

    /// The `name` of a named-list entry.
    fn entry_name(&self) -> Option<&str> {
        match self {
            Self::Map(entries, _) => entries.iter().find_map(|(k, v)| match v {
                Self::Scalar(s) if k.text == "name" => Some(s.text.as_str()),
                _ => None,
            }),
            _ => None,
        }
    }
}

/// Parse one file's text into a tree. Anchors are resolved by copying the anchored
/// node. An empty or null document is an empty map.
///
/// With `layering` (more than one file), what the merge cannot carry faithfully is
/// an error naming the file, line and column instead of a silently different value:
/// the YAML merge key `<<`, whose expansion would happen after the files merge and
/// let an earlier file win, and a tag on a map or list, which the emitter would drop.
fn tree(text: &str, file: usize, path: &Path, layering: bool) -> Result<Node, ConfigError> {
    let mut b = Builder {
        layering,
        parser: Parser::new_from_str(text),
        anchors: HashMap::new(),
        file,
        path,
    };
    loop {
        match b.next()? {
            Some((Event::StreamStart | Event::DocumentStart(..), _)) => {}
            None | Some((Event::StreamEnd | Event::DocumentEnd, _)) => {
                return Ok(Node::Map(Vec::new(), Pos::default()));
            }
            Some((event, span)) => {
                return Ok(match b.node(event, span)? {
                    Node::Scalar(s) if s.style == ScalarStyle::Plain && is_null(&s.text) => {
                        Node::Map(Vec::new(), s.at)
                    }
                    other => other,
                });
            }
        }
    }
}

fn is_null(text: &str) -> bool {
    matches!(text, "" | "~" | "null" | "Null" | "NULL")
}

struct Builder<'a> {
    layering: bool,
    parser: Parser<'a, serde_saphyr::granit_parser::StrInput<'a>>,
    anchors: HashMap<usize, Node>,
    file: usize,
    path: &'a Path,
}

impl<'a> Builder<'a> {
    /// The next event that is part of the data, skipping presentation-only ones.
    fn next(&mut self) -> Result<Option<(Event<'a>, Span)>, ConfigError> {
        loop {
            match self.parser.next_event() {
                None => return Ok(None),
                Some(Err(e)) => {
                    let m = e.marker();
                    return Err(ConfigError::Parse {
                        path: self.path.to_owned(),
                        line: m.line() as u64,
                        column: m.col() as u64 + 1,
                        message: e.info().to_owned(),
                    });
                }
                Some(Ok((event, span))) => match event {
                    Event::StreamStart
                    | Event::StreamEnd
                    | Event::DocumentStart(..)
                    | Event::DocumentEnd
                    | Event::Alias(_)
                    | Event::Scalar(..)
                    | Event::SequenceStart(..)
                    | Event::SequenceEnd
                    | Event::MappingStart(..)
                    | Event::MappingEnd => return Ok(Some((event, span))),
                    _ => {}
                },
            }
        }
    }

    fn pos(&self, span: &Span) -> Pos {
        Pos {
            file: self.file,
            line: span.start.line() as u64,
            col: span.start.col() as u64 + 1,
        }
    }

    fn unexpected(&self, span: &Span, what: &str) -> ConfigError {
        self.error_at(
            self.pos(span),
            format!("unsupported in a layered config: {what}"),
        )
    }

    fn error_at(&self, at: Pos, message: String) -> ConfigError {
        ConfigError::Parse {
            path: self.path.to_owned(),
            line: at.line,
            column: at.col,
            message,
        }
    }

    fn reject_collection_tag(&self, span: &Span, tag: Option<&Tag>) -> Result<(), ConfigError> {
        match tag {
            Some(t) if self.layering => Err(self.error_at(
                // Point at the tag itself, not at the collection it is attached to.
                span.tag_start.map_or_else(
                    || self.pos(span),
                    |m| Pos {
                        file: self.file,
                        line: m.line() as u64,
                        col: m.col() as u64 + 1,
                    },
                ),
                format!(
                    "a tag on a map or list ({}) is not supported when config.d drop-ins \
                     are in use; remove the tag",
                    tag_text(t)
                ),
            )),
            _ => Ok(()),
        }
    }

    fn node(&mut self, event: Event<'a>, span: Span) -> Result<Node, ConfigError> {
        let at = self.pos(&span);
        let (node, anchor) = match event {
            Event::Scalar(text, style, anchor, tag) => (
                Node::Scalar(Scalar {
                    text: text.into_owned(),
                    style,
                    tag: tag.map(|t| tag_text(&t)),
                    at,
                }),
                anchor,
            ),
            Event::Alias(id) => {
                return self
                    .anchors
                    .get(&id)
                    .cloned()
                    .ok_or_else(|| self.unexpected(&span, "an alias to an unknown anchor"));
            }
            Event::SequenceStart(_, anchor, tag) => {
                self.reject_collection_tag(&span, tag.as_deref())?;
                let mut items = Vec::new();
                loop {
                    match self.next()? {
                        Some((Event::SequenceEnd, _)) => break,
                        Some((e, s)) => items.push(self.node(e, s)?),
                        None => return Err(self.unexpected(&span, "an unterminated list")),
                    }
                }
                (Node::Seq(items, at), anchor)
            }
            Event::MappingStart(_, anchor, tag) => {
                self.reject_collection_tag(&span, tag.as_deref())?;
                let mut entries = Vec::new();
                loop {
                    let (e, s) = match self.next()? {
                        Some((Event::MappingEnd, _)) => break,
                        Some(pair) => pair,
                        None => return Err(self.unexpected(&span, "an unterminated map")),
                    };
                    let key = match self.node(e, s)? {
                        Node::Scalar(k)
                            if self.layering && k.style == ScalarStyle::Plain && k.text == "<<" =>
                        {
                            return Err(self.error_at(
                                k.at,
                                "the YAML merge key `<<` is not supported when config.d \
                                 drop-ins are in use: it would expand after the files \
                                 merge, so an earlier file could win; write the keys out"
                                    .to_owned(),
                            ));
                        }
                        Node::Scalar(k) => k,
                        _ => return Err(self.unexpected(&s, "a map or list as a key")),
                    };
                    let value = match self.next()? {
                        Some((e, s)) => self.node(e, s)?,
                        None => return Err(self.unexpected(&span, "a key with no value")),
                    };
                    entries.push((key, value));
                }
                (Node::Map(entries, at), anchor)
            }
            _ => return Err(self.unexpected(&span, "this YAML construct")),
        };
        if anchor != 0 {
            self.anchors.insert(anchor, node.clone());
        }
        Ok(node)
    }
}

/// A tag as YAML source: `!!str`, `!local`, or the verbatim `!<...>` form.
fn tag_text(tag: &Tag) -> String {
    match tag.original_handle() {
        "!!" => format!("!!{}", tag.suffix()),
        "!" => format!("!{}", tag.suffix()),
        _ => format!("!<{}{}>", tag.handle(), tag.suffix()),
    }
}

// ── Merging ───────────────────────────────────────────────────────────────────

/// Merge `over` into `base`, recording the file behind every leaf.
fn merge(
    base: &mut Node,
    over: Node,
    path: &str,
    files: &[PathBuf],
    origins: &mut Origins,
    named: &[&str],
) {
    match (base, over) {
        (Node::Map(b, _), Node::Map(o, _)) => {
            for (key, value) in o {
                let child = join(path, &key.text);
                match b.iter_mut().find(|(k, _)| k.text == key.text) {
                    Some((k, slot)) => {
                        *k = key;
                        merge(slot, value, &child, files, origins, named);
                    }
                    None => {
                        record(&value, &child, files, origins, named);
                        b.push((key, value));
                    }
                }
            }
        }
        (Node::Seq(b, _), Node::Seq(o, _)) if named.contains(&path) => {
            for entry in o {
                let name = entry.entry_name().unwrap_or_default().to_owned();
                let at = format!("{path}[{name}]");
                // The entry replaces any earlier one whole, its parts' places too.
                forget(&at, origins);
                record_parts(&entry, &at, files, origins, named);
                origins.insert(at, origin_of(&entry, files));
                match b.iter().position(|e| e.entry_name() == Some(name.as_str())) {
                    Some(i) => b[i] = entry,
                    None => b.push(entry),
                }
            }
        }
        (slot, over) => {
            forget(path, origins);
            record(&over, path, files, origins, named);
            *slot = over;
        }
    }
}

fn origin_of(node: &Node, files: &[PathBuf]) -> Origin {
    let at = node.pos();
    Origin {
        file: files.get(at.file).cloned().unwrap_or_default(),
        line: at.line,
        column: at.col,
    }
}

/// Record the file of every leaf under `node` as its origin.
fn record(node: &Node, path: &str, files: &[PathBuf], origins: &mut Origins, named: &[&str]) {
    match node {
        Node::Map(entries, _) if !entries.is_empty() => {
            for (k, v) in entries {
                record(v, &join(path, &k.text), files, origins, named);
            }
        }
        Node::Seq(items, _) if named.contains(&path) => {
            for item in items {
                let at = format!("{path}[{}]", item.entry_name().unwrap_or_default());
                record_parts(item, &at, files, origins, named);
                origins.insert(at, origin_of(item, files));
            }
        }
        _ if path.is_empty() => {}
        Node::Seq(items, _) => {
            // A list is one value, and each item is recorded too (`menus.portal[0]`,
            // `menus.portal[0].items[2]`), so an error can name the item's place.
            for (i, item) in items.iter().enumerate() {
                let at = format!("{path}[{i}]");
                record_parts(item, &at, files, origins, named);
                origins.insert(at, origin_of(item, files));
            }
            origins.insert(path.to_owned(), origin_of(node, files));
        }
        _ => {
            origins.insert(path.to_owned(), origin_of(node, files));
        }
    }
}

/// The places of the parts of a list item or named entry, under `at`: a map's
/// values, a list's items. A scalar has no parts.
fn record_parts(node: &Node, at: &str, files: &[PathBuf], origins: &mut Origins, named: &[&str]) {
    if !matches!(node, Node::Scalar(_)) {
        record(node, at, files, origins, named);
    }
}

/// Drop the recorded origins at and under `path`.
fn forget(path: &str, origins: &mut Origins) {
    origins.retain(|k, _| {
        let under = k.strip_prefix(path);
        !(under.is_some_and(|r| r.is_empty() || r.starts_with(['.', '['])))
    });
}

// ── Emitting ──────────────────────────────────────────────────────────────────

/// Merged YAML text plus, for each of its lines, where that line's key and value
/// came from, so an error in the merged text points back at a real file.
struct Emitted {
    text: String,
    /// Per output line: the key's position, the 1-based column where the value
    /// starts on that line, and the value's position.
    lines: Vec<(Pos, u64, Option<Pos>)>,
}

impl Emitted {
    fn push(&mut self, line: String, key: Pos, value: Option<(u64, Pos)>) {
        self.text.push_str(&line);
        self.text.push('\n');
        let (col, pos) = value.map_or((u64::MAX, None), |(c, p)| (c, Some(p)));
        self.lines.push((key, col, pos));
    }

    /// Move a parse error in the merged text to the file, line and column that the
    /// offending key or value came from.
    fn relocate(&self, err: ConfigError, files: &[PathBuf]) -> ConfigError {
        let ConfigError::Parse {
            line,
            column,
            message,
            ..
        } = err
        else {
            return err;
        };
        let at = usize::try_from(line)
            .ok()
            .and_then(|l| l.checked_sub(1))
            .and_then(|l| self.lines.get(l))
            .map(|&(key, col, value)| match value {
                Some(v) if column >= col => v,
                _ => key,
            });
        match at.and_then(|p| files.get(p.file).map(|f| (p, f))) {
            Some((p, file)) => ConfigError::Parse {
                path: file.clone(),
                line: p.line,
                column: p.col,
                message,
            },
            None => ConfigError::Merge {
                message: format!("merged config: {message}"),
            },
        }
    }
}

fn emit(root: &Node) -> Emitted {
    let mut out = Emitted {
        text: String::new(),
        lines: Vec::new(),
    };
    match root {
        Node::Map(entries, _) if !entries.is_empty() => emit_map(entries, 0, &mut out),
        other => {
            let p = other.pos();
            out.push("{}".to_owned(), p, None);
        }
    }
    out
}

fn emit_map(entries: &[(Scalar, Node)], depth: usize, out: &mut Emitted) {
    let pad = "  ".repeat(depth);
    for (key, value) in entries {
        let head = format!("{pad}{}:", scalar_text(key));
        emit_value(head, key.at, value, depth, out);
    }
}

fn emit_seq(items: &[Node], depth: usize, out: &mut Emitted) {
    let pad = "  ".repeat(depth);
    for item in items {
        emit_value(format!("{pad}-"), item.pos(), item, depth, out);
    }
}

/// `head` is `key:` or `-`; a scalar or empty collection follows on the same line,
/// a non-empty collection on the lines below, one level deeper.
fn emit_value(head: String, at: Pos, value: &Node, depth: usize, out: &mut Emitted) {
    let col = head.chars().count() as u64 + 2;
    match value {
        Node::Scalar(s) => out.push(format!("{head} {}", scalar_text(s)), at, Some((col, s.at))),
        Node::Map(e, p) if e.is_empty() => out.push(format!("{head} {{}}"), at, Some((col, *p))),
        Node::Seq(i, p) if i.is_empty() => out.push(format!("{head} []"), at, Some((col, *p))),
        Node::Map(e, _) => {
            out.push(head, at, None);
            emit_map(e, depth + 1, out);
        }
        Node::Seq(i, _) => {
            out.push(head, at, None);
            emit_seq(i, depth + 1, out);
        }
    }
}

/// A scalar as YAML source that resolves exactly as the original did: a plain
/// scalar is its own text, unchanged, so the parser resolves it the same way; any
/// other style was a string and is written as a double-quoted one.
fn scalar_text(s: &Scalar) -> String {
    let body = match s.style {
        ScalarStyle::Plain => s.text.clone(),
        _ => Value::String(s.text.clone()).to_string(),
    };
    match &s.tag {
        Some(tag) => format!("{tag} {body}"),
        None => body,
    }
}

// ── Helpers ───────────────────────────────────────────────────────────────────

fn join(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_owned()
    } else {
        format!("{prefix}.{key}")
    }
}

/// A map key as YAML text for `config show`. JSON strings are valid YAML
/// double-quoted strings, so quote anything that is not a plain word.
fn scalar(key: &str) -> String {
    let plain = !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/'));
    if plain {
        key.to_owned()
    } else {
        Value::String(key.to_owned()).to_string()
    }
}

/// A value on one line. JSON is valid YAML flow syntax.
fn flow(value: &Value) -> String {
    match value {
        Value::Object(m) if m.is_empty() => "{}".to_owned(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::icons::IconSet;
    use std::fs;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tde-layers-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(DROP_IN_DIR)).expect("scratch dir");
        dir
    }

    fn write(dir: &Path, rel: &str, text: &str) {
        fs::write(dir.join(rel), text).expect("write");
    }

    #[test]
    fn a_bad_lens_or_group_names_the_drop_in_that_set_it() {
        let bad = |name: &str, base: &str, drop: &str| {
            let dir = scratch(name);
            write(&dir, "config.yaml", base);
            write(&dir, "config.d/10-lenses.yaml", drop);
            write(&dir, "config.d/20-other.yaml", "icons: ascii\n");
            load(&dir.join("config.yaml"))
                .expect_err("invalid")
                .to_string()
        };
        let good = "lenses:\n  - name: ok\n    group_by: [session]\n";
        let msg = bad(
            "bad-lens",
            good,
            "lenses:\n  - name: broken\n    group_by: []\n",
        );
        assert!(msg.contains("10-lenses.yaml"), "{msg}");
        assert!(!msg.contains("config.yaml:"), "{msg}");
        assert!(msg.contains("group_by is empty"), "{msg}");
        let msg = bad("bad-group", good, "groups:\n  - name: g\n");
        assert!(
            msg.contains("10-lenses.yaml") && msg.contains("set at least one"),
            "{msg}"
        );
        // A bad entry in the base file names the base file, not a drop-in.
        let msg = bad(
            "bad-base",
            "lenses:\n  - name: broken\n    group_by: []\n",
            "icons: nerd\n",
        );
        assert!(
            msg.contains("config.yaml") && !msg.contains("10-lenses"),
            "{msg}"
        );
    }

    #[test]
    fn later_files_override_earlier_ones() {
        let dir = scratch("override");
        write(
            &dir,
            "config.yaml",
            "icons: ascii\ntheme:\n  accent: red\n  text:\n    muted: blue\n",
        );
        write(&dir, "config.d/10-a.yaml", "theme:\n  accent: green\n");
        write(&dir, "config.d/20-b.yaml", "icons: unicode\n");
        let l = load(&dir.join("config.yaml")).expect("load");
        assert_eq!(l.config.icons, IconSet::Unicode);
        let v = l.value();
        assert_eq!(v["theme"]["accent"], "green");
        // A sibling key in the same map survives the override.
        assert_eq!(v["theme"]["text"]["muted"], "blue");
        assert!(l.origin("icons").is_some_and(|p| p.ends_with("20-b.yaml")));
        assert!(
            l.origin("theme.accent")
                .is_some_and(|p| p.ends_with("10-a.yaml"))
        );
        assert!(
            l.origin("theme.text.muted")
                .is_some_and(|p| p.ends_with("config.yaml"))
        );
        assert_eq!(l.origin("theme.status.blocked"), None);
    }

    #[test]
    fn drop_ins_apply_in_file_name_order() {
        let dir = scratch("order");
        write(&dir, "config.d/20-b.yaml", "icons: ascii\n");
        write(&dir, "config.d/10-a.yaml", "icons: unicode\n");
        write(&dir, "config.d/.swp.yaml", "bogus: 1\n");
        write(&dir, "config.d/notes.txt", "bogus: 1\n");
        let l = load(&dir.join("config.yaml")).expect("load");
        assert_eq!(l.config.icons, IconSet::Ascii);
        assert_eq!(l.files.len(), 2);
    }

    #[test]
    fn unknown_key_in_a_drop_in_names_that_file() {
        let dir = scratch("unknown");
        write(&dir, "config.yaml", "icons: ascii\n");
        write(
            &dir,
            "config.d/10-bad.yaml",
            "icons: nerd\ntheme:\n  accnet: red\n",
        );
        let err = load(&dir.join("config.yaml")).expect_err("unknown key");
        let text = err.to_string();
        assert!(text.contains("10-bad.yaml:3:3"), "{text}");
        assert!(text.contains("accnet"), "{text}");
    }

    #[test]
    fn duplicate_key_in_a_drop_in_names_that_file() {
        let dir = scratch("dup");
        write(&dir, "config.d/10-dup.yaml", "icons: nerd\nicons: ascii\n");
        let err = load(&dir.join("config.yaml")).expect_err("duplicate");
        assert!(err.to_string().contains("10-dup.yaml:2:1"), "{err}");
    }

    #[test]
    fn empty_config_d_is_the_main_file_alone() {
        let dir = scratch("empty-dir");
        write(&dir, "config.yaml", "icons: ascii\n");
        let l = load(&dir.join("config.yaml")).expect("load");
        assert_eq!(l.config.icons, IconSet::Ascii);
        assert_eq!(l.files, vec![dir.join("config.yaml")]);
    }

    #[test]
    fn no_config_d_and_no_file_is_defaults() {
        let dir = std::env::temp_dir().join(format!("tde-layers-none-{}", std::process::id()));
        let l = load(&dir.join("config.yaml")).expect("load");
        assert_eq!(l.config, Config::default());
        assert!(l.files.is_empty());
    }

    #[test]
    fn drop_ins_without_a_config_yaml() {
        let dir = scratch("only-drop-ins");
        write(&dir, "config.d/10-a.yaml", "icons: unicode\n");
        write(&dir, "config.d/20-b.yaml", "# nothing\n");
        let l = load(&dir.join("config.yaml")).expect("load");
        assert_eq!(l.config.icons, IconSet::Unicode);
        assert_eq!(l.files.len(), 2);
    }

    /// Merge texts as files `a`, `b`, ... and read the merged YAML back as a plain
    /// value, for assertions only.
    fn merged(texts: &[&str], named: &[&str]) -> (Value, Origins) {
        let files: Vec<PathBuf> = (0..texts.len())
            .map(|i| PathBuf::from(((b'a' + i as u8) as char).to_string()))
            .collect();
        let mut base = Node::Map(Vec::new(), Pos::default());
        let mut origins = Origins::new();
        for (i, text) in texts.iter().enumerate() {
            let layer = tree(text, i, &files[i], true).expect("yaml");
            merge(&mut base, layer, "", &files, &mut origins, named);
        }
        let text = emit(&base).text;
        let value = serde_saphyr::from_str(&text).expect("merged yaml");
        (value, origins)
    }

    /// Scalars whose meaning depends on their exact text. Each must give the same
    /// config through the layered loader as through one plain [`Config::parse`].
    const TRICKY: &[&str] = &[
        "0x1F",
        "007",
        "1e3",
        "12345678901234567890123",
        ".inf",
        "-.inf",
        ".nan",
        "0o17",
        "1_000",
        "'007'",
        "\"0x1F\"",
        "!!str 1e3",
        "|\n    007\n",
        "~",
        "",
        "yes",
        "a #b",
    ];

    fn palette(v: &str) -> String {
        format!("theme:\n  palette: {v}\n")
    }

    fn plain_parse(text: &str) -> Result<Config, String> {
        Config::parse(text, Path::new("x.yaml")).map_err(|e| e.to_string())
    }

    #[test]
    fn a_single_file_is_exactly_its_own_parse() {
        for v in TRICKY {
            let text = palette(v);
            let want = plain_parse(&text);
            let dir = scratch("single");
            write(&dir, "config.yaml", &text);
            let got = load(&dir.join("config.yaml")).map(|l| l.config);
            assert_eq!(
                got.map_err(|_| ()),
                want.clone().map_err(|_| ()),
                "{v:?} in config.yaml"
            );

            let dir = scratch("single-drop-in");
            write(&dir, "config.d/10-a.yaml", &text);
            let got = load(&dir.join("config.yaml")).map(|l| l.config);
            assert_eq!(
                got.map_err(|_| ()),
                want.map_err(|_| ()),
                "{v:?} in a lone drop-in"
            );
        }
    }

    #[test]
    fn merged_scalars_resolve_like_a_single_file() {
        for v in TRICKY {
            let text = palette(v);
            let Ok(want) = plain_parse(&text) else {
                continue;
            };
            // The value comes from a drop-in overriding config.yaml.
            let dir = scratch("merged-over");
            write(
                &dir,
                "config.yaml",
                "icons: ascii\ntheme:\n  palette: other\n",
            );
            write(&dir, "config.d/10-a.yaml", &text);
            let got = load(&dir.join("config.yaml")).expect("merged load").config;
            assert_eq!(got.theme, want.theme, "{v:?} from a drop-in");

            // The value comes from config.yaml and passes through a merge.
            let dir = scratch("merged-under");
            write(&dir, "config.yaml", &text);
            write(&dir, "config.d/10-a.yaml", "icons: ascii\n");
            let got = load(&dir.join("config.yaml")).expect("merged load").config;
            assert_eq!(
                got.theme, want.theme,
                "{v:?} from config.yaml under a drop-in"
            );
            assert_eq!(got.icons, IconSet::Ascii);
        }
    }

    #[test]
    fn the_listed_cases_load_on_one_file() {
        // The cases the review reproduced: all load from one file on master.
        for v in ["0x1F", "007", "1e3", "12345678901234567890123", ".inf"] {
            assert!(plain_parse(&palette(v)).is_ok(), "{v}");
        }
    }

    #[test]
    fn tree_positions_match_the_parser_error_convention() {
        // The bad enum value sits at 3:15; the tree must place it at the same spot,
        // or relocated errors would point at the wrong column.
        let text = "theme:\n  bg:\n    selected: grey\n";
        let Err(ConfigError::Parse { line, column, .. }) = Config::parse(text, Path::new("x"))
        else {
            panic!("expected a parse error");
        };
        let root = tree(text, 0, Path::new("x"), true).expect("tree");
        let Node::Map(top, _) = root else { panic!() };
        let Node::Map(bg, _) = &top[0].1 else {
            panic!()
        };
        let Node::Map(sel, _) = &bg[0].1 else {
            panic!()
        };
        assert_eq!((sel[0].1.pos().line, sel[0].1.pos().col), (line, column));
    }

    #[test]
    fn errors_in_merged_text_point_at_the_source_file() {
        let dir = scratch("relocate");
        write(&dir, "config.yaml", "icons: ascii\n");
        write(
            &dir,
            "config.d/10-a.yaml",
            "theme:\n  bg:\n    selected: grey\n",
        );
        // Per-file strictness catches it first, with the drop-in's own position.
        let err = load(&dir.join("config.yaml")).expect_err("bad enum");
        assert!(err.to_string().contains("10-a.yaml:3:15"), "{err}");

        // And the relocation maps merged-text positions back to the file.
        let files = vec![dir.join("config.yaml"), dir.join("config.d/10-a.yaml")];
        let mut base = Node::Map(Vec::new(), Pos::default());
        let mut origins = Origins::new();
        for (i, f) in files.iter().enumerate() {
            let text = fs::read_to_string(f).expect("read");
            merge(
                &mut base,
                tree(&text, i, f, true).expect("tree"),
                "",
                &files,
                &mut origins,
                &[],
            );
        }
        let emitted = emit(&base);
        let err = parse_strict::<Config>(&emitted.text, Path::new("merged"))
            .expect_err("bad enum in merged text");
        let err = emitted.relocate(err, &files);
        assert!(err.to_string().contains("10-a.yaml:3:15"), "{err}");
    }

    /// A strict config type with a named list, to test the named merge through real
    /// files and the real loader.
    #[derive(Debug, Default, PartialEq, serde::Deserialize)]
    #[serde(default, deny_unknown_fields)]
    struct WithList {
        layouts: Vec<Layout>,
        other: Option<String>,
    }

    #[derive(Debug, Default, PartialEq, serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Layout {
        name: String,
        size: u32,
        #[serde(default)]
        tag: Option<String>,
    }

    #[test]
    fn named_lists_merge_through_the_loader() {
        let dir = scratch("named-load");
        write(
            &dir,
            "config.yaml",
            "layouts:\n  - {name: one, size: 1, tag: x}\n  - {name: two, size: 2, tag: y}\n",
        );
        write(
            &dir,
            "config.d/10-a.yaml",
            "layouts:\n  - name: two\n    size: 20\n",
        );
        write(
            &dir,
            "config.d/20-b.yaml",
            "layouts:\n  - {name: three, size: 0x3}\n",
        );
        let (got, files, origins) =
            load_typed::<WithList>(&dir.join("config.yaml"), &["layouts"]).expect("load");
        assert_eq!(files.len(), 3);
        let l = |name: &str, size, tag: Option<&str>| Layout {
            name: name.to_owned(),
            size,
            tag: tag.map(str::to_owned),
        };
        assert_eq!(
            got.layouts,
            vec![
                l("one", 1, Some("x")),
                l("two", 20, None),
                l("three", 3, None)
            ]
        );
        assert!(origins["layouts[one]"].file.ends_with("config.yaml"));
        assert!(origins["layouts[two]"].file.ends_with("10-a.yaml"));
        assert!(origins["layouts[three]"].file.ends_with("20-b.yaml"));

        // Without the declaration the same list is a plain list and replaces.
        let (got, _, _) = load_typed::<WithList>(&dir.join("config.yaml"), &[]).expect("load");
        assert_eq!(got.layouts, vec![l("three", 3, None)]);
    }

    #[test]
    fn a_directory_named_yaml_in_config_d_is_an_error() {
        let dir = scratch("dir-drop-in");
        fs::create_dir_all(dir.join("config.d/10-a.yaml")).expect("dir");
        let err = load(&dir.join("config.yaml")).expect_err("directory drop-in");
        assert!(err.to_string().contains("10-a.yaml"), "{err}");
    }

    #[test]
    fn merge_keys_are_rejected_when_layering() {
        let dir = scratch("merge-key");
        write(&dir, "config.yaml", "theme:\n  status:\n    done: green\n");
        write(
            &dir,
            "config.d/10-a.yaml",
            "theme:\n  status:\n    <<: {done: red}\n",
        );
        let err = load(&dir.join("config.yaml")).expect_err("merge key");
        let text = err.to_string();
        assert!(text.contains("10-a.yaml:3:5"), "{text}");
        assert!(text.contains("<<"), "{text}");

        // Alone, the drop-in is exactly its own parse, merge key and all.
        fs::remove_file(dir.join("config.yaml")).expect("rm");
        let want = plain_parse("theme:\n  status:\n    <<: {done: red}\n");
        let got = load(&dir.join("config.yaml")).map(|l| l.config);
        assert_eq!(got.map_err(|_| ()), want.map_err(|_| ()));
    }

    #[test]
    fn a_quoted_merge_key_is_an_ordinary_key() {
        // Only the plain `<<` is the merge key; a quoted one is checked as a key
        // like any other (and here is unknown).
        let dir = scratch("quoted-merge-key");
        write(&dir, "config.yaml", "icons: ascii\n");
        write(&dir, "config.d/10-a.yaml", "theme:\n  \"<<\": red\n");
        let err = load(&dir.join("config.yaml")).expect_err("unknown key");
        assert!(err.to_string().contains("unknown field"), "{err}");
    }

    #[test]
    fn tagged_maps_and_lists_are_rejected_when_layering() {
        for text in ["theme: !!map\n  accent: red\n", "k: !!seq [1]\n"] {
            let t = tree(text, 0, Path::new("x.yaml"), true);
            let Err(ConfigError::Parse {
                line,
                column,
                message,
                ..
            }) = t
            else {
                panic!("{text:?}: expected an error, got {t:?}");
            };
            // The error points at the tag token itself.
            let tag_col = text.find('!').map(|i| i as u64 + 1);
            assert_eq!((line, Some(column)), (1, tag_col), "{message}");
            assert!(message.contains("tag"), "{message}");
            assert!(
                tree(text, 0, Path::new("x.yaml"), false).is_ok(),
                "{text:?}"
            );
        }
    }

    #[test]
    fn anchors_and_aliases_survive_a_merge() {
        let dir = scratch("anchors");
        write(&dir, "config.yaml", "icons: ascii\n");
        write(
            &dir,
            "config.d/10-a.yaml",
            "theme:\n  accent: &c \"#112233\"\n  text:\n    muted: *c\n",
        );
        let l = load(&dir.join("config.yaml")).expect("load");
        let v = l.value();
        assert_eq!(v["theme"]["text"]["muted"], "#112233");
    }

    #[test]
    fn a_directory_as_config_yaml_is_an_error() {
        let dir = scratch("dir-config");
        fs::create_dir_all(dir.join("config.yaml")).expect("dir");
        let err = load(&dir.join("config.yaml")).expect_err("directory");
        assert!(err.to_string().contains("config.yaml"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn dangling_symlinks_are_errors_naming_the_link() {
        let dir = scratch("dangling");
        std::os::unix::fs::symlink(dir.join("nowhere"), dir.join("config.d/10-link.yaml"))
            .expect("symlink");
        let err = load(&dir.join("config.yaml")).expect_err("dangling drop-in");
        assert!(err.to_string().contains("10-link.yaml"), "{err}");
        fs::remove_file(dir.join("config.d/10-link.yaml")).expect("rm");
        std::os::unix::fs::symlink(dir.join("nowhere"), dir.join("config.yaml")).expect("symlink");
        let err = load(&dir.join("config.yaml")).expect_err("dangling config.yaml");
        assert!(err.to_string().contains("config.yaml"), "{err}");
    }

    #[test]
    fn yml_drop_ins_are_rejected_not_ignored() {
        let dir = scratch("yml");
        write(&dir, "config.d/10-a.yml", "icons: ascii\n");
        let err = load(&dir.join("config.yaml")).expect_err(".yml");
        assert!(err.to_string().contains("10-a.yml"), "{err}");
    }

    /// Every list of named entries in the config types must be declared in
    /// [`NAMED_LISTS`], and every declared path must be such a list. A new field that
    /// is a list of `name`d entries fails here until it is declared.
    #[test]
    fn named_lists_declaration_matches_the_schema() {
        let schema = Config::schema();
        let mut found = Vec::new();
        walk(&schema, &schema, "", 0, &mut found);
        found.sort();
        found.dedup();
        let mut declared: Vec<String> = NAMED_LISTS.iter().map(|s| (*s).to_owned()).collect();
        declared.sort();
        assert_eq!(
            found, declared,
            "NAMED_LISTS (layers.rs) must list exactly the schema's arrays of named entries"
        );
    }

    fn walk(root: &Value, node: &Value, path: &str, depth: usize, out: &mut Vec<String>) {
        if depth > 16 {
            return;
        }
        if let Some(r) = node.get("$ref").and_then(Value::as_str)
            && let Some(target) = r.strip_prefix('#').and_then(|p| root.pointer(p))
        {
            return walk(root, target, path, depth + 1, out);
        }
        for key in ["anyOf", "oneOf", "allOf"] {
            for alt in node
                .get(key)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                walk(root, alt, path, depth + 1, out);
            }
        }
        if let Some(items) = node.get("items") {
            let item = match items.get("$ref").and_then(Value::as_str) {
                Some(r) => r.strip_prefix('#').and_then(|p| root.pointer(p)),
                None => Some(items),
            };
            if item.is_some_and(|i| i.pointer("/properties/name").is_some()) {
                out.push(path.to_owned());
            }
        }
        for (k, v) in node
            .get("properties")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            walk(root, v, &join(path, k), depth + 1, out);
        }
    }

    #[test]
    fn plain_lists_replace() {
        let (v, o) = merged(&["k: [1, 2, 3]\n", "k: [9]\n"], &[]);
        assert_eq!(v["k"], serde_json::json!([9]));
        assert_eq!(o["k"].file, PathBuf::from("b"));
    }

    #[test]
    fn named_lists_merge_by_name_and_replace_the_entry_whole() {
        let named = ["l"];
        let (v, o) = merged(
            &[
                "l:\n  - {name: one, size: 1, tag: x}\n  - {name: two, size: 2}\n",
                "l:\n  - {name: two, size: 20}\n  - {name: three, size: 3}\n",
            ],
            &named,
        );
        assert_eq!(
            v["l"],
            serde_json::json!([
                {"name": "one", "size": 1, "tag": "x"},
                {"name": "two", "size": 20},
                {"name": "three", "size": 3},
            ])
        );
        assert_eq!(o["l[one]"].file, PathBuf::from("a"));
        assert_eq!(o["l[two]"].file, PathBuf::from("b"));
        assert_eq!(o["l[three]"].file, PathBuf::from("b"));
    }

    #[test]
    fn replacing_a_map_with_a_scalar_drops_the_old_origins() {
        let (v, o) = merged(&["m: {x: 1, y: 2}\n", "m: 5\n"], &[]);
        assert_eq!(v["m"], 5);
        assert_eq!(o.keys().collect::<Vec<_>>(), ["m"]);
    }

    #[test]
    fn show_marks_defaults_and_files() {
        let dir = scratch("show");
        write(&dir, "config.d/10-a.yaml", "theme:\n  accent: green\n");
        let l = load(&dir.join("config.yaml")).expect("load");
        let plain = l.render(false);
        assert!(plain.contains("accent: \"green\""), "{plain}");
        assert!(!plain.contains('#'), "{plain}");
        let with = l.render(true);
        assert!(
            with.lines()
                .any(|l| l.contains("accent") && l.contains("10-a.yaml")),
            "{with}"
        );
        assert!(
            with.lines()
                .any(|l| l.contains("icons") && l.ends_with("# default")),
            "{with}"
        );
    }
}
