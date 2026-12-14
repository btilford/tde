//! Targeted edits of YAML text: set one key, remove one, or append items to one
//! list, and leave every other line as it was, comments and line endings included.
//!
//! This is not a YAML parser. It walks block mappings by indentation, which is the
//! shape `tde config init` writes and people keep. Anything else on the way to the key
//! (a flow mapping, an anchor, alias or tag, a key inside a list item, a flow value
//! over several lines) is reported, not guessed at, and the caller re-checks every
//! result with the real loader before using it.

/// Why an edit could not be made in place.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum EditError {
    /// The key at this depth of the path is not followed by an indented block of
    /// keys: its line holds a value (a scalar, a flow mapping or list), or an anchor
    /// (`&a`), alias (`*a`) or tag (`!t`). A key below it cannot be reached by lines.
    NotABlock { depth: usize },
    /// The key at this depth holds a flow mapping or list written over several lines,
    /// which cannot be replaced without re-rendering it.
    MultiLineFlow { depth: usize },
    /// A line at this depth starts with the key and a `:` that no space or tab
    /// follows (`key:#c`, `key:value`), which YAML does not read as that key.
    NotAKey { depth: usize, line: usize },
}

impl std::fmt::Display for EditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotABlock { .. } => f.write_str(
                "it holds its value on its own line (a flow mapping or list, an anchor, \
                 alias or tag), so a key under it cannot be edited without rewriting it",
            ),
            Self::MultiLineFlow { .. } => f.write_str(
                "its value is a flow mapping or list over several lines, which cannot be \
                 replaced without rewriting it",
            ),
            Self::NotAKey { line, .. } => write!(
                f,
                "line {line} has no space or tab after its `:`, so YAML does not read it \
                 as a key"
            ),
        }
    }
}

/// One line's key, when it is a `key:` line.
struct KeyLine {
    indent: usize,
    key: String,
    /// Byte offset just after the `:`.
    value_at: usize,
}

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

/// Whether a line holds YAML content: not blank, not only a comment.
fn is_content(line: &str) -> bool {
    let t = line.trim();
    !t.is_empty() && !t.starts_with('#')
}

/// Whether what follows a `:` ends a key there: nothing, a space or a tab.
fn ends_key(after: &str) -> bool {
    after.chars().next().is_none_or(|n| n == ' ' || n == '\t')
}

fn key_line(line: &str) -> Option<KeyLine> {
    let indent = indent_of(line);
    let rest = &line[indent..];
    let (key, after) = match rest.chars().next()? {
        '#' | '-' | '[' | '{' => return None,
        q @ ('"' | '\'') => {
            let close = rest[1..].find(q)? + 1;
            (rest[1..close].to_owned(), close + 1)
        }
        _ => {
            let colon = rest
                .char_indices()
                .find(|&(i, c)| c == ':' && ends_key(&rest[i + 1..]))?
                .0;
            let key = &rest[..colon];
            if key.contains(" #") || key.contains(['{', '[', ',']) {
                return None;
            }
            (key.trim_end().to_owned(), colon)
        }
    };
    let rest_after = &rest[after..];
    let colon = rest_after.find(':')?;
    if !rest_after[..colon].trim().is_empty() || !ends_key(&rest_after[colon + 1..]) {
        return None;
    }
    Some(KeyLine {
        indent,
        key,
        value_at: indent + after + colon + 1,
    })
}

/// A value and its trailing comment (with the spaces before it), split where a `#`
/// follows whitespace outside quotes.
fn split_comment(v: &str) -> (&str, &str) {
    let mut quote: Option<char> = None;
    let mut prev = ' ';
    for (i, c) in v.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '#' && prev.is_whitespace() => {
                let start = v[..i].trim_end().len();
                return (v[..start].trim(), &v[start..]);
            }
            None => {}
        }
        prev = c;
    }
    (v.trim(), "")
}

/// The last line (inclusive) of the block under the key line at `i`: the last content
/// line indented deeper than it, or a list item at its own indent.
fn block_end(lines: &[String], i: usize, indent: usize) -> usize {
    let mut last = i;
    for (j, l) in lines.iter().enumerate().skip(i + 1) {
        if !is_content(l) {
            continue;
        }
        let ind = indent_of(l);
        let item = ind == indent && l.trim_start().starts_with('-');
        if ind <= indent && !item {
            break;
        }
        last = j;
    }
    last
}

/// The line of `key` among the content lines of `lines[from..to]` at `indent`. A line
/// there that starts `key:` with no space after the colon is an error, not a miss:
/// adding the key again would only make a duplicate.
fn find(
    lines: &[String],
    (from, to): (usize, usize),
    indent: usize,
    key: &str,
    depth: usize,
) -> Result<Option<usize>, EditError> {
    for (j, l) in lines.iter().enumerate().take(to).skip(from) {
        if !is_content(l) || indent_of(l) != indent {
            continue;
        }
        if key_line(l).is_some_and(|k| k.key == key) {
            return Ok(Some(j));
        }
        if l[indent..]
            .strip_prefix(key)
            .is_some_and(|r| r.starts_with(':') && !ends_key(&r[1..]))
        {
            return Err(EditError::NotAKey { depth, line: j + 1 });
        }
    }
    Ok(None)
}

/// A key as written: bare when nothing could misread it, else double-quoted.
pub(crate) fn key_text(k: &str) -> String {
    let bare = k.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && k.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        && !matches!(
            k.to_ascii_lowercase().as_str(),
            "true" | "false" | "null" | "yes" | "no" | "on" | "off" | "y" | "n"
        );
    if bare {
        k.to_owned()
    } else {
        serde_json::Value::String(k.to_owned()).to_string()
    }
}

/// `segs` as nested keys from `indent`, the last one holding `value`.
fn nested(segs: &[&str], indent: usize, value: &Value<'_>) -> Vec<String> {
    let mut out = Vec::new();
    for (d, s) in segs.iter().enumerate() {
        let pad = " ".repeat(indent + 2 * d);
        if d + 1 < segs.len() {
            out.push(format!("{pad}{}:", key_text(s)));
            continue;
        }
        match value {
            Value::Inline(v) => out.push(format!("{pad}{}: {v}", key_text(s))),
            Value::Items(items) => {
                out.push(format!("{pad}{}:", key_text(s)));
                out.extend(items_at(items, indent + 2 * d + 2));
            }
        }
    }
    out
}

/// What goes at the end of the path.
enum Value<'a> {
    /// A value on the key's line.
    Inline(&'a str),
    /// List items, each its lines at column 0 without the `- `.
    Items(&'a [Vec<String>]),
}

fn items_at(items: &[Vec<String>], indent: usize) -> Vec<String> {
    let pad = " ".repeat(indent);
    let mut out = Vec::new();
    for item in items {
        for (n, l) in item.iter().enumerate() {
            let lead = if n == 0 { "- " } else { "  " };
            out.push(format!("{pad}{lead}{l}"));
        }
    }
    out
}

/// Whether a flow value (`[` or `{` first) closes on its line, outside quotes.
fn flow_closes(v: &str) -> bool {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    for c in v.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None => match c {
                '"' | '\'' => quote = Some(c),
                '[' | '{' => depth += 1,
                ']' | '}' => depth -= 1,
                _ => {}
            },
        }
    }
    depth <= 0
}

/// The text as lines, each with its own line ending, so a line that is not edited
/// comes back byte for byte (CRLF, LF, or a mix). New lines take the file's first
/// line ending.
struct Doc {
    lines: Vec<String>,
    /// Each line's ending: `"\n"`, `"\r\n"`, or `""` for a last line without one.
    ends: Vec<&'static str>,
    /// The ending new lines get.
    eol: &'static str,
}

impl Doc {
    fn new(text: &str) -> Self {
        let mut lines = Vec::new();
        let mut ends = Vec::new();
        for l in text.split_inclusive('\n') {
            if let Some(l) = l.strip_suffix("\r\n") {
                lines.push(l.to_owned());
                ends.push("\r\n");
            } else if let Some(l) = l.strip_suffix('\n') {
                lines.push(l.to_owned());
                ends.push("\n");
            } else {
                lines.push(l.to_owned());
                ends.push("");
            }
        }
        let eol = ends
            .first()
            .copied()
            .filter(|e| !e.is_empty())
            .unwrap_or("\n");
        Self { lines, ends, eol }
    }

    /// Insert `add` before line `at`.
    fn insert(&mut self, at: usize, add: Vec<String>) {
        if add.is_empty() {
            return;
        }
        // A last line without an ending gets one once something follows it.
        if at == self.lines.len()
            && let Some(e) = self.ends.last_mut()
            && e.is_empty()
        {
            *e = self.eol;
        }
        let n = add.len();
        self.lines.splice(at..at, add);
        self.ends.splice(at..at, std::iter::repeat_n(self.eol, n));
    }

    /// Remove the content lines of `from..=to`, keeping comments and blank lines:
    /// the block a new value replaces loses its items, never its comments.
    fn drop_content(&mut self, from: usize, to: usize) {
        for j in (from..=to).rev() {
            if is_content(&self.lines[j]) {
                self.lines.remove(j);
                let e = self.ends.remove(j);
                // The file's last line keeps having no ending, if it had none.
                if j == self.lines.len()
                    && e.is_empty()
                    && let Some(last) = self.ends.last_mut()
                {
                    *last = "";
                }
            }
        }
    }

    /// Remove the lines `from..=to`, whatever they hold.
    fn drop_lines(&mut self, from: usize, to: usize) {
        let was_last = to + 1 == self.lines.len();
        let had_none = self.ends.get(to).is_some_and(|e| e.is_empty());
        self.lines.drain(from..=to);
        self.ends.drain(from..=to);
        // The file's last line keeps having no ending, if it had none.
        if was_last
            && had_none
            && let Some(last) = self.ends.last_mut()
        {
            *last = "";
        }
    }

    fn text(&self) -> String {
        let mut out = String::new();
        for (l, e) in self.lines.iter().zip(&self.ends) {
            out.push_str(l);
            out.push_str(e);
        }
        out
    }
}

/// Set the key at `segs` to `value`, written on the key's line (a scalar, or a flow
/// list or mapping). A missing key is added at the end of its parent, with any missing
/// parents; a key whose value was a block has that block's content lines replaced (its
/// comments stay, below the key).
pub(crate) fn set(text: &str, segs: &[&str], value: &str) -> Result<String, EditError> {
    edit(text, segs, &Value::Inline(value))
}

/// Append `items` to the list at `segs` (each item its lines, without the `- `). An
/// empty flow list (`[]`) becomes a block list; a missing key is added.
pub(crate) fn append(
    text: &str,
    segs: &[&str],
    items: &[Vec<String>],
) -> Result<String, EditError> {
    edit(text, segs, &Value::Items(items))
}

/// Remove the key at `segs`: its line and its block, the comment lines directly
/// above it (at its indent, no blank line between), and any parent it leaves with no
/// key of its own, the same way. A key that is not there is no change. Refused in the
/// cases [`set`] refuses: the path runs through a flow value, an anchor, alias or tag,
/// a flow value over several lines, or a `key:` with no space after the colon.
pub(crate) fn remove(text: &str, segs: &[&str]) -> Result<String, EditError> {
    let mut doc = Doc::new(text);
    let (mut from, mut to) = (0, doc.lines.len());
    let mut indent = 0;
    // Each key on the path: its line and its block's last line.
    let mut path: Vec<(usize, usize)> = Vec::new();
    for (d, seg) in segs.iter().enumerate() {
        let Some(i) = find(&doc.lines, (from, to), indent, seg, d)? else {
            return Ok(text.to_owned());
        };
        let k = key_line(&doc.lines[i]).ok_or(EditError::NotABlock { depth: d })?;
        let (val, _) = split_comment(&doc.lines[i][k.value_at..]);
        if val.starts_with(['[', '{']) && !flow_closes(val) {
            return Err(EditError::MultiLineFlow { depth: d });
        }
        let end = block_end(&doc.lines, i, k.indent);
        path.push((i, end));
        if d + 1 == segs.len() {
            break;
        }
        match val {
            "" => {}
            // An empty map or null holds no key to remove.
            "{}" | "~" | "null" => return Ok(text.to_owned()),
            _ => return Err(EditError::NotABlock { depth: d }),
        }
        if end == i {
            return Ok(text.to_owned());
        }
        from = i + 1;
        to = end + 1;
        indent = (from..to)
            .find(|&j| is_content(&doc.lines[j]))
            .map_or(k.indent + 2, |j| indent_of(&doc.lines[j]));
    }
    let Some(&(mut a, mut b)) = path.last() else {
        return Ok(text.to_owned());
    };
    // A parent left with no content goes too: `theme:` alone would load as null.
    for &(p, end) in path.iter().rev().skip(1) {
        let left = (p + 1..=end).any(|j| !(a..=b).contains(&j) && is_content(&doc.lines[j]));
        if left {
            break;
        }
        (a, b) = (p, end);
    }
    let at = indent_of(&doc.lines[a]);
    while a > 0 && {
        let l = &doc.lines[a - 1];
        l.trim_start().starts_with('#') && indent_of(l) == at
    } {
        a -= 1;
    }
    doc.drop_lines(a, b);
    // The blank line that set off what went goes with it, when nothing follows it or
    // another blank line does.
    if a > 0
        && doc.lines[a - 1].trim().is_empty()
        && doc.lines.get(a).is_none_or(|l| l.trim().is_empty())
    {
        doc.drop_lines(a - 1, a - 1);
    }
    Ok(doc.text())
}

fn edit(text: &str, segs: &[&str], value: &Value<'_>) -> Result<String, EditError> {
    let mut doc = Doc::new(text);
    let (mut from, mut to) = (0, doc.lines.len());
    let mut indent = 0;
    for (d, seg) in segs.iter().enumerate() {
        let last = d + 1 == segs.len();
        let Some(i) = find(&doc.lines, (from, to), indent, seg, d)? else {
            // Not there: add it (and its missing parents) after the parent's last line.
            let at = if d == 0 {
                if doc.lines.last().is_some_and(|l| !l.trim().is_empty()) {
                    doc.insert(doc.lines.len(), vec![String::new()]);
                }
                doc.lines.len()
            } else {
                (from..to)
                    .rev()
                    .find(|&j| is_content(&doc.lines[j]))
                    .map_or(from, |j| j + 1)
            };
            doc.insert(at, nested(&segs[d..], indent, value));
            return Ok(doc.text());
        };
        let k = key_line(&doc.lines[i]).ok_or(EditError::NotABlock { depth: d })?;
        let head = doc.lines[i][..k.value_at].to_owned();
        let (val, comment) = split_comment(&doc.lines[i][k.value_at..]);
        let (val, comment) = (val.to_owned(), comment.to_owned());
        if val.starts_with(['[', '{']) && !flow_closes(&val) {
            return Err(EditError::MultiLineFlow { depth: d });
        }
        let end = block_end(&doc.lines, i, k.indent);
        match value {
            Value::Inline(v) if last => {
                doc.lines[i] = format!("{head} {v}{comment}");
                if end > i {
                    doc.drop_content(i + 1, end);
                }
                return Ok(doc.text());
            }
            Value::Items(items) if last => {
                if !matches!(val.as_str(), "" | "[]" | "~" | "null") {
                    return Err(EditError::NotABlock { depth: d });
                }
                doc.lines[i] = format!("{head}{comment}");
                if end > i {
                    // Block items already: add after the last one, at its indent.
                    let item_indent = (i + 1..=end)
                        .find(|&j| is_content(&doc.lines[j]))
                        .map_or(k.indent + 2, |j| indent_of(&doc.lines[j]));
                    doc.insert(end + 1, items_at(items, item_indent));
                } else {
                    doc.insert(i + 1, items_at(items, k.indent + 2));
                }
                return Ok(doc.text());
            }
            _ => {}
        }
        match val.as_str() {
            "" => {}
            "{}" | "~" | "null" => {
                doc.lines[i] = format!("{head}{comment}");
                if end > i {
                    doc.drop_content(i + 1, end);
                }
                doc.insert(i + 1, nested(&segs[d + 1..], k.indent + 2, value));
                return Ok(doc.text());
            }
            _ => return Err(EditError::NotABlock { depth: d }),
        }
        if end == i {
            doc.insert(i + 1, nested(&segs[d + 1..], k.indent + 2, value));
            return Ok(doc.text());
        }
        from = i + 1;
        to = end + 1;
        indent = (from..to)
            .find(|&j| is_content(&doc.lines[j]))
            .map_or(k.indent + 2, |j| indent_of(&doc.lines[j]));
    }
    Ok(doc.text())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = "\
# yaml-language-server: $schema=https://example.com/schema.json
# top comment

default_mux: \"tmux\"   # mine

keys:
  # the prefix
  prefix: \"C-b\"
  preset: \"vi\"
#   tmux:

groups: []
nav:
  share: \"all\"
";

    #[test]
    fn set_replaces_a_value_and_keeps_its_comment_and_every_other_line() {
        let out = set(DOC, &["default_mux"], "\"zellij\"").expect("set");
        assert_eq!(out, DOC.replace("\"tmux\"   # mine", "\"zellij\"   # mine"));
        let out = set(DOC, &["keys", "preset"], "\"fzf\"").expect("set");
        assert_eq!(out, DOC.replace("preset: \"vi\"", "preset: \"fzf\""));
    }

    #[test]
    fn set_adds_a_missing_key_at_the_end_of_its_parent() {
        let out = set(DOC, &["nav", "status_line"], "\"never\"").expect("set");
        assert!(
            out.ends_with("nav:\n  share: \"all\"\n  status_line: \"never\"\n"),
            "{out}"
        );
        let out = set(DOC, &["keys", "dash"], "[\"g d\"]").expect("set");
        assert!(
            out.contains("  preset: \"vi\"\n  dash: [\"g d\"]\n#   tmux:\n"),
            "{out}"
        );
    }

    #[test]
    fn set_adds_missing_parents() {
        let out = set(DOC, &["layouts", "dev", "panes"], "[]").expect("set");
        assert!(
            out.ends_with("  share: \"all\"\n\nlayouts:\n  dev:\n    panes: []\n"),
            "{out}"
        );
        let out = set("", &["icons"], "\"ascii\"").expect("set");
        assert_eq!(out, "icons: \"ascii\"\n");
    }

    #[test]
    fn set_opens_an_empty_flow_map() {
        let text = "layouts: {}  # none\nmouse: true\n";
        let out = set(text, &["layouts", "dev", "panes"], "[]").expect("set");
        assert_eq!(
            out,
            "layouts:  # none\n  dev:\n    panes: []\nmouse: true\n"
        );
    }

    #[test]
    fn set_does_not_reach_into_a_flow_mapping() {
        let text = "icons: {set: nerd, agents: text}\n";
        assert_eq!(
            set(text, &["icons", "set"], "\"ascii\""),
            Err(EditError::NotABlock { depth: 0 })
        );
    }

    #[test]
    fn set_replaces_a_block_value() {
        let text = "layouts:\n  dev:\n    panes:\n      - {surface: nav, side: left}\n\
                    # after\nmouse: true\n";
        let out = set(text, &["layouts", "dev", "panes"], "[]").expect("set");
        assert_eq!(
            out,
            "layouts:\n  dev:\n    panes: []\n# after\nmouse: true\n"
        );
    }

    #[test]
    fn a_hash_inside_quotes_is_not_a_comment() {
        let text = "keys:\n  jump: [\"#\"]  # mark\n";
        let out = set(text, &["keys", "jump"], "[\"'\"]").expect("set");
        assert_eq!(out, "keys:\n  jump: [\"'\"]  # mark\n");
    }

    #[test]
    fn append_turns_an_empty_list_into_a_block() {
        let item = vec!["name: \"work\"".to_owned(), "path: [\"~/work\"]".to_owned()];
        let out = append(DOC, &["groups"], std::slice::from_ref(&item)).expect("append");
        assert!(
            out.contains("\ngroups:\n  - name: \"work\"\n    path: [\"~/work\"]\nnav:\n"),
            "{out}"
        );
        // And to a block list, after its last item, at its indent.
        let out = append(&out, &["groups"], &[vec!["name: \"oss\"".to_owned()]]).expect("again");
        assert!(
            out.contains("    path: [\"~/work\"]\n  - name: \"oss\"\nnav:\n"),
            "{out}"
        );
    }

    #[test]
    fn append_to_a_list_at_its_keys_indent() {
        let text = "groups:\n- name: a\nmouse: true\n";
        let out = append(text, &["groups"], &[vec!["name: b".to_owned()]]).expect("append");
        assert_eq!(out, "groups:\n- name: a\n- name: b\nmouse: true\n");
    }

    #[test]
    fn append_adds_a_missing_list() {
        let out =
            append("mouse: true\n", &["groups"], &[vec!["name: a".to_owned()]]).expect("append");
        assert_eq!(out, "mouse: true\n\ngroups:\n  - name: a\n");
    }

    #[test]
    fn keys_are_quoted_when_bare_would_misread() {
        assert_eq!(key_text("dev"), "dev");
        assert_eq!(key_text("no"), "\"no\"");
        assert_eq!(key_text("d d"), "\"d d\"");
    }

    #[test]
    fn crlf_endings_stay_and_new_lines_take_them() {
        let crlf = DOC.replace('\n', "\r\n");
        let out = set(&crlf, &["keys", "preset"], "\"fzf\"").expect("set");
        assert_eq!(out, crlf.replace("preset: \"vi\"", "preset: \"fzf\""));
        let out = set(&crlf, &["nav", "status_line"], "\"never\"").expect("set");
        assert!(
            out.ends_with("nav:\r\n  share: \"all\"\r\n  status_line: \"never\"\r\n"),
            "{out:?}"
        );
        assert!(!out.replace("\r\n", "").contains('\n'), "{out:?}");
        // A mix: each untouched line keeps its own ending.
        let mixed = "a: 1\r\nb: 2\nc: 3\r\n";
        assert_eq!(
            set(mixed, &["b"], "5").expect("set"),
            "a: 1\r\nb: 5\nc: 3\r\n"
        );
    }

    #[test]
    fn a_last_line_without_a_newline_stays_so_unless_a_line_follows() {
        assert_eq!(set("a: 1\nb: 2", &["b"], "3").expect("set"), "a: 1\nb: 3");
        assert_eq!(set("a: 1", &["b"], "3").expect("set"), "a: 1\n\nb: 3\n");
    }

    #[test]
    fn a_replaced_block_keeps_its_comments() {
        let text = "panes:\n  # the nav\n  - nav\n  # the shell\n  - shell\nmouse: true\n";
        let out = set(text, &["panes"], "[]").expect("set");
        assert_eq!(out, "panes: []\n  # the nav\n  # the shell\nmouse: true\n");
    }

    #[test]
    fn a_tab_after_the_colon_is_a_key() {
        let text = "keys:\n  preset:\tvi\n";
        assert_eq!(
            set(text, &["keys", "preset"], "\"fzf\"").expect("set"),
            "keys:\n  preset: \"fzf\"\n"
        );
    }

    #[test]
    fn a_colon_with_nothing_after_it_is_not_taken_for_the_key() {
        let text = "keys:\n  preset:#c\n";
        assert_eq!(
            set(text, &["keys", "preset"], "\"fzf\""),
            Err(EditError::NotAKey { depth: 1, line: 2 })
        );
    }

    #[test]
    fn a_flow_value_over_several_lines_is_refused() {
        let text = "keys:\n  dash: [\"a d\",\n    \"g d\"]  # mine\n";
        assert_eq!(
            set(text, &["keys", "dash"], "[]"),
            Err(EditError::MultiLineFlow { depth: 1 })
        );
        let text = "icons: {set: nerd,\n  agents: text}\n";
        assert_eq!(
            set(text, &["icons", "set"], "\"ascii\""),
            Err(EditError::MultiLineFlow { depth: 0 })
        );
    }

    /// The text loads with the strict loader: valid YAML, and a valid config.
    fn parses(text: &str) -> tde_core::Config {
        tde_core::Config::parse(text, std::path::Path::new("x")).expect("loads")
    }

    #[test]
    fn remove_drops_the_key_and_its_comment_and_keeps_the_rest() {
        let out = remove(DOC, &["keys", "prefix"]).expect("remove");
        assert_eq!(out, DOC.replace("  # the prefix\n  prefix: \"C-b\"\n", ""));
        let out = remove(DOC, &["default_mux"]).expect("remove");
        assert_eq!(out, DOC.replace("default_mux: \"tmux\"   # mine\n\n", ""));
        parses(&out);
    }

    #[test]
    fn remove_of_a_missing_key_changes_nothing() {
        for segs in [&["nope"][..], &["keys", "nope"], &["layouts", "dev"]] {
            assert_eq!(
                remove(DOC, segs).map_err(|e| e.to_string()),
                Ok(DOC.to_owned()),
                "{segs:?}"
            );
        }
    }

    #[test]
    fn remove_takes_a_parent_it_leaves_empty_and_set_then_remove_is_no_change() {
        let text = "mouse: true\n";
        let set_ = set(text, &["theme", "status", "blocked"], "\"red\"").expect("set");
        assert_eq!(
            set_,
            "mouse: true\n\ntheme:\n  status:\n    blocked: \"red\"\n"
        );
        assert_eq!(
            remove(&set_, &["theme", "status", "blocked"]).expect("remove"),
            text
        );
        // A parent with another key keeps it, and the result loads.
        let text = "theme:\n  # mine\n  accent: blue\n  status:\n    blocked: red\nmouse: true\n";
        let out = remove(text, &["theme", "status", "blocked"]).expect("remove");
        assert_eq!(out, "theme:\n  # mine\n  accent: blue\nmouse: true\n");
        assert_eq!(parses(&out), parses("theme: {accent: blue}\nmouse: true\n"));
        assert_eq!(parses(&out).theme.status.blocked, None);
        // The last key of every parent: all of them go, nothing like `theme: {}` stays.
        let text = "theme:\n  status:\n    # red, loud\n    blocked: red\nmouse: true\n";
        let out = remove(text, &["theme", "status", "blocked"]).expect("remove");
        assert_eq!(out, "mouse: true\n");
        parses(&out);
    }

    #[test]
    fn remove_keeps_crlf_and_a_last_line_without_an_ending() {
        let crlf = DOC.replace('\n', "\r\n");
        let out = remove(&crlf, &["keys", "preset"]).expect("remove");
        assert_eq!(out, crlf.replace("  preset: \"vi\"\r\n", ""));
        assert!(!out.replace("\r\n", "").contains('\n'), "{out:?}");
        assert_eq!(remove("a: 1\nb: 2", &["b"]).expect("remove"), "a: 1");
        assert_eq!(
            remove("a: 1\r\nb: 2\r\n", &["a"]).expect("remove"),
            "b: 2\r\n"
        );
    }

    #[test]
    fn remove_refuses_where_set_does() {
        assert_eq!(
            remove("icons: {set: nerd}\n", &["icons", "set"]),
            Err(EditError::NotABlock { depth: 0 })
        );
        assert_eq!(
            remove("keys: &k\n  preset: vi\n", &["keys", "preset"]),
            Err(EditError::NotABlock { depth: 0 })
        );
        assert_eq!(
            remove(
                "keys:\n  dash: [\"a d\",\n    \"g d\"]\n",
                &["keys", "dash"]
            ),
            Err(EditError::MultiLineFlow { depth: 1 })
        );
        assert_eq!(
            remove("keys:\n  preset:#c\n", &["keys", "preset"]),
            Err(EditError::NotAKey { depth: 1, line: 2 })
        );
    }

    #[test]
    fn an_anchor_or_tag_on_the_way_is_not_a_block() {
        for text in ["keys: &k\n  preset: vi\n", "keys: !!map\n  preset: vi\n"] {
            assert_eq!(
                set(text, &["keys", "preset"], "\"fzf\""),
                Err(EditError::NotABlock { depth: 0 }),
                "{text}"
            );
        }
    }
}
