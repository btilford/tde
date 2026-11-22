//! Layered config: `config.yaml` plus `config.d/*.yaml` (decision 56).
//!
//! Files apply in order: `config.yaml` first (optional), then every `*.yaml` in
//! `config.d/` beside it, in file-name order. Each file is checked strictly on its
//! own ([`Config::parse`]), so an error names that file, line and column. The files
//! are then merged as untyped values and the result is deserialized once more.
//!
//! Merge rules:
//!
//! - maps merge key by key;
//! - scalars and plain lists replace what came before;
//! - lists named in [`NAMED_LISTS`] merge by each entry's `name`: an entry with a
//!   known name replaces that entry whole, a new name is appended.
//!
//! Which lists are named-entry lists is declared per field in [`NAMED_LISTS`], never
//! guessed from the data.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::config::{Config, ConfigError, strict_options};

/// Dotted paths of the named-entry lists, such as `"mux.layouts"`. Add a field's
/// path here when its type is a list of entries that each carry a `name`.
pub const NAMED_LISTS: &[&str] = &[];

/// The name of the drop-in directory, beside `config.yaml`.
pub const DROP_IN_DIR: &str = "config.d";

/// The merged config and where each value came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Layered {
    /// The effective config.
    pub config: Config,
    /// The files read, in the order they were applied.
    pub files: Vec<PathBuf>,
    origins: BTreeMap<String, PathBuf>,
}

impl Layered {
    /// The effective config as a plain value, defaults filled in.
    pub fn value(&self) -> Value {
        serde_json::to_value(&self.config).unwrap_or(Value::Null)
    }

    /// The file that set `path` (`theme.accent`, `mux.layouts[dev]`), or `None` when
    /// the value is the built-in default.
    pub fn origin(&self, path: &str) -> Option<&Path> {
        self.origins.get(path).map(PathBuf::as_path)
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
                Value::Array(items) if is_named(&path) && !items.is_empty() => {
                    out.push_str(&format!("{pad}{}:\n", scalar(key)));
                    for item in items {
                        let name = entry_name(item).unwrap_or_default();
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
    let mut files = Vec::new();
    // Only a missing file is absent: a directory, a dangling symlink or an
    // unreadable file is an error, reported when it is read below.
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

    let (merged, origins) = read_layers(&files, NAMED_LISTS)?;
    // Type the merged result through the same strict path as a single file, so a
    // value coerces the same way whether or not it was merged.
    let config = Config::parse(&merged.to_string(), path).map_err(|e| ConfigError::Merge {
        message: match e {
            ConfigError::Parse { message, .. } => format!("merged config: {message}"),
            other => other.to_string(),
        },
    })?;
    Ok(Layered {
        config,
        files,
        origins,
    })
}

/// Read each file (strictly, on its own) and merge them in order.
fn read_layers(
    files: &[PathBuf],
    named: &[&str],
) -> Result<(Value, BTreeMap<String, PathBuf>), ConfigError> {
    let mut merged = Value::Object(Map::new());
    let mut origins = BTreeMap::new();
    for file in files {
        let text = std::fs::read_to_string(file).map_err(|source| ConfigError::Io {
            path: file.clone(),
            source,
        })?;
        // Strict per file, so the error carries this file's line and column.
        Config::parse(&text, file)?;
        let layer = untyped(&text, file)?;
        merge(&mut merged, layer, "", file, &mut origins, named);
    }
    Ok((merged, origins))
}

/// The `*.yaml` files in `dir`, by file name. A missing directory is empty.
/// Dotfiles (editor swap files and the like) and subdirectories are skipped. A
/// `*.yml` file is an error rather than silently ignored, and so is an entry that
/// cannot be inspected (a dangling symlink).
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
        if meta.is_file() {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}

/// Parse one file into a plain value. An empty or comment-only file is an empty map.
fn untyped(text: &str, path: &Path) -> Result<Value, ConfigError> {
    let empty = text
        .lines()
        .all(|l| l.trim().is_empty() || l.trim_start().starts_with('#'));
    if empty {
        return Ok(Value::Object(Map::new()));
    }
    serde_saphyr::from_str_with_options(text, strict_options()).map_err(|e| ConfigError::Merge {
        message: format!("{}: {e}", path.display()),
    })
}

/// Merge `over` into `base`, recording the file behind every leaf.
fn merge(
    base: &mut Value,
    over: Value,
    path: &str,
    file: &Path,
    origins: &mut BTreeMap<String, PathBuf>,
    named: &[&str],
) {
    match (base, over) {
        (Value::Object(b), Value::Object(o)) => {
            for (key, value) in o {
                let child = join(path, &key);
                match b.get_mut(&key) {
                    Some(slot) => merge(slot, value, &child, file, origins, named),
                    None => {
                        record(&value, &child, file, origins, named);
                        b.insert(key, value);
                    }
                }
            }
        }
        (Value::Array(b), Value::Array(o)) if named.contains(&path) => {
            for entry in o {
                let name = entry_name(&entry).unwrap_or_default();
                let key = format!("{path}[{name}]");
                origins.insert(key, file.to_owned());
                match b
                    .iter()
                    .position(|e| entry_name(e).as_deref() == Some(&name))
                {
                    Some(i) => b[i] = entry,
                    None => b.push(entry),
                }
            }
        }
        (slot, over) => {
            forget(path, origins);
            record(&over, path, file, origins, named);
            *slot = over;
        }
    }
}

/// Record `file` as the origin of every leaf under `value`.
fn record(
    value: &Value,
    path: &str,
    file: &Path,
    origins: &mut BTreeMap<String, PathBuf>,
    named: &[&str],
) {
    match value {
        Value::Object(map) if !map.is_empty() => {
            for (k, v) in map {
                record(v, &join(path, k), file, origins, named);
            }
        }
        Value::Array(items) if named.contains(&path) => {
            for item in items {
                let name = entry_name(item).unwrap_or_default();
                origins.insert(format!("{path}[{name}]"), file.to_owned());
            }
        }
        _ => {
            origins.insert(path.to_owned(), file.to_owned());
        }
    }
}

/// Drop the recorded origins at and under `path`.
fn forget(path: &str, origins: &mut BTreeMap<String, PathBuf>) {
    origins.retain(|k, _| {
        let under = k.strip_prefix(path);
        !(under.is_some_and(|r| r.is_empty() || r.starts_with(['.', '['])))
    });
}

fn join(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_owned()
    } else {
        format!("{prefix}.{key}")
    }
}

fn is_named(path: &str) -> bool {
    NAMED_LISTS.contains(&path)
}

fn entry_name(entry: &Value) -> Option<String> {
    entry.get("name")?.as_str().map(str::to_owned)
}

/// A map key or scalar as YAML text. JSON strings are valid YAML double-quoted
/// strings, so quote anything that is not a plain word.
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

    fn layer(text: &str) -> Value {
        untyped(text, Path::new("x.yaml")).expect("yaml")
    }

    fn merged(files: &[(&str, &str)], named: &[&str]) -> (Value, BTreeMap<String, PathBuf>) {
        let mut base = Value::Object(Map::new());
        let mut origins = BTreeMap::new();
        for (name, text) in files {
            merge(
                &mut base,
                layer(text),
                "",
                Path::new(name),
                &mut origins,
                named,
            );
        }
        (base, origins)
    }

    #[test]
    fn merged_values_coerce_like_a_single_file() {
        // `palette: 123` loads from one file (the parser coerces a number to the
        // string field); merging must not change that.
        let dir = scratch("coerce");
        write(&dir, "config.yaml", "theme:\n  palette: 123\n");
        let single = Config::parse("theme:\n  palette: 123\n", Path::new("c.yaml"));
        let single = single.expect("single file loads");
        let l = load(&dir.join("config.yaml")).expect("merged load");
        assert_eq!(l.config, single);
        write(&dir, "config.d/10-a.yaml", "icons: ascii\n");
        let l = load(&dir.join("config.yaml")).expect("merged with a drop-in");
        assert_eq!(l.config.theme, single.theme);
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

    #[test]
    fn named_lists_merge_across_real_files() {
        let dir = scratch("named-files");
        write(
            &dir,
            "a.yaml",
            "l:\n  - {name: one, n: 1}\n  - {name: two, n: 2}\n",
        );
        write(&dir, "b.yaml", "l:\n  - {name: two, n: 20}\n");
        let files = [dir.join("a.yaml"), dir.join("b.yaml")];
        // `l` is no field of `Config`, so the strict per-file check would reject it;
        // exercise the merge on the files' untyped values directly.
        let mut base = Value::Object(Map::new());
        let mut origins = BTreeMap::new();
        for f in &files {
            let text = fs::read_to_string(f).expect("read");
            let layer = untyped(&text, f).expect("yaml");
            merge(&mut base, layer, "", f, &mut origins, &["l"]);
        }
        assert_eq!(
            base["l"],
            serde_json::json!([{"name": "one", "n": 1}, {"name": "two", "n": 20}])
        );
        assert!(origins["l[two]"].ends_with("b.yaml"));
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
        let (v, o) = merged(&[("a", "k: [1, 2, 3]\n"), ("b", "k: [9]\n")], &[]);
        assert_eq!(v["k"], serde_json::json!([9]));
        assert_eq!(o["k"], PathBuf::from("b"));
    }

    #[test]
    fn named_lists_merge_by_name_and_replace_the_entry_whole() {
        let named = ["l"];
        let (v, o) = merged(
            &[
                (
                    "a",
                    "l:\n  - {name: one, size: 1, tag: x}\n  - {name: two, size: 2}\n",
                ),
                (
                    "b",
                    "l:\n  - {name: two, size: 20}\n  - {name: three, size: 3}\n",
                ),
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
        assert_eq!(o["l[one]"], PathBuf::from("a"));
        assert_eq!(o["l[two]"], PathBuf::from("b"));
        assert_eq!(o["l[three]"], PathBuf::from("b"));
    }

    #[test]
    fn replacing_a_map_with_a_scalar_drops_the_old_origins() {
        let (v, o) = merged(&[("a", "m: {x: 1, y: 2}\n"), ("b", "m: 5\n")], &[]);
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
