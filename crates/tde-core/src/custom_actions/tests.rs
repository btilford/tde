use std::path::PathBuf;

use super::*;

/// A scratch directory under the workspace's `target/`, never the user's files.
fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/tmp"))
        .join(format!("tde-actions-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn def(yaml: &str) -> ActionDef {
    serde_saphyr::from_str(yaml).expect("valid action")
}

/// Facts from a fixed table: one checkout, one change.
struct Fixed {
    checkout: Option<Checkout>,
    change: Option<String>,
}

impl Facts for Fixed {
    fn checkout(&self, _: &str) -> Option<Checkout> {
        self.checkout.clone()
    }
    fn change(&self, _: &str) -> Option<String> {
        self.change.clone()
    }
}

fn checkout(top: &str, branch: &str, remote: &str) -> Checkout {
    Checkout {
        worktree: top.to_owned(),
        main: "/path/to/api".to_owned(),
        branch: Some(branch.to_owned()),
        remote: Some(remote.to_owned()),
        forge: None,
    }
}

fn pane_in(c: Option<Checkout>, change: Option<&str>) -> Context {
    let mut cx = Context {
        kind: Some(EntityKind::Pane),
        host: Some("my-host".to_owned()),
        local: true,
        dir: Some("/path/to/api-feat/src".to_owned()),
        ..Context::default()
    };
    cx.probe(
        &Fixed {
            checkout: c,
            change: change.map(str::to_owned),
        },
        true,
    );
    cx
}

#[test]
fn a_template_splits_into_text_and_variables() {
    let t = RunTemplate::parse("lazygit -p {worktree} --branch={branch}").expect("ok");
    assert_eq!(t.vars(), BTreeSet::from([Var::Worktree, Var::Branch]));
    let line = t
        .expand(|v| match v {
            Var::Worktree => Some("/path/to/api".to_owned()),
            Var::Branch => Some("feat/x".to_owned()),
            _ => None,
        })
        .expect("all set");
    assert_eq!(line, "lazygit -p '/path/to/api' --branch='feat/x'");
}

#[test]
fn braces_double_to_escape_and_the_shells_own_stay() {
    let t = RunTemplate::parse("echo {{branch}} ${HOME} {a,b} { true; }").expect("ok");
    assert!(t.vars().is_empty());
    assert_eq!(
        t.expand(|_| None).expect("no vars"),
        "echo {branch} ${HOME} {a,b} { true; }"
    );
}

#[test]
fn a_variable_in_quotes_backticks_or_a_heredoc_is_refused() {
    for (t, says) in [
        ("echo '{branch}'", "inside quotes"),
        ("echo \"{branch}\"", "inside quotes"),
        ("echo \"x $(y {branch})\"", "after `$(`"),
        ("echo `echo {branch}`", "after a backtick"),
        ("cat <<EOF\n{branch}\nEOF", "here-document"),
        ("echo {brnach}", "unknown variable {brnach}"),
        ("echo 'unclosed", "unclosed"),
        ("echo hi # {file}", "shell comment"),
        ("echo hi;#{file}", "shell comment"),
        ("echo x # it's {file}", "shell comment"),
        ("echo a\n  # open {file}\necho b", "shell comment"),
        ("   ", "empty"),
        // A blank sh does not split on: refused, so no comment can hide a quote.
        ("a\r#'\n{file}'", "character"),
        ("a\u{b}#'\n{file}'", "character"),
        ("a\u{c}#'\n{file}'", "character"),
        ("a\u{a0}#'\n{file}'", "character"),
        ("echo {file}\u{2003}x", "character"),
        ("echo \u{1}{file}", "character"),
    ] {
        let err = RunTemplate::parse(t).expect_err(t);
        assert!(err.contains(says), "{t}: {err}");
    }
    // Bare is fine anywhere else, and before any nested context.
    for t in [
        "f={file}; echo \"$(printf %s \"$f\")\"",
        "echo {file} $(date) ${HOME} `id` $((1 + 1))",
        "x=1; echo {branch} && echo 'a' {file}",
        "echo \\\"{branch}",
        "echo a#{file} $# ${#x}",
        "echo a # it's {curly} words\nlazygit -p {worktree}",
        "echo a \\\n  {file}",
        // A `\` does not carry a comment on to the next line.
        "echo a # x \\\necho {file}",
    ] {
        assert!(RunTemplate::parse(t).is_ok(), "{t}");
    }
}

#[test]
fn a_variable_after_a_nested_context_opens_is_refused() {
    // The scan keeps one flat quote state; inside these the shell nests quotes or
    // expands a value again, so a variable after one is refused, closed or not.
    for (t, opener) in [
        ("echo \"$(echo \" {file} \")\"", "`$(`"),
        ("echo \"${x:-\"{file}\"}\"", "`${`"),
        ("echo $(( {file} ))", "`$(`"),
        ("(( {file} ))", "`((`"),
        ("$[ {file} ]", "`$[`"),
        ("cat <( {file} )", "`<(`"),
        ("tee >( {file} )", "`>(`"),
        ("echo `true` {file}", "a backtick"),
        ("x $(true) {file}", "`$(`"),
        ("echo ${HOME} {file}", "`${`"),
    ] {
        let err = RunTemplate::parse(t).expect_err(t);
        assert!(err.contains(&format!("after {opener}")), "{t}: {err}");
        assert!(
            err.contains("f={file}; echo"),
            "{t}: says what to do: {err}"
        );
    }
    // An opener in a comment is only words.
    assert!(RunTemplate::parse("# uses $(x)\nnvim {file}").is_ok());
}

#[cfg(unix)]
#[test]
fn a_value_assigned_first_stays_literal_in_a_nested_context() {
    let dir = scratch("assigned");
    let p = dir.join("P");
    let p = p.to_str().expect("utf-8 path");
    let t = RunTemplate::parse("f={file}; printf '%s\\n' \"$(printf %s \"$f\")\"").expect("ok");
    for h in [
        format!("$(touch {p})"),
        format!("a[$(touch {p})]"),
        format!("'; touch {p}; '"),
        "a b".to_owned(),
    ] {
        let line = t.expand(|_| Some(h.clone())).expect("set");
        let out = std::process::Command::new("sh")
            .args(["-c", &line])
            .current_dir(&dir)
            .output()
            .expect("sh runs");
        assert!(out.status.success(), "{h:?}: {line}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            format!("{h}\n"),
            "{line}"
        );
        assert!(!std::path::Path::new(p).exists(), "{h:?} ran: {line}");
    }
}

#[cfg(unix)]
#[test]
fn hostile_values_stay_one_word_for_sh() {
    // Each payload, if it ran, would make a file in the scratch directory the shell
    // runs in: the check that nothing ran looks there.
    let hostile = [
        "x; rm -rf ~",
        "$(touch pwned)",
        "x\ntouch pwned-newline",
        "x # c\ntouch pwned-comment",
        "x\n#\ntouch pwned-after",
        "x <<EOF\ntouch pwned-heredoc\nEOF",
        "'\ntouch pwned-quote\n'",
        "`id`",
        "it's",
        "a\"b",
        "line\nnext",
        "--flag",
        "*",
        "a b",
        "#{pane_id}",
    ];
    let dir = scratch("hostile");
    let t =
        RunTemplate::parse("# a comment line first, then\nprintf '%s\\n' {branch} # and one after")
            .expect("ok");
    for h in hostile {
        let line = t.expand(|_| Some(h.to_owned())).expect("set");
        let out = std::process::Command::new("sh")
            .args(["-c", &line])
            .current_dir(&dir)
            .output()
            .expect("sh runs");
        assert!(out.status.success(), "{h:?}: {line}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            format!("{h}\n"),
            "{h:?} came back as itself: {line}"
        );
    }
    assert_eq!(
        std::fs::read_dir(&dir).expect("dir").count(),
        0,
        "nothing ran"
    );
}

#[test]
fn a_missing_or_empty_variable_hides_the_action_and_never_runs_it_empty() {
    let a = def("name: review\nrun: tuicr {mr}\n");
    let cx = pane_in(
        Some(checkout(
            "/path/to/api",
            "main",
            "git@example.com:team/api.git",
        )),
        None,
    );
    assert_eq!(a.check(&cx), Err(Hidden::Missing(Var::Mr)));
    assert_eq!(a.prepare(&cx), Err(Hidden::Missing(Var::Mr)));
    assert!(matching(std::slice::from_ref(&a), &cx).is_empty());
    let mut empty = cx.clone();
    empty.values.insert(Var::Mr, String::new());
    assert_eq!(
        a.check(&empty),
        Err(Hidden::Missing(Var::Mr)),
        "listing too"
    );
    assert!(matching(std::slice::from_ref(&a), &empty).is_empty());
    assert_eq!(a.prepare(&empty), Err(Hidden::Missing(Var::Mr)));
    let mut nul = cx.clone();
    nul.values.insert(Var::Mr, "3\x006".to_owned());
    assert_eq!(a.prepare(&nul), Err(Hidden::Missing(Var::Mr)));
    let with = pane_in(
        Some(checkout(
            "/path/to/api",
            "main",
            "git@example.com:team/api.git",
        )),
        Some("36"),
    );
    let p = a.prepare(&with).expect("shown");
    assert_eq!(p.line, "tuicr '36'");
    assert_eq!(p.argv, ["sh", "-c", "tuicr '36'"]);
    assert_eq!(p.cwd.as_deref(), Some("/path/to/api"));
    // A worktree given over the checkout's is where it runs, too.
    let mut moved = with.clone();
    moved
        .values
        .insert(Var::Worktree, "/path/to/other".to_owned());
    assert_eq!(
        a.prepare(&moved).expect("shown").cwd.as_deref(),
        Some("/path/to/other")
    );
}

#[test]
fn variables_come_from_the_checkout_the_host_and_set_values() {
    let c = checkout(
        "/path/to/api-feat",
        "feat/x",
        "https://github.com/team/api.git",
    );
    let mut cx = pane_in(Some(c), Some("12"));
    assert_eq!(
        cx.value(Var::Worktree).as_deref(),
        Some("/path/to/api-feat")
    );
    assert_eq!(cx.value(Var::Branch).as_deref(), Some("feat/x"));
    assert_eq!(cx.value(Var::Repo).as_deref(), Some("team/api"));
    assert_eq!(cx.value(Var::Mr).as_deref(), Some("12"));
    assert_eq!(cx.value(Var::Host).as_deref(), Some("my-host"));
    assert_eq!(cx.value(Var::File), None);
    assert_eq!(cx.value(Var::Plan), None);
    cx.values.insert(Var::File, "src/main.rs".to_owned());
    cx.values.insert(Var::Branch, "other".to_owned());
    assert_eq!(cx.value(Var::File).as_deref(), Some("src/main.rs"));
    assert_eq!(cx.value(Var::Branch).as_deref(), Some("other"), "set wins");
}

#[test]
fn a_remote_row_is_not_probed() {
    let mut cx = Context {
        kind: Some(EntityKind::Session),
        host: Some("far".to_owned()),
        local: false,
        dir: Some("/path/to/api".to_owned()),
        ..Context::default()
    };
    cx.probe(
        &Fixed {
            checkout: Some(checkout("/path/to/api", "main", "x")),
            change: None,
        },
        true,
    );
    assert_eq!(cx.checkout, None);
    assert_eq!(cx.value(Var::Host).as_deref(), Some("far"));
}

#[test]
fn when_matches_checkout_forge_files_kind_and_state() {
    let dir = scratch("when");
    std::fs::write(dir.join("Cargo.toml"), "").expect("write");
    std::fs::create_dir_all(dir.join(".github/workflows")).expect("mkdir");
    std::fs::write(dir.join(".github/workflows/ci.yml"), "").expect("write");
    let top = dir.display().to_string();
    let gh = checkout(&top, "feat", "https://github.com/team/api.git");
    let cx = pane_in(Some(gh.clone()), None);

    let yes = |w: &str| {
        def(&format!("name: a\nrun: x\nwhen:\n{w}"))
            .check(&cx)
            .map_err(|e| e.to_string())
    };
    assert_eq!(yes("  in: repo\n"), Ok(()));
    assert_eq!(
        yes("  in: worktree\n"),
        Ok(()),
        "{top} is not the main clone"
    );
    assert_eq!(yes("  remote: [github]\n"), Ok(()));
    assert!(yes("  remote: [gitlab]\n").is_err());
    assert_eq!(
        yes("  files: [Cargo.toml, '*.toml', .github/workflows/*.yml]\n"),
        Ok(())
    );
    let err = yes("  files: [go.mod]\n").expect_err("no go.mod");
    assert!(err.contains("go.mod"), "{err}");
    assert!(yes("  files: ['*.yml']\n").is_err(), "only at the top");
    assert!(yes("  files: ['*']\n").is_ok());
    assert!(yes("  files: ['*hub']\n").is_err(), "* skips dot files");
    assert_eq!(yes("  kind: [pane, session]\n"), Ok(()));
    assert!(yes("  kind: [agent]\n").is_err());
    assert!(yes("  kind: [mr]\n").is_err(), "no change request");
    assert!(yes("  state: [done]\n").is_err(), "no state");

    let mut main = gh;
    main.main = main.worktree.clone();
    let cx = pane_in(Some(main), Some("7"));
    let a = def("name: a\nrun: x\nwhen:\n  in: worktree\n");
    assert!(
        a.check(&cx).is_err(),
        "the main clone is no linked worktree"
    );
    assert!(
        def("name: a\nrun: x\nwhen:\n  kind: [mr]\n")
            .check(&cx)
            .is_ok()
    );

    let mut agent = Context {
        kind: Some(EntityKind::Agent),
        state: Some(State::Blocked),
        ..Context::default()
    };
    let a = def("name: a\nrun: x\nwhen:\n  kind: [agent]\n  state: [blocked, error]\n");
    assert!(a.check(&agent).is_ok());
    agent.state = Some(State::Working);
    assert!(a.check(&agent).is_err());
    let a = def("name: a\nrun: x\nwhen:\n  in: repo\n");
    assert!(a.check(&agent).is_err(), "no checkout");
}

#[test]
fn glob_parts_match_star_and_question_mark() {
    assert!(glob_match("*.go", "main.go"));
    assert!(glob_match("*", "x"));
    assert!(glob_match("a?c", "abc"));
    assert!(!glob_match("a?c", "ac"));
    assert!(glob_match(
        "docker-compose*.y*ml",
        "docker-compose.dev.yaml"
    ));
    assert!(!glob_match("*.go", ".hidden.go"));
    assert!(glob_match(".*", ".envrc"));
    assert!(!glob_match("Cargo.toml", "cargo.toml"));
}

#[test]
fn forges_are_told_from_origins_host() {
    assert_eq!(
        Forge::of_remote("https://github.com/team/api.git"),
        Some(Forge::Github)
    );
    assert_eq!(
        Forge::of_remote("https://gitlab.example.com/team/api"),
        Some(Forge::Gitlab)
    );
    assert_eq!(Forge::of_remote("ssh://git@example.com/team/api"), None);
    assert_eq!(Forge::of_remote("/srv/git/api.git"), None);
}

#[test]
fn a_self_hosted_forge_is_told_from_git_spices_config() {
    let config = "spice.forge.gitlab.url https://git.example.com\n\
                  spice.forge.github.url https://code.example.org/\n";
    for (remote, forge) in [
        ("git@git.example.com:team/api.git", Some(Forge::Gitlab)),
        ("https://git.example.com/team/api", Some(Forge::Gitlab)),
        (
            "ssh://git@code.example.org:2222/team/api",
            Some(Forge::Github),
        ),
        ("https://other.example.com/team/api", None),
    ] {
        assert_eq!(Forge::of_spice_config(remote, config), forge, "{remote}");
    }
    // A checkout that knows its forge so matches `remote:`.
    let mut c = checkout("/path/to/api", "main", "git@git.example.com:team/api.git");
    let cx = pane_in(Some(c.clone()), None);
    let a = def("name: a\nrun: x\nwhen:\n  remote: [gitlab]\n");
    assert!(a.check(&cx).is_err(), "the host name does not say");
    c.forge = Some(Forge::Gitlab);
    assert!(a.check(&pane_in(Some(c), None)).is_ok());
}

#[test]
fn keys_are_one_key_in_tdes_notation() {
    assert_eq!(ActionKey::parse("g").map(|k| k.key()), Ok(Key::Char('g')));
    assert_eq!(ActionKey::parse("C-g").map(|k| k.key()), Ok(Key::Ctrl('g')));
    assert_eq!(ActionKey::parse("f5").map(|k| k.key()), Ok(Key::F(5)));
    let err = ActionKey::parse("g g").expect_err("two keys");
    assert!(err.contains("one key"), "{err}");
    assert!(ActionKey::parse("gg").is_err());
    assert!(ActionKey::parse("").is_err());
}

#[test]
fn validate_refuses_twice_defined_names_auto_without_on_bad_globs_and_shared_keys() {
    let ok = [
        def("name: a\nrun: x\nkey: g\n"),
        def("name: b\nrun: y\non: [agent.done]\nauto: true\n"),
    ];
    assert_eq!(validate(&ok), Ok(()));
    let twice = [def("name: a\nrun: x\n"), def("name: a\nrun: y\n")];
    assert_eq!(
        validate(&twice).map_err(|e| e.0),
        Err("actions[a]".to_owned())
    );
    let auto = [def("name: a\nrun: x\nauto: true\n")];
    assert!(validate(&auto).expect_err("auto").1.contains("set on"));
    for g in ["/etc/x", "../x", "a//b", "~/x"] {
        let bad = [def(&format!("name: a\nrun: x\nwhen:\n  files: ['{g}']\n"))];
        assert!(validate(&bad).is_err(), "{g}");
    }
    let keys = [
        def("name: a\nrun: x\nkey: g\n"),
        def("name: b\nrun: y\nkey: g\n"),
    ];
    let err = validate(&keys).expect_err("shared key").1;
    assert!(err.contains("also \"a\"'s"), "{err}");
    let rex = [
        def("name: lazy-git\nrun: x\n"),
        def("name: lazy_git\nrun: y\n"),
    ];
    let (at, err) = validate(&rex).expect_err("one Rex name");
    assert_eq!(at, "actions[lazy_git]");
    assert!(
        err.contains("\"lazy-git\" and \"lazy_git\" differ only in - and _"),
        "{err}"
    );
}

#[test]
fn names_are_plain_words_and_find_says_which_there_are() {
    for bad in ["tde:kill", "", "-x", "a b"] {
        let r: Result<ActionDef, _> = serde_saphyr::from_str(&format!("name: '{bad}'\nrun: x\n"));
        assert!(r.is_err(), "{bad:?}");
    }
    let all = [
        def("name: lazygit\nrun: lazygit\n"),
        def("name: dash\nrun: gh dash\n"),
    ];
    assert_eq!(find(&all, "dash").map(|a| a.run.as_str()), Ok("gh dash"));
    let err = find(&all, "lazy").expect_err("unknown").to_string();
    assert_eq!(err, "no action named \"lazy\" (there are: lazygit, dash)");
    assert!(
        find(&[], "x")
            .expect_err("none")
            .to_string()
            .contains("has none")
    );
}

#[test]
fn open_defaults_to_a_popup_and_prepared_names_its_title() {
    let a = def("name: lg\nrun: lazygit\n");
    assert_eq!(a.open, Open::Popup);
    let p = a.prepare(&Context::default()).expect("needs nothing");
    assert_eq!(p.title, "tde · lg");
    assert_eq!(p.cwd, None);
    assert_eq!(
        def("name: lg\nrun: lazygit\nopen: split\n").open,
        Open::Split
    );
    let r: Result<ActionDef, _> = serde_saphyr::from_str("name: a\nrun: x\nopen: tab\n");
    assert!(r.is_err());
}
