//! The preview highlighter: sample lines only.

use super::*;

fn lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_owned).collect()
}

/// The runs of `line` that have `class`.
fn of(line: &Line, class: Class) -> Vec<&str> {
    line.iter()
        .filter(|(c, _)| *c == Some(class))
        .map(|(_, t)| t.as_str())
        .collect()
}

/// A highlighted line reads back as the input, character for character.
fn text(line: &Line) -> String {
    line.iter().map(|(_, t)| t.as_str()).collect()
}

#[test]
fn rust_gets_keywords_strings_numbers_types_calls_and_comments() {
    let src = lines(
        "pub fn main() -> Result<u8, Error> {\n    let n = 42; // the answer\n    println!(\"hi {n}\");\n}",
    );
    let out = code(&src, by_file("src/main.rs"));
    assert_eq!(of(&out[0], Class::Keyword), ["pub", "fn"]);
    assert_eq!(of(&out[0], Class::Function), ["main"]);
    assert_eq!(of(&out[0], Class::Type), ["Result", "u8", "Error"]);
    assert_eq!(of(&out[1], Class::Number), ["42"]);
    assert_eq!(of(&out[1], Class::Comment), ["// the answer"]);
    assert_eq!(of(&out[2], Class::Function), ["println"]);
    assert_eq!(of(&out[2], Class::String), ["\"hi {n}\""]);
    for (l, o) in src.iter().zip(&out) {
        assert_eq!(&text(o), l);
    }
}

#[test]
fn a_block_comment_carries_across_lines_and_a_string_hides_a_comment() {
    let src = lines("a /* one\ntwo */ b\nx = \"// not\"; /*/ still\nopen */");
    let out = code(&src, by_fence("c"));
    assert_eq!(of(&out[0], Class::Comment), ["/* one"]);
    assert_eq!(of(&out[1], Class::Comment), ["two */"]);
    assert_eq!(of(&out[2], Class::String), ["\"// not\""]);
    assert_eq!(of(&out[2], Class::Comment), ["/*/ still"]);
    assert_eq!(of(&out[3], Class::Comment), ["open */"]);
}

#[test]
fn shell_hash_is_a_comment_only_after_a_space() {
    let out = code(&lines("echo $# # count"), by_fence("sh"));
    assert_eq!(of(&out[0], Class::Comment), ["# count"]);
    assert_eq!(of(&out[0], Class::Keyword), Vec::<&str>::new());
}

#[test]
fn config_keys_and_tables() {
    let out = code(
        &lines("[package]\nname = \"tde\"\n  enabled: true"),
        by_file("x.toml"),
    );
    assert_eq!(of(&out[0], Class::Type), ["[package]"]);
    assert_eq!(of(&out[1], Class::Keyword), ["name"]);
    assert_eq!(of(&out[1], Class::String), ["\"tde\""]);
    let out = code(&lines("  enabled: true"), by_fence("yml"));
    assert_eq!(of(&out[0], Class::Keyword), ["enabled"]);
    assert_eq!(of(&out[0], Class::Number), ["true"]);
}

#[test]
fn markdown_headings_fences_by_info_string_lists_and_inline_code() {
    let src = lines(
        "# api\n\n- run `cargo test` **first**\n```rust\nfn x() {}\n```\n```\nfn x() {}\n```\n> quoted\n1. one",
    );
    let out = file(&src, "README.md");
    assert_eq!(out[0], vec![(Some(Class::Heading), "# api".to_owned())]);
    assert_eq!(of(&out[2], Class::Keyword), ["- "]);
    assert_eq!(of(&out[2], Class::String), ["`cargo test`"]);
    assert_eq!(of(&out[2], Class::Strong), ["**first**"]);
    assert_eq!(of(&out[3], Class::Comment), ["```rust"]);
    assert_eq!(of(&out[4], Class::Keyword), ["fn"]);
    assert_eq!(of(&out[5], Class::Comment), ["```"]);
    // A fence with no info string: plain inside.
    assert_eq!(out[7], vec![(None, "fn x() {}".to_owned())]);
    assert_eq!(of(&out[9], Class::Comment), ["> quoted"]);
    assert_eq!(of(&out[10], Class::Keyword), ["1. "]);
    for (l, o) in src.iter().zip(&out) {
        assert_eq!(&text(o), l);
    }
}

#[test]
fn unknown_big_or_binary_input_stays_plain() {
    let src = lines("fn main() {}");
    assert_eq!(
        file(&src, "README"),
        vec![vec![(None, "fn main() {}".to_owned())]]
    );
    assert_eq!(file(&src, "notes.txt")[0].len(), 1);
    let nul = vec!["fn \0 main".to_owned()];
    assert_eq!(file(&nul, "a.rs")[0].len(), 1);
    let big = vec!["x".repeat(MAX_INPUT + 1)];
    assert_eq!(file(&big, "a.rs")[0].len(), 1);
}

#[test]
fn a_long_line_is_highlighted_up_to_the_cap_and_kept_whole() {
    let long = format!("let {}", "a".repeat(MAX_LINE * 2));
    let out = code(std::slice::from_ref(&long), by_fence("rust"));
    assert_eq!(text(&out[0]), long);
    assert_eq!(of(&out[0], Class::Keyword), ["let"]);
}

#[test]
fn fence_info_strings_and_file_names_name_languages() {
    for (info, want) in [
        ("rs", "rust"),
        ("{.python}", "python"),
        ("ts title=x", "javascript"),
        ("bash", "shell"),
        ("yml", "yaml"),
    ] {
        assert_eq!(by_fence(info).map(|l| l.name), Some(want), "{info}");
    }
    assert_eq!(by_fence("brainfuck"), None);
    assert_eq!(by_file("dir/.zshrc").map(|l| l.name), Some("shell"));
    assert!(is_markdown("README.MD"));
}

#[test]
fn inline_triple_backticks_are_code_and_a_cut_comment_closes() {
    let out = markdown(&lines("```x``` then text\n# heading"));
    assert_eq!(of(&out[0], Class::String), ["```x```"]);
    assert_eq!(out[1], vec![(Some(Class::Heading), "# heading".to_owned())]);
    let long = format!("/* {} */", "a".repeat(MAX_LINE));
    let out = code(&[long, "x".to_owned()], by_fence("c"));
    assert_eq!(out[1], vec![(None, "x".to_owned())]);
}

#[test]
fn prose_colors_inline_code_and_strong_only() {
    let src = lines("- ran `cargo test` and **all** passed # ok\n> 90% of 2. runs");
    let out = prose(&src);
    assert_eq!(of(&out[0], Class::String), ["`cargo test`"]);
    assert_eq!(of(&out[0], Class::Strong), ["**all**"]);
    // A wrapped line starts mid-sentence: no list or quote markers.
    assert_eq!(out[1], vec![(None, src[1].clone())]);
    for (l, o) in src.iter().zip(&out) {
        assert_eq!(&text(o), l);
        assert!(
            o.iter()
                .all(|(c, _)| matches!(c, None | Some(Class::String | Class::Strong)))
        );
    }
}

#[test]
fn prose_keeps_a_code_span_the_wrap_split() {
    let out = prose(&lines("run `cargo\ntest --workspace` now and `x` too"));
    assert_eq!(of(&out[0], Class::String), ["`cargo"]);
    assert_eq!(of(&out[1], Class::String), ["test --workspace`", "`x`"]);
}
