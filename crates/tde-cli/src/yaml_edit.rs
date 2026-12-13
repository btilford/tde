//! Targeted edits of YAML text: set one key, or append items to one list, and leave
//! every other line as it was, comments included.
//!
//! This is not a YAML parser. It walks block mappings by indentation, which is the
//! shape `tde config init` writes and people keep. Anything else (a flow mapping on
//! the way to the key, a key inside a list item) is reported, not guessed at, and the
//! caller re-checks every result with the real loader before using it.

/// Why an edit could not be made in place.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum EditError {
    /// The key at this depth of the path has its value on its own line (a flow
    /// mapping or list, or a scalar), so a key below it cannot be reached by lines.
    Inline { depth: usize },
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
                .find(|&(i, c)| c == ':' && rest[i + 1..].chars().next().is_none_or(|n| n == ' '))?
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
    if !rest_after[..colon].trim().is_empty() {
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

/// The line of `key` among the content lines of `lines[from..to]` at `indent`.
fn find(lines: &[String], from: usize, to: usize, indent: usize, key: &str) -> Option<usize> {
    (from..to).find(|&j| {
        is_content(&lines[j])
            && key_line(&lines[j]).is_some_and(|k| k.indent == indent && k.key == key)
    })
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

/// `segs` as nested keys from `indent`, the last one holding `last` (its value lines,
/// the first of which goes on the key's own line when `inline`).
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

fn join(lines: &[String], newline: bool) -> String {
    let mut s = lines.join("\n");
    if newline && !s.is_empty() {
        s.push('\n');
    }
    s
}

/// Set the key at `segs` to `value`, written on the key's line (a scalar, or a flow
/// list or mapping). A missing key is added at the end of its parent, with any missing
/// parents; a key whose value was a block has that block replaced.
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

fn edit(text: &str, segs: &[&str], value: &Value<'_>) -> Result<String, EditError> {
    let newline = text.ends_with('\n') || text.is_empty();
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let (mut from, mut to) = (0, lines.len());
    let mut indent = 0;
    for (d, seg) in segs.iter().enumerate() {
        let last = d + 1 == segs.len();
        let Some(i) = find(&lines, from, to, indent, seg) else {
            // Not there: add it (and its missing parents) after the parent's last line.
            let at = if d == 0 {
                if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                    lines.push(String::new());
                }
                lines.len()
            } else {
                (from..to)
                    .rev()
                    .find(|&j| is_content(&lines[j]))
                    .map_or(from, |j| j + 1)
            };
            let add = nested(&segs[d..], indent, value);
            lines.splice(at..at, add);
            return Ok(join(&lines, newline));
        };
        let k = key_line(&lines[i]).ok_or(EditError::Inline { depth: d })?;
        let head = lines[i][..k.value_at].to_owned();
        let (val, comment) = split_comment(&lines[i][k.value_at..]);
        let (val, comment) = (val.to_owned(), comment.to_owned());
        let end = block_end(&lines, i, k.indent);
        match value {
            Value::Inline(v) if last => {
                lines[i] = format!("{head} {v}{comment}");
                lines.drain(i + 1..=end);
                return Ok(join(&lines, newline));
            }
            Value::Items(items) if last => {
                let at = match val.as_str() {
                    "" | "[]" | "~" | "null" => {
                        lines[i] = format!("{head}{comment}");
                        if end > i {
                            // Block items already: add after the last one, at its indent.
                            let item_indent = (i + 1..=end)
                                .find(|&j| is_content(&lines[j]))
                                .map_or(k.indent + 2, |j| indent_of(&lines[j]));
                            let add = items_at(items, item_indent);
                            lines.splice(end + 1..end + 1, add);
                            return Ok(join(&lines, newline));
                        }
                        i + 1
                    }
                    _ => return Err(EditError::Inline { depth: d }),
                };
                lines.splice(at..at, items_at(items, k.indent + 2));
                return Ok(join(&lines, newline));
            }
            _ => {}
        }
        match val.as_str() {
            "" => {}
            "{}" | "~" | "null" => {
                lines[i] = format!("{head}{comment}");
                lines.drain(i + 1..=end);
                let add = nested(&segs[d + 1..], k.indent + 2, value);
                lines.splice(i + 1..i + 1, add);
                return Ok(join(&lines, newline));
            }
            _ => return Err(EditError::Inline { depth: d }),
        }
        if end == i {
            let add = nested(&segs[d + 1..], k.indent + 2, value);
            lines.splice(i + 1..i + 1, add);
            return Ok(join(&lines, newline));
        }
        from = i + 1;
        to = end + 1;
        indent = (from..to)
            .find(|&j| is_content(&lines[j]))
            .map_or(k.indent + 2, |j| indent_of(&lines[j]));
    }
    Ok(join(&lines, newline))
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
            Err(EditError::Inline { depth: 0 })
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
}
