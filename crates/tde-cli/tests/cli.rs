//! End-to-end tests of the `tde` binary.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

fn tde(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tde"))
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
    let o = tde(&["portal"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("not implemented yet"), "{}", stderr(&o));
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
    let o = Command::new(env!("CARGO_BIN_EXE_tde"))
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
    let mut colors = Vec::new();
    for i in 0..16 {
        // Every ANSI color the same mid grey: muted on selected is 1:1.
        colors.push(format!("\"color{i}\": \"#808080\""));
    }
    let json = format!(
        r##"{{"special": {{"background": "#000000", "foreground": "#ffffff"}}, "colors": {{{}}}}}"##,
        colors.join(",")
    );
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
