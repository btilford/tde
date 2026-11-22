//! End-to-end tests of the `tde` binary.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

/// Variables that place a process inside a multiplexer. Every test runs tde without
/// them, so no test reaches a user's tmux, Rex or zellij.
const MUX_VARS: [&str; 8] = [
    "TMUX",
    "TMUX_PANE",
    "REX_SESSION",
    "REX_BLOCK",
    "REX_SERVER",
    "ZELLIJ",
    "ZELLIJ_SESSION_NAME",
    "ZELLIJ_PANE_ID",
];

/// The tde binary, outside any multiplexer.
fn bin() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tde"));
    for v in MUX_VARS {
        cmd.env_remove(v);
    }
    cmd
}

fn tde(args: &[&str]) -> Output {
    bin()
        .args(args)
        .env_remove("TDE_CONFIG")
        .output()
        .expect("run tde")
}

/// A fresh directory under Cargo's per-target scratch space.
fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
fn version_prints_the_lowercase_name() {
    let o = tde(&["--version"]);
    assert!(o.status.success());
    assert!(stdout(&o).starts_with("tde "), "{}", stdout(&o));
}

#[test]
fn every_planned_subcommand_exists() {
    for cmd in [
        "portal", "p", "hook", "setup", "host", "bookmark", "keys", "theme", "snapshot", "config",
    ] {
        let o = tde(&[cmd, "--help"]);
        assert!(o.status.success(), "{cmd}: {}", stderr(&o));
    }
}

#[test]
fn stubs_say_not_implemented_and_fail() {
    let o = tde(&["hook"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("not implemented yet"), "{}", stderr(&o));
}

/// The portal is full screen: with no terminal it says so and exits, rather than
/// waiting on a tty it cannot draw to.
#[test]
fn portal_without_a_terminal_fails_fast() {
    let dir = scratch("portal-no-tty");
    let p = dir.join("config.yaml");
    let p = p.to_str().expect("utf-8 path");
    for cmd in ["portal", "p"] {
        let o = tde(&["--config", p, cmd, "--fake"]);
        assert!(!o.status.success(), "{cmd}");
        assert!(
            stderr(&o).contains("needs a terminal"),
            "{cmd}: {}",
            stderr(&o)
        );
    }
}

#[test]
fn config_schema_is_json_and_strict() {
    let o = tde(&["config", "schema"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let schema: serde_json::Value = serde_json::from_slice(&o.stdout).expect("json");
    assert_eq!(schema["additionalProperties"], false);
    assert!(schema["properties"]["icons"].is_object());
}

#[test]
fn missing_config_is_defaults_and_is_never_created() {
    let dir = scratch("missing-config");
    let path = dir.join("tde/config.yaml");
    let p = path.to_str().expect("utf-8 path");
    for args in [
        &["--config", p, "config", "check"][..],
        &["--config", p, "theme"],
        &["--config", p, "theme", "--check"],
    ] {
        let o = tde(args);
        assert!(o.status.success(), "{args:?}: {}", stderr(&o));
    }
    assert!(!path.exists(), "tde wrote its config file");
    assert!(!dir.join("tde").exists(), "tde created its config dir");
}

#[cfg(unix)]
#[test]
fn default_path_follows_xdg_config_home() {
    let dir = scratch("xdg");
    let o = bin()
        .args(["config", "path"])
        .env_remove("TDE_CONFIG")
        .env("XDG_CONFIG_HOME", &dir)
        .output()
        .expect("run tde");
    assert_eq!(
        stdout(&o).trim_end(),
        dir.join("tde/config.yaml").display().to_string()
    );
}

#[test]
fn bad_key_reports_line_and_column() {
    let dir = scratch("bad-key");
    let path = dir.join("config.yaml");
    fs::write(&path, "icons: nerd\ntheme:\n  accnet: red\n").expect("write");
    let o = tde(&["--config", path.to_str().expect("utf-8"), "config", "check"]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("config.yaml:3:3: unknown field `accnet`"),
        "{}",
        stderr(&o)
    );
}

#[test]
fn theme_check_fails_on_low_contrast_and_passes_by_default() {
    let dir = scratch("theme-check");
    let path = dir.join("config.yaml");
    fs::write(&path, "theme:\n  bg:\n    selected: white\n").expect("write");
    let o = tde(&[
        "--config",
        path.to_str().expect("utf-8"),
        "theme",
        "--check",
    ]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("text.muted on bg.selected"),
        "{}",
        stderr(&o)
    );

    let o = tde(&[
        "--config",
        dir.join("none.yaml").to_str().expect("utf-8"),
        "theme",
        "--check",
    ]);
    assert!(o.status.success(), "{}", stderr(&o));
}

#[test]
fn theme_check_uses_a_wallust_palette() {
    let dir = scratch("wallust");
    let json = flat_palette();
    let palette = dir.join("colors.json");
    fs::write(&palette, json).expect("write");
    let o = tde(&[
        "--config",
        dir.join("none.yaml").to_str().expect("utf-8"),
        "theme",
        "--check",
        "--palette",
        palette.to_str().expect("utf-8"),
    ]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("1.00:1"), "{}", stderr(&o));
}

#[test]
fn theme_lists_icons_for_the_configured_set() {
    let dir = scratch("icons");
    let path = dir.join("config.yaml");
    fs::write(&path, "icons: ascii\n").expect("write");
    let o = tde(&["--config", path.to_str().expect("utf-8"), "theme"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    assert!(out.contains("icons: ascii"), "{out}");
    assert!(out.contains("  ? blocked"), "{out}");
}

/// A wallust colors.json where every ANSI color is the same mid grey, so
/// text.muted on bg.selected is 1:1 and `tde theme --check` must fail with it.
fn flat_palette() -> String {
    let colors: Vec<_> = (0..16)
        .map(|i| format!("\"color{i}\": \"#808080\""))
        .collect();
    format!(
        r##"{{"special": {{"background": "#000000", "foreground": "#ffffff"}}, "colors": {{{}}}}}"##,
        colors.join(",")
    )
}

#[test]
fn theme_palette_is_relative_to_the_config_file_not_the_cwd() {
    let dir = scratch("palette-relative");
    fs::create_dir_all(dir.join("conf/wal")).expect("mkdir");
    fs::write(dir.join("conf/wal/colors.json"), flat_palette()).expect("write");
    let config = dir.join("conf/config.yaml");
    fs::write(&config, "theme:\n  palette: wal/colors.json\n").expect("write");
    let o = bin()
        .args([
            "--config",
            config.to_str().expect("utf-8"),
            "theme",
            "--check",
        ])
        .env_remove("TDE_CONFIG")
        .current_dir(&dir)
        .output()
        .expect("run tde");
    assert!(!o.status.success(), "palette was not read");
    assert!(stderr(&o).contains("1.00:1"), "{}", stderr(&o));
}

#[cfg(unix)]
#[test]
fn theme_palette_expands_tilde() {
    let dir = scratch("palette-tilde");
    fs::create_dir_all(dir.join("home/.cache/wal")).expect("mkdir");
    fs::write(dir.join("home/.cache/wal/colors.json"), flat_palette()).expect("write");
    let config = dir.join("config.yaml");
    fs::write(&config, "theme:\n  palette: ~/.cache/wal/colors.json\n").expect("write");
    let o = bin()
        .args([
            "--config",
            config.to_str().expect("utf-8"),
            "theme",
            "--check",
        ])
        .env_remove("TDE_CONFIG")
        .env("HOME", dir.join("home"))
        .output()
        .expect("run tde");
    assert!(!o.status.success(), "palette was not read");
    assert!(stderr(&o).contains("1.00:1"), "{}", stderr(&o));
}

#[test]
fn schema_and_stubs_do_not_resolve_the_config_path() {
    // With no HOME and no XDG_CONFIG_HOME the default path may be unresolvable;
    // commands that do not read the config must not care.
    let o = bin()
        .args(["config", "schema"])
        .env_remove("TDE_CONFIG")
        .env_remove("HOME")
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("run tde");
    assert!(o.status.success(), "{}", stderr(&o));
}

fn snapshot_json(args: &[&str]) -> serde_json::Value {
    let o = tde(args);
    assert!(o.status.success(), "{}", stderr(&o));
    serde_json::from_slice(&o.stdout).expect("json")
}

#[test]
fn snapshot_json_reports_this_machine_as_one_local_host() {
    // `default_mux: none` and no multiplexer variables: the real snapshot path, with
    // no multiplexer, so the test never lists a user's sessions.
    let dir = scratch("snapshot-no-mux");
    let config = dir.join("config.yaml");
    fs::write(&config, "default_mux: none\n").expect("write config");
    let s = snapshot_json(&[
        "--config",
        config.to_str().expect("utf-8"),
        "snapshot",
        "--json",
    ]);
    assert_eq!(s["version"], 1);
    let items = s["items"].as_array().expect("items");
    let hosts: Vec<_> = items.iter().filter(|i| i["kind"] == "host").collect();
    assert_eq!(hosts.len(), 1, "{s}");
    assert_eq!(hosts[0]["local"], true);
    assert_eq!(items.len(), 1, "only the host: {s}");
    for item in items {
        assert!(item["host"].is_string(), "{item}");
        assert!(item["profile"].is_string(), "{item}");
    }
}

#[test]
fn snapshot_personal_view_of_the_sample_data_has_no_work_item() {
    let all = snapshot_json(&["snapshot", "--json", "--fake"]);
    let all = all["items"].as_array().expect("items");
    assert!(all.iter().any(|i| i["profile"] == "work"));

    let personal = snapshot_json(&["snapshot", "--json", "--fake", "--profile", "personal"]);
    let personal = personal["items"].as_array().expect("items");
    assert!(!personal.is_empty());
    assert!(personal.iter().all(|i| i["profile"] == "personal"));
}

#[test]
fn snapshot_schema_matches_the_committed_file() {
    let o = tde(&["snapshot", "--schema"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let committed = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../schema/snapshot.schema.json"
    ))
    .expect("committed schema");
    assert_eq!(stdout(&o), committed);
}

#[test]
fn config_schema_matches_the_committed_file() {
    let o = tde(&["config", "schema"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let committed = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../schema/config.schema.json"
    ))
    .expect("committed schema");
    assert_eq!(stdout(&o), committed);
}

#[test]
fn config_show_merges_drop_ins_and_names_origins() {
    let dir = scratch("config-show");
    fs::create_dir_all(dir.join("config.d")).expect("config.d");
    let main = dir.join("config.yaml");
    fs::write(&main, "icons: ascii\n").expect("write");
    fs::write(
        dir.join("config.d/10-accent.yaml"),
        "theme:\n  accent: green\n",
    )
    .expect("write");
    let p = main.to_str().expect("utf-8");

    let o = tde(&["--config", p, "config", "show"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).contains("icons: \"ascii\""), "{}", stdout(&o));
    assert!(stdout(&o).contains("accent: \"green\""), "{}", stdout(&o));
    assert!(!stdout(&o).contains('#'), "{}", stdout(&o));

    let o = tde(&["--config", p, "config", "show", "--origin"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    assert!(
        out.lines()
            .any(|l| l.contains("icons") && l.ends_with("config.yaml")),
        "{out}"
    );
    assert!(
        out.lines()
            .any(|l| l.contains("accent") && l.ends_with("10-accent.yaml")),
        "{out}"
    );
}

fn tde_with(config: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tde"))
        .arg("--config")
        .arg(config)
        .args(args)
        .env_remove("TDE_CONFIG")
        .output()
        .expect("run tde")
}

#[test]
fn keys_lists_every_action_with_its_keys() {
    let dir = scratch("keys-list");
    let o = tde_with(&dir.join("config.yaml"), &["keys"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    let line = |name: &str| {
        out.lines()
            .find(|l| l.starts_with(&format!("{name} ")))
            .unwrap_or_else(|| panic!("no {name} in\n{out}"))
            .to_owned()
    };
    assert!(line("tde:actions").contains("C-k"));
    assert!(line("tde:kill").contains(" x "));
    assert!(line("tde:top").contains("g g"));
    assert!(out.contains("prefix C-b is never bound"));
}

#[test]
fn keys_follow_the_config_and_refuse_the_prefix() {
    let dir = scratch("keys-config");
    let p = dir.join("config.yaml");
    fs::write(
        &p,
        "keys:\n  preset: fzf\n  normal:\n    \"d d\": tde:kill\n    x: none\n",
    )
    .expect("write");
    let out = stdout(&tde_with(&p, &["keys"]));
    let kill = out
        .lines()
        .find(|l| l.starts_with("tde:kill "))
        .expect("kill");
    assert!(kill.contains("d d") && !kill.contains(" x "), "{kill}");
    assert!(
        out.lines()
            .any(|l| l.starts_with("tde:mode-sessions ") && l.contains("C-s"))
    );

    fs::write(&p, "keys:\n  normal:\n    \"C-b k\": tde:kill\n").expect("write");
    let o = tde_with(&p, &["keys"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("multiplexer prefix"), "{}", stderr(&o));
}

#[test]
fn keys_check_lists_collisions_from_bind_files_in_config_or_flags() {
    let dir = scratch("keys-check");
    let tmux = dir.join("tmux.conf");
    fs::write(
        &tmux,
        "# fixture\nbind-key -n C-k select-pane -U\nbind c new-window\n",
    )
    .expect("write");
    let rex = dir.join("keys.lua");
    fs::write(
        &rex,
        "rex.bind(\"ctrl+b>c\", \"client.tab.new\")\nrex.bind(\"alt+r\", \"reload\")\n",
    )
    .expect("write");
    let p = dir.join("config.yaml");
    fs::write(&p, "keys:\n  tmux: tmux.conf\n").expect("write");

    let o = tde_with(&p, &["keys", "--check"]);
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    let out = stdout(&o);
    assert!(
        out.contains("tde:actions") && out.contains("tmux.conf:2"),
        "{out}"
    );
    assert!(out.contains("1 collision"), "{out}");

    let o = tde_with(
        &dir.join("none.yaml"),
        &["keys", "--check", "--rex", rex.to_str().expect("utf-8")],
    );
    assert!(o.status.success(), "{}", stdout(&o));
    assert!(stdout(&o).contains("no collisions"));

    let o = tde_with(&dir.join("none.yaml"), &["keys", "--check"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("no bind files"));
    // tde only reads bind files.
    assert_eq!(
        fs::read_to_string(&tmux).expect("read"),
        "# fixture\nbind-key -n C-k select-pane -U\nbind c new-window\n"
    );
}

#[test]
fn config_check_names_the_bad_drop_in() {
    let dir = scratch("config-bad-drop-in");
    fs::create_dir_all(dir.join("config.d")).expect("config.d");
    fs::write(dir.join("config.d/20-bad.yaml"), "icons: nerd\nbogus: 1\n").expect("write");
    let main = dir.join("config.yaml");
    let o = tde(&["--config", main.to_str().expect("utf-8"), "config", "check"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("20-bad.yaml:2:1"), "{}", stderr(&o));
}

#[test]
fn keys_export_prints_bind_lines_for_each_mux() {
    let dir = scratch("keys-export");
    let p = dir.join("config.yaml");
    let tmux = stdout(&tde_with(&p, &["keys", "export", "tmux"]));
    assert!(tmux.contains("bind-key C-s display-popup -E"), "{tmux}");
    let rex = stdout(&tde_with(&p, &["keys", "export", "rex"]));
    assert!(
        rex.contains("rex.bind(\"ctrl+b>ctrl+s\", \"tde_portal\")"),
        "{rex}"
    );
    fs::write(&p, "keys:\n  launch: [\"M-p\"]\n").expect("write");
    let tmux = stdout(&tde_with(&p, &["keys", "export", "tmux"]));
    assert!(
        tmux.contains("bind-key M-p ") && !tmux.contains("C-s"),
        "{tmux}"
    );
    assert!(!dir.join("tmux.conf").exists() && !dir.join("keys.lua").exists());
}

#[test]
fn portal_json_needs_multi() {
    let o = tde(&["portal", "--json"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("--multi"), "{}", stderr(&o));
}
