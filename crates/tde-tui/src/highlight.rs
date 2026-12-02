//! Syntax highlighting for previews (story tde-preview-syntax-highlighting).
//!
//! One small lexer serves every preview: comments, strings, numbers, keywords,
//! function and type names, by language; Markdown's headings, inline code and
//! fenced blocks, each block by its info string. It is not a parser: it colors the
//! lines a preview shows, and a construct it does not know stays plain.
//!
//! A string or a comment ends with its line (a block comment excepted): a
//! Python docstring or a multi-line template literal is colored line by line.
//!
//! It runs on the preview worker, never the UI thread, and its work is bounded by
//! what is shown: lines are cut at [`MAX_LINE`] characters, and input with a NUL or
//! over [`MAX_INPUT`] bytes is left plain. The output names a [`Class`], not a color:
//! the view draws each class in its `syntax.*` theme token, so the colors follow
//! the theme and a token set to `default` is plain text.
//!
//! Why not a crate: syntect's bundled syntaxes load through bincode, which cargo
//! deny refuses as unmaintained (RUSTSEC-2025-0141), and its YAML loader needs
//! yaml-rust, also unmaintained; tree-sitter grammars are C, built per language.

/// What a run of text is, for its color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Class {
    /// `syntax.comment`; also Markdown's fences and quotes.
    Comment,
    /// `syntax.keyword`; also Markdown's list markers and config keys.
    Keyword,
    /// `syntax.string`; also Markdown's inline code.
    String,
    /// `syntax.number`: numbers and constants (`true`, `None`).
    Number,
    /// `syntax.function`: a name called, or a Rust macro.
    Function,
    /// `syntax.type`: a type name, or a TOML table.
    Type,
    /// A Markdown heading: the accent, bold.
    Heading,
    /// Markdown's `**strong**`: bold.
    Strong,
}

/// A run of text and its class; `None` is plain.
pub type Run = (Option<Class>, String);

/// One highlighted line.
pub type Line = Vec<Run>;

/// The most characters of a line that are highlighted; the rest stay plain.
pub const MAX_LINE: usize = 1024;

/// The most input highlighted at once, in bytes; more is left plain.
pub const MAX_INPUT: usize = 64 * 1024;

/// A language the lexer knows.
#[derive(Debug, PartialEq, Eq)]
pub struct Lang {
    /// Its name, as a fence's info string says it.
    pub name: &'static str,
    line: &'static [&'static str],
    block: Option<(&'static str, &'static str)>,
    quotes: &'static [char],
    keywords: &'static [&'static str],
    constants: &'static [&'static str],
    types: &'static [&'static str],
    /// A capitalized name is a type (Rust, Go, Java ...).
    caps_types: bool,
    /// `key:` or `key =` at the start of a line is a key (YAML, TOML, INI).
    keys: bool,
}

const C_KEYWORDS: &[&str] = &[
    "break",
    "case",
    "const",
    "continue",
    "default",
    "do",
    "else",
    "enum",
    "extern",
    "for",
    "goto",
    "if",
    "return",
    "sizeof",
    "static",
    "struct",
    "switch",
    "typedef",
    "union",
    "while",
    "class",
    "namespace",
    "public",
    "private",
    "protected",
    "virtual",
    "template",
    "new",
    "delete",
    "try",
    "catch",
    "throw",
    "using",
    "import",
    "package",
    "interface",
    "extends",
    "implements",
    "final",
    "abstract",
    "this",
    "super",
    "void",
];
const C_TYPES: &[&str] = &[
    "int", "char", "float", "double", "long", "short", "unsigned", "signed", "bool", "size_t",
    "auto", "boolean", "byte", "String",
];
const C_CONSTANTS: &[&str] = &["true", "false", "NULL", "nullptr", "null"];

const LANGS: &[Lang] = &[
    Lang {
        name: "rust",
        line: &["//"],
        block: Some(("/*", "*/")),
        quotes: &['"'],
        keywords: &[
            "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum",
            "extern", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move",
            "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super", "trait",
            "type", "unsafe", "use", "where", "while",
        ],
        constants: &["true", "false", "None", "Some", "Ok", "Err"],
        types: &[
            "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize",
            "f32", "f64", "bool", "char", "str",
        ],
        caps_types: true,
        keys: false,
    },
    Lang {
        name: "python",
        line: &["#"],
        block: None,
        quotes: &['"', '\''],
        keywords: &[
            "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del",
            "elif", "else", "except", "finally", "for", "from", "global", "if", "import", "in",
            "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while",
            "with", "yield", "self",
        ],
        constants: &["True", "False", "None"],
        types: &[
            "int", "str", "float", "bool", "list", "dict", "set", "tuple", "bytes",
        ],
        caps_types: true,
        keys: false,
    },
    Lang {
        name: "javascript",
        line: &["//"],
        block: Some(("/*", "*/")),
        quotes: &['"', '\'', '`'],
        keywords: &[
            "async",
            "await",
            "break",
            "case",
            "catch",
            "class",
            "const",
            "continue",
            "default",
            "delete",
            "do",
            "else",
            "export",
            "extends",
            "finally",
            "for",
            "from",
            "function",
            "if",
            "import",
            "in",
            "instanceof",
            "interface",
            "let",
            "new",
            "of",
            "return",
            "switch",
            "this",
            "throw",
            "try",
            "type",
            "typeof",
            "var",
            "void",
            "while",
            "yield",
            "enum",
            "implements",
            "readonly",
            "as",
        ],
        constants: &["true", "false", "null", "undefined", "NaN"],
        types: &[
            "string", "number", "boolean", "any", "unknown", "never", "object",
        ],
        caps_types: true,
        keys: false,
    },
    Lang {
        name: "go",
        line: &["//"],
        block: Some(("/*", "*/")),
        quotes: &['"', '`', '\''],
        keywords: &[
            "break",
            "case",
            "chan",
            "const",
            "continue",
            "default",
            "defer",
            "else",
            "fallthrough",
            "for",
            "func",
            "go",
            "goto",
            "if",
            "import",
            "interface",
            "map",
            "package",
            "range",
            "return",
            "select",
            "struct",
            "switch",
            "type",
            "var",
        ],
        constants: &["true", "false", "nil", "iota"],
        types: &[
            "bool", "byte", "error", "float32", "float64", "int", "int8", "int16", "int32",
            "int64", "rune", "string", "uint", "uint8", "uint16", "uint32", "uint64", "any",
        ],
        caps_types: true,
        keys: false,
    },
    Lang {
        name: "c",
        line: &["//"],
        block: Some(("/*", "*/")),
        quotes: &['"', '\''],
        keywords: C_KEYWORDS,
        constants: C_CONSTANTS,
        types: C_TYPES,
        caps_types: true,
        keys: false,
    },
    Lang {
        name: "shell",
        line: &["#"],
        block: None,
        quotes: &['"', '\''],
        keywords: &[
            "if", "then", "else", "elif", "fi", "for", "in", "do", "done", "while", "until",
            "case", "esac", "function", "return", "local", "export", "set", "unset", "exit",
            "source", "alias", "end", "and", "or", "not",
        ],
        constants: &["true", "false"],
        types: &[],
        caps_types: false,
        keys: false,
    },
    Lang {
        name: "lua",
        line: &["--"],
        block: None,
        quotes: &['"', '\''],
        keywords: &[
            "and", "break", "do", "else", "elseif", "end", "for", "function", "goto", "if", "in",
            "local", "not", "or", "repeat", "return", "then", "until", "while",
        ],
        constants: &["true", "false", "nil"],
        types: &[],
        caps_types: false,
        keys: false,
    },
    Lang {
        name: "sql",
        line: &["--"],
        block: Some(("/*", "*/")),
        quotes: &['\''],
        keywords: &[
            "select",
            "from",
            "where",
            "insert",
            "into",
            "values",
            "update",
            "set",
            "delete",
            "create",
            "table",
            "index",
            "drop",
            "alter",
            "join",
            "left",
            "right",
            "inner",
            "outer",
            "on",
            "and",
            "or",
            "not",
            "group",
            "by",
            "order",
            "limit",
            "as",
            "primary",
            "key",
            "references",
            "SELECT",
            "FROM",
            "WHERE",
            "INSERT",
            "INTO",
            "VALUES",
            "UPDATE",
            "SET",
            "DELETE",
            "CREATE",
            "TABLE",
            "INDEX",
            "DROP",
            "ALTER",
            "JOIN",
            "LEFT",
            "RIGHT",
            "INNER",
            "OUTER",
            "ON",
            "AND",
            "OR",
            "NOT",
            "GROUP",
            "BY",
            "ORDER",
            "LIMIT",
            "AS",
            "PRIMARY",
            "KEY",
            "REFERENCES",
        ],
        constants: &["NULL", "null", "TRUE", "FALSE", "true", "false"],
        types: &[
            "INTEGER", "TEXT", "REAL", "BLOB", "VARCHAR", "integer", "text", "real", "blob",
        ],
        caps_types: false,
        keys: false,
    },
    Lang {
        name: "toml",
        line: &["#"],
        block: None,
        quotes: &['"', '\''],
        keywords: &[],
        constants: &["true", "false"],
        types: &[],
        caps_types: false,
        keys: true,
    },
    Lang {
        name: "yaml",
        line: &["#"],
        block: None,
        quotes: &['"', '\''],
        keywords: &[],
        constants: &["true", "false", "null", "yes", "no", "on", "off", "~"],
        types: &[],
        caps_types: false,
        keys: true,
    },
    Lang {
        name: "json",
        line: &[],
        block: None,
        quotes: &['"'],
        keywords: &[],
        constants: &["true", "false", "null"],
        types: &[],
        caps_types: false,
        keys: false,
    },
];

fn lang(name: &str) -> Option<&'static Lang> {
    LANGS.iter().find(|l| l.name == name)
}

/// The language a fence's info string names (`rust`, `sh`, `ts` ...), or `None`.
pub fn by_fence(info: &str) -> Option<&'static Lang> {
    let word = info
        .trim()
        .trim_start_matches('{')
        .split(|c: char| c.is_whitespace() || c == ',' || c == '}')
        .next()
        .unwrap_or("")
        .trim_start_matches('.')
        .to_ascii_lowercase();
    let name = match word.as_str() {
        "rust" | "rs" => "rust",
        "python" | "py" | "python3" => "python",
        "javascript" | "js" | "jsx" | "typescript" | "ts" | "tsx" | "mjs" | "cjs" => "javascript",
        "go" | "golang" => "go",
        "c" | "h" | "cpp" | "c++" | "cc" | "hpp" | "java" | "kotlin" | "kt" | "cs" | "csharp"
        | "swift" | "zig" => "c",
        "sh" | "bash" | "zsh" | "shell" | "console" | "fish" | "ksh" => "shell",
        "lua" => "lua",
        "sql" | "sqlite" | "postgres" | "postgresql" => "sql",
        "toml" | "ini" | "cfg" | "conf" => "toml",
        "yaml" | "yml" => "yaml",
        "json" | "jsonc" | "json5" => "json",
        _ => return None,
    };
    lang(name)
}

/// The language of a file by its name: its extension, or a known name (`Makefile`
/// is not one: it stays plain). Markdown is `None` here; see [`is_markdown`].
pub fn by_file(name: &str) -> Option<&'static Lang> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let lower = base.to_ascii_lowercase();
    match lower.as_str() {
        ".bashrc" | ".zshrc" | ".profile" | "pkgbuild" => return lang("shell"),
        "cargo.lock" => return lang("toml"),
        _ => {}
    }
    let ext = lower.rsplit_once('.').map(|(_, e)| e)?;
    by_fence(ext)
}

/// Whether a file of this name is Markdown.
pub fn is_markdown(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [".md", ".markdown", ".mdx"]
        .iter()
        .any(|e| lower.ends_with(e))
}

/// `lines` of the file `name`, highlighted. Markdown by its name; otherwise the
/// language of its extension; otherwise plain. Too big or binary input is plain.
pub fn file(lines: &[String], name: &str) -> Vec<Line> {
    if too_big(lines) {
        return plain(lines);
    }
    if is_markdown(name) {
        return markdown(lines);
    }
    code(lines, by_file(name))
}

/// `lines` of code in `lang` (`None`: plain).
pub fn code(lines: &[String], lang: Option<&Lang>) -> Vec<Line> {
    let Some(lang) = lang else {
        return plain(lines);
    };
    let mut in_block = false;
    lines.iter().map(|l| lex(l, lang, &mut in_block)).collect()
}

fn plain(lines: &[String]) -> Vec<Line> {
    lines.iter().map(|l| vec![(None, l.clone())]).collect()
}

fn too_big(lines: &[String]) -> bool {
    let mut n = 0usize;
    for l in lines {
        n = n.saturating_add(l.len() + 1);
        if n > MAX_INPUT || l.contains('\0') {
            return true;
        }
    }
    false
}

/// Markdown: ATX headings, fenced blocks (each by its info string), quotes, list
/// markers, inline code and `**strong**`.
pub fn markdown(lines: &[String]) -> Vec<Line> {
    if too_big(lines) {
        return plain(lines);
    }
    // The open fence: its marker and the language of its info string.
    let mut fence: Option<(String, Option<&'static Lang>)> = None;
    let mut in_block = false;
    let mut out = Vec::with_capacity(lines.len());
    for l in lines {
        let t = l.trim_start();
        let marker = fence_marker(t);
        if let Some((open, lang)) = &fence {
            if marker
                .is_some_and(|m| m.starts_with(open.as_str()) && t[m.len()..].trim().is_empty())
            {
                out.push(vec![(Some(Class::Comment), l.clone())]);
                fence = None;
            } else {
                out.push(match lang {
                    Some(lang) => lex(l, lang, &mut in_block),
                    None => vec![(None, l.clone())],
                });
            }
            continue;
        }
        if let Some(m) = marker {
            fence = Some((m.to_owned(), by_fence(&t[m.len()..])));
            in_block = false;
            out.push(vec![(Some(Class::Comment), l.clone())]);
            continue;
        }
        let hashes = t.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&hashes) && t[hashes..].starts_with(' ') {
            out.push(vec![(Some(Class::Heading), l.clone())]);
            continue;
        }
        out.push(inline(l));
    }
    out
}

/// A fence's marker at the start of `t`: three or more backticks or tildes. A
/// backtick fence's info string has no backtick (CommonMark), so ```` ```x``` ````
/// on one line is inline code, not a fence.
fn fence_marker(t: &str) -> Option<&str> {
    let c = t.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let n = t.chars().take_while(|x| *x == c).count();
    (n >= 3 && !(c == '`' && t[n..].contains('`'))).then(|| &t[..n])
}

/// The wrapped lines of one message (a conversation's): its inline code and
/// `**strong**`, the rest plain. No list or quote markers: a wrapped line starts
/// mid-sentence. Inline code carries across lines, so a span the wrap split stays
/// one span.
pub fn prose(lines: &[String]) -> Vec<Line> {
    let mut in_code = false;
    lines
        .iter()
        .map(|l| {
            let mut out = Line::new();
            let mut text = String::new();
            let chars: Vec<char> = l.chars().take(MAX_LINE).collect();
            let mut i = 0;
            while i < chars.len() {
                let c = chars[i];
                if c == '`' {
                    if in_code {
                        text.push(c);
                        push(&mut out, Some(Class::String), &std::mem::take(&mut text));
                    } else {
                        push(&mut out, None, &std::mem::take(&mut text));
                        text.push(c);
                    }
                    in_code = !in_code;
                    i += 1;
                    continue;
                }
                if !in_code
                    && c == '*'
                    && chars.get(i + 1) == Some(&'*')
                    && let Some(end) = find(&chars[i + 2..], &['*', '*'])
                {
                    push(&mut out, None, &std::mem::take(&mut text));
                    let strong: String = chars[i..i + 4 + end].iter().collect();
                    push(&mut out, Some(Class::Strong), &strong);
                    i += end + 4;
                    continue;
                }
                text.push(c);
                i += 1;
            }
            push(&mut out, in_code.then_some(Class::String), &text);
            tail(&mut out, l);
            out
        })
        .collect()
}

/// One Markdown text line: a quote or list marker, then inline code and strong.
fn inline(l: &str) -> Line {
    let mut out = Line::new();
    let indent = l.len() - l.trim_start().len();
    let t = &l[indent..];
    if t.starts_with('>') {
        return vec![(Some(Class::Comment), l.to_owned())];
    }
    let mut rest = l;
    let list = ["- ", "* ", "+ "]
        .iter()
        .find(|m| t.starts_with(**m))
        .map(|m| m.len())
        .or_else(|| {
            let digits = t.chars().take_while(char::is_ascii_digit).count();
            (digits > 0 && (t[digits..].starts_with(". ") || t[digits..].starts_with(") ")))
                .then_some(digits + 2)
        });
    if let Some(n) = list {
        push(&mut out, None, &l[..indent]);
        push(&mut out, Some(Class::Keyword), &t[..n]);
        rest = &t[n..];
    }
    let chars: Vec<char> = rest.chars().take(MAX_LINE).collect();
    let mut i = 0;
    let mut text = String::new();
    while i < chars.len() {
        let c = chars[i];
        if c == '`'
            && let Some(end) = chars[i + 1..].iter().position(|x| *x == '`')
        {
            push(&mut out, None, &std::mem::take(&mut text));
            let code: String = chars[i..=i + 1 + end].iter().collect();
            push(&mut out, Some(Class::String), &code);
            i += end + 2;
            continue;
        }
        if c == '*'
            && chars.get(i + 1) == Some(&'*')
            && let Some(end) = find(&chars[i + 2..], &['*', '*'])
        {
            push(&mut out, None, &std::mem::take(&mut text));
            let strong: String = chars[i..i + 4 + end].iter().collect();
            push(&mut out, Some(Class::Strong), &strong);
            i += end + 4;
            continue;
        }
        text.push(c);
        i += 1;
    }
    push(&mut out, None, &text);
    tail(&mut out, rest);
    out
}

/// Where `pat` first starts in `s`.
fn find(s: &[char], pat: &[char]) -> Option<usize> {
    s.windows(pat.len()).position(|w| w == pat)
}

/// Add `text` as `class`, merged into the last run when it is the same class.
fn push(out: &mut Line, class: Option<Class>, text: &str) {
    if text.is_empty() {
        return;
    }
    match out.last_mut() {
        Some((c, t)) if *c == class => t.push_str(text),
        _ => out.push((class, text.to_owned())),
    }
}

/// The part of `l` past [`MAX_LINE`] characters, plain.
fn tail(out: &mut Line, l: &str) {
    if let Some((at, _)) = l.char_indices().nth(MAX_LINE) {
        push(out, None, &l[at..]);
    }
}

/// One line of code. `in_block` carries a block comment from line to line.
fn lex(l: &str, lang: &Lang, in_block: &mut bool) -> Line {
    let mut out = Line::new();
    let chars: Vec<char> = l.chars().take(MAX_LINE).collect();
    let s: String = chars.iter().collect();
    let starts = |i: usize, pat: &str| {
        let mut it = pat.chars();
        chars[i..]
            .iter()
            .take(pat.chars().count())
            .all(|c| it.next() == Some(*c))
            && chars.len() - i >= pat.chars().count()
    };
    let mut i = 0;
    let mut text = String::new();
    let flush = |out: &mut Line, text: &mut String| push(out, None, &std::mem::take(text));
    // A key at the start of a YAML, TOML or INI line; a TOML table.
    if lang.keys {
        let lead = chars.iter().take_while(|c| c.is_whitespace()).count();
        let t = &chars[lead..];
        if t.first() == Some(&'[') {
            push(&mut out, None, &s[..byte_at(&s, lead)]);
            push(&mut out, Some(Class::Type), &s[byte_at(&s, lead)..]);
            tail(&mut out, l);
            return out;
        }
        let key = t
            .iter()
            .take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
            .count();
        let after = t[key..].iter().find(|c| !c.is_whitespace());
        if key > 0 && matches!(after, Some(':' | '=')) {
            push(&mut out, None, &s[..byte_at(&s, lead)]);
            push(
                &mut out,
                Some(Class::Keyword),
                &s[byte_at(&s, lead)..byte_at(&s, lead + key)],
            );
            i = lead + key;
        }
    }
    while i < chars.len() {
        if *in_block {
            let (_, end) = lang.block.unwrap_or(("", ""));
            let close = (i..chars.len()).find(|&j| starts(j, end));
            let stop = close.map_or(chars.len(), |j| j + end.chars().count());
            flush(&mut out, &mut text);
            push(
                &mut out,
                Some(Class::Comment),
                &chars[i..stop].iter().collect::<String>(),
            );
            *in_block = close.is_none();
            i = stop;
            continue;
        }
        let c = chars[i];
        if let Some((open, end)) = lang.block
            && starts(i, open)
        {
            // The opener is never part of the close: `/*/` is still open.
            let from = i + open.chars().count();
            let close = (from..chars.len()).find(|&j| starts(j, end));
            let stop = close.map_or(chars.len(), |j| j + end.chars().count());
            flush(&mut out, &mut text);
            push(
                &mut out,
                Some(Class::Comment),
                &chars[i..stop].iter().collect::<String>(),
            );
            *in_block = close.is_none();
            i = stop;
            continue;
        }
        let word_edge = i == 0 || !is_word(chars[i - 1]);
        if lang.line.iter().any(|p| starts(i, p))
            && (lang.name != "shell" || i == 0 || chars[i - 1].is_whitespace())
        {
            flush(&mut out, &mut text);
            push(
                &mut out,
                Some(Class::Comment),
                &chars[i..].iter().collect::<String>(),
            );
            i = chars.len();
            continue;
        }
        if lang.quotes.contains(&c) {
            let mut j = i + 1;
            while j < chars.len() && chars[j] != c {
                j += if chars[j] == '\\' { 2 } else { 1 };
            }
            let stop = (j + 1).min(chars.len());
            flush(&mut out, &mut text);
            push(
                &mut out,
                Some(Class::String),
                &chars[i..stop].iter().collect::<String>(),
            );
            i = stop;
            continue;
        }
        if c.is_ascii_digit() && word_edge {
            let n = chars[i..]
                .iter()
                .take_while(|x| x.is_ascii_alphanumeric() || matches!(x, '_' | '.'))
                .count();
            flush(&mut out, &mut text);
            push(
                &mut out,
                Some(Class::Number),
                &chars[i..i + n].iter().collect::<String>(),
            );
            i += n;
            continue;
        }
        if (c.is_alphabetic() || c == '_') && word_edge {
            let n = chars[i..].iter().take_while(|x| is_word(**x)).count();
            let word: String = chars[i..i + n].iter().collect();
            let next = chars[i + n..].iter().find(|x| !x.is_whitespace());
            let class = if lang.keywords.contains(&word.as_str()) {
                Some(Class::Keyword)
            } else if lang.constants.contains(&word.as_str()) {
                Some(Class::Number)
            } else if lang.types.contains(&word.as_str())
                || (lang.caps_types && word.starts_with(|x: char| x.is_uppercase()))
            {
                Some(Class::Type)
            } else if next == Some(&'(') || (lang.name == "rust" && chars.get(i + n) == Some(&'!'))
            {
                Some(Class::Function)
            } else {
                None
            };
            match class {
                Some(_) => {
                    flush(&mut out, &mut text);
                    push(&mut out, class, &word);
                }
                None => text.push_str(&word),
            }
            i += n;
            continue;
        }
        text.push(c);
        i += 1;
    }
    flush(&mut out, &mut text);
    // A comment opened in the part highlighted may close in the part cut off: the
    // next line starts fresh rather than all being comment.
    if l.chars().nth(MAX_LINE).is_some() {
        *in_block = false;
    }
    tail(&mut out, l);
    out
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The byte index of character `n` of `s`.
fn byte_at(s: &str, n: usize) -> usize {
    s.char_indices().nth(n).map_or(s.len(), |(b, _)| b)
}

#[cfg(test)]
mod tests;
