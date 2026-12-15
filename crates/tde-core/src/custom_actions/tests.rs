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
    assert_eq!(
        line,
        "TDE_WORKTREE='/path/to/api'; TDE_BRANCH='feat/x'; export TDE_WORKTREE TDE_BRANCH;\n\
         lazygit -p '/path/to/api' --branch='feat/x'"
    );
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
fn a_template_without_placeholders_may_be_any_shell_and_reads_tde_names() {
    let t = RunTemplate::parse("echo \"$(wc -l < \"$TDE_FILE\")\" # on $TDE_BRANCH").expect("ok");
    assert_eq!(t.vars(), BTreeSet::from([Var::Branch, Var::File]));
    let line = t
        .expand(|v| Some(format!("v-{}", v.name())))
        .expect("all set");
    assert_eq!(
        line,
        "TDE_BRANCH='v-branch'; TDE_FILE='v-file'; export TDE_BRANCH TDE_FILE;\n\
         echo \"$(wc -l < \"$TDE_FILE\")\" # on $TDE_BRANCH"
    );
    for t in [
        "cat <<EOF\n$TDE_FILE\nEOF",
        "echo '{{curly}}' `id` $((1 + 1)) [[ x ]] a#b",
        "awk '{{print $1}}' \"$TDE_FILE\"",
    ] {
        assert!(RunTemplate::parse(t).is_ok(), "{t}");
    }
}

#[test]
fn a_placeholder_beside_shell_syntax_is_refused_with_its_line_and_column() {
    let bypasses = [
        // The first gate round's.
        "echo \"$(echo \" {file} \")\"",
        "echo \"${x:-\"{file}\"}\"",
        "echo $(( {file} ))",
        "(( {file} ))",
        "$[ {file} ]",
        "echo hi # {file}",
        "a\u{b}#'\n{file}'",
        "a\u{a0}#'\n{file}'",
        "a\r#'\n{file}'",
        "echo {file}\u{2003}x",
        // The second's: a backslash-newline hiding an opener, ANSI-C quotes,
        // arithmetic subscripts and `[[`.
        "echo \"$\\\n(echo \" {file} \")\"",
        "echo \"$\\\n{x:-\"{file}\"}\"",
        "(\\\n( {file} ))",
        "cat <\\\n<EOF\n{file}\nEOF",
        "echo $'\\' {file} $'\\'",
        "a[{file}]=x",
        "[[ {file} -eq 1 ]]",
        // And the rest of what the shell reads specially.
        "echo '{file}'",
        "echo \"{file}\"",
        "echo `echo {file}`",
        "cat <<EOF\n{file}\nEOF",
        "echo ~{file}",
        "echo * {file}",
        "echo {file} ?",
        "echo {file} !x",
        "echo {file} ^x",
        "echo {{x}} {file}",
        "echo \u{e9} {file}",
        "echo \u{1}{file}",
    ];
    for t in bypasses {
        let err = RunTemplate::parse(t).expect_err(t);
        assert!(err.contains("shell syntax"), "{t:?}: {err}");
        assert!(
            err.contains("\"$TDE_FILE\" instead of {file}"),
            "{t:?}: {err}"
        );
    }
    let err = RunTemplate::parse("nvim {file}\necho \"x\"").expect_err("quote");
    assert!(err.starts_with("line 2 column 6 of run: `\"`"), "{err}");
    let err = RunTemplate::parse("tuicr {mr} <<x").expect_err("heredoc");
    assert!(err.starts_with("line 1 column 12 of run: `<<`"), "{err}");
    assert!(err.contains("\"$TDE_MR\" instead of {mr}"), "{err}");
    for (t, says) in [
        ("echo {brnach}", "unknown variable {brnach}"),
        ("   ", "empty"),
    ] {
        let err = RunTemplate::parse(t).expect_err(t);
        assert!(err.contains(says), "{t}: {err}");
    }
    // Simple lines are fine.
    for t in [
        "lazygit -p {worktree}",
        "tuicr {mr} --branch={branch}",
        "x=1; echo {branch} && nvim {file} || true",
        "cd {worktree}\ngit log -1 > out.txt 2>&1 | cat",
        "printf %s {file}",
        "echo 50% +1 @here a,b {host}",
    ] {
        assert!(RunTemplate::parse(t).is_ok(), "{t}");
    }
}

/// Runs `line` with `sh -c` in `dir`: its standard output.
#[cfg(unix)]
fn sh(dir: &std::path::Path, line: &str) -> String {
    let out = std::process::Command::new("sh")
        .args(["-c", line])
        .current_dir(dir)
        .output()
        .expect("sh runs");
    assert!(out.status.success(), "{line}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[cfg(unix)]
#[test]
fn hostile_values_stay_literal_in_both_forms() {
    let dir = scratch("hostile");
    let p = dir.join("P");
    let p = p.to_str().expect("utf-8 path");
    let hostile = [
        format!("$(touch {p})"),
        format!("a[$(touch {p})]"),
        format!("'; touch {p}; '"),
        format!("`touch {p}`"),
        format!("x\ntouch {p}"),
        "x\ny".to_owned(),
        "it's \"a\" \\b".to_owned(),
        "--flag".to_owned(),
        "*".to_owned(),
        "#{pane_id}".to_owned(),
    ];
    for (template, heredoc) in [
        ("printf %s \"$TDE_FILE\"", false),
        ("printf %s \"$(printf %s \"$TDE_FILE\")\"", false),
        ("cat <<EOF\n$TDE_FILE\nEOF", true),
        ("printf %s {file}", false),
    ] {
        let t = RunTemplate::parse(template).expect(template);
        for h in &hostile {
            let line = t.expand(|_| Some(h.clone())).expect("set");
            let want = if heredoc { format!("{h}\n") } else { h.clone() };
            assert_eq!(sh(&dir, &line), want, "{h:?} came back as itself: {line}");
            assert!(!std::path::Path::new(p).exists(), "{h:?} ran: {line}");
        }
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
    let line = "TDE_MR='36'; export TDE_MR;\ntuicr '36'";
    assert_eq!(p.line, line);
    assert_eq!(p.argv, ["sh", "-c", line]);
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
fn a_tde_name_in_the_template_needs_its_variable_too() {
    let a = def("name: review\nrun: 'tuicr \"$TDE_MR\" --notes \"$(cat \"$TDE_PLAN\")\"'\n");
    assert_eq!(a.run.vars(), BTreeSet::from([Var::Mr, Var::Plan]));
    assert!(a.needs_change());
    let mut cx = pane_in(
        Some(checkout(
            "/path/to/api",
            "main",
            "git@example.com:team/api.git",
        )),
        Some("36"),
    );
    assert_eq!(a.check(&cx), Err(Hidden::Missing(Var::Plan)));
    assert_eq!(a.prepare(&cx), Err(Hidden::Missing(Var::Plan)));
    assert!(matching(std::slice::from_ref(&a), &cx).is_empty());
    cx.values.insert(Var::Plan, "plan.md".to_owned());
    let p = a.prepare(&cx).expect("shown");
    assert!(
        p.line
            .starts_with("TDE_MR='36'; TDE_PLAN='plan.md'; export TDE_MR TDE_PLAN;\n"),
        "{}",
        p.line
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

/// Facts that know no checkout and reach the hosts listed: `rex` by Rex, `ssh`
/// through the ssh config.
struct Hosts {
    rex: &'static [&'static str],
    ssh: &'static [&'static str],
}

impl Facts for Hosts {
    fn checkout(&self, _: &str) -> Option<Checkout> {
        panic!("a remote row is never probed with git")
    }
    fn change(&self, _: &str) -> Option<String> {
        panic!("a remote row is never probed with git")
    }
    fn reach(&self, host: &str) -> Reach {
        Reach {
            rex: self.rex.contains(&host),
            ssh: self.ssh.contains(&host),
        }
    }
}

const EVERYWHERE: Hosts = Hosts {
    rex: &[],
    ssh: &[
        "my-host",
        "-oProxyCommand=x",
        "a b",
        "h;id",
        "",
        "user@my-host",
    ],
};

/// A session row on `host`, in `dir`, probed with `facts`.
fn remote_row(host: Option<&str>, dir: &str, facts: &dyn Facts) -> Context {
    let mut cx = Context {
        kind: Some(EntityKind::Session),
        host: host.map(str::to_owned),
        local: false,
        dir: Some(dir.to_owned()),
        ..Context::default()
    };
    cx.probe(facts, true);
    cx
}

#[test]
fn a_remote_row_runs_over_ssh_in_its_directory() {
    let a = def("name: logs\nrun: tail -f {file}\n");
    let mut cx = remote_row(Some("my-host"), "/path/to/api", &EVERYWHERE);
    cx.values.insert(Var::File, "app.log".to_owned());
    assert_eq!(
        cx.via,
        Some(Via::Ssh {
            host: "my-host".to_owned()
        })
    );
    let p = a.prepare(&cx).expect("over ssh");
    let script = "cd -- '/path/to/api' || exit 1\n\
                  TDE_FILE='app.log'; export TDE_FILE;\ntail -f 'app.log'";
    let word = remote_word(script).expect("fits");
    assert_eq!(p.argv, ["ssh", "-t", "--", "my-host", word.as_str()]);
    assert!(
        word.starts_with("sh -c 'exec sh -c \"$(printf \"$1\")\" sh' sh \\\\143\\\\144"),
        "{word}"
    );
    assert_eq!(p.cwd, None, "the script changes directory on the host");
    assert_eq!(
        p.line,
        format!("ssh -t -- my-host {}", crate::observe::sh_quote(&word))
    );
    assert_eq!(p.via, cx.via);
    // `{worktree}` from the snapshot is where it runs.
    cx.values
        .insert(Var::Worktree, "/path/to/worktrees/api".to_owned());
    let p = a.prepare(&cx).expect("over ssh");
    assert_eq!(
        p.argv[4],
        remote_word(
            "cd -- '/path/to/worktrees/api' || exit 1\n\
             TDE_FILE='app.log'; export TDE_FILE;\ntail -f 'app.log'"
        )
        .expect("fits")
    );
}

#[test]
fn a_remote_word_never_drops_a_byte_it_refuses_a_nul_or_one_too_long() {
    assert_eq!(remote_word("a\0b"), None);
    assert!(remote_word("ab").is_some_and(|w| w.ends_with(r"\\141\\142")));
    let a = def("name: x\nrun: 'printf %s \"$TDE_FILE\"'\n");
    // A NUL in a value hides it, remote as local.
    let mut cx = remote_row(Some("my-host"), "/path/to/api", &EVERYWHERE);
    cx.values.insert(Var::File, "a\0b".to_owned());
    assert_eq!(a.prepare(&cx), Err(Hidden::Missing(Var::File)));
    // And in the directory.
    let mut cx = remote_row(Some("my-host"), "/path/to\0api", &EVERYWHERE);
    cx.values.insert(Var::File, "f".to_owned());
    assert_eq!(a.prepare(&cx), Err(Hidden::Missing(Var::Worktree)));
    // A value too long for one ssh argument hides it, and says why.
    let mut cx = remote_row(Some("my-host"), "/path/to/api", &EVERYWHERE);
    cx.values.insert(Var::File, "x".repeat(REMOTE_WORD_MAX / 5));
    let err = a.prepare(&cx).expect_err("too long");
    assert!(
        err.to_string().contains("too long to send over ssh"),
        "{err}"
    );
    cx.values.insert(Var::File, "x".repeat(10_000));
    assert!(a.prepare(&cx).is_ok());
}

#[test]
fn a_remote_row_with_no_directory_or_an_empty_one_hides_the_action() {
    let a = def("name: top\nrun: top\n");
    for dir in [None, Some("")] {
        let mut cx = remote_row(Some("my-host"), "/x", &EVERYWHERE);
        cx.dir = dir.map(str::to_owned);
        assert_eq!(
            a.prepare(&cx),
            Err(Hidden::Missing(Var::Worktree)),
            "{dir:?}"
        );
        assert_eq!(a.check(&cx), Err(Hidden::Missing(Var::Worktree)), "{dir:?}");
        // The snapshot's worktree is enough.
        cx.values.insert(Var::Worktree, "/path/to/api".to_owned());
        assert!(a.prepare(&cx).is_ok(), "{dir:?}");
    }
}

#[test]
fn a_host_that_is_no_plain_name_hides_the_action_and_never_reaches_ssh() {
    let a = def("name: top\nrun: top\n");
    for host in ["-oProxyCommand=x", "a b", "h;id", "h\nid", "h$(id)"] {
        let cx = remote_row(Some(host), "/path/to/api", &EVERYWHERE);
        assert_eq!(cx.via, None, "{host:?} is never asked about");
        let err = a.prepare(&cx).expect_err(host);
        assert!(matches!(err, Hidden::Remote(_)), "{host:?}: {err}");
        assert!(a.check(&cx).is_err(), "{host:?} listed as hidden too");
    }
    let cx = remote_row(Some(""), "/path/to/api", &EVERYWHERE);
    assert_eq!(a.prepare(&cx), Err(Hidden::Missing(Var::Host)));
    let cx = remote_row(None, "/path/to/api", &EVERYWHERE);
    assert_eq!(a.prepare(&cx), Err(Hidden::Missing(Var::Host)));
    assert_eq!(a.check(&cx), Err(Hidden::Missing(Var::Host)));
    // A user@host the ssh config names is a plain word.
    let cx = remote_row(Some("user@my-host"), "/path/to/api", &EVERYWHERE);
    assert_eq!(a.prepare(&cx).expect("plain").argv[3], "user@my-host");
}

#[test]
fn an_unknown_host_or_what_needs_git_there_hides_a_remote_action() {
    let a = def("name: top\nrun: top\n");
    let nowhere = Hosts { rex: &[], ssh: &[] };
    let cx = remote_row(Some("my-host"), "/path/to/api", &nowhere);
    let err = a.prepare(&cx).expect_err("unknown host");
    assert!(
        err.to_string().contains("neither a Rex host nor a Host"),
        "{err}"
    );
    let cx = remote_row(Some("my-host"), "/path/to/api", &EVERYWHERE);
    for yaml in [
        "name: x\nrun: top\nwhen: {in: repo}\n",
        "name: x\nrun: top\nwhen: {remote: [github]}\n",
        "name: x\nrun: top\nwhen: {files: [Cargo.toml]}\n",
    ] {
        let err = def(yaml).prepare(&cx).expect_err(yaml);
        assert!(matches!(err, Hidden::Remote(_)), "{yaml}: {err}");
    }
    // Only the snapshot gives `{worktree}` and `{branch}`; `{repo}` and `{mr}` need
    // git there.
    for (yaml, var) in [
        ("name: x\nrun: lazygit -p {worktree}\n", Var::Worktree),
        ("name: x\nrun: git log {branch}\n", Var::Branch),
        ("name: x\nrun: gh repo view {repo}\n", Var::Repo),
        ("name: x\nrun: tuicr {mr}\n", Var::Mr),
    ] {
        assert_eq!(def(yaml).prepare(&cx), Err(Hidden::Missing(var)), "{yaml}");
    }
    let mut with = cx.clone();
    with.values.insert(Var::Branch, "feat/x".to_owned());
    assert!(
        def("name: x\nrun: git log {branch}\n")
            .prepare(&with)
            .is_ok()
    );
    // A NUL is still refused.
    with.values.insert(Var::Branch, "a\0b".to_owned());
    assert_eq!(
        def("name: x\nrun: git log {branch}\n").prepare(&with),
        Err(Hidden::Missing(Var::Branch))
    );
}

#[test]
fn a_rex_row_on_a_rex_host_opens_through_rex_and_any_other_row_through_ssh() {
    let facts = Hosts {
        rex: &["host-b"],
        ssh: &["host-b"],
    };
    let a = def("name: top\nrun: top\nopen: split\n");
    let mut cx = remote_row(Some("host-b"), "/path/to/api", &facts);
    assert!(matches!(cx.via, Some(Via::Ssh { .. })), "no Rex session");
    cx.rex = RexAt::of_ids(
        Some("session:host-b:rex/session:01"),
        Some("pane:host-b:rex/session:01/block:02"),
    );
    cx.probe(&facts, true);
    let rex = Via::Rex {
        server: "host-b".to_owned(),
        session: "session:01".to_owned(),
        block: Some("block:02".to_owned()),
    };
    assert_eq!(cx.via, Some(rex.clone()));
    let p = a.prepare(&cx).expect("through Rex");
    assert_eq!(
        p.argv,
        ["sh", "-c", "top"],
        "argv goes as JSON, no remote shell"
    );
    assert_eq!(p.cwd.as_deref(), Some("/path/to/api"));
    assert_eq!(p.via, Some(rex));
    assert_eq!(p.open, Open::Split);
    // Rex does not know the host: ssh, when the ssh config does.
    let ssh_only = Hosts {
        rex: &[],
        ssh: &["host-b"],
    };
    cx.probe(&ssh_only, true);
    assert!(matches!(cx.via, Some(Via::Ssh { .. })));
}

#[test]
fn rex_sessions_and_blocks_are_read_from_item_ids() {
    let at = |host: &str, session: &str, block: Option<&str>| {
        Some(RexAt {
            host: host.to_owned(),
            session: session.to_owned(),
            block: block.map(str::to_owned),
        })
    };
    assert_eq!(
        RexAt::of_ids(Some("session:h:rex/session:1"), None),
        at("h", "session:1", None)
    );
    assert_eq!(
        RexAt::of_ids(
            Some("session:h:rex/session:1"),
            Some("pane:h:rex/session:1/block:2")
        ),
        at("h", "session:1", Some("block:2"))
    );
    // A session id with a `/` in it: the session id says where it ends.
    assert_eq!(
        RexAt::of_ids(Some("session:h:rex/a/b"), Some("pane:h:rex/a/b/block:2")),
        at("h", "a/b", Some("block:2"))
    );
    assert_eq!(
        RexAt::of_ids(None, Some("pane:h:rex/a/b/block:2")),
        at("h", "a/b", Some("block:2"))
    );
    // A pane of another host or session is not this session's block.
    assert_eq!(
        RexAt::of_ids(Some("session:h:rex/s1"), Some("pane:g:rex/s1/block:2")),
        at("h", "s1", None)
    );
    assert_eq!(
        RexAt::of_ids(Some("session:h:rex/s1"), Some("pane:h:rex/s2/block:2")),
        at("h", "s1", None)
    );
    assert_eq!(
        RexAt::of_ids(Some("session:h:tmux/api"), Some("pane:h:%3")),
        None
    );
    assert_eq!(
        RexAt::of_ids(Some("pane:h:rex/s1"), None),
        None,
        "wrong kind"
    );
    assert_eq!(RexAt::of_ids(None, None), None);
}

#[test]
fn rex_ids_of_another_host_hide_the_action() {
    let facts = Hosts {
        rex: &["host-b"],
        ssh: &["host-b"],
    };
    let mut cx = remote_row(Some("host-b"), "/path/to/api", &facts);
    cx.rex = RexAt::of_ids(Some("session:host-z:rex/s1"), None);
    cx.probe(&facts, true);
    assert_eq!(cx.via, None);
    let err = def("name: top\nrun: top\n")
        .prepare(&cx)
        .expect_err("hidden");
    assert!(err.to_string().contains("host-z"), "{err}");
}

/// Whether `shell` is on PATH.
#[cfg(unix)]
fn on_path(shell: &str) -> bool {
    std::process::Command::new(shell)
        .args(["-c", "true"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(unix)]
#[test]
fn hostile_values_reach_the_far_side_of_ssh_as_themselves_in_every_login_shell() {
    let root = scratch("ssh-hostile").canonicalize().expect("scratch dir");
    // The directory the script changes to on the host: spaces and quotes in it.
    let dir = root.join("a dir 'with' \"quotes\" $(x)");
    std::fs::create_dir_all(&dir).expect("dir");
    let dir_s = dir.to_str().expect("utf-8").to_owned();
    let p = root.join("P");
    let p = p.to_str().expect("utf-8 path");
    let out = root.join("out");
    let hostile = [
        format!("$(touch {p})"),
        format!("`touch {p}`"),
        format!("'; touch {p}; '"),
        format!("\"; touch {p}; \""),
        format!("x; touch {p}"),
        format!("x\ntouch {p}"),
        format!("a\ntouch {p}\n"),
        format!("!!; touch {p}"),
        "trailing\n\n".to_owned(),
        "back\\slash".to_owned(),
        "two\\\\".to_owned(),
        "\\\\'".to_owned(),
        "*".to_owned(),
        "--flag".to_owned(),
        "-n".to_owned(),
        "ünïcødé ✓".to_owned(),
        "$HOME %s {} #".to_owned(),
    ];
    let a = def("name: x\nrun: 'printf %s \"$TDE_FILE\" > \"$OUT\"'\n");
    let shells: Vec<&str> = ["sh", "bash", "zsh", "fish", "csh", "tcsh"]
        .into_iter()
        .filter(|s| on_path(s))
        .collect();
    assert!(shells.contains(&"sh"));
    for h in &hostile {
        let mut cx = remote_row(Some("my-host"), &dir_s, &EVERYWHERE);
        cx.values.insert(Var::File, h.clone());
        let prepared = a.prepare(&cx).expect("over ssh");
        // ssh hands its one command word to the login shell on the host. Nothing
        // in it any of them reads specially: no newline, no `!`, no quote but the
        // decoder's own two.
        let word = &prepared.argv[4];
        assert!(!word.contains(['\n', '!']), "{word}");
        assert_eq!(word.matches('\'').count(), 2, "{word}");
        for shell in &shells {
            let _ = std::fs::remove_file(&out);
            let status = std::process::Command::new(shell)
                .args(["-c", word])
                .env("OUT", &out)
                .current_dir(&root)
                .status()
                .expect("shell runs");
            assert!(status.success(), "{shell}: {h:?}: {word}");
            let got = std::fs::read(&out).expect("written");
            assert_eq!(got, h.as_bytes(), "{shell}: {h:?} came back as itself");
            assert!(!std::path::Path::new(p).exists(), "{shell}: {h:?} ran");
        }
    }
    // The directory the script changed to is the row's, spaces and quotes and all.
    let a = def("name: x\nrun: 'pwd > \"$OUT\"'\n");
    let cx = remote_row(Some("my-host"), &dir_s, &EVERYWHERE);
    let word = a.prepare(&cx).expect("over ssh").argv[4].clone();
    for shell in &shells {
        let status = std::process::Command::new(shell)
            .args(["-c", &word])
            .env("OUT", &out)
            .current_dir(&root)
            .status()
            .expect("shell runs");
        assert!(status.success(), "{shell}");
        let got = std::fs::read_to_string(&out).expect("written");
        assert_eq!(got.trim_end_matches('\n'), dir_s, "{shell}");
    }
    // A directory that is not there stops it before the command runs.
    let cx = remote_row(Some("my-host"), &format!("{dir_s}/gone"), &EVERYWHERE);
    let a = def(&format!("name: x\nrun: touch {p}\n"));
    let word = a.prepare(&cx).expect("over ssh").argv[4].clone();
    let status = std::process::Command::new("sh")
        .args(["-c", &word])
        .current_dir(&root)
        .stderr(std::process::Stdio::null())
        .status()
        .expect("sh runs");
    assert!(!status.success());
    assert!(!std::path::Path::new(p).exists(), "nothing ran");
    let _ = std::fs::remove_dir_all(&root);
}
