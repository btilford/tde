//! End-to-end tests of the `tde` binary.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;

/// Variables that place a process inside a multiplexer, or point it at one's
/// server or socket directory. No test spawn inherits them ([`spawn`]), so no test
/// reaches a user's tmux, Rex or zellij; a test that needs one names its own
/// private server after this.
const MUX_VARS: [&str; 10] = [
    "TMUX",
    "TMUX_PANE",
    "TMUX_TMPDIR",
    "REX_SESSION",
    "REX_CLIENT",
    "REX_BLOCK",
    "REX_SERVER",
    "ZELLIJ",
    "ZELLIJ_SESSION_NAME",
    "ZELLIJ_PANE_ID",
];

/// The one place a test spawns a process (tde, tmux, rex, git, a shell): `program`
/// with every [`MUX_VARS`] variable removed. Every spawn in this file starts here,
/// and tde through [`bin`], which adds a scratch HOME.
fn spawn(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(program);
    for v in MUX_VARS {
        cmd.env_remove(v);
    }
    // The terminal's colors (`theme.background: auto` reads them): never the
    // terminal the tests run in. A test that needs one sets it after this.
    cmd.env_remove("COLORFGBG");
    // And what the terminal draws (`theme.preset: auto` is tde's palette at truecolor):
    // never the terminal the tests run in, so a test is 256 colors unless it says.
    cmd.env_remove("COLORTERM");
    // A daemon's socket, set in a pane a `nav.every_window` daemon opened: a test
    // that sets its own state directory must never reach that daemon.
    cmd.env_remove("TDE_SOCKET");
    // Surfaces read panes from a running `tde daemon`, found under
    // `$XDG_RUNTIME_DIR`: never the user's, also for a tde started inside a private
    // tmux server, which passes its own environment on. No daemon runs here.
    static EMPTY_RUN: OnceLock<PathBuf> = OnceLock::new();
    let run = EMPTY_RUN.get_or_init(|| {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("empty-run");
        fs::create_dir_all(&dir).expect("create empty runtime dir");
        dir
    });
    cmd.env("XDG_RUNTIME_DIR", run);
    // A surface starts a daemon when none answers: never in a test.
    cmd.env("TDE_DAEMON_AUTOSTART", "0");
    // A tmux server passes the environment of the client that started it to every
    // pane, and some panes run tde (a nav, a status line): never on the user's
    // home, config or state (`tde.db`, the event log). Commands that start tde
    // themselves set their own on top of these.
    if Path::new(cmd.get_program()).file_name() == Some(std::ffi::OsStr::new("tmux")) {
        let home = tmux_home();
        cmd.env("HOME", home)
            .env("TDE_STATE_DIR", home.join("state"))
            .env("XDG_CONFIG_HOME", home.join("config"))
            .env("XDG_STATE_HOME", home.join("xdg-state"))
            .env("XDG_DATA_HOME", home.join("data"));
    }
    cmd
}

/// The scratch home of every private tmux server's panes ([`spawn`]): one
/// directory, created once and never deleted, since tests run in parallel.
fn tmux_home() -> &'static Path {
    static HOME: OnceLock<PathBuf> = OnceLock::new();
    HOME.get_or_init(|| {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("tmux-home");
        for sub in ["state", "config", "xdg-state", "data"] {
            fs::create_dir_all(dir.join(sub)).expect("create tmux scratch home");
        }
        dir
    })
}

/// The tde binary, outside any multiplexer, with an empty scratch HOME.
fn bin() -> Command {
    let mut cmd = spawn(env!("CARGO_BIN_EXE_tde"));
    // `tde theme` looks for a wallust palette in the XDG cache; never the user's. One
    // empty directory, created once and never deleted: tests run in parallel.
    static EMPTY_CACHE: OnceLock<PathBuf> = OnceLock::new();
    let cache = EMPTY_CACHE.get_or_init(|| {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("xdg-cache");
        fs::create_dir_all(&dir).expect("create empty cache dir");
        dir
    });
    cmd.env("XDG_CACHE_HOME", cache);
    // Agents keep their conversations under HOME and XDG_DATA_HOME, which the
    // snapshot and portal read: give every test an empty one, never the user's. A
    // test that needs its own HOME sets it after this.
    static EMPTY_HOME: OnceLock<PathBuf> = OnceLock::new();
    let home = EMPTY_HOME.get_or_init(|| {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("empty-home");
        fs::create_dir_all(dir.join("tmux")).expect("create empty home");
        dir
    });
    cmd.env("HOME", home);
    // With no `$TMUX`, tmux finds its default server under `$TMUX_TMPDIR`, else
    // `/tmp`: the user's own. An empty directory has no server, so a test that names
    // no private one reads nothing.
    cmd.env("TMUX_TMPDIR", home.join("tmux"));
    cmd.env("XDG_DATA_HOME", home.join(".local").join("share"));
    // Project sources read the sesh config and zoxide's database: never the user's.
    cmd.env("XDG_CONFIG_HOME", home.join(".config"));
    cmd.env(
        "_ZO_DATA_DIR",
        home.join(".local").join("share").join("zoxide"),
    );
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
        "portal",
        "p",
        "hook",
        "setup",
        "shell",
        "host",
        "bookmark",
        "keys",
        "theme",
        "snapshot",
        "config",
        "configure",
        "context",
        "nav",
        "new",
        "cd",
        "status",
        "layout",
        "run",
    ] {
        let o = tde(&[cmd, "--help"]);
        assert!(o.status.success(), "{cmd}: {}", stderr(&o));
    }
}

/// `tde host list` names this machine, then the configured hosts; `import ssh`
/// prints what an ssh config has and the config lacks, and writes nothing.
#[test]
fn host_list_and_import_ssh_read_the_config_and_an_ssh_config() {
    let dir = scratch("host");
    let cfg = dir.join("config.yaml");
    let ssh = dir.join("ssh_config");
    std::fs::write(
        &cfg,
        "hosts:\n  vps: {ssh: 'me@vps.example.com', profile: vps}\n  nas: {}\n",
    )
    .expect("write config");
    std::fs::write(
        &ssh,
        "Host nas build\n  User me\nHost *\n  ForwardAgent no\n",
    )
    .expect("write ssh config");
    let (c, s) = (
        cfg.to_str().expect("utf-8 path"),
        ssh.to_str().expect("utf-8 path"),
    );

    let o = tde(&["--config", c, "host", "list"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    assert!(out.contains("this machine"), "{out}");
    assert!(out.contains("ssh me@vps.example.com  [vps]"), "{out}");

    let o = tde(&["--config", c, "host", "list", "--json"]);
    let v: serde_json::Value = serde_json::from_str(&stdout(&o)).expect("json");
    assert_eq!(v["hosts"][0]["local"], true);
    assert_eq!(v["hosts"].as_array().expect("rows").len(), 3);

    let o = tde(&["--config", c, "host", "import", "ssh", "--file", s]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(stdout(&o), "hosts:\n  'build': {}\n");
    // Nothing was written to the config.
    assert!(
        std::fs::read_to_string(&cfg)
            .expect("read")
            .contains("nas: {}")
    );

    let o = tde(&[
        "--config",
        c,
        "host",
        "import",
        "ssh",
        "--file",
        "/no/such/file",
    ]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("is not a file"), "{}", stderr(&o));
}

/// `tde observe --host <name>` asks ssh for the configured `ssh:` target, not the name.
#[test]
#[cfg(unix)]
fn observe_reaches_a_configured_host_by_its_ssh_target() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("host-observe");
    let cfg = dir.join("config.yaml");
    std::fs::write(&cfg, "hosts:\n  vps: {ssh: 'me@vps.example.com'}\n").expect("write");
    // A stand-in ssh that records its arguments and fails as ssh does for no route.
    let bin_dir = dir.join("bin");
    std::fs::create_dir_all(&bin_dir).expect("bin dir");
    let log = dir.join("ssh.args");
    let ssh = bin_dir.join("ssh");
    std::fs::write(
        &ssh,
        format!("#!/bin/sh\necho \"$@\" > '{}'\nexit 255\n", log.display()),
    )
    .expect("write ssh");
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let path = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let state = dir.join("state");
    let o = bin()
        .args(["--config", cfg.to_str().expect("utf-8 path")])
        .args(["observe", "api", "--host", "vps", "--print"])
        .env("PATH", path)
        .env("TDE_STATE_DIR", &state)
        .env_remove("TDE_CONFIG")
        .output()
        .expect("run tde");
    let args = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(
        args.contains("me@vps.example.com"),
        "{args}\n{}",
        stderr(&o)
    );
    assert!(!args.contains(" vps "), "{args}");
}

/// `tde host refresh` asks ssh for `tde snapshot --json` on the configured target,
/// keeps the answer under the state directory, and reports a host that fails.
#[test]
#[cfg(unix)]
fn host_refresh_keeps_a_hosts_snapshot_and_reports_a_down_one() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("host-refresh");
    let cfg = dir.join("config.yaml");
    std::fs::write(
        &cfg,
        "hosts:\n  vps: {ssh: 'me@vps.example.com'}\n  nas: {}\n",
    )
    .expect("write");
    // A stand-in ssh: the vps answers with a snapshot, every other host is unreachable.
    let bin_dir = dir.join("bin");
    std::fs::create_dir_all(&bin_dir).expect("bin dir");
    let ssh = bin_dir.join("ssh");
    let snap = r#"{"version":1,"items":[{"id":"host:vps","name":"vps","host":"vps","profile":"personal","kind":"host","local":false}]}"#;
    std::fs::write(
        &ssh,
        format!(
            "#!/bin/sh\ncase \"$*\" in\n*me@vps.example.com*) echo '{snap}' ;;\n*) echo 'ssh: connect to host nas port 22: Connection refused' >&2; exit 255 ;;\nesac\n"
        ),
    )
    .expect("write ssh");
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let path = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let state = dir.join("state");
    let o = bin()
        .args(["--config", cfg.to_str().expect("utf-8 path")])
        .args(["host", "refresh"])
        .env("PATH", path)
        .env("TDE_STATE_DIR", &state)
        .env_remove("TDE_CONFIG")
        .output()
        .expect("run tde");
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(o.status.success(), "{out}\n{}", stderr(&o));
    assert!(
        out.contains("nas") && out.contains("down  ssh: connect to host nas"),
        "{out}"
    );
    assert!(
        out.contains("vps") && out.contains("up    1 items via tde"),
        "{out}"
    );
    let kept: Vec<_> = std::fs::read_dir(state.join("remote"))
        .expect("remote dir")
        .collect();
    assert_eq!(kept.len(), 1, "only the host that answered is kept");
}

/// `tde host refresh` has ssh keep one connection per host, in a private directory
/// under the state directory: the options come before `--`, and nothing is asked of
/// ssh about it when the state directory cannot hold a socket.
#[test]
#[cfg(unix)]
fn host_refresh_has_ssh_keep_one_connection_per_host_in_a_private_directory() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("host-reuse");
    let cfg = dir.join("config.yaml");
    std::fs::write(&cfg, "hosts:\n  vps: {ssh: 'me@vps.example.com'}\n").expect("write");
    let bin_dir = dir.join("bin");
    std::fs::create_dir_all(&bin_dir).expect("bin dir");
    let log = dir.join("ssh.args");
    let ssh = bin_dir.join("ssh");
    std::fs::write(
        &ssh,
        format!(
            "#!/bin/sh\necho \"$@\" >> '{}'\necho 'ssh: connect to host vps port 22: Connection refused' >&2\nexit 255\n",
            log.display()
        ),
    )
    .expect("write ssh");
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let path = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    // A short state directory: a socket's path may not pass 104 characters.
    let state = std::path::PathBuf::from(format!("/tmp/tde-r{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&state);
    std::fs::create_dir_all(&state).expect("state");
    std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700)).expect("chmod");
    let run = |state: &std::path::Path| {
        bin()
            .args(["--config", cfg.to_str().expect("utf-8 path")])
            .args(["host", "refresh"])
            .env("PATH", &path)
            .env("TDE_STATE_DIR", state)
            .env_remove("TDE_CONFIG")
            .output()
            .expect("run tde")
    };
    let o = run(&state);
    assert!(o.status.success(), "{}", stderr(&o));
    let args = std::fs::read_to_string(&log).unwrap_or_default();
    let expect = format!(
        "-o ControlMaster=auto -o ControlPersist=60 -o ControlPath={}/ssh/%C -- me@vps.example.com",
        state.display()
    );
    assert!(args.contains(&expect), "{args}");
    let mode = std::fs::metadata(state.join("ssh"))
        .expect("made")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o700);
    let _ = std::fs::remove_dir_all(&state);
    // A state directory too long for a socket: ssh is not asked to keep anything.
    std::fs::remove_file(&log).expect("fresh log");
    let long = dir.join("s".repeat(70));
    std::fs::create_dir_all(&long).expect("long");
    let _ = run(&long);
    let args = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(!args.is_empty() && !args.contains("Control"), "{args}");
}

/// `tde host install` puts this binary on a host like this machine through a
/// stand-in `ssh` and `scp`, in order, and refuses a host of another kind and a name
/// ssh could read as an option, without sending anything.
#[test]
#[cfg(unix)]
fn host_install_copies_this_binary_to_a_host_like_this_one_and_refuses_others() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("host-install");
    let cfg = dir.join("config.yaml");
    std::fs::write(&cfg, "hosts:\n  vps: {ssh: 'me@vps.example.com'}\n").expect("write");
    let bin_dir = dir.join("bin");
    std::fs::create_dir_all(&bin_dir).expect("bin dir");
    let log = dir.join("calls.log");
    let version = format!("tde {}", env!("CARGO_PKG_VERSION"));
    // The ssh stand-in answers as a host that is this machine and has no tde yet; the
    // scp stand-in only records what it was asked to copy.
    let write = |name: &str, body: String| {
        let path = bin_dir.join(name);
        std::fs::write(&path, body).expect("write stand-in");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    };
    write(
        "ssh",
        format!(
            "#!/bin/sh\nfor last; do :; done\necho \"ssh $last\" >> '{log}'\ncase \"$last\" in\n\
             'uname -sm') echo \"$FAKE_UNAME\" ;;\n\
             '.local/bin/tde --version') echo 'tde: not found' >&2; exit 127 ;;\n\
             '.local/bin/tde.new --version'|'tde --version') echo '{version}' ;;\nesac\n",
            log = log.display()
        ),
    );
    write(
        "scp",
        format!("#!/bin/sh\necho \"scp $*\" >> '{}'\n", log.display()),
    );
    let path = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let here = String::from_utf8_lossy(
        &std::process::Command::new("uname")
            .arg("-sm")
            .output()
            .expect("uname")
            .stdout,
    )
    .trim()
    .to_owned();
    let state = dir.join("state");
    let run = |host: &str, uname: &str| {
        bin()
            .args(["--config", cfg.to_str().expect("utf-8 path")])
            .args(["host", "install", "--", host])
            .env("PATH", &path)
            .env("FAKE_UNAME", uname)
            .env("TDE_STATE_DIR", &state)
            .env_remove("TDE_CONFIG")
            .output()
            .expect("run tde")
    };
    let o = run("vps", &here);
    let out = stdout(&o);
    assert!(o.status.success(), "{out}\n{}", stderr(&o));
    assert!(
        out.starts_with(&format!("vps: installed {version} ("))
            && out.contains("in ~/.local/bin/tde"),
        "{out}"
    );
    let calls = std::fs::read_to_string(&log).expect("calls");
    let lines: Vec<&str> = calls.lines().collect();
    let at = |needle: &str| {
        lines
            .iter()
            .position(|l| l.contains(needle))
            .unwrap_or_else(|| panic!("no `{needle}` in {calls}"))
    };
    assert!(at("uname -sm") < at("scp "));
    assert!(at("scp ") < at("tde.new --version"));
    assert!(at("tde.new --version") < at("mv -f .local/bin/tde.new .local/bin/tde"));
    assert!(
        lines[at("scp ")].contains("-- ")
            && lines[at("scp ")].ends_with("me@vps.example.com:.local/bin/tde.new"),
        "{calls}"
    );
    // A host of another kind, and a name that reads as an option: nothing is sent.
    std::fs::remove_file(&log).expect("fresh log");
    let o = run("vps", "Plan9 mips");
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("there is no build for it"),
        "{}",
        stderr(&o)
    );
    let o = run("-oProxyCommand=x", &here);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("not a host name ssh can be handed"),
        "{}",
        stderr(&o)
    );
    let o = run("me@vps:22", &here);
    assert!(!o.status.success(), "scp would read the host as a path");
    let calls = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(!calls.contains("scp"), "nothing is copied to any: {calls}");
    assert!(!calls.contains("ProxyCommand"), "{calls}");
}

/// A host whose ssh hangs is reported down at the 2 s budget, and hosts are asked at
/// once: three hung hosts take one budget, not three.
#[test]
#[cfg(unix)]
fn host_refresh_does_not_wait_on_a_hung_host() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("host-hung");
    let cfg = dir.join("config.yaml");
    std::fs::write(&cfg, "hosts:\n  one: {}\n  two: {}\n  three: {}\n").expect("write");
    let bin_dir = dir.join("bin");
    std::fs::create_dir_all(&bin_dir).expect("bin dir");
    let ssh = bin_dir.join("ssh");
    std::fs::write(&ssh, "#!/bin/sh\nsleep 30\n").expect("write ssh");
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let path = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let start = std::time::Instant::now();
    let o = bin()
        .args(["--config", cfg.to_str().expect("utf-8 path")])
        .args(["host", "refresh"])
        .env("PATH", path)
        .env("TDE_STATE_DIR", dir.join("state"))
        .env_remove("TDE_CONFIG")
        .output()
        .expect("run tde");
    let took = start.elapsed();
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(o.status.success(), "{out}\n{}", stderr(&o));
    assert_eq!(out.matches("down  no answer in 2 s").count(), 3, "{out}");
    assert!(took < std::time::Duration::from_millis(4500), "{took:?}");
}

/// A host's `ssh` target must not start with `-`: ssh would read it as an option.
#[test]
fn a_host_whose_ssh_target_looks_like_an_option_is_refused() {
    let dir = scratch("host-bad");
    let cfg = dir.join("config.yaml");
    std::fs::write(&cfg, "hosts:\n  x: {ssh: '-oProxyCommand=true'}\n").expect("write");
    let o = tde(&[
        "--config",
        cfg.to_str().expect("utf-8 path"),
        "host",
        "list",
    ]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("hosts[x].ssh"), "{}", stderr(&o));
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
fn the_documented_example_config_is_valid() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/tickets.example.yaml"
    );
    let o = tde(&["--config", path, "config", "check"]);
    assert!(o.status.success(), "{}", stderr(&o));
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
    // Every text on the selected fill is drawn in `text.selected`: that pair fails.
    assert!(
        stderr(&o).contains("text.selected on bg.selected"),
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

/// A light `bg.focus` fill fails the check whatever `TERM` says: 256 colors is the
/// floor, so the fill is always drawn.
#[test]
fn theme_check_reads_bg_focus_at_every_term() {
    let dir = scratch("theme-check-focus");
    let path = dir.join("config.yaml");
    fs::write(&path, "theme:\n  bg:\n    focus: color252\n").expect("write");
    for term in ["xterm-256color", "xterm", "screen", "linux"] {
        let o = bin()
            .args([
                "--config",
                path.to_str().expect("utf-8"),
                "theme",
                "--check",
            ])
            .env_remove("TDE_CONFIG")
            .env_remove("COLORTERM")
            .env("TERM", term)
            // No wallust palette from this machine: xterm's.
            .env("HOME", &dir)
            .env("XDG_CACHE_HOME", dir.join("cache"))
            .output()
            .expect("run tde");
        assert!(!o.status.success(), "{term}: {}", stderr(&o));
        assert!(stderr(&o).contains("on bg.focus"), "{term}: {}", stderr(&o));
        assert!(
            !stderr(&o).contains("not checked"),
            "{term}: {}",
            stderr(&o)
        );
    }
}

/// `--colors` takes 256 and truecolor; anything lower is refused with the reason.
#[test]
fn colors_16_is_refused_with_the_minimum_and_256_and_truecolor_parse() {
    for sub in ["portal", "nav", "context", "dash", "status", "observe"] {
        let o = tde(&[sub, "--colors", "16"]);
        assert!(!o.status.success(), "{sub}");
        let e = stderr(&o);
        assert!(e.contains("256 is the minimum"), "{sub}: {e}");
        assert!(!e.contains("unexpected argument"), "{sub}: {e}");
    }
    let o = tde(&["portal", "--colors", "banana"]);
    assert!(stderr(&o).contains("not a color depth"), "{}", stderr(&o));
    for ok in ["256", "truecolor"] {
        let o = tde(&["status", "--fake", "--line", "--colors", ok]);
        assert!(o.status.success(), "{ok}: {}", stderr(&o));
    }
}

#[test]
fn theme_check_uses_a_wallust_palette() {
    let dir = scratch("wallust");
    let json = flat_palette();
    let palette = dir.join("colors.json");
    fs::write(&palette, json).expect("write");
    // The terminal's own foreground, the palette's: an explicit `text.body` would
    // read on the grey, and the check is about the palette being read.
    let config = dir.join("config.yaml");
    fs::write(&config, FLAT_TEXT).expect("write");
    let o = tde(&[
        "--config",
        config.to_str().expect("utf-8"),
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

/// `tde theme` shows what a token drawn in `default` really is: the body text, not the
/// terminal's own foreground, as `tde theme --check` measures it. `text.body` is its
/// own `#d0d0d0` here while the palette's foreground is `#e5e5e5`.
#[test]
fn theme_resolves_default_through_the_body_text() {
    let dir = scratch("default-through-body");
    let palette = dir.join("dark.json");
    fs::write(&palette, palette_on("#000000", "#e5e5e5")).expect("write");
    let path = dir.join("config.yaml");
    fs::write(
        &path,
        "theme:\n  text:\n    body: \"#d0d0d0\"\n  status:\n    quiet: default\n",
    )
    .expect("write");
    let o = tde(&[
        "--config",
        path.to_str().expect("utf-8"),
        "theme",
        "--palette",
        palette.to_str().expect("utf-8"),
    ]);
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    let row = |token: &str| {
        out.lines()
            .find(|l| l.starts_with(token))
            .unwrap_or_else(|| panic!("no {token} row in\n{out}"))
            .to_owned()
    };
    assert!(row("status.quiet").contains("#d0d0d0"), "{out}");
    assert!(!row("status.quiet").contains("#e5e5e5"), "{out}");
    assert!(row("text.body").contains("#d0d0d0"), "{out}");
}

/// Config that draws text in the palette's own foreground (`text.body: default`),
/// so [`flat_palette`] makes every pair 1:1.
const FLAT_TEXT: &str = "theme:\n  text:\n    body: default\n";

/// A wallust colors.json where every color, foreground and background included, is
/// the same mid grey, so everything is 1:1 and `tde theme --check` must fail with it.
fn flat_palette() -> String {
    let colors: Vec<_> = (0..16)
        .map(|i| format!("\"color{i}\": \"#808080\""))
        .collect();
    format!(
        r##"{{"special": {{"background": "#808080", "foreground": "#808080"}}, "colors": {{{}}}}}"##,
        colors.join(",")
    )
}

/// A palette with `background` behind `foreground`, ANSI colors the xterm ones.
fn palette_on(background: &str, foreground: &str) -> String {
    let xterm = [
        "#000000", "#cd0000", "#00cd00", "#cdcd00", "#0000ee", "#cd00cd", "#00cdcd", "#e5e5e5",
        "#7f7f7f", "#ff0000", "#00ff00", "#ffff00", "#5c5cff", "#ff00ff", "#00ffff", "#ffffff",
    ];
    let colors: Vec<_> = xterm
        .iter()
        .enumerate()
        .map(|(i, c)| format!("\"color{i}\": \"{c}\""))
        .collect();
    format!(
        r##"{{"special": {{"background": "{background}", "foreground": "{foreground}"}}, "colors": {{{}}}}}"##,
        colors.join(",")
    )
}

/// `tde theme --check` lints the background the surfaces draw for, found as they
/// find it, and says which and why. Inside tmux with nothing to go by it is a
/// guess (dark), and the check warns and names the fix; `COLORFGBG` saying light
/// lints the light defaults, so a dark palette is not passed silently.
#[test]
fn theme_check_says_which_background_and_warns_on_the_tmux_guess() {
    let dir = scratch("check-background");
    let dark = dir.join("dark.json");
    let light = dir.join("light.json");
    fs::write(&dark, palette_on("#000000", "#e5e5e5")).expect("write");
    fs::write(&light, palette_on("#ffffff", "#000000")).expect("write");
    let check = |config: &str, palette: Option<&Path>, env: &[(&str, &str)]| {
        let path = dir.join("config.yaml");
        fs::write(&path, config).expect("write");
        let mut cmd = bin();
        cmd.args(["--config", path.to_str().expect("utf-8")])
            .args(["theme", "--check"])
            .env_remove("TDE_CONFIG");
        if let Some(p) = palette {
            cmd.arg("--palette").arg(p);
        }
        for (k, v) in env {
            cmd.env(k, v);
        }
        let o = cmd.output().expect("run tde");
        (o.status.success(), stderr(&o))
    };
    let tmux = ("TMUX", "/private/sock,1,0");
    let guess = "warning: background dark, assumed (inside tmux, no COLORFGBG); \
                 on a light terminal set `theme.background: light`";

    // Inside tmux, no COLORFGBG, no setting: dark, a guess, in one line with the fix.
    let (ok, err) = check("", Some(&dark), &[tmux]);
    assert!(ok, "{err}");
    assert!(err.contains(guess), "{err}");
    assert_eq!(err.matches("assumed").count(), 1, "{err}");
    // On a light terminal the guess is wrong: the palette says so too, and tde's
    // dark defaults on white warn, but they are tde's, so the check still passes.
    let (ok, err) = check("", Some(&light), &[tmux]);
    assert!(ok, "{err}");
    assert!(err.contains(guess), "{err}");
    assert!(err.contains("drawing for a dark background"), "{err}");
    assert!(err.contains("warning: text.body"), "{err}");
    assert!(
        !err.contains("\ntde theme: status.") && !err.contains("\ntde theme: text."),
        "{err}"
    );

    // COLORFGBG says light: the light defaults, no guess. Fine on a light palette;
    // on a dark one they read poorly and the check says so, as warnings.
    let (ok, err) = check("", Some(&light), &[tmux, ("COLORFGBG", "0;15")]);
    assert!(ok, "{err}");
    assert!(err.contains("background light (COLORFGBG)"), "{err}");
    assert!(
        !err.contains("assumed") && !err.contains("drawing for"),
        "{err}"
    );
    let (ok, err) = check("", Some(&dark), &[tmux, ("COLORFGBG", "0;15")]);
    assert!(ok, "{err}");
    assert!(err.contains("background light (COLORFGBG)"), "{err}");
    assert!(!err.contains("assumed"), "{err}");
    assert!(err.contains("drawing for a light background"), "{err}");
    assert!(err.contains("warning: text.body"), "{err}");

    // An explicit setting wins over both, and is no guess.
    let light_cfg = "theme:\n  background: light\n";
    let (ok, err) = check(light_cfg, Some(&light), &[tmux]);
    assert!(ok, "{err}");
    assert!(err.contains("background light (theme.background)"), "{err}");
    assert!(
        !err.contains("assumed") && !err.contains("drawing for"),
        "{err}"
    );

    // No palette found: a stand-in on the background drawn for, named as one, and
    // its defaults' advice does not send you to "your palette".
    let (ok, err) = check(light_cfg, None, &[tmux]);
    assert!(ok, "{err}");
    assert!(err.contains("stand-in"), "{err}");
    assert!(
        !err.contains("drawing for") && !err.contains("your palette"),
        "{err}"
    );

    // A color you set that reads poorly still fails, and names the token.
    let (ok, err) = check(
        "theme:\n  background: light\n  text:\n    muted: \"#f0f0f0\"\n",
        Some(&light),
        &[],
    );
    assert!(!ok, "{err}");
    assert!(
        err.contains("tde theme: text.muted on terminal background"),
        "{err}"
    );
}

#[test]
fn theme_palette_is_relative_to_the_config_file_not_the_cwd() {
    let dir = scratch("palette-relative");
    fs::create_dir_all(dir.join("conf/wal")).expect("mkdir");
    fs::write(dir.join("conf/wal/colors.json"), flat_palette()).expect("write");
    let config = dir.join("conf/config.yaml");
    fs::write(&config, format!("{FLAT_TEXT}  palette: wal/colors.json\n")).expect("write");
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
    fs::write(
        &config,
        format!("{FLAT_TEXT}  palette: ~/.cache/wal/colors.json\n"),
    )
    .expect("write");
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
    let mut cmd = bin();
    cmd.arg("--config").arg(config).args(args);
    cmd.env_remove("TDE_CONFIG");
    cmd.output().expect("run tde")
}

/// `tde keys --menu` off a terminal is the `tde keys` list, for a pager; `prefix a
/// ?` opens the menu, never `less`.
#[test]
fn keys_menu_off_a_terminal_prints_the_list_and_prefix_a_question_opens_it() {
    let dir = scratch("keys-menu");
    let p = dir.join("config.yaml");
    let list = tde_with(&p, &["keys"]);
    let menu = tde_with(&p, &["keys", "--menu"]);
    assert!(menu.status.success(), "{}", stderr(&menu));
    assert_eq!(stdout(&menu), stdout(&list));
    let bad = tde_with(&p, &["keys", "--menu", "--tmux-option", "tde-key"]);
    assert_eq!(bad.status.code(), Some(1));
    assert!(stderr(&bad).contains("starts with @"), "{}", stderr(&bad));
    // --fake and --tmux-option belong to a surface.
    let o = tde_with(&p, &["keys", "--fake"]);
    assert!(!o.status.success(), "{}", stdout(&o));
    let o = tde_with(&p, &["keys", "--menu", "--which-key"]);
    assert!(!o.status.success(), "{}", stdout(&o));
    let export = stdout(&tde_with(&p, &["keys", "export", "tmux"]));
    let line = export
        .lines()
        .find(|l| l.starts_with("bind-key -T tde-nav ? "))
        .expect("prefix a ? bind");
    assert!(
        line.contains("'tde keys --menu --tmux-option @tde-key-#{client_pid}'"),
        "{line}"
    );
    assert!(!export.contains("less -S"), "{export}");
    // --float opens it where `prefix a ?` does: outside every multiplexer it says so.
    let o = tde_with(&p, &["keys", "--menu", "--float"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("not inside tmux"), "{}", stderr(&o));
    assert!(!tde_with(&p, &["keys", "--float"]).status.success());
}

/// `:keys` opens the key menu where a float can open; a line run from a shell has
/// none, so it lists the keys, as `tde keys` does.
#[test]
fn cmd_keys_from_a_shell_lists_the_keys() {
    let dir = scratch("cmd-keys");
    let p = dir.join("config.yaml");
    let list = stdout(&tde_with(&p, &["keys"]));
    let o = tde_with(&p, &["cmd", "--fake", ":keys"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let first = list.lines().next().expect("a list");
    assert!(stdout(&o).contains(first), "{}", stdout(&o));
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
    let actions = line("tde:actions");
    assert!(
        actions.contains(" a ") && actions.contains("tab"),
        "{actions}"
    );
    assert!(!out.contains("C-k") && !out.contains("C-j"), "{out}");
    assert!(line("tde:kill").contains(" x "));
    assert!(line("tde:top").contains("g g"));
    assert!(out.contains("prefix C-b is never bound"));
}

#[test]
fn keys_lists_menu_chords_and_every_key_after_the_sub_prefix() {
    let dir = scratch("keys-list-sub");
    let o = tde_with(&dir.join("config.yaml"), &["keys"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    // Send has no key of its own: its NORMAL column is the `a a` chord, as in the
    // portal's `?` list (decision 57 as amended).
    let send = out
        .lines()
        .find(|l| l.starts_with("tde:send "))
        .expect("send");
    assert!(send.contains(" a a "), "{send}");
    // `prefix a b` (back to the nav) is listed after the sub-prefix too.
    assert!(out.contains("AFTER PREFIX a"), "{out}");
    assert!(
        out.lines()
            .any(|l| l.starts_with("a b ") && l.contains("back to the nav")),
        "{out}"
    );
}

#[test]
fn keys_says_why_the_sub_prefix_keys_are_missing_and_fails() {
    let dir = scratch("keys-list-sub-conflict");
    let p = dir.join("config.yaml");
    fs::write(&p, "keys:\n  dash: [\"a p\"]\n").expect("write");
    let o = tde_with(&p, &["keys"]);
    assert!(!o.status.success());
    // The rest is still listed; the error says what to fix.
    assert!(stdout(&o).contains("tde:send"), "{}", stdout(&o));
    assert!(!stdout(&o).contains("AFTER PREFIX"), "{}", stdout(&o));
    assert!(
        stderr(&o).contains("keys.dash: a p is the sub-prefix's portal key"),
        "{}",
        stderr(&o)
    );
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
    fs::write(
        &p,
        "keys:\n  tmux: tmux.conf\n  normal:\n    C-k: tde:actions\n  insert:\n    C-k: tde:actions\n",
    )
    .expect("write");

    let o = tde_with(&p, &["keys", "--check"]);
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    let out = stdout(&o);
    assert!(
        out.contains("tde:actions") && out.contains("tmux.conf:2"),
        "{out}"
    );
    // The default `keys.jump` (`'`) is tmux's own window-index prompt, which the
    // file does not rebind: the prefix-table check names it.
    assert!(
        out.lines().any(|l| l.contains("prefix '")
            && l.contains("keys.jump")
            && l.contains("collides with tmux default: Prompt for window index to select")),
        "{out}"
    );
    assert!(out.contains("2 collisions"), "{out}");
    assert!(
        out.contains("live: not inside a multiplexer; checked bind files only"),
        "{out}"
    );

    let o = tde_with(
        &dir.join("none.yaml"),
        &["keys", "--check", "--rex", rex.to_str().expect("utf-8")],
    );
    assert!(o.status.success(), "{}", stdout(&o));
    assert!(stdout(&o).contains("no collisions"));

    let o = tde_with(&dir.join("none.yaml"), &["keys", "--check"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("no bind files"));
    assert!(stderr(&o).contains("not inside a multiplexer"));
    // tde only reads bind files.
    assert_eq!(
        fs::read_to_string(&tmux).expect("read"),
        "# fixture\nbind-key -n C-k select-pane -U\nbind c new-window\n"
    );
}

/// `tde keys --check` as if run inside tmux, with `tmux` on a private PATH: a script
/// that answers from a fixture, or no `tmux` at all. No bind file is passed.
fn keys_check_in_tmux(name: &str, config: &str, fixture: Option<&str>) -> Output {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = scratch(name);
    let path = dir.join("bin");
    fs::create_dir_all(&path).expect("bin");
    if let Some(root) = fixture {
        let script = path.join("tmux");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\ncase \"$*\" in\n  \"show-options -gv prefix\") echo C-b;;\n  \"list-keys -T root\") printf '%s' '{}';;\nesac\n",
                root.replace('\'', "'\\''")
            ),
        )
        .expect("script");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    let p = dir.join("config.yaml");
    fs::write(&p, config).expect("config");
    let mut cmd = bin();
    cmd.arg("--config").arg(&p).args(["keys", "--check"]);
    cmd.env_remove("TDE_CONFIG");
    cmd.env("TMUX", tmux_var(&dir.join("sock")))
        .env("PATH", &path)
        .output()
        .expect("run tde")
}

const NAVIGATOR_ROOT: &str = concat!(
    "bind-key    -T root C-k if-shell \"$is_vim\" \"send-keys C-k\" \"select-pane -U\"\n",
    "bind-key    -T root M-MouseDown3Pane display-menu -t = -x M -y M \"Menu\" m new-window\n",
    "bind-key    -T root C-MouseDown1Status select-window -t =\n",
);

#[test]
fn keys_check_with_no_bind_files_reports_live_root_collisions() {
    let cfg = "keys:\n  normal:\n    C-k: tde:actions\n";
    let o = keys_check_in_tmux("keys-check-live-hit", cfg, Some(NAVIGATOR_ROOT));
    let out = stdout(&o);
    assert_eq!(o.status.code(), Some(1), "{out}{}", stderr(&o));
    assert!(
        out.contains("tde:actions") && out.contains("collides with tmux root (live)"),
        "{out}"
    );
    assert!(out.contains("1 collision"), "{out}");
    // Mouse bindings are not keys: none is listed as unchecked.
    assert!(!out.contains("not checked"), "{out}");

    let o = keys_check_in_tmux("keys-check-live-clean", "", Some(NAVIGATOR_ROOT));
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).contains("tmux root (live): 1 key with no prefix"));
    assert!(stdout(&o).contains("no collisions"));
}

/// An invented rc file: a session picker on `prefix S`, as a user might keep one.
const PICKER_RC: &str = "# fixture, not anyone's real config\n\
set -g prefix C-a\n\
bind-key S display-popup -E 'my-session-picker'\n\
bind r source-file ~/.tmux.conf\n";

#[test]
fn keys_check_names_prefix_keys_the_rc_file_and_tmux_defaults_hold() {
    let dir = scratch("keys-check-prefix");
    let rc = dir.join("tmux.conf");
    fs::write(&rc, PICKER_RC).expect("write");
    let p = dir.join("config.yaml");
    let o = tde_with(
        &p,
        &["keys", "--check", "--tmux", rc.to_str().expect("utf-8")],
    );
    let out = stdout(&o);
    assert_eq!(o.status.code(), Some(1), "{out}{}", stderr(&o));
    // The built-in sessions view binds `S`, which the file gave to the picker.
    let s = out
        .lines()
        .find(|l| l.contains("prefix S "))
        .unwrap_or_else(|| panic!("no S line: {out}"));
    assert!(s.contains("views.sessions.key"), "{s}");
    assert!(
        s.contains("collides with bind-key S display-popup -E 'my-session-picker'")
            && s.contains("tmux.conf:3)"),
        "{s}"
    );
    // `'` is tmux's default, which the file never touched.
    let q = out
        .lines()
        .find(|l| l.contains("prefix ' "))
        .unwrap_or_else(|| panic!("no ' line: {out}"));
    assert!(
        q.contains("keys.jump")
            && q.contains("collides with tmux default: Prompt for window index to select"),
        "{q}"
    );
    assert!(out.contains("2 collisions"), "{out}");

    // Unbinding the default frees the key.
    fs::write(&rc, "unbind \"'\"\n").expect("write");
    let o = tde_with(
        &p,
        &["keys", "--check", "--tmux", rc.to_str().expect("utf-8")],
    );
    assert!(o.status.success(), "{}", stdout(&o));
    assert!(stdout(&o).contains("no collisions"), "{}", stdout(&o));
}

#[test]
fn keys_check_does_not_flag_the_lines_tde_keys_export_prints() {
    let dir = scratch("keys-check-own-lines");
    let p = dir.join("config.yaml");
    let export = tde_with(&p, &["keys", "export", "tmux"]);
    assert!(export.status.success(), "{}", stderr(&export));
    // The picker was on `S` first; the pasted export replaces it, and `'` too.
    let rc = dir.join("tmux.conf");
    fs::write(&rc, format!("{PICKER_RC}{}", stdout(&export))).expect("write");
    let o = tde_with(
        &p,
        &["keys", "--check", "--tmux", rc.to_str().expect("utf-8")],
    );
    assert!(o.status.success(), "{}", stdout(&o));
    assert!(stdout(&o).contains("no collisions"), "{}", stdout(&o));

    // A picker bound after the export takes `S` back.
    fs::write(
        &rc,
        format!(
            "{}bind S display-popup -E 'my-session-picker'\n",
            stdout(&export)
        ),
    )
    .expect("write");
    let o = tde_with(
        &p,
        &["keys", "--check", "--tmux", rc.to_str().expect("utf-8")],
    );
    assert_eq!(o.status.code(), Some(1), "{}", stdout(&o));
    assert!(stdout(&o).contains("1 collision\n"), "{}", stdout(&o));

    // The same for Rex: its own export is no collision.
    let export = tde_with(&p, &["keys", "export", "rex"]);
    let lua = dir.join("keys.lua");
    fs::write(&lua, stdout(&export)).expect("write");
    let o = tde_with(
        &p,
        &["keys", "--check", "--rex", lua.to_str().expect("utf-8")],
    );
    assert!(o.status.success(), "{}", stdout(&o));
}

#[test]
fn keys_check_names_rex_sequences_the_keys_file_holds() {
    let dir = scratch("keys-check-rex-prefix");
    let lua = dir.join("keys.lua");
    fs::write(
        &lua,
        "-- fixture\n\
         rex.bind(\"ctrl+b>shift+s\", \"my_session_picker\")\n\
         rex.bind(\"ctrl+b>a\", \"my_action\")\n\
         rex.bind(\"ctrl+b>c\", \"client.tab.new\")\n",
    )
    .expect("write");
    let p = dir.join("config.yaml");
    let o = tde_with(
        &p,
        &["keys", "--check", "--rex", lua.to_str().expect("utf-8")],
    );
    let out = stdout(&o);
    assert_eq!(o.status.code(), Some(1), "{out}{}", stderr(&o));
    assert!(
        out.lines().any(|l| l.contains("C-b S ")
            && l.contains("views.sessions.key")
            && l.contains("my_session_picker")
            && l.contains("keys.lua:2)")),
        "{out}"
    );
    // `ctrl+b>a` is a whole bind, so the nav toggle's `a n` never gets past it.
    assert!(
        out.lines().any(|l| l.contains("C-b a n")
            && l.contains("keys.nav_toggle")
            && l.contains("keys.lua:3)")),
        "{out}"
    );
    assert!(!out.contains("client.tab.new"), "{out}");
    // Rex clients' own default shortcuts are not known, so `'` is free here.
    assert!(!out.contains("keys.jump"), "{out}");
}

#[cfg(unix)]
#[test]
fn keys_check_reads_the_live_prefix_table_of_a_private_tmux() {
    let Some(server) = PrivateTmux::start("keys-check-prefix", "sleep 600") else {
        return;
    };
    server.tmux(&[
        "bind-key",
        "-T",
        "prefix",
        "S",
        "display-message",
        "my-session-picker",
    ]);
    let dir = scratch("keys-check-prefix-live");
    let o = server.tde_in(&dir, &["keys", "--check"]);
    let out = stdout(&o);
    assert_eq!(o.status.code(), Some(1), "{out}{}", stderr(&o));
    assert!(
        out.lines().any(|l| l.contains("prefix S ")
            && l.contains("views.sessions.key")
            && l.contains("collides with tmux prefix (live): S display-message my-session-picker")),
        "{out}"
    );
    // The server runs with no rc file, so `'` is tmux's default, read live.
    assert!(
        out.lines()
            .any(|l| l.contains("prefix ' ") && l.contains("tmux prefix (live)")),
        "{out}"
    );
    assert!(out.contains("2 collisions"), "{out}");
    // tde's own export line on the key is not a collision.
    server.tmux(&[
        "bind-key",
        "-T",
        "prefix",
        "S",
        "run-shell",
        "tde portal --view sessions",
    ]);
    let o = server.tde_in(&dir, &["keys", "--check"]);
    assert!(stdout(&o).contains("1 collision\n"), "{}", stdout(&o));
}

/// `tde keys --check --tmux <rc>` with `dir` as HOME, so `~` in a `source-file`
/// line is the scratch directory, never the user's.
fn keys_check_rc(dir: &std::path::Path, rc: &std::path::Path) -> Output {
    let mut cmd = bin();
    cmd.arg("--config")
        .arg(dir.join("config.yaml"))
        .args(["keys", "--check", "--tmux"])
        .arg(rc)
        .env_remove("TDE_CONFIG")
        .env("HOME", dir);
    cmd.output().expect("run tde")
}

/// Story tde-keys-check-followups: a tde line counts as the export's own only when
/// it binds what the export binds now.
#[test]
fn keys_check_reports_a_stale_tde_line_as_a_collision() {
    let dir = scratch("keys-check-stale");
    let rc = dir.join("tmux.conf");
    // An older export, from when `S` opened a view named `repos`. `'` is freed so
    // the stale line is the only collision.
    fs::write(
        &rc,
        "# fixture, not anyone's real config\n\
         unbind \"'\"\n\
         bind S run-shell \"tde portal --view repos\"\n",
    )
    .expect("write");
    let o = keys_check_rc(&dir, &rc);
    let out = stdout(&o);
    assert_eq!(o.status.code(), Some(1), "{out}{}", stderr(&o));
    let s = out
        .lines()
        .find(|l| l.contains("prefix S "))
        .unwrap_or_else(|| panic!("no S line: {out}"));
    assert!(
        s.contains("views.sessions.key")
            && s.contains(
                "collides with a stale tde binding: bind S run-shell \"tde portal --view repos\""
            )
            && s.contains("tmux.conf:3)"),
        "{s}"
    );
    assert!(out.contains("1 collision\n"), "{out}");

    // The line the export binds on `S` now is no collision.
    fs::write(
        &rc,
        "unbind \"'\"\nbind S run-shell \"tde portal --view sessions\"\n",
    )
    .expect("write");
    let o = keys_check_rc(&dir, &rc);
    assert!(o.status.success(), "{}", stdout(&o));

    // The same in a Rex keys file.
    let lua = dir.join("keys.lua");
    fs::write(
        &lua,
        "-- fixture\nrex.bind(\"ctrl+b>shift+s\", \"tde_portal_repos\")\n",
    )
    .expect("write");
    let o = tde_with(
        &dir.join("config.yaml"),
        &["keys", "--check", "--rex", lua.to_str().expect("utf-8")],
    );
    let out = stdout(&o);
    assert_eq!(o.status.code(), Some(1), "{out}{}", stderr(&o));
    assert!(
        out.lines().any(|l| l.contains("C-b S ")
            && l.contains("views.sessions.key")
            && l.contains(
                "a stale tde binding: rex.bind(\"ctrl+b>shift+s\", \"tde_portal_repos\")"
            )),
        "{out}"
    );
}

/// `source-file` lines are followed in place: relative to the file that sources
/// them, `~` from HOME, with `-q` for a file that may be missing.
#[test]
fn keys_check_follows_source_file_lines() {
    let dir = scratch("keys-check-source");
    fs::create_dir_all(dir.join("tmux.d")).expect("dir");
    let rc = dir.join("tmux.conf");
    fs::write(
        &rc,
        "# fixture, not anyone's real config\n\
         source-file tmux.d/picker.conf\n\
         source-file -q tmux.d/missing.conf\n\
         source-file ~/home.conf\n\
         source-file tmux.d/*.glob\n",
    )
    .expect("write");
    fs::write(
        dir.join("tmux.d").join("picker.conf"),
        "bind-key S display-popup -E 'my-session-picker'\n",
    )
    .expect("write");
    fs::write(dir.join("home.conf"), "bind -n C-k select-pane -U\n").expect("write");
    fs::write(dir.join("tmux.d").join("a.glob"), "unbind \"'\"\n").expect("write");
    fs::write(
        dir.join("config.yaml"),
        "keys:\n  normal:\n    C-k: tde:actions\n",
    )
    .expect("config");
    let o = keys_check_rc(&dir, &rc);
    let out = stdout(&o);
    assert_eq!(o.status.code(), Some(1), "{out}{}", stderr(&o));
    // The picker comes from the sourced file, named with its own line.
    assert!(
        out.lines().any(|l| l.contains("prefix S ")
            && l.contains("my-session-picker")
            && l.contains("picker.conf:1)")),
        "{out}"
    );
    // `~/home.conf` is under HOME: its root bind takes tde's `C-k`.
    assert!(
        out.lines()
            .any(|l| l.contains("C-k") && l.contains("tde:actions") && l.contains("home.conf:1)")),
        "{out}"
    );
    // The glob's file unbound `'`, so tmux's default no longer collides.
    assert!(!out.contains("keys.jump"), "{out}");
    assert!(out.contains("2 collisions"), "{out}");

    // Without `-q`, a missing file is an error, as it is to tmux.
    fs::write(&rc, "source-file tmux.d/missing.conf\n").expect("write");
    let o = keys_check_rc(&dir, &rc);
    assert_eq!(o.status.code(), Some(1), "{}", stdout(&o));
    // The error names the rc file itself, not a placeholder.
    let at = format!("source-file at {}:1", rc.display());
    assert!(
        stderr(&o).contains("missing.conf") && stderr(&o).contains(&at),
        "{}",
        stderr(&o)
    );
    assert!(!stdout(&o).contains("collision"), "{}", stdout(&o));
}

/// `-F '#{d:current_file}/…'` is followed, the one path tmux and tde resolve
/// alike; a single-quoted `~` is taken as written, and a `source-file` inside
/// `if-shell` is listed as not checked.
#[test]
fn keys_check_follows_current_file_paths_and_lists_what_it_cannot() {
    let dir = scratch("keys-check-source-format");
    let sub = dir.join("rc");
    fs::create_dir_all(&sub).expect("dir");
    let rc = sub.join("tmux.conf");
    fs::write(
        &rc,
        "# fixture, not anyone's real config\n\
         source-file -F '#{d:current_file}/picker.conf'\n\
         source-file -q '~/home.conf'\n\
         if-shell 'test -f x' 'source-file x.conf'\n",
    )
    .expect("write");
    fs::write(
        sub.join("picker.conf"),
        "bind-key S display-popup -E 'my-session-picker'\n",
    )
    .expect("write");
    // Under HOME: found if `~` were expanded, which single quotes prevent.
    fs::write(dir.join("home.conf"), "bind -n C-k select-pane -U\n").expect("write");
    fs::write(
        dir.join("config.yaml"),
        "keys:\n  normal:\n    C-k: tde:actions\n",
    )
    .expect("config");
    let o = keys_check_rc(&dir, &rc);
    let out = stdout(&o);
    assert_eq!(o.status.code(), Some(1), "{out}{}", stderr(&o));
    assert!(
        out.lines().any(|l| l.contains("prefix S ")
            && l.contains("my-session-picker")
            && l.contains("picker.conf:1)")),
        "{out}"
    );
    assert!(!out.contains("tde:actions"), "{out}");
    assert!(
        out.lines().any(|l| l.contains("not checked")
            && l.contains("tmux.conf:4)")
            && l.contains("source-file inside if-shell")),
        "{out}"
    );
}

/// Review 2 of !48: `--tmux tmux.conf`, a bare name run from its own directory,
/// once made `#{d:current_file}` the root directory. A single-quoted `~` under
/// `-F` stays as written, and no path is shown with `./` in it.
#[test]
fn keys_check_resolves_current_file_for_a_bare_rc_name() {
    let dir = scratch("keys-check-bare-rc");
    fs::write(
        dir.join("tmux.conf"),
        "# fixture, not anyone's real config\n\
         source-file -F '#{d:current_file}/picker.conf'\n\
         source-file -F -q '~/home.conf'\n",
    )
    .expect("write");
    fs::write(
        dir.join("picker.conf"),
        "bind-key S display-popup -E 'my-session-picker'\nunbind \"'\"\n",
    )
    .expect("write");
    // Under HOME: found only if the single-quoted `~` were expanded.
    fs::write(dir.join("home.conf"), "bind -n C-k select-pane -U\n").expect("write");
    fs::write(
        dir.join("config.yaml"),
        "keys:\n  normal:\n    C-k: tde:actions\n",
    )
    .expect("config");
    let mut cmd = bin();
    cmd.current_dir(&dir)
        .args([
            "--config",
            "config.yaml",
            "keys",
            "--check",
            "--tmux",
            "tmux.conf",
        ])
        .env_remove("TDE_CONFIG")
        .env("HOME", &dir);
    let o = cmd.output().expect("run tde");
    let out = stdout(&o);
    assert_eq!(o.status.code(), Some(1), "{out}{}", stderr(&o));
    let s = out
        .lines()
        .find(|l| l.contains("prefix S "))
        .unwrap_or_else(|| panic!("no S line: {out}{}", stderr(&o)));
    assert!(
        s.contains("my-session-picker") && s.contains("picker.conf:1)") && !s.contains("./"),
        "{s}"
    );
    assert!(!out.contains("tde:actions"), "{out}");
    assert!(out.contains("1 collision\n"), "{out}");
}

/// Review 3 of !48: a single-quoted `-F` path with a format tde cannot expand is
/// listed as not checked, with `-q` or without, never read as a file name.
#[test]
fn keys_check_lists_an_unexpanded_single_quoted_format_as_not_checked() {
    let dir = scratch("keys-check-source-format-quoted");
    let rc = dir.join("tmux.conf");
    for quiet in ["", "-q "] {
        fs::write(
            &rc,
            format!(
                "# fixture, not anyone's real config\n\
                 unbind \"'\"\n\
                 source-file -F {quiet}'#{{d:current_file}}/#{{host}}.conf'\n"
            ),
        )
        .expect("write");
        let o = keys_check_rc(&dir, &rc);
        let out = stdout(&o);
        assert!(o.status.success(), "{quiet}: {out}{}", stderr(&o));
        assert!(
            out.lines().any(|l| l.contains("not checked")
                && l.contains("tmux.conf:3)")
                && l.contains("tde cannot resolve #{d:current_file}/#{host}.conf")),
            "{quiet}: {out}"
        );
    }
}

/// A file that sources itself, or one that sources it back, is read once.
#[test]
fn keys_check_stops_at_a_source_file_cycle() {
    let dir = scratch("keys-check-source-cycle");
    let a = dir.join("a.conf");
    fs::write(
        &a,
        "# fixture\nsource-file b.conf\nbind S display-popup -E 'my-session-picker'\n",
    )
    .expect("write");
    fs::write(dir.join("b.conf"), "source-file a.conf\nunbind \"'\"\n").expect("write");
    let o = keys_check_rc(&dir, &a);
    let out = stdout(&o);
    assert_eq!(o.status.code(), Some(1), "{out}{}", stderr(&o));
    assert!(
        out.lines().any(|l| l.contains("not checked")
            && l.contains("b.conf:1)")
            && l.contains("source-file a.conf: not followed")
            && l.contains("already being read")),
        "{out}"
    );
    assert!(out.contains("1 collision\n"), "{out}");

    // A chain deeper than tde follows is cut off, and says where.
    for i in 0..20 {
        fs::write(
            dir.join(format!("d{i}.conf")),
            format!("source-file d{}.conf\n", i + 1),
        )
        .expect("write");
    }
    let o = keys_check_rc(&dir, &dir.join("d0.conf"));
    assert!(
        stdout(&o).contains("files deep"),
        "{}{}",
        stdout(&o),
        stderr(&o)
    );
}

/// A collision the rc file and the live server both hold is listed once, under the
/// file, naming both.
#[cfg(unix)]
#[test]
fn keys_check_lists_a_collision_in_the_file_and_live_once() {
    let Some(server) = PrivateTmux::start("keys-check-dup", "sleep 600") else {
        return;
    };
    server.tmux(&[
        "bind-key",
        "-T",
        "prefix",
        "S",
        "display-message",
        "my-session-picker",
    ]);
    let dir = scratch("keys-check-dup");
    let rc = dir.join("tmux.conf");
    fs::write(&rc, "# fixture\nbind S display-message my-session-picker\n").expect("write");
    let o = server.tde_in(
        &dir,
        &["keys", "--check", "--tmux", rc.to_str().expect("utf-8")],
    );
    let out = stdout(&o);
    assert_eq!(o.status.code(), Some(1), "{out}{}", stderr(&o));
    let s: Vec<&str> = out.lines().filter(|l| l.contains("prefix S ")).collect();
    assert_eq!(s.len(), 1, "{out}");
    assert!(
        s[0].contains("(")
            && s[0].contains("tmux.conf:2)")
            && s[0].contains("; also tmux prefix (live): S display-message my-session-picker"),
        "{}",
        s[0]
    );
    // `'` is tmux's default in the file and live: once too.
    let q: Vec<&str> = out.lines().filter(|l| l.contains("prefix ' ")).collect();
    assert_eq!(q.len(), 1, "{out}");
    assert!(
        q[0].contains("tmux default") && q[0].contains("also tmux prefix (live)"),
        "{}",
        q[0]
    );
    assert!(out.contains("2 collisions"), "{out}");
}

#[test]
fn keys_check_says_why_when_tmux_cannot_be_read() {
    // No `tmux` on PATH, as in CI: with no bind file there is nothing to check.
    let o = keys_check_in_tmux("keys-check-live-missing", "", None);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("tmux key bindings not read"),
        "{}",
        stderr(&o)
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
    assert!(tmux.contains("bind-key C-s run-shell -C"), "{tmux}");
    assert!(
        tmux.contains("'tde portal --client #{client_name}'"),
        "{tmux}"
    );
    // tmux's session picker without tde's control session.
    assert!(
        tmux.contains("bind-key s choose-tree -Zs -f '#{?@tde-control,0,1}'"),
        "{tmux}"
    );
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
fn keys_export_binds_the_built_in_history_view() {
    let dir = scratch("keys-export-history");
    let p = dir.join("config.yaml");
    let tmux = stdout(&tde_with(&p, &["keys", "export", "tmux"]));
    let line = tmux
        .lines()
        .find(|l| l.starts_with("bind-key H "))
        .unwrap_or_else(|| panic!("no bind for H: {tmux}"));
    assert!(line.contains("tde portal --view history"), "{line}");
    let rex = stdout(&tde_with(&p, &["keys", "export", "rex"]));
    assert!(rex.contains("tde_portal_history"), "{rex}");
    // A view of the same name in the config replaces the built-in, key and all.
    fs::write(&p, "views:\n  history: {mode: history, key: M-h}\n").expect("write");
    let tmux = stdout(&tde_with(&p, &["keys", "export", "tmux"]));
    assert!(
        tmux.contains("bind-key M-h ") && !tmux.contains("bind-key H "),
        "{tmux}"
    );
}

#[test]
fn keys_lists_history_keys_in_their_own_column() {
    let dir = scratch("keys-history");
    let out = stdout(&tde_with(&dir.join("config.yaml"), &["keys"]));
    let head = out.lines().next().expect("header");
    assert!(head.contains("HISTORY"), "{head}");
    let group = out
        .lines()
        .find(|l| l.starts_with("tde:group "))
        .unwrap_or_else(|| panic!("no tde:group: {out}"));
    let cols: Vec<&str> = group.split_whitespace().collect();
    assert_eq!(cols[..3], ["tde:group", "g", "n"], "{group}");
    // History groups on `g n`, so nothing shadows `g g` there: the top row is the
    // same as in normal mode, and the History column is left blank.
    let top = out
        .lines()
        .find(|l| l.starts_with("tde:top "))
        .unwrap_or_else(|| panic!("no tde:top: {out}"));
    let cols: Vec<&str> = top.split_whitespace().collect();
    assert_eq!(cols[..5], ["tde:top", "g", "g", "home", "first"], "{top}");
}

#[test]
fn portal_json_needs_multi() {
    let o = tde(&["portal", "--json"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("--multi"), "{}", stderr(&o));
}

/// The command [`tde_piped`] runs: [`bin`], so outside every multiplexer.
fn tde_piped_cmd(args: &[&str], env: &[(&str, &str)]) -> Command {
    let mut cmd = bin();
    cmd.args(args)
        .env_remove("TDE_CONFIG")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd
}

/// Run tde with stdin and extra environment.
fn tde_piped(args: &[&str], stdin: &str, env: &[(&str, &str)]) -> Output {
    use std::io::Write as _;
    let mut cmd = tde_piped_cmd(args, env);
    let mut child = cmd.spawn().expect("spawn tde");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(stdin.as_bytes())
        .expect("write stdin");
    child.wait_with_output().expect("wait")
}

/// Story tde-test-piped-mux-env: `tde_piped` once kept the parent's `TMUX`,
/// `REX_SESSION`, `REX_SERVER` and `ZELLIJ`. Every spawn now removes every
/// multiplexer variable, whatever the test passes on top.
#[test]
fn every_test_spawn_removes_every_multiplexer_variable() {
    // Removed, or (`TMUX_TMPDIR`, by `bin`) pointed at an empty scratch directory.
    let scratch = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let removed = |cmd: &Command| -> Vec<String> {
        cmd.get_envs()
            .filter(|(k, v)| {
                v.is_none_or(|v| {
                    *k == "TMUX_TMPDIR" && std::path::Path::new(v).starts_with(&scratch)
                })
            })
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect()
    };
    for cmd in [
        tde_piped_cmd(&["hook", "claude"], &[("TDE_STATE_DIR", "state")]),
        bin(),
        spawn("tmux"),
    ] {
        let gone = removed(&cmd);
        for v in MUX_VARS {
            assert!(gone.iter().any(|g| g == v), "{v} is inherited: {gone:?}");
        }
    }
    for v in ["TMUX", "REX_SESSION", "REX_SERVER", "ZELLIJ"] {
        assert!(MUX_VARS.contains(&v), "{v}");
    }
}

fn read_events(state: &std::path::Path) -> String {
    let dir = state.join("events");
    let mut out = String::new();
    for e in fs::read_dir(dir).expect("events dir") {
        out.push_str(&fs::read_to_string(e.expect("entry").path()).expect("read"));
    }
    out
}

#[test]
fn hook_appends_an_event_with_the_pane() {
    let dir = scratch("hook-event");
    let state = dir.to_str().expect("utf-8");
    let o = tde_piped(
        &["hook", "claude", "PermissionRequest"],
        r#"{"session_id":"s1","tool_name":"Bash","prompt":"never stored"}"#,
        &[("TDE_STATE_DIR", state), ("TMUX_PANE", "%4")],
    );
    assert!(o.status.success(), "{}", stderr(&o));
    let log = read_events(&dir);
    assert!(log.contains(r#""tmux":"%4""#), "{log}");
    assert!(log.contains(r#""type":"blocked""#), "{log}");
    assert!(
        !log.contains("never stored"),
        "payloads are not kept: {log}"
    );
}

#[test]
fn hook_never_fails_the_agent() {
    // No writable state dir: the error goes to stderr, the exit stays 0.
    let dir = scratch("hook-unwritable");
    let file = dir.join("a-file");
    fs::write(&file, "").expect("write");
    let o = tde_piped(
        &["hook", "claude", "Stop"],
        "{}",
        &[("TDE_STATE_DIR", file.to_str().expect("utf-8"))],
    );
    assert!(o.status.success());
    assert!(!stderr(&o).is_empty());
    let o = tde_piped(
        &["hook", "nobody", "nothing"],
        "garbage",
        &[("TDE_STATE_DIR", file.to_str().expect("utf-8"))],
    );
    assert!(o.status.success());
}

#[test]
fn hook_rex_streams_rex_events() {
    let dir = scratch("hook-rex");
    // Shaped as a private Rex server emits them (crates/tde-store/tests/fixtures).
    let status = r#"{"type":"session_event","payload":{"session_id":"session:1","event":{"type":"block_event","payload":{"block_id":"block:9","creator_name":"com.superlogical.terminal","name":"program_status_changed","payload":{"id":"","record":{"state":"blocked","kind":"permission","app":"claude-code","effective_app":"claude-code","msg":"Run tests?"},"reason":"report"}}}}}"#;
    let line = r#"{"type":"session_event","payload":{"session_id":"session:1","event":{"type":"block_event","payload":{"block_id":"block:9","name":"child_exited","payload":{"exit_code":1}}}}}"#;
    let o = tde_piped(
        &["hook", "rex", "events"],
        &format!("{status}\n{line}\n{{\"type\":\"other\"}}\n"),
        &[("TDE_STATE_DIR", dir.to_str().expect("utf-8"))],
    );
    assert!(o.status.success(), "{}", stderr(&o));
    let log = read_events(&dir);
    assert_eq!(log.lines().count(), 2, "{log}");
    assert!(log.contains(r#""rex":"block:9""#) && log.contains(r#""source":"rex""#));
    assert!(
        log.contains(r#""kind":"approval","message":"Run tests?""#),
        "{log}"
    );
}

#[test]
fn setup_claude_merges_reports_and_uninstalls_in_a_scratch_home() {
    let home = scratch("setup-claude");
    let settings = home.join(".claude/settings.json");
    fs::create_dir_all(settings.parent().expect("parent")).expect("mkdir");
    let original = "{\n  \"hooks\": {\n    \"Stop\": [\n      {\n        \"hooks\": [\n          {\n            \"type\": \"command\",\n            \"command\": \"atuin hook claude-code\"\n          }\n        ]\n      }\n    ]\n  }\n}\n";
    fs::write(&settings, original).expect("write");
    let h = home.to_str().expect("utf-8");

    let o = tde(&["setup", "claude", "--home", h, "--status"]);
    assert!(!o.status.success(), "not installed yet");
    let o = tde(&["setup", "claude", "--home", h]);
    assert!(o.status.success(), "{}", stderr(&o));
    let merged = fs::read_to_string(&settings).expect("read");
    assert!(merged.contains("atuin hook claude-code") && merged.contains("tde hook claude Stop"));
    let backups = || {
        fs::read_dir(home.join(".claude"))
            .expect("dir")
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("settings.json.tde-backup-"))
            .count()
    };
    assert_eq!(backups(), 1);
    let o = tde(&["setup", "claude", "--home", h, "--status"]);
    assert!(o.status.success(), "{}", stdout(&o));
    assert!(stdout(&o).contains("installed"));
    let o = tde(&["setup", "claude", "--home", h, "--uninstall"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(fs::read_to_string(&settings).expect("read"), original);
    assert_eq!(backups(), 2, "the first backup is never overwritten");
}

#[cfg(unix)]
#[test]
fn setup_refuses_a_dangling_symlink_and_names_its_target() {
    use std::os::unix::fs::symlink;
    let home = scratch("setup-dangling");
    fs::create_dir_all(home.join(".claude")).expect("mkdir");
    let link = home.join(".claude/settings.json");
    // Relative, as stow writes them.
    symlink("../dotfiles/claude/settings.json", &link).expect("symlink");
    let o = tde(&["setup", "claude", "--home", home.to_str().expect("utf-8")]);
    assert!(!o.status.success());
    let err = stderr(&o);
    assert!(
        err.contains("does not exist") && err.contains("dotfiles/claude/settings.json"),
        "{err}"
    );
    assert!(
        fs::symlink_metadata(&link)
            .expect("meta")
            .file_type()
            .is_symlink()
    );
    assert!(
        !home.join("dotfiles").exists(),
        "nothing created at the target"
    );
}

#[cfg(unix)]
#[test]
fn setup_writes_through_a_symlink_and_keeps_the_mode() {
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    let home = scratch("setup-symlink");
    let real = home.join("dotfiles/settings.json");
    fs::create_dir_all(real.parent().expect("parent")).expect("mkdir");
    fs::write(&real, "{}\n").expect("write");
    fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).expect("chmod");
    fs::create_dir_all(home.join(".claude")).expect("mkdir");
    let link = home.join(".claude/settings.json");
    symlink(&real, &link).expect("symlink");

    let o = tde(&["setup", "claude", "--home", home.to_str().expect("utf-8")]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).contains("is a symlink"), "{}", stdout(&o));
    let meta = fs::symlink_metadata(&link).expect("meta");
    assert!(meta.file_type().is_symlink(), "the link survives");
    assert!(
        fs::read_to_string(&real)
            .expect("read")
            .contains("tde hook claude Stop")
    );
    let mode = fs::metadata(&real).expect("meta").permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    assert!(
        !fs::read_dir(home.join("dotfiles"))
            .expect("dir")
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().contains("tde-backup")),
        "backups stay next to the link, out of the dotfiles repo"
    );
}

#[test]
fn setup_hermes_writes_hooks_and_the_allowlist_in_a_scratch_home() {
    let home = scratch("setup-hermes");
    let dir = home.join(".hermes");
    fs::create_dir_all(&dir).expect("mkdir");
    let original =
        "model:\n  default: x\nhooks:\n  pre_tool_call:\n    - command: /path/to/other-tool.sh\n";
    fs::write(dir.join("config.yaml"), original).expect("write");
    let h = home.to_str().expect("utf-8");
    // Never run a real hermes from a test.
    let no_hermes = [("TDE_HERMES_BIN", "/nonexistent/hermes")];

    let o = tde_piped(
        &["setup", "hermes", "--home", h, "--bin", "/path/to/tde"],
        "",
        &no_hermes,
    );
    assert!(o.status.success(), "{}", stderr(&o));
    let config = fs::read_to_string(dir.join("config.yaml")).expect("read");
    assert!(config.contains("/path/to/other-tool.sh"));
    assert!(config.contains("\"/path/to/tde hook hermes on_human_input_request\""));
    let allow = fs::read_to_string(dir.join("shell-hooks-allowlist.json")).expect("read");
    assert!(allow.contains("\"event\": \"on_stream_start\""), "{allow}");
    let o = tde_piped(
        &["setup", "hermes", "--home", h, "--status"],
        "",
        &no_hermes,
    );
    assert!(o.status.success(), "{}", stdout(&o));
    assert!(
        stdout(&o).contains("9 of 9 tde hooks approved"),
        "{}",
        stdout(&o)
    );

    let o = tde_piped(
        &["setup", "hermes", "--home", h, "--uninstall"],
        "",
        &no_hermes,
    );
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(
        fs::read_to_string(dir.join("config.yaml")).expect("read"),
        original
    );
    let allow = fs::read_to_string(dir.join("shell-hooks-allowlist.json")).expect("read");
    assert!(!allow.contains("tde hook"), "{allow}");
}

#[test]
fn setup_plugins_install_and_never_remove_a_foreign_file() {
    let home = scratch("setup-plugins");
    let h = home.to_str().expect("utf-8");
    let o = tde(&["setup", "opencode", "--home", h]);
    assert!(o.status.success(), "{}", stderr(&o));
    let path = home.join(".config/opencode/plugins/tde.js");
    assert!(
        fs::read_to_string(&path)
            .expect("read")
            .contains("tde-integration")
    );
    assert!(
        tde(&["setup", "opencode", "--home", h, "--status"])
            .status
            .success()
    );
    assert!(
        tde(&["setup", "opencode", "--home", h, "--uninstall"])
            .status
            .success()
    );
    assert!(!path.exists());

    let pi = home.join(".pi/agent/extensions/tde.ts");
    fs::create_dir_all(pi.parent().expect("parent")).expect("mkdir");
    fs::write(&pi, "my own extension\n").expect("write");
    assert!(
        !tde(&["setup", "pi", "--home", h, "--uninstall"])
            .status
            .success()
    );
    assert!(!tde(&["setup", "pi", "--home", h]).status.success());
    assert_eq!(fs::read_to_string(&pi).expect("read"), "my own extension\n");
}

#[test]
fn tmux_init_marks_the_focused_pane_viewed() {
    let o = tde(&["shell", "init", "tmux"]);
    assert!(o.status.success());
    let s = stdout(&o);
    assert!(
        s.contains("set-hook -g 'pane-focus-in[77]' ") && s.contains("tde hook tmux viewed"),
        "{s}"
    );
    assert!(
        !s.contains("-ga"),
        "an appending hook duplicates on reload: {s}"
    );

    // The event it sends marks a done agent in that pane, and only that one.
    let dir = scratch("tmux-viewed");
    let state = dir.to_str().expect("utf-8");
    for (agent, event, pane) in [
        ("claude", "Stop", "%1"),
        ("tmux", "viewed", "%1"),
        ("tmux", "viewed", "%2"),
    ] {
        let o = tde_piped(
            &["hook", agent, event],
            "{}",
            &[("TDE_STATE_DIR", state), ("TMUX_PANE", pane)],
        );
        assert!(o.status.success(), "{}", stderr(&o));
    }
    let log = read_events(&dir);
    assert_eq!(log.matches(r#""type":"viewed""#).count(), 2, "{log}");
}

#[test]
fn shell_init_prints_hooks_for_each_shell() {
    for (shell, marker) in [
        ("zsh", "add-zsh-hook precmd"),
        ("bash", "PROMPT_COMMAND"),
        ("fish", "fish_postexec"),
    ] {
        let o = tde(&["shell", "init", shell]);
        assert!(o.status.success());
        let s = stdout(&o);
        assert!(
            s.contains(marker) && s.contains("tde hook shell end"),
            "{shell}: {s}"
        );
    }
}

/// Each shell's start hook, run in that shell (skipped where it is not installed)
/// with a stub `tde` that records what it is sent: the shell's name and the
/// program, and nothing else of the command line.
#[cfg(unix)]
#[test]
fn shell_hooks_send_the_program_and_never_the_arguments() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = scratch("shell-hooks");
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).expect("bin");
    let log = dir.join("log");
    let stub = bin.join("tde");
    fs::write(
        &stub,
        format!(
            "#!/bin/sh\nprintf '%s :: %s\\n' \"$*\" \"$(cat)\" >> '{}'\n",
            log.display()
        ),
    )
    .expect("stub");
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).expect("chmod");
    let line = r#"FOO=s3cret sudo /opt/bin/mise run "build --token=abc""#;
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    for (shell, args, run) in [
        ("zsh", vec!["-f", "-c"], format!("_tde_preexec '{line}'")),
        (
            "bash",
            vec!["--norc", "-i", "-c"],
            format!("history -s '{line}'; _tde_preexec"),
        ),
        (
            "fish",
            vec!["--no-config", "-c"],
            format!("_tde_preexec '{line}'"),
        ),
    ] {
        let found = std::process::Command::new(shell)
            .arg("-c")
            .arg("true")
            .output()
            .is_ok_and(|o| o.status.success());
        if !found {
            continue;
        }
        let script = dir.join(format!("init.{shell}"));
        fs::write(&script, stdout(&tde(&["shell", "init", shell]))).expect("script");
        let _ = fs::remove_file(&log);
        let body = format!("source '{}'; {run}; wait; sleep 0.3", script.display());
        let mut cmd = std::process::Command::new(shell);
        cmd.args(&args).arg(&body).env("PATH", &path);
        let o = cmd.output().expect("run the shell");
        assert!(
            o.status.success(),
            "{shell}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        let mut sent = String::new();
        for _ in 0..30 {
            sent = fs::read_to_string(&log).unwrap_or_default();
            if !sent.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert_eq!(
            sent.trim(),
            format!(r#"hook shell start :: {{"shell":"{shell}","command":"mise"}}"#),
            "{shell}"
        );
        assert!(
            !sent.contains("s3cret") && !sent.contains("abc"),
            "{shell}: {sent}"
        );
    }
}

/// The flat palette shape templates write, inverted like some wallpaper palettes:
/// ANSI 7 and 8 are dark and ANSI 1 to 6 are near-identical. Generic invented values.
fn inverted_flat_palette() -> String {
    let mut c = vec!["#1c1a24".to_owned()];
    c.extend((1..=6).map(|i| format!("#{:02x}{:02x}{:02x}", 0x18 + i, 0x20 + i, 0x18 + i)));
    c.push("#28232f".to_owned());
    c.push("#3d3550".to_owned());
    c.extend((9..16).map(|_| "#a09088".to_owned()));
    let colors: Vec<_> = c
        .iter()
        .enumerate()
        .map(|(i, v)| format!("\"color{i}\": \"{v}\""))
        .collect();
    format!(
        r##"{{"background": "#3a2d5e", "foreground": "#e6e0ee", {}}}"##,
        colors.join(",")
    )
}

#[test]
fn theme_check_passes_the_dim_defaults_on_an_inverted_palette_and_names_the_file() {
    let dir = scratch("inverted");
    let palette = dir.join("inverted.json");
    fs::write(&palette, inverted_flat_palette()).expect("write");
    let none = dir.join("none.yaml");
    let args = |extra: &[&str]| {
        let mut a = vec![
            "--config",
            none.to_str().expect("utf-8"),
            "theme",
            "--check",
        ];
        a.extend_from_slice(extra);
        tde(&a)
    };
    let p = palette.to_str().expect("utf-8");
    let o = args(&["--palette", p]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).contains(p), "{}", stdout(&o));
    assert!(
        stderr(&o).contains("warning: status.blocked and status.done"),
        "{}",
        stderr(&o)
    );

    // The old ANSI defaults fail on the same palette.
    let old = dir.join("old.yaml");
    fs::write(
        &old,
        "theme:\n  text:\n    muted: white\n  status:\n    quiet: bright-black\n",
    )
    .expect("write");
    let o = tde(&[
        "--config",
        old.to_str().expect("utf-8"),
        "theme",
        "--check",
        "--palette",
        p,
    ]);
    assert!(!o.status.success());
    let err = stderr(&o);
    assert!(err.contains("text.muted on terminal background"), "{err}");
    assert!(err.contains("status.quiet on terminal background"), "{err}");
    assert!(err.contains(p), "{err}");
}

#[test]
fn theme_check_finds_a_wallust_palette_in_the_xdg_cache() {
    let dir = scratch("discover");
    let cache = dir.join("cache/wallust");
    fs::create_dir_all(&cache).expect("mkdir");
    fs::write(cache.join("colors.json"), flat_palette()).expect("write");
    // A color of your own (the terminal's text, `default`), so the flat palette
    // fails the check: tde's defaults alone only warn.
    let config = dir.join("config.yaml");
    fs::write(&config, FLAT_TEXT).expect("write");
    let o = bin()
        .args(["--config", config.to_str().expect("utf-8")])
        .args(["theme", "--check"])
        .env_remove("TDE_CONFIG")
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .output()
        .expect("run tde");
    assert!(!o.status.success(), "{}", stderr(&o));
    assert!(stderr(&o).contains("colors.json"), "{}", stderr(&o));
}

// ── tde worktree ──────────────────────────────────────────────────────────────
// Temp repos and worktrees under the scratch dir only, with git's global and system
// config shut out (no user hooks, templates or push refspecs). Skips without git;
// TDE_REQUIRE_GIT=1 (CI) makes a missing git fail instead.

/// A sandbox for one worktree test: a scratch HOME, state dir and config, and git
/// with no global or system config.
struct GitBox {
    dir: PathBuf,
}

impl GitBox {
    /// `None` when git is not installed and not required.
    fn new(name: &str) -> Option<Self> {
        let have_git = spawn("git")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success());
        if !have_git {
            assert!(
                std::env::var_os("TDE_REQUIRE_GIT").is_none(),
                "TDE_REQUIRE_GIT is set but git is not installed"
            );
            eprintln!("skipping: git not installed");
            return None;
        }
        let dir = scratch(name);
        for d in ["home", "state"] {
            fs::create_dir_all(dir.join(d)).expect("mkdir");
        }
        // No background auto-maintenance: git detaches it after a commit or fetch,
        // and its lock files under `.git/objects` would come and go under a test
        // that compares the tree before and after.
        fs::write(
            dir.join("gitconfig"),
            "[maintenance]\n\tauto = false\n[gc]\n\tauto = 0\n",
        )
        .expect("write gitconfig");
        Some(Self { dir })
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.dir.join(rel)
    }

    fn env(&self, cmd: &mut Command) {
        cmd.env("HOME", self.path("home"))
            .env("GIT_CONFIG_GLOBAL", self.path("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "tde test")
            .env("GIT_AUTHOR_EMAIL", "user@example.com")
            .env("GIT_COMMITTER_NAME", "tde test")
            .env("GIT_COMMITTER_EMAIL", "user@example.com")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("TDE_SNAPSHOT_DIR");
    }

    /// Run git in `dir` (relative to the box), and require it to succeed.
    fn git(&self, dir: &str, args: &[&str]) {
        let mut cmd = spawn("git");
        cmd.arg("-C").arg(self.path(dir)).args(args);
        self.env(&mut cmd);
        let o = cmd.output().expect("run git");
        assert!(o.status.success(), "git {args:?}: {}", stderr(&o));
    }

    /// A repo `name` with one commit on `master`, pushed to a bare remote.
    fn repo(&self, name: &str) {
        let bare = format!("remotes/{name}.git");
        fs::create_dir_all(self.path(&bare)).expect("mkdir");
        self.git(&bare, &["init", "-q", "--bare", "-b", "master"]);
        fs::create_dir_all(self.path(name)).expect("mkdir");
        self.git(name, &["init", "-q", "-b", "master"]);
        fs::write(self.path(name).join("README"), "x\n").expect("write");
        self.git(name, &["add", "README"]);
        self.git(name, &["commit", "-q", "-m", "init"]);
        let url = self.path(&bare);
        self.git(
            name,
            &["remote", "add", "origin", url.to_str().expect("utf-8")],
        );
        self.git(name, &["push", "-q", "-u", "origin", "master"]);
    }

    /// `git worktree add -b branch` from `repo` at `rel`.
    fn worktree(&self, repo: &str, rel: &str, branch: &str) {
        let at = self.path(rel);
        fs::create_dir_all(at.parent().expect("parent")).expect("mkdir");
        self.git(
            repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                branch,
                at.to_str().expect("utf-8"),
            ],
        );
    }

    fn tde(&self, args: &[&str]) -> Output {
        let mut cmd = bin();
        cmd.args(args)
            .env("TDE_CONFIG", self.path("config.yaml"))
            .env("TDE_STATE_DIR", self.path("state"));
        self.env(&mut cmd);
        cmd.output().expect("run tde")
    }

    /// tde with `PATH` set to `path` only.
    fn tde_path(&self, args: &[&str], path: &std::path::Path) -> Output {
        let mut cmd = bin();
        cmd.args(args)
            .env("TDE_CONFIG", self.path("config.yaml"))
            .env("TDE_STATE_DIR", self.path("state"));
        self.env(&mut cmd);
        cmd.env("PATH", path);
        cmd.output().expect("run tde")
    }

    fn ok(&self, args: &[&str]) -> String {
        let o = self.tde(args);
        assert!(o.status.success(), "tde {args:?}: {}", stderr(&o));
        stdout(&o)
    }

    fn ls_json(&self) -> Vec<serde_json::Value> {
        let out = self.ok(&["worktree", "ls", "--json"]);
        serde_json::from_str(&out).expect("ls --json is JSON")
    }
}

/// One repo with two linked worktrees laid out by the default template.
fn adopted_box(name: &str) -> Option<GitBox> {
    let b = GitBox::new(name)?;
    b.repo("api");
    b.worktree("api", "home/worktrees/big-change/api", "feat/big-change");
    b.worktree("api", "home/elsewhere/spike", "spike/try");
    let out = b.ok(&["worktree", "adopt", b.path("api").to_str().expect("utf-8")]);
    assert_eq!(out.matches("adopted").count(), 2, "{out}");
    Some(b)
}

#[test]
fn worktree_adopt_imports_from_git_worktree_list_and_is_idempotent() {
    let Some(b) = adopted_box("wt-adopt") else {
        return;
    };
    let rows = b.ls_json();
    assert_eq!(rows.len(), 2);
    let big = rows
        .iter()
        .find(|r| r["branch"] == "feat/big-change")
        .expect("big-change row");
    assert_eq!(
        big["feature"], "big-change",
        "feature from the path template"
    );
    assert_eq!(big["repo"], "api");
    assert_eq!(big["origin"], "adopted");
    let spike = rows
        .iter()
        .find(|r| r["branch"] == "spike/try")
        .expect("spike row");
    assert_eq!(
        spike["feature"], "spike-try",
        "outside the template: the branch"
    );

    // Again, from inside a linked worktree: nothing new.
    let out = b.ok(&[
        "worktree",
        "adopt",
        b.path("home/worktrees/big-change/api")
            .to_str()
            .expect("utf-8"),
    ]);
    assert!(!out.contains("adopted"), "{out}");
    assert_eq!(out.matches("already").count(), 2, "{out}");
    assert_eq!(b.ls_json().len(), 2);
}

#[test]
fn worktree_adopt_dry_run_records_nothing() {
    let Some(b) = GitBox::new("wt-dry") else {
        return;
    };
    b.repo("api");
    b.worktree("api", "home/worktrees/f/api", "f");
    let out = b.ok(&[
        "worktree",
        "adopt",
        "--dry-run",
        b.path("api").to_str().expect("utf-8"),
    ]);
    assert!(out.contains("would adopt"), "{out}");
    assert!(b.ls_json().is_empty());
    let out = b.ok(&["worktree", "ls"]);
    assert!(out.contains("tde worktree adopt"), "{out}");
}

#[test]
fn worktree_ls_shows_dirty_ahead_and_pushed() {
    let Some(b) = adopted_box("wt-state") else {
        return;
    };
    let big = "home/worktrees/big-change/api";
    // Push the big-change branch, then commit once more and leave a file untracked.
    b.git(big, &["push", "-q", "-u", "origin", "feat/big-change"]);
    let rows = b.ls_json();
    let row = |rows: &[serde_json::Value], branch: &str| {
        rows.iter()
            .find(|r| r["branch"] == branch)
            .cloned()
            .expect("row")
    };
    let pushed = row(&rows, "feat/big-change");
    assert_eq!(pushed["git"]["pushed"], true, "{pushed}");
    assert_eq!(pushed["git"]["dirty"], false);
    assert_eq!(pushed["drift"], serde_json::Value::Null);
    assert_eq!(
        row(&rows, "spike/try")["git"]["pushed"],
        false,
        "no upstream"
    );

    fs::write(b.path(big).join("new.txt"), "x\n").expect("write");
    b.git(big, &["add", "new.txt"]);
    b.git(big, &["commit", "-q", "-m", "more"]);
    fs::write(b.path(big).join("untracked.txt"), "x\n").expect("write");
    let after = row(&b.ls_json(), "feat/big-change");
    assert_eq!(after["git"]["ahead"], 1, "{after}");
    assert_eq!(after["git"]["pushed"], false);
    assert_eq!(after["git"]["dirty"], true);

    let text = b.ok(&["worktree", "ls", "--feature", "big-change"]);
    assert!(text.starts_with("FEATURE"), "{text}");
    assert!(text.contains("dirty 1"), "{text}");
    assert!(text.contains("1 to push"), "{text}");
    assert!(
        text.contains("~/worktrees/big-change/api"),
        "home shown as ~: {text}"
    );
    assert!(!text.contains("spike"), "--feature filters: {text}");
}

#[test]
fn worktree_ls_shows_drift_and_repair_fixes_only_the_record() {
    let Some(b) = adopted_box("wt-drift") else {
        return;
    };
    // By hand: delete one worktree's directory, switch the other's branch.
    fs::remove_dir_all(b.path("home/elsewhere/spike")).expect("rm");
    b.git(
        "home/worktrees/big-change/api",
        &["checkout", "-q", "-b", "feat/renamed"],
    );

    let text = b.ok(&["worktree", "ls"]);
    assert!(text.contains("missing"), "{text}");
    assert!(text.contains("branch now feat/renamed"), "{text}");
    assert!(text.contains("2 records disagree with git"), "{text}");
    let kinds: Vec<String> = b
        .ls_json()
        .iter()
        .map(|r| r["drift"]["kind"].as_str().unwrap_or("").to_owned())
        .collect();
    assert!(kinds.contains(&"missing".to_owned()), "{kinds:?}");
    assert!(kinds.contains(&"branch".to_owned()), "{kinds:?}");

    let plan = b.ok(&["worktree", "repair", "--dry-run"]);
    assert!(plan.contains("would forget"), "{plan}");
    assert!(plan.contains("would branch"), "{plan}");
    assert_eq!(b.ls_json().len(), 2, "dry run changes nothing");

    let before = list_tree(&b.path("home"));
    let out = b.ok(&["worktree", "repair"]);
    assert!(out.contains("forget"), "{out}");
    assert_eq!(
        list_tree(&b.path("home")),
        before,
        "repair never touches files"
    );

    let rows = b.ls_json();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["branch"], "feat/renamed");
    assert_eq!(rows[0]["drift"], serde_json::Value::Null);
    assert!(b.ok(&["worktree", "repair"]).contains("nothing to repair"));
}

/// `tde worktree snapshot` with a scratch config and state dir, and no
/// `TDE_SNAPSHOT_DIR` from the environment.
fn snapshot_cmd(dir: &std::path::Path, args: &[&str]) -> Output {
    bin()
        .args(["worktree", "snapshot"])
        .args(args)
        .env("TDE_CONFIG", dir.join("none.yaml"))
        .env("TDE_STATE_DIR", dir.join("state"))
        .env_remove("TDE_SNAPSHOT_DIR")
        .output()
        .expect("run tde")
}

#[test]
fn worktree_snapshot_that_fails_exits_non_zero() {
    let dir = scratch("snapshot-fails");
    let out = dir.join("out");
    let o = snapshot_cmd(
        &dir,
        &[
            "no-such-item",
            "--sink",
            "directory",
            "--output",
            out.to_str().expect("utf-8"),
        ],
    );
    assert!(!o.status.success(), "{}", stderr(&o));
    assert!(stderr(&o).contains("no worktree found"), "{}", stderr(&o));
    assert!(!out.exists(), "nothing written");
}

#[test]
fn worktree_snapshot_with_no_inbox_is_a_quiet_no_op() {
    let dir = scratch("snapshot-unconfigured");
    let o = snapshot_cmd(&dir, &["no-such-item"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stderr(&o).contains("no vault inbox"), "{}", stderr(&o));
    assert_eq!(
        fs::read_dir(&dir).expect("read").count(),
        0,
        "no state dir, no note"
    );
}

#[test]
fn worktree_snapshot_writes_to_the_configured_dir() {
    let Some(b) = adopted_box("wt-snapshot") else {
        return;
    };
    let inbox = b.path("inbox");
    fs::write(
        b.path("config.yaml"),
        format!(
            "worktree:\n  snapshot_dir: \"{}\"\n",
            inbox.to_str().expect("utf-8")
        ),
    )
    .expect("write config");
    fs::write(b.path("home/worktrees/big-change/api/new.txt"), "x\n").expect("write");
    let id = b
        .ls_json()
        .iter()
        .find(|r| r["branch"] == "feat/big-change")
        .expect("big-change row")["id"]
        .to_string();
    let o = b.tde(&["worktree", "snapshot", &id]);
    assert!(o.status.success(), "{}", stderr(&o));
    let notes: Vec<_> = fs::read_dir(&inbox)
        .expect("inbox written")
        .map(|e| e.expect("entry").file_name().into_string().expect("utf-8"))
        .collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].starts_with("snapshot-big-change-api-") && notes[0].ends_with(".md"),
        "the host is in the id: {notes:?}"
    );
    let note = fs::read_to_string(inbox.join(&notes[0])).expect("read note");
    assert!(
        note.contains("- commit or discard 1 uncommitted change\n"),
        "{note}"
    );
    assert!(
        note.contains("- push the branch: it has no upstream\n"),
        "{note}"
    );
}

#[test]
fn worktree_repair_follows_a_moved_worktree() {
    let Some(b) = adopted_box("wt-move") else {
        return;
    };
    b.git(
        "api",
        &[
            "worktree",
            "move",
            b.path("home/elsewhere/spike").to_str().expect("utf-8"),
            b.path("home/elsewhere/spike-moved")
                .to_str()
                .expect("utf-8"),
        ],
    );
    let out = b.ok(&["worktree", "repair"]);
    assert!(out.contains("move"), "{out}");
    let rows = b.ls_json();
    let spike = rows
        .iter()
        .find(|r| r["branch"] == "spike/try")
        .expect("kept");
    assert!(
        spike["path"]
            .as_str()
            .is_some_and(|p| p.ends_with("spike-moved")),
        "{spike}"
    );
    assert_eq!(spike["drift"], serde_json::Value::Null);
}

#[test]
fn worktree_path_template_comes_from_config() {
    let Some(b) = GitBox::new("wt-template") else {
        return;
    };
    fs::write(
        b.path("config.yaml"),
        "worktree:\n  path: ~/wt/{repo}-{feature}\n",
    )
    .expect("write");
    b.repo("api");
    b.worktree("api", "home/wt/api-big-change", "x");
    b.ok(&["worktree", "adopt", b.path("api").to_str().expect("utf-8")]);
    assert_eq!(b.ls_json()[0]["feature"], "big-change");

    fs::write(b.path("config.yaml"), "worktree:\n  path: ~/wt/{nope}\n").expect("write");
    let o = b.tde(&["worktree", "ls"]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("unknown placeholder `{nope}`"),
        "{}",
        stderr(&o)
    );
}

#[test]
fn worktree_ls_does_not_mistake_a_surrounding_checkout_for_the_worktree() {
    let Some(b) = adopted_box("wt-inside") else {
        return;
    };
    // The worktree is deleted by hand and an empty directory left at its path,
    // inside another checkout: git would answer for that checkout.
    let big = b.path("home/worktrees/big-change/api");
    fs::remove_dir_all(&big).expect("rm");
    b.git("home/worktrees", &["init", "-q"]);
    fs::create_dir_all(&big).expect("mkdir");
    let rows = b.ls_json();
    let row = rows
        .iter()
        .find(|r| r["feature"] == "big-change")
        .expect("row");
    assert_eq!(row["drift"]["kind"], "not-a-worktree", "{row}");
    assert!(b.ok(&["worktree", "ls"]).contains("is not a git worktree"));
}

#[test]
fn worktree_repair_keeps_an_empty_directory_unless_told_to_forget() {
    let Some(b) = adopted_box("wt-empty") else {
        return;
    };
    // An unmounted disk leaves an empty mount point where the worktree was.
    let big = b.path("home/worktrees/big-change/api");
    fs::remove_dir_all(&big).expect("rm");
    fs::create_dir_all(&big).expect("mkdir");
    b.git("api", &["worktree", "prune"]);

    for args in [
        &["worktree", "repair", "--dry-run"][..],
        &["worktree", "repair"][..],
    ] {
        let out = b.ok(args);
        assert!(out.contains("kept    big-change/api"), "{args:?}: {out}");
        assert!(out.contains("left as is"), "{out}");
        assert!(out.contains("--forget"), "{out}");
        assert!(!out.contains("forget  "), "{args:?}: {out}");
    }
    assert_eq!(b.ls_json().len(), 2, "nothing forgotten");

    // --forget names it by path: only then is it forgotten, and the files stay.
    let before = list_tree(&b.path("home"));
    let out = b.ok(&[
        "worktree",
        "repair",
        "--forget",
        big.to_str().expect("utf-8"),
    ]);
    assert!(out.contains("forget  big-change/api"), "{out}");
    assert_eq!(list_tree(&b.path("home")), before);
    let rows = b.ls_json();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0]["feature"], "spike-try",
        "--forget touches only what it names"
    );
}

#[test]
fn worktree_repair_keeps_a_record_whose_repo_is_gone_unless_told_to_forget() {
    let Some(b) = adopted_box("wt-norepo") else {
        return;
    };
    // The repo and the worktree both vanish, as on a disk that is not mounted.
    fs::rename(b.path("api"), b.path("api-elsewhere")).expect("mv repo");
    fs::remove_dir_all(b.path("home/worktrees/big-change/api")).expect("rm");
    // The other worktree's .git now points at a repo that is not there: git
    // fails on it, so it is an error (exit 1), also left as is.
    let o = b.tde(&["worktree", "repair"]);
    assert!(!o.status.success());
    assert!(
        stdout(&o).contains("its repo is missing too"),
        "{}",
        stdout(&o)
    );
    assert!(
        stderr(&o).contains("spike-try/api: cannot read git state"),
        "{}",
        stderr(&o)
    );
    let rows = b.tde(&["worktree", "ls", "--json"]);
    let rows: Vec<serde_json::Value> = serde_json::from_slice(&rows.stdout).expect("json");
    assert_eq!(rows.len(), 2);

    let o = b.tde(&["worktree", "repair", "--forget", "big-change"]);
    assert!(
        stdout(&o).contains("forget  big-change/api"),
        "{}",
        stdout(&o)
    );
    let rows = b.tde(&["worktree", "ls", "--json"]);
    let rows: Vec<serde_json::Value> = serde_json::from_slice(&rows.stdout).expect("json");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["feature"], "spike-try");
}

#[test]
fn worktree_repair_dry_run_takes_no_write_lock() {
    let Some(b) = adopted_box("wt-lock") else {
        return;
    };
    fs::remove_dir_all(b.path("home/worktrees/big-change/api")).expect("rm");
    // Another writer holds the database's write lock for the whole run.
    let db = rusqlite::Connection::open(b.path("state/tde.db")).expect("open db");
    db.execute_batch("BEGIN IMMEDIATE")
        .expect("take the write lock");
    let started = std::time::Instant::now();
    let out = b.ok(&["worktree", "repair", "--dry-run"]);
    assert!(out.contains("would forget"), "{out}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(4),
        "dry run waited on the lock"
    );
    db.execute_batch("ROLLBACK").expect("release");
}

/// A git that cannot read the worktree must never cost a record: `ls` and
/// `repair` report the error, exit non-zero and keep the record as it is.
fn assert_git_failure_keeps_records(b: &GitBox, path: &std::path::Path, what: &str) {
    for args in [
        &["worktree", "repair", "--dry-run"][..],
        &["worktree", "repair"][..],
        &["worktree", "ls"][..],
    ] {
        let o = b.tde_path(args, path);
        let (out, err) = (stdout(&o), stderr(&o));
        assert!(!o.status.success(), "{what}: {args:?} must fail: {out}");
        assert!(!out.contains("forget"), "{what}: {args:?}: {out}");
        assert!(
            err.contains("cannot read git state"),
            "{what}: {args:?}: {err}"
        );
    }
    let rows = b.ls_json();
    assert_eq!(rows.len(), 2, "{what}: every record kept");
    assert!(
        rows.iter().all(|r| r["drift"].is_null()),
        "{what}: {rows:?}"
    );
}

#[test]
fn worktree_repair_without_git_on_path_keeps_every_record() {
    let Some(b) = adopted_box("wt-nogit") else {
        return;
    };
    let empty = b.path("empty-bin");
    fs::create_dir_all(&empty).expect("mkdir");
    assert_git_failure_keeps_records(&b, &empty, "git off PATH");
}

#[cfg(unix)]
#[test]
fn worktree_repair_keeps_records_when_git_refuses() {
    use std::os::unix::fs::PermissionsExt as _;
    let Some(b) = adopted_box("wt-refuse") else {
        return;
    };
    // A git that refuses every repo, as git does under a safe.directory check.
    let bin_dir = b.path("refusing-bin");
    fs::create_dir_all(&bin_dir).expect("mkdir");
    let git = bin_dir.join("git");
    fs::write(
        &git,
        "#!/bin/sh\necho \"fatal: detected dubious ownership in repository\" >&2\nexit 128\n",
    )
    .expect("write stub");
    fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).expect("chmod");
    assert_git_failure_keeps_records(&b, &bin_dir, "git refuses");
}

#[test]
fn worktree_repair_never_moves_two_records_to_one_path() {
    let Some(b) = GitBox::new("wt-two-stale") else {
        return;
    };
    b.repo("api");
    let p = |rel: &str| b.path(rel).to_str().expect("utf-8").to_owned();
    // Two records on one branch, both stale: adopt at A, move to B, adopt at B,
    // then move to C, which no record names.
    b.worktree("api", "home/w/a", "feat/one");
    b.ok(&["worktree", "adopt", &p("api")]);
    b.git("api", &["worktree", "move", &p("home/w/a"), &p("home/w/b")]);
    b.ok(&["worktree", "adopt", &p("api")]);
    b.git("api", &["worktree", "move", &p("home/w/b"), &p("home/w/c")]);
    assert_eq!(b.ls_json().len(), 2);

    let plan = b.ok(&["worktree", "repair", "--dry-run"]);
    assert_eq!(plan.matches("would move").count(), 1, "{plan}");
    assert_eq!(plan.matches("would forget").count(), 1, "{plan}");

    let out = b.ok(&["worktree", "repair"]);
    assert_eq!(out.matches("move").count(), 1, "{out}");
    let rows = b.ls_json();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(
        rows[0]["path"]
            .as_str()
            .is_some_and(|x| x.ends_with("/w/c")),
        "{rows:?}"
    );
    assert!(rows[0]["drift"].is_null());
}

#[test]
fn worktree_adopt_refuses_a_dot_feature() {
    let Some(b) = GitBox::new("wt-dots") else {
        return;
    };
    b.repo("api");
    b.worktree("api", "home/w/f", "f");
    for bad in ["..", ".", "a/b"] {
        let o = b.tde(&[
            "worktree",
            "adopt",
            "--feature",
            bad,
            b.path("api").to_str().expect("utf-8"),
        ]);
        assert!(!o.status.success(), "--feature {bad}");
        assert!(
            stderr(&o).contains("not a directory name"),
            "{}",
            stderr(&o)
        );
    }
    assert!(b.ls_json().is_empty());
}

/// Every path under `dir`, sorted: a cheap picture of the file tree.
fn list_tree(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_owned()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).expect("read dir").flatten() {
            let p = e.path();
            if p.is_dir() && !p.is_symlink() {
                stack.push(p.clone());
            }
            out.push(p);
        }
    }
    out.sort();
    out
}

#[test]
fn context_without_a_terminal_fails_fast_and_checks_its_flags() {
    let dir = scratch("context-no-tty");
    let p = dir.join("config.yaml");
    let p = p.to_str().expect("utf-8 path");
    let o = tde(&["--config", p, "context", "--fake"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("needs a terminal"), "{}", stderr(&o));
    let o = tde(&["--config", p, "context", "--tab", "nope"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("unknown tab"), "{}", stderr(&o));
    let o = tde(&["context", "--help"]);
    assert!(o.status.success());
    assert!(stdout(&o).contains("--follow"), "{}", stdout(&o));
}

#[test]
fn hook_records_a_claude_todo_list_and_ignores_other_tools() {
    let dir = scratch("hook-todos");
    let state = dir.to_str().expect("utf-8");
    let payload = r#"{"session_id":"s1","hook_event_name":"PostToolUse","tool_name":"TodoWrite","tool_input":{"todos":[{"content":"Run the suite","status":"in_progress","activeForm":"Running"}]},"tool_response":{"oldTodos":[],"newTodos":[]}}"#;
    let o = tde_piped(
        &["hook", "claude", "PostToolUse"],
        payload,
        &[("TDE_STATE_DIR", state), ("TMUX_PANE", "%4")],
    );
    assert!(o.status.success(), "{}", stderr(&o));
    let o = tde_piped(
        &["hook", "claude", "PostToolUse"],
        r#"{"session_id":"s1","tool_name":"Bash","tool_input":{"command":"ls"},"tool_response":{"stdout":"never stored"}}"#,
        &[("TDE_STATE_DIR", state), ("TMUX_PANE", "%4")],
    );
    assert!(o.status.success(), "{}", stderr(&o));
    let log = read_events(&dir);
    assert_eq!(log.lines().count(), 1, "{log}");
    assert!(log.contains(r#""type":"todos""#), "{log}");
    assert!(
        log.contains("Run the suite") && log.contains("in_progress"),
        "{log}"
    );
    assert!(!log.contains("never stored"), "{log}");
}

/// The command `tde setup claude` writes for `event`: this tde's full path, so the
/// hook finds it whatever PATH Claude was started with.
fn claude_hook(event: &str) -> String {
    let exe = fs::canonicalize(env!("CARGO_BIN_EXE_tde")).expect("tde");
    format!("{} hook claude {event}", exe.display())
}

#[test]
fn setup_claude_runs_this_tdes_full_path_and_status_flags_a_gone_one() {
    let home = scratch("setup-claude-path");
    let h = home.to_str().expect("utf-8");
    let o = tde(&["setup", "claude", "--home", h]);
    assert!(o.status.success(), "{}", stderr(&o));
    let settings = home.join(".claude/settings.json");
    let text = fs::read_to_string(&settings).expect("read");
    assert!(text.contains(&claude_hook("Stop")), "{text}");
    let o = tde(&["setup", "claude", "--home", h, "--status"]);
    assert!(o.status.success(), "{}", stdout(&o));
    assert!(stdout(&o).contains("runs:"), "{}", stdout(&o));
    // tde moved away: the hooks run a file that is gone, and status says so.
    let exe = fs::canonicalize(env!("CARGO_BIN_EXE_tde")).expect("tde");
    let gone = home.join("old/bin/tde");
    fs::write(
        &settings,
        text.replace(exe.to_str().expect("utf-8"), gone.to_str().expect("utf-8")),
    )
    .expect("write");
    let o = tde(&["setup", "claude", "--home", h, "--status"]);
    assert!(!o.status.success(), "{}", stdout(&o));
    assert!(
        stdout(&o).contains("gone (run tde setup again)"),
        "{}",
        stdout(&o)
    );
    // An older install's bare `tde` is the agent's PATH's: said, not a failure.
    fs::write(&settings, text.replace(exe.to_str().expect("utf-8"), "tde")).expect("write");
    let o = tde(&["setup", "claude", "--home", h, "--status"]);
    assert!(o.status.success(), "{}", stdout(&o));
    assert!(
        stdout(&o).contains("from the agent's PATH"),
        "{}",
        stdout(&o)
    );
    // `--bin` still names another command.
    let o = tde(&["setup", "claude", "--home", h, "--bin", "tde"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(
        fs::read_to_string(&settings)
            .expect("read")
            .contains("\"tde hook claude Stop\""),
        "--bin tde"
    );
}

#[test]
fn setup_claude_hooks_only_the_todo_and_task_tools_after_each_call() {
    let home = scratch("setup-claude-todos");
    let h = home.to_str().expect("utf-8");
    let o = tde(&["setup", "claude", "--home", h]);
    assert!(o.status.success(), "{}", stderr(&o));
    let v: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(home.join(".claude/settings.json")).expect("read"),
    )
    .expect("json");
    let groups = v["hooks"]["PostToolUse"].as_array().expect("PostToolUse");
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["matcher"], "TodoWrite|TaskCreate|TaskUpdate");
    assert_eq!(
        groups[0]["hooks"][0]["command"],
        claude_hook("PostToolUse").as_str()
    );
    let o = tde(&["setup", "claude", "--home", h, "--status"]);
    assert!(o.status.success(), "{}", stdout(&o));
}

/// `$TMUX` naming the server on `socket`, for a child process. The socket must be an
/// absolute, non-empty path: tmux reads an empty socket in `$TMUX` as its default
/// socket, which would be the user's own server.
fn tmux_var(socket: &std::path::Path) -> String {
    assert!(
        socket.is_absolute() && socket.file_name().is_some(),
        "refusing a $TMUX socket that is not an absolute path: {socket:?}"
    );
    format!("{},1,0", socket.display())
}

/// A private tmux server for the context sidebar, killed on drop.
#[cfg(unix)]
struct PrivateTmux {
    /// The `-L` name.
    name: String,
    /// Its socket file, recorded once at creation, so `Drop` can remove it even
    /// when the server is already gone.
    path: PathBuf,
}

#[cfg(unix)]
impl PrivateTmux {
    fn start(name: &str, cmd: &str) -> Option<Self> {
        Self::start_sized(name, cmd, 42)
    }

    /// [`PrivateTmux::start`] with a window `cols` columns wide.
    fn start_sized(name: &str, cmd: &str, cols: u16) -> Option<Self> {
        if spawn("tmux").arg("-V").output().is_err() {
            assert!(
                std::env::var_os("TDE_REQUIRE_TMUX").is_none(),
                "TDE_REQUIRE_TMUX is set but tmux is not on PATH"
            );
            eprintln!("skipping: tmux is not on PATH");
            return None;
        }
        let socket = format!("tde-ctx-{name}-{}", std::process::id());
        // Panes start outside any checkout: the test's own repo would show its
        // branch's MR and stack in what is meant to be a plain pane.
        let cwd = std::env::temp_dir();
        let mut c = spawn("tmux");
        let ok = c
            .args(["-L", &socket, "-f", "/dev/null", "new-session", "-d", "-c"])
            .arg(&cwd)
            .args(["-x", &cols.to_string(), "-y", "30", cmd])
            .status()
            .expect("tmux")
            .success();
        assert!(ok, "private tmux server");
        let mut c = spawn("tmux");
        let o = c
            .args(["-L", &socket, "display-message", "-p", "#{socket_path}"])
            .output()
            .expect("tmux");
        let path = PathBuf::from(String::from_utf8_lossy(&o.stdout).trim());
        assert!(
            o.status.success()
                && path.is_absolute()
                && path.file_name().is_some_and(|n| n == socket.as_str()),
            "private tmux server {socket} has no socket of its own: {path:?}"
        );
        Some(Self { name: socket, path })
    }

    /// Run tmux on this server, and fail the test if tmux fails: a call that falls
    /// through (the server is gone) must never pass for an empty answer.
    fn tmux(&self, args: &[&str]) -> String {
        let o = self.tmux_output(args);
        assert!(
            o.status.success(),
            "tmux -L {} {}: {}",
            self.name,
            args.join(" "),
            String::from_utf8_lossy(&o.stderr).trim()
        );
        String::from_utf8_lossy(&o.stdout).into_owned()
    }

    /// Run tmux on this server and hand back what happened, for a call that may
    /// fail on purpose.
    fn tmux_output(&self, args: &[&str]) -> Output {
        let mut c = spawn("tmux");
        // A pane it opens without `-c` starts where this command runs: outside any
        // checkout, as the server's first one does.
        c.current_dir(std::env::temp_dir())
            .arg("-L")
            .arg(&self.name)
            .args(args)
            .output()
            .expect("tmux")
    }

    /// `$TMUX` for a child that should act on this server, and only on it. The
    /// socket must be an absolute path named exactly as this server's `-L` name:
    /// an empty `$TMUX` socket means tmux's default socket, the user's own server.
    fn tmux_var(&self) -> String {
        let o = self.tmux_output(&["display-message", "-p", "#{socket_path}"]);
        let socket = String::from_utf8_lossy(&o.stdout).trim().to_owned();
        let path = std::path::Path::new(&socket);
        assert!(
            o.status.success()
                && path.is_absolute()
                && path.file_name().is_some_and(|n| n == self.name.as_str()),
            "refusing to run tde: private tmux server {} is not answering (socket {socket:?})",
            self.name
        );
        tmux_var(path)
    }

    /// A pane's screen, once it shows `want` (up to ten seconds: the sidebar
    /// re-reads panes every five).
    fn wait_for(&self, pane: &str, want: &str) -> String {
        let mut screen = String::new();
        for _ in 0..100 {
            screen = self.tmux(&["capture-pane", "-p", "-t", pane]);
            if screen.contains(want) {
                return screen;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("`{want}` never appeared:\n{screen}");
    }
}

#[cfg(unix)]
impl Drop for PrivateTmux {
    fn drop(&mut self) {
        // kill-server leaves the socket file behind. Its path was recorded (and
        // checked to be this test's own `tde-ctx-*` socket) when the server
        // started, so it is removed even if the test already killed the server.
        let _ = spawn("tmux")
            .args(["-L", &self.name, "kill-server"])
            .status();
        let _ = fs::remove_file(&self.path);
    }
}

/// A private tmux server's panes run on the scratch home and state of [`spawn`],
/// never the user's: a tde started in one (a nav, a status line) would otherwise
/// open and migrate the real `tde.db`.
#[cfg(unix)]
#[test]
fn a_private_tmux_server_s_panes_see_the_scratch_state() {
    let Some(t) = PrivateTmux::start_sized(
        "scratch-env",
        "printenv TDE_STATE_DIR HOME XDG_CONFIG_HOME; sleep 30",
        250,
    ) else {
        return;
    };
    let home = tmux_home().to_str().expect("utf-8");
    let screen = t.wait_for("%0", "tmux-home/config");
    let lines: Vec<&str> = screen.lines().map(str::trim).collect();
    assert!(
        lines.contains(&format!("{home}/state").as_str()),
        "{screen}"
    );
    assert!(lines.contains(&home), "{screen}");
    assert!(
        lines.contains(&format!("{home}/config").as_str()),
        "{screen}"
    );
}

/// Re-sourcing `tmux.conf` (`prefix r`) must not stack copies of what tde prints:
/// one focus hook however often the file is read, and another tool's
/// `pane-focus-in` hook left alone.
#[cfg(unix)]
#[test]
fn tmux_output_is_idempotent_when_sourced_again() {
    let dir = scratch("tmux-resource");
    let init = dir.join("init.conf");
    let o = tde(&["shell", "init", "tmux"]);
    assert!(o.status.success(), "{}", stderr(&o));
    fs::write(&init, stdout(&o)).expect("write");
    let keys = dir.join("keys.conf");
    let o = tde_with(&dir.join("config.yaml"), &["keys", "export", "tmux"]);
    assert!(o.status.success(), "{}", stderr(&o));
    fs::write(&keys, stdout(&o)).expect("write");
    let (init, keys) = (init.to_str().expect("utf-8"), keys.to_str().expect("utf-8"));

    let Some(t) = PrivateTmux::start("resource", "sleep 30") else {
        return;
    };
    let hooks = |t: &PrivateTmux| t.tmux(&["show-hooks", "-g", "pane-focus-in"]);
    let state = |t: &PrivateTmux| {
        [
            hooks(t),
            t.tmux(&["show-options", "-g"]),
            t.tmux(&["list-keys"]),
        ]
        .join("\n")
    };
    let tde_hooks = |h: &str| {
        h.lines()
            .filter(|l| l.contains("tde hook tmux viewed"))
            .count()
    };

    // Another tool's hook, set before tde's file is first read.
    t.tmux(&[
        "set-hook",
        "-ga",
        "pane-focus-in",
        "run-shell 'true other-before'",
    ]);
    t.tmux(&["source-file", init]);
    t.tmux(&["source-file", keys]);
    let once = state(&t);
    assert_eq!(tde_hooks(&hooks(&t)), 1, "{}", hooks(&t));

    t.tmux(&["source-file", init]);
    t.tmux(&["source-file", keys]);
    assert_eq!(state(&t), once, "a second source changed the server");

    // Another tool appending after tde's hook, then a third reload.
    t.tmux(&[
        "set-hook",
        "-ga",
        "pane-focus-in",
        "run-shell 'true other-after'",
    ]);
    t.tmux(&["source-file", init]);
    let h = hooks(&t);
    assert_eq!(tde_hooks(&h), 1, "{h}");
    assert!(
        h.contains("other-before") && h.contains("other-after"),
        "another tool's hook was lost: {h}"
    );
}

/// `tde context` in a pane of a scratch home: TMUX comes from the private server.
#[cfg(unix)]
fn context_cmd(dir: &std::path::Path, args: &str) -> String {
    let home = dir.display();
    format!(
        "env -u REX_SESSION -u REX_BLOCK -u ZELLIJ -u ZELLIJ_SESSION_NAME HOME={home} \
         XDG_CONFIG_HOME={home}/config TDE_STATE_DIR={home}/state TDE_CONFIG={home}/none.yaml \
         XDG_RUNTIME_DIR={home}/run \
         {} context {args}; sleep 30",
        env!("CARGO_BIN_EXE_tde")
    )
}

#[cfg(unix)]
#[test]
fn context_fake_draws_tabs_and_cycles_them_with_brackets() {
    let dir = scratch("context-fake");
    let Some(t) = PrivateTmux::start("fake", &context_cmd(&dir, "--fake")) else {
        return;
    };
    let screen = t.wait_for("%0", "follows focus");
    assert!(
        screen.contains("[Ticket] Checks Plan Links Agents"),
        "{screen}"
    );
    assert!(screen.contains("Move v1 handlers to v2 routes"), "{screen}");
    t.tmux(&["send-keys", "-t", "%0", "g", "t"]);
    t.wait_for("%0", "[Checks]");
    // The tab bar is drawn before the rows under it: wait for the agent todo, the
    // lowest row asserted, so a capture mid-frame cannot miss it.
    let screen = t.wait_for("%0", "rerun bundle after cleanup");
    assert!(screen.contains("[Checks]"), "{screen}");
    assert!(screen.contains("this worktree: api"), "{screen}");
    t.tmux(&["send-keys", "-t", "%0", "g", "T"]);
    t.wait_for("%0", "[Ticket]");
}

/// The sidebar draws at once and fills in as each part arrives: with the sample's
/// parts held back (`--fake-delay`), the first frame has the frame and a spinner
/// for each part, and no ticket.
#[cfg(unix)]
#[test]
fn context_draws_before_its_parts_arrive_and_fills_in() {
    let dir = scratch("context-load");
    let Some(t) = PrivateTmux::start("load", &context_cmd(&dir, "--fake --fake-delay 2000")) else {
        return;
    };
    let first = t.wait_for("%0", "reading the ticket");
    assert!(first.contains("tde · context"), "{first}");
    assert!(!first.contains("Move v1 handlers"), "{first}");
    let screen = t.wait_for("%0", "Move v1 handlers to v2 routes");
    assert!(screen.contains("[Ticket]"), "{screen}");
    // The todo lists come last: then nothing is left loading.
    for _ in 0..50 {
        let s = t.tmux(&["capture-pane", "-p", "-t", "%0"]);
        if !s.contains("reading") {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!(
        "still loading:\n{}",
        t.tmux(&["capture-pane", "-p", "-t", "%0"])
    );
}

/// `--follow` a name nothing has: the sidebar still draws and stays open, and the
/// problem line says what it did not find (it used to exit nonzero before drawing).
#[cfg(unix)]
#[test]
fn context_follow_of_an_unknown_target_draws_and_says_so() {
    let dir = scratch("context-follow-missing");
    let Some(t) = PrivateTmux::start("unfound", &context_cmd(&dir, "--fake --follow nowhere"))
    else {
        return;
    };
    let screen = t.wait_for("%0", "no pane or session named `nowhere`");
    assert!(screen.contains("tde · context"), "{screen}");
    std::thread::sleep(std::time::Duration::from_millis(300));
    let still = t.tmux(&["capture-pane", "-p", "-t", "%0"]);
    assert!(still.contains("tde · context"), "still open: {still}");
}

#[cfg(unix)]
#[test]
fn context_follows_the_focused_pane_of_a_private_tmux() {
    let dir = scratch("context-follow");
    let Some(t) = PrivateTmux::start("follow", &context_cmd(&dir, "")) else {
        return;
    };
    // Focus starts on the sidebar's own pane: the empty state, for itself.
    t.wait_for("%0", "No work item for this pane");
    // A pane under it, running something with a name to show.
    t.tmux(&["split-window", "-v", "-t", "%0", "sleep 600"]);
    let screen = t.wait_for("%0", "This pane runs sleep");
    assert!(screen.contains("─ sleep ─"), "{screen}");
    // Back on the sidebar: it keeps the pane it was showing.
    t.tmux(&["select-pane", "-t", "%0"]);
    std::thread::sleep(std::time::Duration::from_millis(1200));
    let screen = t.tmux(&["capture-pane", "-p", "-t", "%0"]);
    assert!(screen.contains("This pane runs sleep"), "{screen}");
}

#[cfg(unix)]
impl PrivateTmux {
    /// The preview floats on this server: `(pane, nav it belongs to)`.
    fn floats(&self) -> Vec<(String, String)> {
        self.tmux(&["list-panes", "-a", "-F", "#{pane_id} #{@tde-nav}"])
            .lines()
            .filter_map(|l| {
                let (id, mark) = l.split_once(' ')?;
                Some((id.to_owned(), mark.strip_prefix("float:")?.to_owned()))
            })
            .collect()
    }

    /// Wait until `ok` holds of [`PrivateTmux::floats`].
    fn wait_floats(
        &self,
        what: &str,
        ok: impl Fn(&[(String, String)]) -> bool,
    ) -> Vec<(String, String)> {
        for _ in 0..100 {
            let f = self.floats();
            if ok(&f) {
                return f;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("{what}: {:?}", self.floats());
    }

    /// Type `keys` into `pane` one key at a time, each its own tmux call.
    fn keys(&self, pane: &str, keys: &[&str]) {
        for k in keys {
            self.tmux(&["send-keys", "-t", pane, k]);
            std::thread::sleep(std::time::Duration::from_millis(80));
        }
    }
}

/// The preview float on a private tmux (story tde-nav-float-preview): `p` splits a
/// pane off beside the nav with no focus change; it mirrors the pane of the row the
/// cursor rests on, following it; focus on another pane closes it, and it does not
/// come back by itself; `q` closes it with the nav, and a nav killed outright leaves
/// no pane behind.
#[cfg(unix)]
#[test]
fn nav_float_follows_the_cursor_and_never_outlives_the_nav_on_a_private_tmux() {
    let dir = scratch("nav-float");
    let Some(t) = PrivateTmux::start_sized("navfloat", &nav_cmd(&dir, ""), 130) else {
        return;
    };
    t.tmux(&[
        "new-session",
        "-d",
        "-s",
        "other",
        "-x",
        "80",
        "-y",
        "24",
        "printf 'MIRROR-TWO\\n'; sleep 600",
    ]);
    t.tmux(&[
        "new-session",
        "-d",
        "-s",
        "third",
        "-x",
        "80",
        "-y",
        "24",
        "printf 'MIRROR-THREE\\n'; sleep 600",
    ]);
    t.wait_for("%0", "third");
    assert!(t.floats().is_empty());

    // Open: a pane beside the nav, focus still on the nav.
    t.keys("%0", &["p"]);
    let f = t.wait_floats("the float never opened", |f| f.len() == 1);
    let (float, nav) = f[0].clone();
    assert_eq!(nav, "%0");
    assert_eq!(
        t.tmux(&["display-message", "-p", "-t", "%0", "#{pane_active}"])
            .trim(),
        "1"
    );
    assert_eq!(
        t.tmux(&["display-message", "-p", "-t", &float, "#{pane_active}"])
            .trim(),
        "0"
    );
    assert_eq!(
        t.tmux(&["display-message", "-p", "-t", &float, "#{window_id}"]),
        t.tmux(&["display-message", "-p", "-t", "%0", "#{window_id}"]),
        "beside the nav, in its window"
    );
    t.wait_for(&float, "tde · preview");

    // It follows the cursor: onto one session, then another.
    t.keys("%0", &["/", "o", "t", "h", "e", "r", "Enter"]);
    let screen = t.wait_for(&float, "MIRROR-TWO");
    assert!(
        screen.contains("other"),
        "the header names the row: {screen}"
    );
    t.keys(
        "%0",
        &[
            "/", "BSpace", "BSpace", "BSpace", "BSpace", "BSpace", "t", "h", "i", "r", "d", "Enter",
        ],
    );
    let screen = t.wait_for(&float, "MIRROR-THREE");
    assert!(!screen.contains("MIRROR-TWO"), "{screen}");
    assert_eq!(
        t.tmux(&["display-message", "-p", "-t", "%0", "#{pane_active}"])
            .trim(),
        "1"
    );

    // Focus on another pane closes it; focus back does not reopen it.
    let work = t
        .tmux(&[
            "split-window",
            "-d",
            "-v",
            "-t",
            "%0",
            "-P",
            "-F",
            "#{pane_id}",
            "sleep 600",
        ])
        .trim()
        .to_owned();
    t.tmux(&["select-pane", "-t", &work]);
    t.wait_floats("focus moved, the float stayed", <[_]>::is_empty);
    t.tmux(&["select-pane", "-t", "%0"]);
    std::thread::sleep(std::time::Duration::from_millis(1500));
    assert!(
        t.floats().is_empty(),
        "reopened by itself: {:?}",
        t.floats()
    );

    // The key opens it again; `q` closes it with the nav.
    t.keys("%0", &["p"]);
    t.wait_floats("the float never reopened", |f| f.len() == 1);
    t.keys("%0", &["q"]);
    t.wait_for("%0", "CLOSED");
    t.wait_floats("the float outlived its nav", <[_]>::is_empty);

    // A nav killed outright: its follower sees it gone and closes.
    let nav2 = t
        .tmux(&["new-window", "-P", "-F", "#{pane_id}", &nav_cmd(&dir, "")])
        .trim()
        .to_owned();
    t.wait_for(&nav2, "third");
    t.keys(&nav2, &["p"]);
    let f = t.wait_floats("no float for the second nav", |f| f.len() == 1);
    assert_eq!(f[0].1, nav2);
    t.tmux(&["kill-pane", "-t", &nav2]);
    t.wait_floats("an orphan float after the nav was killed", <[_]>::is_empty);
    // Nothing left in the state directory either.
    let orders = dir.join("state/nav-float");
    let left: Vec<_> = fs::read_dir(&orders)
        .map(|d| d.filter_map(Result::ok).map(|e| e.file_name()).collect())
        .unwrap_or_default();
    assert!(left.is_empty(), "order files: {left:?}");
}

#[test]
fn worktree_record_made_under_the_old_rule_still_loads_and_lists() {
    let Some(b) = GitBox::new("wt-oldrule") else {
        return;
    };
    b.repo("api");
    b.worktree("api", "home/worktrees/tmp-a/api", "br-a");
    b.worktree("api", "home/worktrees/tmp-b/web", "br-b");
    let repo = b.path("api");
    let repo = repo.to_str().expect("utf-8");
    b.ok(&["worktree", "adopt", repo]);
    // Rewrite the records to what the old, looser rule stored.
    let db = rusqlite::Connection::open(b.path("state/tde.db")).expect("open db");
    db.execute(
        "UPDATE worktrees SET feature = 'my feature' WHERE branch = 'br-a'",
        [],
    )
    .expect("update");
    db.execute(
        "UPDATE worktrees SET feature = 'a--b' WHERE branch = 'br-b'",
        [],
    )
    .expect("update");
    drop(db);

    let rows = b.ls_json();
    assert_eq!(rows.len(), 2, "{rows:?}");
    let text = b.ok(&["worktree", "ls", "--feature", "my feature"]);
    assert!(text.contains("my feature"), "{text}");
    assert!(!text.contains("a--b"), "--feature filters: {text}");
    // Re-adopting reports them as recorded and does not duplicate them.
    let again = b.ok(&["worktree", "adopt", repo]);
    assert_eq!(again.matches("(already)").count(), 2, "{again}");
    assert_eq!(b.ls_json().len(), 2);
}

/// `tde portal ARGS` in a pane of a scratch home, then `CLOSED` once it exits. TMUX
/// comes from the private server; the config has no `default_mux`.
#[cfg(unix)]
fn portal_cmd(dir: &std::path::Path, args: &str) -> String {
    let home = dir.display();
    format!(
        "env -u REX_SESSION -u REX_BLOCK -u ZELLIJ -u ZELLIJ_SESSION_NAME HOME={home} \
         XDG_CONFIG_HOME={home}/config TDE_STATE_DIR={home}/state TDE_CONFIG={home}/none.yaml \
         XDG_RUNTIME_DIR={home}/run \
         {} portal --fake {args}; echo CLOSED; sleep 30",
        env!("CARGO_BIN_EXE_tde")
    )
}

/// `tde cmd` takes keys from its first frame: while its targets load (held back
/// by `--fake-delay`), a line that names one spins instead of saying it names
/// nothing, and the rows fill in when they arrive.
#[cfg(unix)]
#[test]
fn cmd_takes_keys_at_once_and_fills_in_its_targets() {
    let dir = scratch("cmd-load");
    let cmd = portal_cmd(&dir, "").replace(" portal --fake ", " cmd --fake --fake-delay 1500 ");
    let Some(t) = PrivateTmux::start_sized("cload", &cmd, 120) else {
        return;
    };
    t.tmux(&["send-keys", "-t", "%0", "send @api"]);
    let s = t.wait_for("%0", "reading the sessions");
    assert!(!s.contains("names nothing"), "{s}");
    let done = t.wait_for("%0", "api-refactor");
    assert!(done.contains("send @api"), "{done}");
    t.tmux(&["send-keys", "-t", "%0", "Escape"]);
    t.wait_for("%0", "CLOSED");
}

/// The key menu draws tde's keys at once; the multiplexer's group spins until its
/// keys arrive (`--fake-delay` holds the sample's back), and the query stays.
#[cfg(unix)]
#[test]
fn key_menu_draws_at_once_and_fills_in_the_multiplexer_group() {
    let dir = scratch("keys-menu-load");
    let cmd =
        portal_cmd(&dir, "").replace(" portal --fake ", " keys --menu --fake --fake-delay 1500 ");
    let Some(t) = PrivateTmux::start_sized("kload", &cmd, 120) else {
        return;
    };
    t.tmux(&["send-keys", "-t", "%0", "split"]);
    t.wait_for("%0", "reading tmux list-keys");
    let done = t.wait_for("%0", "from tmux list-keys");
    assert!(done.contains("/ split"), "{done}");
    t.tmux(&["send-keys", "-t", "%0", "C-c"]);
    t.wait_for("%0", "CLOSED");
}

/// The portal is drawn before its rows are read, the search line usable at once:
/// `--fake-delay` holds each source back, the header shows a chip per source, and
/// what is typed meanwhile stays as the rows arrive.
#[cfg(unix)]
#[test]
fn portal_draws_at_once_and_fills_in_by_source() {
    let dir = scratch("portal-load");
    let Some(t) = PrivateTmux::start_sized("pload", &portal_cmd(&dir, "--fake-delay 1500"), 130)
    else {
        return;
    };
    let first = t.wait_for("%0", "sessions ");
    assert!(first.contains("tde · portal"), "{first}");
    assert!(first.contains("history "), "{first}");
    assert!(first.contains("loading sessions, history"), "{first}");
    assert!(!first.contains("Nothing matches"), "{first}");
    t.tmux(&["send-keys", "-t", "%0", "api"]);
    t.wait_for("%0", "/ api");
    // Every source in: the chips go, the query stays, the matches are there.
    let done = t.wait_for("%0", "api-refactor");
    assert!(done.contains("/ api"), "{done}");
    let mut screen = String::new();
    for _ in 0..100 {
        screen = t.tmux(&["capture-pane", "-p", "-t", "%0"]);
        let head = screen
            .lines()
            .find(|l| l.contains("tde · portal"))
            .unwrap_or("");
        if !head.contains("history ") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let head = screen
        .lines()
        .find(|l| l.contains("tde · portal"))
        .unwrap_or("");
    assert!(!head.contains("history "), "the chips go:\n{screen}");
    assert!(screen.contains("/ api"), "{screen}");
    t.tmux(&["send-keys", "-t", "%0", "C-c"]);
    t.wait_for("%0", "CLOSED");
}

#[cfg(unix)]
#[test]
fn portal_bookmarks_view_starts_in_normal_mode_and_esc_closes_it() {
    let dir = scratch("portal-bookmarks-view");
    let Some(t) = PrivateTmux::start_sized("bm", &portal_cmd(&dir, "--view bookmarks"), 130) else {
        return;
    };
    let screen = t.wait_for("%0", "Bookmarks");
    assert!(
        !screen.contains("BOOKMARKS"),
        "no pane in a bookmarks list: {screen}"
    );
    // Normal mode: `j` moves instead of being typed, and `Esc` closes.
    t.tmux(&["send-keys", "-t", "%0", "j"]);
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(
        !t.tmux(&["capture-pane", "-p", "-t", "%0"])
            .contains("CLOSED")
    );
    t.tmux(&["send-keys", "-t", "%0", "Escape"]);
    t.wait_for("%0", "CLOSED");
}

#[cfg(unix)]
#[test]
fn portal_q_closes_in_normal_mode_and_is_typed_in_search() {
    let dir = scratch("portal-q");
    let Some(t) = PrivateTmux::start_sized("q", &portal_cmd(&dir, "--view search"), 130) else {
        return;
    };
    t.wait_for("%0", "Sessions");
    // The search view starts in search: `q` goes to the query.
    t.tmux(&["send-keys", "-t", "%0", "q"]);
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(
        !t.tmux(&["capture-pane", "-p", "-t", "%0"])
            .contains("CLOSED")
    );
    // `Esc` leaves search for normal mode, `Esc` again closes. Each Escape is
    // waited on, so two never arrive in one read.
    t.tmux(&["send-keys", "-t", "%0", "Escape"]);
    t.wait_for("%0", "NORMAL");
    assert!(
        !t.tmux(&["capture-pane", "-p", "-t", "%0"])
            .contains("CLOSED")
    );
    t.tmux(&["send-keys", "-t", "%0", "Escape"]);
    t.wait_for("%0", "CLOSED");

    let dir = scratch("portal-q-normal");
    let Some(t) =
        PrivateTmux::start_sized("qn", &portal_cmd(&dir, "--view search --start normal"), 130)
    else {
        return;
    };
    t.wait_for("%0", "Sessions");
    t.tmux(&["send-keys", "-t", "%0", "q"]);
    t.wait_for("%0", "CLOSED");
}

#[cfg(unix)]
#[test]
fn portal_shows_the_bookmarks_pane_only_where_the_view_and_flags_allow() {
    let shown = |name: &str, args: &str, cols: u16| -> Option<bool> {
        let dir = scratch(name);
        let t = PrivateTmux::start_sized(name, &portal_cmd(&dir, args), cols)?;
        let screen = t.wait_for("%0", "Sessions");
        Some(screen.contains("BOOKMARKS"))
    };
    let Some(all) = shown("pane-all", "--view all", 130) else {
        return;
    };
    assert!(all, "the all view has a pane");
    assert_eq!(shown("pane-narrow", "--view all", 90), Some(false));
    assert_eq!(shown("pane-none", "--no-bookmarks", 130), Some(false));
    assert_eq!(shown("pane-single", "--layout single", 130), Some(false));
    assert_eq!(shown("pane-search", "--view search", 130), Some(false));
    assert_eq!(
        shown(
            "pane-search-combined",
            "--view search --layout combined",
            130
        ),
        Some(true)
    );
}

#[test]
fn portal_float_names_an_unknown_view_and_a_missing_multiplexer() {
    let dir = scratch("portal-float");
    let cfg = dir.join("config.yaml");
    let c = cfg.to_str().expect("utf-8 path");
    fs::write(&cfg, "default_mux: none\nviews:\n  mine: {mode: agents}\n").expect("write");
    let o = tde(&["--config", c, "portal", "--float", "--view", "nope"]);
    assert!(!o.status.success());
    assert!(
        stderr(&o)
            .contains("no view named nope: known views are agents, all, bookmarks, history, mine, search, sessions"),
        "{}",
        stderr(&o)
    );
    // Outside every multiplexer with `default_mux: none` there is nowhere to float.
    let o = tde(&["--config", c, "portal", "--float", "--view", "mine"]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("not inside tmux, Rex or zellij"),
        "{}",
        stderr(&o)
    );
    // It is a way to open the portal, not to answer a script.
    let o = tde(&["--config", c, "portal", "--float", "--multi"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("cannot be used with"), "{}", stderr(&o));
}

#[cfg(unix)]
#[test]
fn portal_float_says_when_tmux_has_no_client_to_show_it_on() {
    let dir = scratch("portal-float-tmux");
    let home = dir.display();
    // Inside a private tmux with no client attached: tmux refuses a popup, and tde
    // reports that rather than exiting quietly.
    let cmd = format!(
        "env -u REX_SESSION -u REX_BLOCK -u ZELLIJ -u ZELLIJ_SESSION_NAME HOME={home} \
         XDG_CONFIG_HOME={home}/config TDE_STATE_DIR={home}/state TDE_CONFIG={home}/none.yaml \
         XDG_RUNTIME_DIR={home}/run \
         {} portal --float; echo EXIT=$?; sleep 30",
        env!("CARGO_BIN_EXE_tde")
    );
    let Some(t) = PrivateTmux::start_sized("float", &cmd, 130) else {
        return;
    };
    let screen = t.wait_for("%0", "EXIT=");
    assert!(screen.contains("no current client"), "{screen}");
    assert!(screen.contains("EXIT=1"), "{screen}");
}

#[test]
fn keys_export_tmux_picks_the_popup_size_by_client_width() {
    let dir = scratch("keys-export-size");
    let out = stdout(&tde_with(
        &dir.join("config.yaml"),
        &["keys", "export", "tmux"],
    ));
    for key in ["C-s", "S"] {
        let line = out
            .lines()
            .find(|l| l.starts_with(&format!("bind-key {key} ")))
            .unwrap_or_else(|| panic!("no bind for {key}: {out}"));
        assert!(line.contains("#{e|<|:#{client_width},60}"), "{line}");
        assert!(line.contains("-w 100% -h 100%"), "{line}");
        assert!(line.contains("-w 80% -h 70%"), "{line}");
    }
    // tmux's `#{<:...}` compares strings (`100` < `60`): none may remain.
    assert!(!out.contains("#{<:"), "{out}");
    let rex = stdout(&tde_with(
        &dir.join("config.yaml"),
        &["keys", "export", "rex"],
    ));
    assert!(rex.contains("ctrl+b>shift+s"), "{rex}");
    assert!(rex.contains("tde portal --float"), "{rex}");
}

/// Every `if-shell -F` condition `tde keys export tmux` prints, as tmux itself
/// expands it for a real client 50, 59, 60, 99, 100 and 180 columns wide: the
/// phone popup below 60 columns, the 80% x 70% one from 60 up. The client is a
/// second private server's pane attached to the first, so `#{client_width}` is a
/// real client's width; resizing that pane's window resizes the client. The export
/// is text: nothing is bound on either server.
#[cfg(unix)]
#[test]
fn exported_popup_conditions_pick_the_size_in_real_tmux() {
    let dir = scratch("keys-export-width-tmux");
    let out = stdout(&tde_with(
        &dir.join("config.yaml"),
        &["keys", "export", "tmux"],
    ));
    // A surface's popup runs through `run-shell -C`, so its quotes are escaped once.
    let mut conds: Vec<&str> = out
        .match_indices("if-shell -F ")
        .filter_map(|(at, m)| {
            let rest = &out[at + m.len()..];
            let rest = rest
                .strip_prefix("\\\"")
                .or_else(|| rest.strip_prefix('"'))?;
            Some(&rest[..rest.find(['"', '\\']).expect("closing quote")])
        })
        // The which-key's replay tests its own option, not the width.
        .filter(|c| c.contains("client_width"))
        .collect();
    assert!(conds.len() >= 4, "launch, view, attention, dash: {conds:?}");
    conds.sort_unstable();
    conds.dedup();

    let Some(inner) = PrivateTmux::start_sized("width-inner", "sleep 60", 80) else {
        return;
    };
    // Attach by the recorded socket path, checked by `start_sized` to be absolute
    // and this server's own: never a default socket.
    let socket = inner.path.to_str().expect("utf-8 socket");
    assert!(
        !socket.is_empty()
            && inner.path.is_absolute()
            && socket.ends_with(&format!("/{}", inner.name)),
        "{socket:?}"
    );
    let attach = format!("env -u TMUX -u TMUX_PANE TERM=xterm-256color tmux -S {socket} attach");
    let Some(outer) = PrivateTmux::start_sized("width-outer", &attach, 180) else {
        return;
    };
    let mut client = String::new();
    for _ in 0..100 {
        client = inner.tmux(&["list-clients", "-F", "#{client_name}"]);
        if !client.trim().is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let client = client
        .lines()
        .next()
        .expect("an attached client")
        .to_owned();
    let show = |fmt: &str| inner.tmux(&["display-message", "-p", "-c", &client, fmt]);

    for width in [50u16, 59, 60, 99, 100, 180] {
        outer.tmux(&["resize-window", "-t", "%0", "-x", &width.to_string()]);
        let mut now = String::new();
        for _ in 0..100 {
            now = show("#{client_width}");
            if now.trim() == width.to_string() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert_eq!(now.trim(), width.to_string(), "client never resized");
        let narrow = if width < 60 { "1" } else { "0" };
        for cond in &conds {
            assert_eq!(show(cond).trim(), narrow, "{cond} at {width} columns");
        }
        // The check can tell the forms apart: the string compare is wrong here.
        if width == 100 || width == 180 {
            assert_eq!(show("#{<:#{client_width},60}").trim(), "1", "string form");
        }
    }
}

/// A throwaway Rex server on a private socket, stopped and removed on drop. A user's
/// own Rex is never read or touched: every call goes to this address, and the
/// multiplexer variables are removed from everything that runs.
#[cfg(unix)]
struct PrivateRex {
    child: std::process::Child,
    dir: PathBuf,
    address: String,
}

#[cfg(unix)]
impl PrivateRex {
    fn rex(address: &str) -> Command {
        let mut c = spawn("rex");
        c.args(["--autostart=false", "-S", address]);
        c
    }

    fn start(name: &str) -> Option<Self> {
        if spawn("rex").arg("version").output().is_err() {
            assert!(
                std::env::var_os("TDE_REQUIRE_REX").is_none(),
                "TDE_REQUIRE_REX is set but rex is not on PATH"
            );
            eprintln!("skipping: rex is not on PATH");
            return None;
        }
        // Short, because a Unix socket path is limited to about 100 bytes.
        let dir = std::env::temp_dir().join(format!("tde-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("state")).expect("temp dir");
        fs::write(dir.join("init.lua"), "").expect("config");
        let address = format!("unix://{}", dir.join("rex.sock").display());
        let mut c = spawn("rex");
        let child = c
            .args(["server", "run", "--listen", &address, "--restore=false"])
            .arg("--state-dir")
            .arg(dir.join("state"))
            .arg("--config")
            .arg(dir.join("init.lua"))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("start rex server");
        let server = Self {
            child,
            dir,
            address,
        };
        for _ in 0..100 {
            if Self::rex(&server.address)
                .args(["ls", "-q"])
                .output()
                .is_ok_and(|o| o.status.success())
            {
                return Some(server);
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("private rex server did not come up at {}", server.address);
    }

    fn out(&self, args: &[&str]) -> String {
        let o = Self::rex(&self.address).args(args).output().expect("rex");
        String::from_utf8_lossy(&o.stdout).into_owned()
    }
}

#[cfg(unix)]
impl Drop for PrivateRex {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[cfg(unix)]
#[test]
fn portal_float_opens_a_floating_layer_in_a_private_rex_session() {
    let Some(rex) = PrivateRex::start("float") else {
        return;
    };
    let dir = scratch("portal-float-rex");
    let id = rex.out(&["new", "floaty", "--", "sleep", "60"]);
    let id = id.trim();
    assert!(id.starts_with("session:"), "{id}");
    // The config's default mux is Rex too, so nothing here can reach a tmux.
    fs::write(dir.join("config.yaml"), "default_mux: rex\n").expect("write");
    let o = bin()
        .args(["--config"])
        .arg(dir.join("config.yaml"))
        .args(["portal", "--float", "--view", "search"])
        .env("HOME", &dir)
        .env("TDE_STATE_DIR", dir.join("state"))
        .env("REX_SESSION", id)
        .env("REX_SERVER", &rex.address)
        .output()
        .expect("run tde");
    assert!(o.status.success(), "{}", stderr(&o));
    let view = rex.out(&["api", "call", "-s", id, "session.view"]);
    let v: serde_json::Value = serde_json::from_str(&view).expect("session.view is JSON");
    let layers: Vec<&serde_json::Value> = v["windows"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|w| w["layers"].as_array().into_iter().flatten())
        .filter(|l| l["kind"] == "floating")
        .collect();
    assert_eq!(layers.len(), 1, "one floating layer: {view}");
    let block = &layers[0]["blocks"][0];
    assert_eq!(block["label"], "tde · portal", "{view}");
}

/// The labels of a private Rex session's first window's tiled blocks, in layout
/// order, each with its rectangle's width as a fraction of the window.
#[cfg(unix)]
fn rex_tiled(rex: &PrivateRex, session: &str) -> Vec<(String, f64)> {
    let view = rex.out(&["api", "call", "-s", session, "session.view"]);
    let v: serde_json::Value = serde_json::from_str(&view).expect("session.view is JSON");
    let layer = v["windows"][0]["layers"]
        .as_array()
        .expect("layers")
        .iter()
        .find(|l| l["kind"] == "tiled")
        .expect("a tiled layer")
        .clone();
    let label = |id: &str| {
        layer["blocks"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|b| b["block_id"] == id)
            .and_then(|b| b["label"].as_str())
            .unwrap_or_default()
            .to_owned()
    };
    fn walk(n: &serde_json::Value, out: &mut Vec<(String, f64)>) {
        if let Some(b) = n["block_id"].as_str() {
            out.push((b.to_owned(), n["rect"][2].as_f64().unwrap_or_default()));
        } else {
            walk(&n["split"]["before"], out);
            walk(&n["split"]["after"], out);
        }
    }
    let mut blocks = Vec::new();
    walk(&layer["layout"], &mut blocks);
    blocks.into_iter().map(|(b, w)| (label(&b), w)).collect()
}

/// `tde layout apply dev` inside a Rex block, known only by `$REX_BLOCK` (Rex sets
/// no `$REX_SESSION` in its terminals): the nav on the left at 34 columns and the
/// sidebar on the right at 42, each block labeled with its mark. No status bar: the
/// Rex app gives a block at least about 5 rows. Applying again opens nothing, the toggles close and reopen their
/// surface, and `layout close` leaves only the block that was there.
#[cfg(unix)]
#[test]
fn layout_apply_opens_dev_as_rex_blocks_from_the_block_alone() {
    let Some(rex) = PrivateRex::start("layout") else {
        return;
    };
    let dir = scratch("layout-rex");
    let made: serde_json::Value =
        serde_json::from_str(&rex.out(&["new", "--json", "--shell", "none", "--", "sleep", "600"]))
            .expect("rex new --json");
    let session = made["session_id"].as_str().expect("session").to_owned();
    let block = made["initial_windows"][0]["block_ids"][0]
        .as_str()
        .expect("block")
        .to_owned();
    // No app shows the window: give the block the size a 200x50 window would.
    rex.out(&[
        "block",
        "call",
        "-b",
        &block,
        "resize",
        r#"{"columns":200,"rows":50}"#,
    ]);
    fs::write(dir.join("config.yaml"), "").expect("config");
    let run = |args: &[&str]| {
        let o = bin()
            .arg("--config")
            .arg(dir.join("config.yaml"))
            .args(args)
            .env("HOME", &dir)
            .env("TDE_STATE_DIR", dir.join("state"))
            .env("REX_BLOCK", &block)
            .env("REX_SERVER", &rex.address)
            .env_remove("REX_SESSION")
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .env_remove("ZELLIJ")
            .output()
            .expect("run tde");
        assert!(o.status.success(), "tde {args:?}: {}", stderr(&o));
    };
    let labels = |v: &[(String, f64)]| v.iter().map(|(l, _)| l.clone()).collect::<Vec<_>>();

    run(&["layout", "apply", "dev"]);
    let tiled = rex_tiled(&rex, &session);
    assert_eq!(
        labels(&tiled),
        ["tde · nav (dev)", "shell", "tde · context (dev)",],
        "{tiled:?}"
    );
    let close = |a: f64, b: f64| (a - b).abs() < 0.005;
    assert!(close(tiled[0].1, 34.0 / 200.0), "nav: {tiled:?}");
    assert!(close(tiled[2].1, 42.0 / 200.0), "sidebar: {tiled:?}");

    run(&["layout", "apply", "dev"]);
    assert_eq!(
        rex_tiled(&rex, &session).len(),
        3,
        "applying again opens nothing"
    );

    run(&["nav", "--toggle"]);
    let tiled = rex_tiled(&rex, &session);
    assert!(
        !labels(&tiled).iter().any(|l| l.starts_with("tde · nav")),
        "{tiled:?}"
    );
    run(&["nav", "--toggle"]);
    let tiled = rex_tiled(&rex, &session);
    assert_eq!(tiled[0].0, "tde · nav (dev)", "{tiled:?}");
    assert_eq!(tiled.len(), 3, "{tiled:?}");

    run(&["layout", "close"]);
    // Rex's own label for the block that was there.
    assert_eq!(labels(&rex_tiled(&rex, &session)), ["shell"]);
}

/// A Rex key binding runs tde on the server, whose `PATH` has no `rex`: tde runs the
/// one in `$REX_BIN_DIR`, and with neither says why rex may be missing.
#[cfg(unix)]
#[test]
fn rex_off_the_path_is_run_from_rex_bin_dir() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("rex-bin-dir");
    let bin_dir = dir.join("rex-bin");
    fs::create_dir_all(&bin_dir).expect("mkdir");
    let marker = dir.join("rex-was-run");
    let rex = bin_dir.join("rex");
    fs::write(
        &rex,
        format!(
            "#!/bin/sh\necho \"$*\" >> {}\ncase \"$*\" in *\"ls \"*) echo '{{\"sessions\": []}}';; *) echo '{{}}';; esac\n",
            marker.display()
        ),
    )
    .expect("write");
    fs::set_permissions(&rex, fs::Permissions::from_mode(0o755)).expect("chmod");
    fs::write(dir.join("config.yaml"), "").expect("config");
    // An empty PATH directory: the system ones can hold a real rex.
    let empty_path = dir.join("empty-path");
    fs::create_dir_all(&empty_path).expect("mkdir");
    let run = |args: &[&str], bin_dir: Option<&std::path::Path>| {
        let mut cmd = bin();
        cmd.arg("--config")
            .arg(dir.join("config.yaml"))
            .args(args)
            .env("HOME", &dir)
            .env("TDE_STATE_DIR", dir.join("state"))
            .env("PATH", &empty_path)
            .env("REX_SESSION", "session:s1")
            .env_remove("REX_BLOCK")
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .env_remove("ZELLIJ");
        match bin_dir {
            Some(d) => cmd.env("REX_BIN_DIR", d),
            None => cmd.env_remove("REX_BIN_DIR"),
        };
        cmd.output().expect("run tde")
    };
    let o = run(&["snapshot"], Some(&bin_dir));
    assert!(o.status.success(), "{}", stderr(&o));
    let calls = fs::read_to_string(&marker).unwrap_or_default();
    assert!(calls.contains("ls "), "rex from $REX_BIN_DIR: {calls:?}");
    // A snapshot leaves out a multiplexer whose CLI is missing; a layout says why.
    let o = run(&["layout", "apply", "dev"], None);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("$REX_BIN_DIR names no rex"),
        "{}",
        stderr(&o)
    );
}

/// With no multiplexer in the environment, `--float` must not fall back to the
/// config's `default_mux`: that would run `tmux display-popup` on the default
/// server's last active client. A stand-in `tmux` on `PATH` records any call.
#[cfg(unix)]
#[test]
fn portal_float_never_runs_tmux_from_a_plain_terminal() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("portal-float-plain");
    let bin_dir = dir.join("bin");
    fs::create_dir_all(&bin_dir).expect("mkdir");
    let marker = dir.join("tmux-was-run");
    for name in ["tmux", "rex", "zellij"] {
        let script = bin_dir.join(name);
        fs::write(
            &script,
            format!(
                "#!/bin/sh\necho \"$0 $*\" >> {}\nexit 0\n",
                marker.display()
            ),
        )
        .expect("write");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    for default in ["tmux", "rex", "zellij"] {
        fs::write(dir.join("config.yaml"), format!("default_mux: {default}\n")).expect("write");
        let o = bin()
            .arg("--config")
            .arg(dir.join("config.yaml"))
            .args(["portal", "--float"])
            .env("PATH", &bin_dir)
            .env("HOME", &dir)
            .env("TDE_STATE_DIR", dir.join("state"))
            .output()
            .expect("run tde");
        assert!(!o.status.success(), "{default}");
        assert!(
            stderr(&o).contains("not inside tmux, Rex or zellij"),
            "{default}: {}",
            stderr(&o)
        );
    }
    assert!(
        !marker.exists(),
        "a multiplexer was run: {}",
        fs::read_to_string(&marker).unwrap_or_default()
    );
}

#[test]
fn portal_float_rejects_json() {
    let o = tde(&["portal", "--float", "--multi", "--json"]);
    assert!(!o.status.success());
    let o = tde(&["portal", "--float", "--json"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("cannot be used with"), "{}", stderr(&o));
}

#[test]
fn keys_export_prints_a_bind_line_for_each_view_with_a_key() {
    let dir = scratch("keys-export-views");
    let p = dir.join("config.yaml");
    fs::write(
        &p,
        "views:\n  agents: {mode: agents, key: A}\n  plain: {}\n",
    )
    .expect("write");
    let tmux = stdout(&tde_with(&p, &["keys", "export", "tmux"]));
    let line = tmux
        .lines()
        .find(|l| l.starts_with("bind-key A "))
        .unwrap_or_else(|| panic!("{tmux}"));
    assert!(
        line.contains("'tde portal --view agents --client #{client_name}'"),
        "{line}"
    );
    assert!(!tmux.contains("--view plain"), "{tmux}");
    let rex = stdout(&tde_with(&p, &["keys", "export", "rex"]));
    assert!(
        rex.contains("rex.bind(\"ctrl+b>shift+a\", \"tde_portal_agents\")"),
        "{rex}"
    );
    fs::write(&p, "views:\n  bad: {key: \"g g\"}\n").expect("write");
    let o = tde_with(&p, &["keys", "export", "tmux"]);
    assert!(!o.status.success(), "tmux binds one key after the prefix");
}

#[test]
fn keys_export_refuses_a_key_bound_twice() {
    let dir = scratch("keys-export-dup");
    let p = dir.join("config.yaml");
    for (config, want) in [
        (
            "views:\n  mine: {key: C-s}\n",
            "views.mine.key: C-s is already bound by keys.launch",
        ),
        (
            "views:\n  a: {key: X}\n  b: {key: X}\n",
            "views.b.key: X is already bound by views.a.key",
        ),
    ] {
        fs::write(&p, config).expect("write");
        for mux in ["tmux", "rex"] {
            let o = tde_with(&p, &["keys", "export", mux]);
            assert!(!o.status.success(), "{mux}: {config}");
            assert!(stderr(&o).contains(want), "{mux}: {}", stderr(&o));
            assert!(stdout(&o).is_empty(), "nothing printed on a clash");
        }
    }
}

/// A HOME holding invented claude and Hermes stores, and its cache dir.
fn conversation_home(name: &str) -> PathBuf {
    let dir = scratch(name);
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../tde-adapters/tests/fixtures/conversations/claude/-path-to-api");
    let project = dir.join("home/.claude/projects/-path-to-api");
    fs::create_dir_all(&project).expect("mkdir");
    for e in fs::read_dir(&fixtures).expect("fixtures") {
        let e = e.expect("entry");
        fs::copy(e.path(), project.join(e.file_name())).expect("copy");
    }
    fs::create_dir_all(dir.join("home/.hermes")).expect("mkdir");
    let db = rusqlite::Connection::open(dir.join("home/.hermes/state.db")).expect("db");
    db.execute_batch(
        "CREATE TABLE sessions (id TEXT PRIMARY KEY, source TEXT, title TEXT, cwd TEXT,
            model TEXT, message_count INTEGER, started_at REAL, last_activity_at REAL,
            archived INTEGER DEFAULT 0, hidden INTEGER DEFAULT 0, end_reason TEXT);
         CREATE TABLE messages (session_id TEXT, role TEXT, content TEXT, timestamp REAL,
            active INTEGER DEFAULT 1);
         INSERT INTO sessions (id, source, title, started_at, last_activity_at) VALUES
            ('20260101_000000_0a0b0c0d', 'telegram', NULL, 1795050000, 1795150000),
            ('cron-1', 'cron', 'nightly', 1795160000, 1795160000);
         INSERT INTO messages VALUES
            ('20260101_000000_0a0b0c0d', 'user', 'save this link', 1795050000, 1),
            ('20260101_000000_0a0b0c0d', 'assistant', 'Saved.', 1795050001, 1);",
    )
    .expect("hermes schema");
    dir
}

fn conversation_cmd(dir: &std::path::Path, args: &[&str]) -> Output {
    bin()
        .args(args)
        .env_remove("TDE_CONFIG")
        .env("HOME", dir.join("home"))
        .env("XDG_DATA_HOME", dir.join("home/.local/share"))
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .output()
        .expect("run tde")
}

#[test]
fn conversation_ls_groups_saved_conversations_by_project() {
    let dir = conversation_home("conversation-ls");
    let o = conversation_cmd(&dir, &["conversation", "ls"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "api", "{out}");
    assert!(
        lines[1].contains("claude") && lines[1].contains("API auth middleware"),
        "{out}"
    );
    assert!(lines[2].contains("Rate limits"), "{out}");
    assert_eq!(lines[3], "Hermes, no project", "{out}");
    assert!(
        lines[4].contains("save this link") && lines[4].contains("telegram"),
        "{out}"
    );
    assert!(!out.contains("nightly"), "cron is hidden by default: {out}");
    // The cache is built under XDG_CACHE_HOME, and a second run reads it.
    assert!(dir.join("cache/tde/meta.db").is_file());
    let again = conversation_cmd(&dir, &["conversation", "ls"]);
    assert_eq!(stdout(&again), out);

    let all = conversation_cmd(&dir, &["conversation", "ls", "--all", "--agent", "hermes"]);
    assert!(stdout(&all).contains("nightly"), "{}", stdout(&all));
    assert!(!stdout(&all).contains("claude"), "{}", stdout(&all));

    let json = conversation_cmd(&dir, &["conversation", "ls", "--json"]);
    let v: serde_json::Value = serde_json::from_slice(&json.stdout).expect("json");
    let first = &v[0];
    assert_eq!(first["agent"], "claude");
    assert_eq!(first["project"], "api");
    assert_eq!(first["resume"][0], "claude");
    assert_eq!(first["preview"].as_array().map(Vec::len), Some(3));
}

#[test]
fn conversation_show_and_resume_print_the_preview_and_the_command() {
    let dir = conversation_home("conversation-show");
    let o = conversation_cmd(&dir, &["conversation", "show", "0b5c3d1e"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    assert!(out.starts_with("API auth middleware\n"), "{out}");
    assert!(out.contains("model     model-opus"), "{out}");
    assert!(
        out.contains("assistant Token checks are in. Tests pass."),
        "{out}"
    );

    let o = conversation_cmd(&dir, &["conversation", "resume", "--print", "20260101"]);
    assert!(o.status.success(), "{}", stderr(&o));
    // No directory: $HOME, and Hermes restores the session's own.
    let home = dir.join("home");
    assert_eq!(
        stdout(&o),
        format!(
            "cd {} && hermes --resume 20260101_000000_0a0b0c0d\n",
            home.display()
        )
    );

    let o = conversation_cmd(&dir, &["conversation", "show", "nope"]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("no saved conversation"),
        "{}",
        stderr(&o)
    );
}

#[test]
fn conversation_resume_without_a_multiplexer_says_how_to_run_it() {
    let dir = conversation_home("conversation-resume-no-mux");
    let config = dir.join("config.yaml");
    fs::write(&config, "default_mux: none\n").expect("config");
    let o = conversation_cmd(
        &dir,
        &[
            "--config",
            config.to_str().expect("utf-8"),
            "conversation",
            "resume",
            "9e8d7c6b",
        ],
    );
    assert!(!o.status.success());
    let err = stderr(&o);
    assert!(err.contains("no multiplexer"), "{err}");
    assert!(
        err.contains("cd /path/to/api && claude --resume 9e8d7c6b-aaaa-4bbb-8ccc-ddddeeeeffff"),
        "{err}"
    );
}

#[test]
fn snapshot_lists_saved_conversations_and_the_cache_can_be_deleted() {
    let dir = conversation_home("conversation-snapshot");
    let config = dir.join("config.yaml");
    fs::write(&config, "default_mux: none\n").expect("config");
    let o = conversation_cmd(
        &dir,
        &[
            "--config",
            config.to_str().expect("utf-8"),
            "snapshot",
            "--json",
        ],
    );
    assert!(o.status.success(), "{}", stderr(&o));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).expect("json");
    let convs: Vec<&serde_json::Value> = v["items"]
        .as_array()
        .expect("items")
        .iter()
        .filter(|i| i["kind"] == "conversation")
        .collect();
    assert_eq!(convs.len(), 3, "{v}");
    let tg = convs
        .iter()
        .find(|c| c["program"] == "hermes")
        .expect("hermes");
    assert_eq!(tg["project"], "Hermes, no project");
    assert_eq!(tg["channel"], "telegram");
    assert!(tg.get("cwd").is_none());

    let o = conversation_cmd(&dir, &["conversation", "cache"]);
    let path = dir.join("cache/tde/meta.db");
    assert_eq!(stdout(&o), format!("{}\n", path.display()));
    let o = conversation_cmd(&dir, &["conversation", "cache", "--clear"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(!path.exists());
    assert!(stdout(&o).starts_with("deleted "), "{}", stdout(&o));
}

#[test]
fn conversation_fake_lists_one_of_each_agent_and_never_this_machine() {
    let o = tde(&["conversation", "ls", "--fake"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    for agent in ["claude", "pi", "opencode", "hermes"] {
        assert!(out.contains(&format!("  {agent} ")), "{agent}: {out}");
    }
    assert!(out.contains("Hermes, no project"), "{out}");
    let o = tde(&["conversation", "show", "--fake", "ses_2b8f"]);
    assert!(
        stdout(&o).contains("resume    opencode --session ses_2b8f0c1a9ffeQx1"),
        "{}",
        stdout(&o)
    );
}

// ── Ticket sources (story tde-ticket-sources) ─────────────────────────────────

/// A scratch HOME with a config whose ticket source is a fixture command, and tde
/// run with every state and config path pointed into it.
struct Tickets {
    home: PathBuf,
}

impl Tickets {
    fn new(name: &str, sources: &str) -> Self {
        let home = scratch(name);
        let config = format!(
            "worktree:\n  path: {home}/wt/{{ticket}}/{{repo}}\n  branch: feat/{{ticket}}\ntickets:\n  id_patterns: ['(?P<id>[A-Z]+-\\d+)']\n  sources:\n{sources}",
            home = home.display()
        );
        fs::write(home.join("config.yaml"), config).expect("config");
        Self { home }
    }

    fn fixture(script: &str) -> String {
        format!(
            "{}/../tde-adapters/tests/fixtures/tickets/{script}",
            env!("CARGO_MANIFEST_DIR")
        )
    }

    fn source(name: &str, script: &str) -> String {
        format!(
            "    - name: {name}\n      command: {}\n",
            Self::fixture(script)
        )
    }

    fn tde(&self, args: &[&str]) -> Output {
        let mut cmd = bin();
        cmd.args(args)
            .current_dir(&self.home)
            .env("HOME", &self.home)
            .env("TDE_CONFIG", self.home.join("config.yaml"))
            .env("TDE_STATE_DIR", self.home.join("state"))
            .env("XDG_CONFIG_HOME", self.home.join("xdg-config"))
            .env("XDG_STATE_HOME", self.home.join("xdg-state"))
            .env("XDG_DATA_HOME", self.home.join("xdg-data"))
            // The scratch HOME sits inside this repo's target dir: git must not
            // find this repo above it.
            .env(
                "GIT_CEILING_DIRECTORIES",
                self.home.parent().expect("parent"),
            );
        cmd.output().expect("run tde")
    }
}

/// `tde ticket state` and `comment` send the request to the source's write command and
/// print the ticket it returns, with no confirmation.
#[cfg(unix)]
#[test]
fn ticket_state_and_comment_run_the_write_command() {
    let sources = format!(
        "{}      write: [{}]\n",
        Tickets::source("tracker", "settings.sh"),
        Tickets::fixture("write.sh")
    );
    let t = Tickets::new("tickets-write", &sources);
    let o = t.tde(&["ticket", "state", "ABC-1", "In Review", "--json"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let v: serde_json::Value = serde_json::from_str(&stdout(&o)).expect("JSON");
    assert_eq!(v["id"], "ABC-1");
    assert_eq!(
        v["description"],
        r#"{"op":"state","id":"ABC-1","state":"In Review"}"#
    );
    let o = t.tde(&["ticket", "comment", "ABC-1", "see the PR", "--json"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let v: serde_json::Value = serde_json::from_str(&stdout(&o)).expect("JSON");
    assert_eq!(
        v["description"],
        r#"{"op":"comment","id":"ABC-1","body":"see the PR"}"#
    );
}

/// A write that fails exits non-zero with the command's reason; a source with no
/// `write` command is refused before anything runs.
#[cfg(unix)]
#[test]
fn ticket_write_reports_a_failure_and_refuses_a_read_only_source() {
    let failing = format!(
        "{}      write: [{}]\n",
        Tickets::source("tracker", "settings.sh"),
        Tickets::fixture("write-fail.sh")
    );
    let t = Tickets::new("tickets-write-fail", &failing);
    let o = t.tde(&["ticket", "state", "ABC-1", "Nope"]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("state Nope is not a workflow state"),
        "{}",
        stderr(&o)
    );
    assert!(stdout(&o).is_empty(), "no ticket on a failed write");

    let read_only = Tickets::new(
        "tickets-write-ro",
        &Tickets::source("tracker", "settings.sh"),
    );
    let o = read_only.tde(&["ticket", "comment", "ABC-1", "hi"]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("no ticket source has a `write` command"),
        "{}",
        stderr(&o)
    );
}

#[test]
fn ticket_schema_publishes_the_format() {
    let o = tde(&["ticket", "schema"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let v: serde_json::Value = serde_json::from_str(&stdout(&o)).expect("JSON");
    assert_eq!(v["title"], "tde ticket");
    for key in ["relationships", "links", "comments", "activity", "fields"] {
        assert!(v["properties"].get(key).is_some(), "{key}");
    }
}

#[cfg(unix)]
#[test]
fn ticket_show_prints_a_ticket_as_text_or_json() {
    let t = Tickets::new("tickets-show", &Tickets::source("demo", "ticket.sh"));
    let o = t.tde(&["ticket", "show", "DEMO-7"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    for want in [
        "DEMO-7  Paint the bikeshed",
        "id given · source demo",
        "[x] two coats",
        "Colour: green",
        "blocked by DEMO-3 Buy paint (done)",
        "MR !5  https://example.com/mr/5",
        "lee · 2026-01-02T09:30:00Z",
    ] {
        assert!(out.contains(want), "{want:?} missing:\n{out}");
    }
    let o = t.tde(&["ticket", "show", "DEMO-7", "--json"]);
    let v: serde_json::Value = serde_json::from_str(&stdout(&o)).expect("JSON");
    assert_eq!(v["id"], "DEMO-7");
    assert_eq!(v["fields"][0]["name"], "owner", "position order");
}

#[cfg(unix)]
#[test]
fn ticket_show_infers_the_id_from_a_branch_or_a_worktree() {
    let t = Tickets::new("tickets-infer", &Tickets::source("demo", "ticket.sh"));
    let o = t.tde(&["ticket", "show", "--branch", "feat/ABC-12", "--json"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).contains("\"ABC-12\""));
    // `feat/{ticket}` with id patterns: a branch tde did not name is read by the
    // patterns, not taken whole by the template.
    let o = t.tde(&["ticket", "show", "--branch", "feat/DEMO-7-paint", "--json"]);
    assert!(
        stdout(&o).contains("\"DEMO-7\""),
        "{}{}",
        stdout(&o),
        stderr(&o)
    );
    let o = t.tde(&["ticket", "show", "--branch", "fix/XY-3-thing"]);
    assert!(stdout(&o).contains("id from branch"), "{}", stdout(&o));
    let wt = t.home.join("wt/WT-4/api");
    fs::create_dir_all(&wt).expect("mkdir");
    let o = t.tde(&["ticket", "show", "--worktree", wt.to_str().expect("utf8")]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).contains("WT-4  Paint"), "{}", stdout(&o));
    assert!(stdout(&o).contains("id from worktree"));
    let o = t.tde(&["ticket", "show", "--branch", "main"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("no ticket id"), "{}", stderr(&o));
}

#[cfg(unix)]
#[test]
fn ticket_show_refuses_bad_ids_and_branches_and_reports_sources() {
    let sources = Tickets::source("broken", "bad-json.sh") + &Tickets::source("gone", "fail.sh");
    let t = Tickets::new("tickets-bad", &sources);
    let o = t.tde(&["ticket", "show", "../etc"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("ticket id"), "{}", stderr(&o));
    let o = t.tde(&["ticket", "show", "--branch", "a..b"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("--branch"), "{}", stderr(&o));
    let o = t.tde(&["ticket", "show", "DEMO-7"]);
    assert!(!o.status.success());
    let err = stderr(&o);
    assert!(
        err.contains("broken:") && err.contains("not a valid ticket"),
        "{err}"
    );
    assert!(
        err.contains("gone:") && err.contains("exited with 3"),
        "{err}"
    );
    let o = t.tde(&["ticket", "show", "DEMO-7", "--source", "nope"]);
    assert!(stderr(&o).contains("no ticket source named `nope`"));
    let o = t.tde(&["ticket", "show", "DEMO-7", "--source", "gone"]);
    assert!(!stderr(&o).contains("broken"), "{}", stderr(&o));
}

#[test]
fn context_pins_conflict_with_each_other_and_with_follow() {
    for args in [
        &["context", "--ticket", "A-1", "--branch", "feat/x"][..],
        &["context", "--ticket", "A-1", "--worktree", "/path/to/wt"],
        &["context", "--ticket", "A-1", "--follow", "api"],
        &["context", "--branch", "feat/x", "--worktree", "/path/to/wt"],
        &["context", "--branch", "feat/x", "--follow", "api"],
        &["context", "--worktree", "/path/to/wt", "--follow", "api"],
        &["context", "--ticket", "A-1", "--fake"],
    ] {
        let o = tde(args);
        assert_eq!(o.status.code(), Some(2), "{args:?}");
        assert!(
            stderr(&o).contains("cannot be used with"),
            "{args:?}: {}",
            stderr(&o)
        );
    }
    let o = tde(&["ticket", "show", "A-1", "--branch", "feat/x"]);
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn context_refuses_a_bad_ticket_or_branch_before_anything_else() {
    let o = tde(&["context", "--ticket", "$(id)"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("--ticket"), "{}", stderr(&o));
    let o = tde(&["context", "--branch=-rf"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("--branch"), "{}", stderr(&o));
}

#[test]
fn a_partial_id_argument_is_a_config_error() {
    let t = Tickets::new(
        "tickets-config",
        "    - name: x\n      command: show\n      args: ['--id={id}']\n",
    );
    let o = t.tde(&["config", "check"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("whole argument"), "{}", stderr(&o));
}

#[cfg(unix)]
#[test]
fn the_markdown_example_is_a_working_source() {
    let root = format!("{}/../..", env!("CARGO_MANIFEST_DIR"));
    let source = format!(
        "    - name: notes\n      command: {root}/examples/ticket-sources/md-ticket\n      args: [{root}/examples/ticket-sources/notes]\n"
    );
    let t = Tickets::new("tickets-example", &source);
    let o = t.tde(&["ticket", "show", "DEMO-7", "--json"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let v: serde_json::Value = serde_json::from_str(&stdout(&o)).expect("JSON");
    assert_eq!(v["title"], "Paint the bikeshed");
    assert_eq!(v["acceptance"][0]["done"], true);
    assert_eq!(v["relationships"]["blocked_by"][0]["id"], "DEMO-3");
    assert_eq!(v["fields"][0]["value"], 3);
    assert_eq!(
        v["fields"][2]["value"],
        serde_json::json!(["garden", "diy"])
    );
    let o = t.tde(&["ticket", "show", "NOPE-1"]);
    assert!(stderr(&o).contains("no note for NOPE-1"), "{}", stderr(&o));
}

/// An activity line's separator is taken only as a separator: a `-` or `:` stuck to
/// the text is the text's (`date -3 degrees`), a colon with no space is still a
/// separator (`date:text`), and the time of day may follow a space as well as a `T`.
#[cfg(unix)]
#[test]
fn the_vault_example_strips_an_activity_separator_only_when_it_is_one() {
    let dir = scratch("vault-separators");
    fs::create_dir_all(dir.join("Tasks")).expect("tasks");
    fs::write(
        dir.join("Tasks").join("t1.md"),
        "---\ntitle: T\nstatus: Project.todo\n---\n# T\n\n## Activity Log\n\
         - 2026-01-05 -3 degrees overnight\n\
         - 2026-01-03:colon without a space\n\
         - 2026-01-08 14:30 a time after a space\n\
         - 2026-01-08T09:00 a time after a T\n\
         - 2026-01-09 — an em dash\n\
         - 2026-01-10: a colon\n\
         - 2026-01-11 - a hyphen\n\
         - 2026-01-12 plain\n",
    )
    .expect("note");
    let root = format!("{}/../..", env!("CARGO_MANIFEST_DIR"));
    let o = std::process::Command::new(format!("{root}/examples/ticket-sources/vault-ticket"))
        .arg(&dir)
        .arg("t1")
        .output()
        .expect("run vault-ticket");
    assert!(o.status.success(), "{}", stderr(&o));
    let v: serde_json::Value = serde_json::from_str(&stdout(&o)).expect("JSON");
    let got: Vec<(String, String)> = v["activity"]
        .as_array()
        .expect("activity")
        .iter()
        .map(|a| {
            (
                a["time"].as_str().unwrap_or_default().to_owned(),
                a["text"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    let want = [
        ("2026-01-05", "-3 degrees overnight"),
        ("2026-01-03", "colon without a space"),
        ("2026-01-08 14:30", "a time after a space"),
        ("2026-01-08T09:00", "a time after a T"),
        ("2026-01-09", "an em dash"),
        ("2026-01-10", "a colon"),
        ("2026-01-11", "a hyphen"),
        ("2026-01-12", "plain"),
    ]
    .map(|(a, b)| (a.to_owned(), b.to_owned()));
    assert_eq!(got, want);
}

#[cfg(unix)]
#[test]
fn the_vault_example_reads_stories_operon_tasks_and_wiki_pages() {
    let root = format!("{}/../..", env!("CARGO_MANIFEST_DIR"));
    let source = format!(
        "    - name: vault\n      command: {root}/examples/ticket-sources/vault-ticket\n      args: [{root}/examples/ticket-sources/vault]\n"
    );
    let t = Tickets::new("tickets-vault", &source);
    let show = |id: &str| {
        let o = t.tde(&["ticket", "show", id, "--json"]);
        assert!(o.status.success(), "{id}: {}", stderr(&o));
        serde_json::from_str::<serde_json::Value>(&stdout(&o)).expect("JSON")
    };
    // The story wins over the handoff and the hidden note that share its name.
    let v = show("garden-shed");
    assert_eq!(v["title"], "Build the garden shed");
    assert_eq!(v["type"], "story");
    assert_eq!(v["status"], "in-progress", "the Operon prefix goes");
    assert_eq!(v["assignee"], "sam");
    assert_eq!(v["description"], "Frame, roof and door, on the slab.");
    assert_eq!(v["acceptance"][0]["done"], true);
    assert_eq!(v["acceptance"].as_array().map(Vec::len), Some(2));
    assert_eq!(v["activity"][0]["actor"], "sam");
    assert_eq!(
        v["activity"].as_array().map(Vec::len),
        Some(1),
        "undated lines skip"
    );
    assert_eq!(v["links"][0]["kind"], "mr");
    assert_eq!(v["relationships"]["parent"]["id"], "garden");
    assert_eq!(
        v["relationships"]["depends_on"],
        serde_json::json!([{"id": "garden-slab"}, {"id": "buy-timber"}]),
        "wiki links resolve; a value that is no ticket id is skipped"
    );
    assert_eq!(v["fields"][0]["value"], 5);
    assert_eq!(
        v["fields"][3]["value"],
        serde_json::json!(["garden", "diy"])
    );
    // An Operon task by its operonId, the live note over the archived one.
    let v = show("k3x9q2a");
    assert_eq!(v["title"], "Buy timber");
    assert_eq!(v["status"], "todo");
    assert_eq!(
        v["acceptance"].as_array().map(Vec::len),
        Some(2),
        "subtasks"
    );
    assert!(
        v.get("description").is_none(),
        "checkboxes are not description"
    );
    // An LLM wiki page: its sources are related.
    let v = show("sheds");
    assert_eq!(v["type"], "wiki");
    assert_eq!(v["relationships"]["related"][0]["id"], "garden-shed");
    // Every activity form: `·`, `:`, ` — `, ` - `, date-times. The one bad date is
    // skipped with a warning, and the rest of the task loads.
    let o = t.tde(&["ticket", "show", "paint-shed", "--json"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let v: serde_json::Value = serde_json::from_str(&stdout(&o)).expect("JSON");
    let entries = v["activity"].as_array().expect("activity");
    let got: Vec<(&str, &str, &str)> = entries
        .iter()
        .map(|a| {
            let s = |k: &str| a[k].as_str().expect("string");
            (s("time"), s("actor"), s("text"))
        })
        .collect();
    assert_eq!(
        got,
        [
            (
                "2026-02-02",
                "sam",
                "Project.todo → Project.doing · bought the paint"
            ),
            ("2026-02-03", "note", "sanded the walls"),
            ("2026-02-04", "note", "primer on the north wall"),
            ("2026-02-05", "note", "primer on the door"),
            ("2026-02-06T14:30", "note", "first coat · walls"),
            ("2026-02-07T09:15:00Z", "kai", "second coat"),
            ("2026-02-08", "note", "door done"),
        ]
    );
    let err = stderr(&o);
    assert_eq!(err.matches("warning:").count(), 1, "{err}");
    assert!(
        err.contains("activity entry is skipped") && err.contains("`2026-13-45`"),
        "{err}"
    );
    // Only a bad entry: the ticket loads, with no activity and the warning.
    let o = t.tde(&["ticket", "show", "oil-hinges"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).contains("Oil the shed hinges"), "{}", stdout(&o));
    assert!(!stdout(&o).contains("Activity"), "{}", stdout(&o));
    assert!(stderr(&o).contains("`2026-00-12`"), "{}", stderr(&o));
    let o = t.tde(&["ticket", "show", "no-such-note"]);
    assert!(
        stderr(&o).contains("no note for no-such-note"),
        "{}",
        stderr(&o)
    );
}

/// Whether jq is installed: the Shortcut and Jira examples need it. Skips the
/// caller without it; TDE_REQUIRE_JQ=1 (CI) makes a missing jq fail instead.
#[cfg(unix)]
fn have_jq() -> bool {
    let have = spawn("jq")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !have {
        assert!(
            std::env::var_os("TDE_REQUIRE_JQ").is_none(),
            "TDE_REQUIRE_JQ is set but jq is not installed"
        );
        eprintln!("skipping: jq not installed");
    }
    have
}

/// A ticket source config that runs `script` with `var` naming a stand-in CLI that
/// prints `fixture`, through `env`, so no network or account is needed.
#[cfg(unix)]
fn stand_in_source(script: &str, var: &str, fixture: &str) -> String {
    let root = format!("{}/../..", env!("CARGO_MANIFEST_DIR"));
    stand_in_with(
        script,
        var,
        &format!("cat '{root}/examples/ticket-sources/fixtures/{fixture}'\n"),
    )
}

/// [`stand_in_source`] with the stand-in's own script body.
#[cfg(unix)]
fn stand_in_with(script: &str, var: &str, body: &str) -> String {
    use std::os::unix::fs::PermissionsExt as _;
    let root = format!("{}/../..", env!("CARGO_MANIFEST_DIR"));
    let fake = scratch(&format!("tickets-{script}-bin")).join(format!("fake-{var}"));
    fs::write(&fake, format!("#!/bin/sh\n{body}")).expect("fake");
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).expect("chmod");
    format!(
        "    - name: {script}\n      command: env\n      args: ['{var}={}', '{root}/examples/ticket-sources/{script}']\n",
        fake.display()
    )
}

#[cfg(unix)]
#[test]
fn the_shortcut_example_maps_a_story() {
    if !have_jq() {
        return;
    }
    let source = stand_in_source("shortcut-ticket", "SHORT", "shortcut-story.json");
    let t = Tickets::new("tickets-shortcut", &source);
    let o = t.tde(&["ticket", "show", "sc-123", "--json"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let v: serde_json::Value = serde_json::from_str(&stdout(&o)).expect("JSON");
    assert_eq!(v["title"], "Paint the bikeshed");
    assert_eq!(v["status"], "In Progress");
    assert_eq!(v["assignee"], "Sam Example, Alex Example");
    assert_eq!(v["acceptance"][0]["done"], true);
    assert_eq!(
        v["comments"].as_array().map(Vec::len),
        Some(1),
        "deleted ones go"
    );
    assert_eq!(v["comments"][0]["author"], "Sam Example");
    assert_eq!(v["relationships"]["parent"]["id"], "epic-42");
    assert_eq!(v["relationships"]["blocks"][0]["id"], "sc-124");
    assert_eq!(v["relationships"]["blocked_by"][0]["id"], "sc-120");
    assert_eq!(v["relationships"]["related"][0]["id"], "sc-99");
    assert_eq!(v["links"][1]["kind"], "pr");
    assert_eq!(v["fields"][1]["value"], "2026-02-01");
    let o = t.tde(&["ticket", "show", "sc-x"]);
    assert!(!o.status.success());
}

/// The list script finds the open stories with `short search`, maps each through
/// `shortcut-ticket`, and leaves out one that cannot be fetched.
#[cfg(unix)]
#[test]
fn the_shortcut_list_maps_each_story_and_leaves_out_one_it_cannot_fetch() {
    use std::os::unix::fs::PermissionsExt as _;
    if !have_jq() {
        return;
    }
    let root = format!("{}/../..", env!("CARGO_MANIFEST_DIR"));
    let dir = scratch("shortcut-list");
    let fake = dir.join("short");
    // `search` prints three story numbers (one noise line); `story 125` fails.
    fs::write(
        &fake,
        format!(
            "#!/bin/sh\ncase $1 in\n  search) printf '#123\\n  124 \\nloading\\n#125\\n' ;;\n  story) [ \"$2\" = 125 ] && exit 1; cat '{root}/examples/ticket-sources/fixtures/shortcut-story.json' ;;\nesac\n"
        ),
    )
    .expect("fake");
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).expect("chmod");
    let o = spawn(format!("{root}/examples/ticket-sources/shortcut-list"))
        .env("SHORT", &fake)
        .output()
        .expect("run");
    assert!(o.status.success(), "{}", stderr(&o));
    let v: serde_json::Value = serde_json::from_str(&stdout(&o)).expect("JSON");
    let ids: Vec<_> = v
        .as_array()
        .expect("an array")
        .iter()
        .map(|t| t["id"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(ids, ["sc-123", "sc-124"], "{}", stdout(&o));
    assert_eq!(v[0]["title"], "Paint the bikeshed");
    assert!(stderr(&o).contains("left out sc-125"), "{}", stderr(&o));
    // A cap of one keeps only the first.
    let o = spawn(format!("{root}/examples/ticket-sources/shortcut-list"))
        .env("SHORT", &fake)
        .env("SHORTCUT_LIST_MAX", "1")
        .output()
        .expect("run");
    let v: serde_json::Value = serde_json::from_str(&stdout(&o)).expect("JSON");
    assert_eq!(v.as_array().map(Vec::len), Some(1));
}

/// The source's `owner` and `team` settings change the default query.
#[cfg(unix)]
#[test]
fn the_shortcut_list_reads_owner_and_team_from_the_sources_settings() {
    use std::os::unix::fs::PermissionsExt as _;
    if !have_jq() {
        return;
    }
    let root = format!("{}/../..", env!("CARGO_MANIFEST_DIR"));
    let dir = scratch("shortcut-list-settings");
    let args = dir.join("args");
    let fake = dir.join("short");
    fs::write(
        &fake,
        format!(
            "#!/bin/sh\ncase $1 in\n  search) shift; printf '%s\\n' \"$@\" > '{}' ;;\nesac\n",
            args.display()
        ),
    )
    .expect("fake");
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).expect("chmod");
    let run = |envs: &[(&str, &str)]| {
        let mut cmd = spawn(format!("{root}/examples/ticket-sources/shortcut-list"));
        cmd.env("SHORT", &fake);
        for (k, v) in envs {
            cmd.env(k, v);
        }
        let o = cmd.output().expect("run");
        assert!(o.status.success(), "{}", stderr(&o));
        fs::read_to_string(&args).expect("args")
    };
    assert_eq!(
        run(&[]),
        "-q\n-f\n%i\nowner:%self%\n!is:done\n!is:archived\n"
    );
    assert_eq!(
        run(&[("TDE_SETTING_OWNER", "jdoe"), ("TDE_SETTING_TEAM", "core")]),
        "-q\n-f\n%i\nowner:jdoe\n!is:done\n!is:archived\nteam:core\n"
    );
}

#[cfg(unix)]
#[test]
fn the_jira_example_maps_an_issue_with_document_format_text() {
    if !have_jq() {
        return;
    }
    let source = stand_in_source("jira-ticket", "ACLI", "jira-issue.json");
    let t = Tickets::new("tickets-jira", &source);
    let o = t.tde(&["ticket", "show", "DEMO-7", "--json"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let v: serde_json::Value = serde_json::from_str(&stdout(&o)).expect("JSON");
    assert_eq!(v["title"], "Paint the bikeshed");
    assert_eq!(v["status"], "In Progress");
    assert_eq!(v["priority"], "High");
    assert_eq!(
        v["description"],
        "Pick a colour\nand paint it.\nThe tin is in the shed."
    );
    assert_eq!(v["comments"][0]["body"], "Green, please.");
    assert_eq!(
        v["links"][0]["url"],
        "https://example.atlassian.net/browse/DEMO-7"
    );
    assert_eq!(v["relationships"]["parent"]["id"], "DEMO-1");
    assert_eq!(v["relationships"]["children"][0]["status"], "Done");
    assert_eq!(v["relationships"]["blocks"][0]["id"], "DEMO-9");
    assert_eq!(v["relationships"]["blocked_by"][0]["id"], "DEMO-3");
    assert_eq!(v["relationships"]["related"][0]["id"], "DEMO-2");
    assert_eq!(v["fields"][2]["value"], serde_json::json!(["Outdoors"]));
}

#[cfg(unix)]
#[test]
fn the_linear_example_maps_an_issue_and_keeps_the_key_off_the_command_line() {
    if !have_jq() {
        return;
    }
    let root = format!("{}/../..", env!("CARGO_MANIFEST_DIR"));
    let log = scratch("tickets-linear-log");
    // The stand-in curl records its argv and stdin, then answers with the fixture.
    let source = stand_in_with(
        "linear-ticket",
        "CURL",
        &format!(
            "printf '%s\\n' \"$@\" > '{log}/args'\ncat > '{log}/stdin'\ncat '{root}/examples/ticket-sources/fixtures/linear-issue.json'\n",
            log = log.display()
        ),
    );
    let source = source.replace(
        "args: ['CURL=",
        "args: ['LINEAR_API_KEY=lin_example_key', 'CURL=",
    );
    let t = Tickets::new("tickets-linear", &source);
    let o = t.tde(&["ticket", "show", "eng-123", "--json"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let v: serde_json::Value = serde_json::from_str(&stdout(&o)).expect("JSON");
    assert_eq!(v["title"], "Paint the bikeshed");
    assert_eq!(v["status"], "In Progress");
    assert_eq!(v["priority"], "High");
    assert_eq!(v["relationships"]["blocks"][0]["id"], "ENG-125");
    assert_eq!(v["relationships"]["blocked_by"][0]["id"], "ENG-120");
    assert_eq!(v["relationships"]["related"][0]["id"], "ENG-99");
    assert_eq!(v["links"][1]["kind"], "pr");
    assert_eq!(v["fields"][2]["value"], "Cycle 7", "a cycle with no name");
    let args = fs::read_to_string(log.join("args")).expect("args");
    assert!(!args.contains("lin_example_key"), "the key is not in argv");
    assert!(args.contains("\"id\":\"ENG-123\""), "upper-cased: {args}");
    let stdin = fs::read_to_string(log.join("stdin")).expect("stdin");
    assert_eq!(stdin.trim(), "Authorization: lin_example_key");
}

#[cfg(unix)]
#[test]
fn the_paperclip_example_maps_an_issue_and_its_comments() {
    if !have_jq() {
        return;
    }
    let root = format!("{}/../..", env!("CARGO_MANIFEST_DIR"));
    let source = stand_in_with(
        "paperclip-ticket",
        "PAPERCLIP",
        &format!(
            "f='{root}/examples/ticket-sources/fixtures'\ncase \"$2\" in get) cat \"$f/paperclip-issue.json\" ;; comments) cat \"$f/paperclip-comments.json\" ;; *) exit 1 ;; esac\n"
        ),
    );
    let t = Tickets::new("tickets-paperclip", &source);
    let o = t.tde(&["ticket", "show", "PAP-39", "--json"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let v: serde_json::Value = serde_json::from_str(&stdout(&o)).expect("JSON");
    assert_eq!(v["title"], "Paint the bikeshed");
    assert_eq!(v["status"], "in_progress");
    assert_eq!(v["assignee"], "Painter");
    assert_eq!(v["comments"][0]["body"], "Green, please.");
    assert_eq!(v["relationships"]["parent"]["id"], "PAP-10");
    assert_eq!(v["relationships"]["blocked_by"][0]["id"], "PAP-38");
    assert_eq!(v["relationships"]["blocks"][0]["id"], "PAP-40");
    assert_eq!(v["links"][0]["kind"], "pr");
    assert_eq!(v["fields"][1]["value"], "A tidy garden");
}

#[cfg(unix)]
#[test]
fn a_source_layout_groups_the_examples_fields_and_unknown_groups_warn() {
    let root = format!("{}/../..", env!("CARGO_MANIFEST_DIR"));
    let source = format!(
        "    - name: notes\n      command: {root}/examples/ticket-sources/md-ticket\n      args: [{root}/examples/ticket-sources/notes]\n      layout:\n        groups:\n          - {{name: planning, label: Planning, position: 1}}\n          - {{name: meta, kind: tab, label: Meta}}\n        fields: {{points: planning, due: planning, labels: meta, nothing: nope}}\n"
    );
    let t = Tickets::new("tickets-layout", &source);
    let o = t.tde(&["ticket", "show", "DEMO-7", "--json"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let v: serde_json::Value = serde_json::from_str(&stdout(&o)).expect("JSON");
    assert_eq!(v["groups"][0]["name"], "planning");
    assert_eq!(v["groups"][1]["kind"], "tab");
    let group = |name: &str| {
        v["fields"]
            .as_array()
            .expect("fields")
            .iter()
            .find(|f| f["name"] == name)
            .map(|f| f["group"].clone())
    };
    assert_eq!(group("points"), Some(serde_json::json!("planning")));
    assert_eq!(group("labels"), Some(serde_json::json!("meta")));
    assert!(stderr(&o).is_empty(), "no warning yet: {}", stderr(&o));
    // A field moved to a group nobody defined is a warning, not an error.
    let source = format!(
        "    - name: notes\n      command: {root}/examples/ticket-sources/md-ticket\n      args: [{root}/examples/ticket-sources/notes]\n      layout:\n        fields: {{points: nope}}\n"
    );
    let t = Tickets::new("tickets-layout-warn", &source);
    let o = t.tde(&["ticket", "show", "DEMO-7"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).contains("Points: 3"), "{}", stdout(&o));
    assert!(
        stderr(&o).contains("warning: field `points`: there is no group `nope`"),
        "{}",
        stderr(&o)
    );
}

/// `tde doctor` with the invented fixture logos, no terminal and no multiplexer.
fn doctor(dir: &std::path::Path, config: &str, env: &[(&str, &str)]) -> String {
    let p = dir.join("config.yaml");
    fs::write(&p, config).expect("config");
    let mut cmd = bin();
    cmd.args(["--config", p.to_str().expect("utf-8"), "doctor"])
        .env_remove("TDE_CONFIG")
        .env("XDG_DATA_DIRS", dir.join("share"));
    for (k, v) in env {
        cmd.env(k, v);
    }
    let o = cmd.output().expect("run tde");
    assert!(o.status.success(), "{}", stderr(&o));
    stdout(&o)
}

#[test]
fn doctor_reports_the_mode_its_reason_and_each_agents_logo() {
    let dir = scratch("doctor");
    let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/fixtures/logos");
    let config = format!(
        "agents:\n  claude:\n    logo: {fixtures}/claude.png\n  hermes:\n    logo: {fixtures}/hermes.svg\n  pi:\n    logo: missing.svg\n"
    );
    let out = doctor(&dir, &config, &[]);
    // First which tde the PATH finds, then the icon report.
    assert!(out.starts_with("tde on PATH: "), "{out}");
    assert!(
        out.contains("\nagent icons: text (not a terminal)\n"),
        "{out}"
    );
    assert!(out.contains("  icons.agents: auto\n"), "{out}");
    assert!(
        out.lines()
            .any(|l| l.starts_with("  claude ") && l.ends_with("claude.png (config)")),
        "{out}"
    );
    assert!(
        out.lines()
            .any(|l| l.starts_with("  hermes ") && l.ends_with("hermes.svg (config)")),
        "{out}"
    );
    let missing = dir.join("missing.svg");
    assert!(
        out.contains(&format!(
            "  pi        label \"pi\": agents.pi.logo: {}: not found\n",
            missing.display()
        )),
        "{out}"
    );
    assert!(out.contains("  opencode  label \"op\": "), "{out}");

    let out = doctor(&dir, "icons:\n  agents: text\n", &[]);
    assert!(
        out.contains("\nagent icons: text (icons.agents is text)\n"),
        "{out}"
    );
    let out = doctor(&dir, "icons:\n  set: ascii\n  agents: image\n", &[]);
    assert!(
        out.contains("\nagent icons: logos (icons.agents is image"),
        "{out}"
    );

    // Inside a tmux whose passthrough cannot be read (the socket is a scratch path
    // no server listens on, so no real tmux is asked).
    let sock = dir.join("no-server");
    let tmux = tmux_var(&sock);
    let out = doctor(&dir, "", &[("TMUX", tmux.as_str()), ("TMUX_PANE", "%0")]);
    assert!(out.contains("allow-passthrough could not be read"), "{out}");
    assert!(out.contains("  tmux allow-passthrough: unknown\n"), "{out}");
}

#[test]
fn doctor_finds_logos_in_an_invented_install_tree() {
    let dir = scratch("doctor-install");
    let apps = dir.join("share/icons/hicolor/128x128/apps");
    fs::create_dir_all(&apps).expect("mkdir");
    fs::write(apps.join("claude-desktop.png"), b"\x89PNG\r\n\x1a\n").expect("png");
    let home = dir.join("home");
    let assets = home.join(".hermes/hermes-agent/assets");
    fs::create_dir_all(&assets).expect("mkdir");
    fs::write(assets.join("icon-master.svg"), "<svg/>").expect("svg");
    let out = doctor(
        &dir,
        "",
        &[
            ("HOME", home.to_str().expect("utf-8")),
            (
                "XDG_DATA_HOME",
                dir.join("nothing").to_str().expect("utf-8"),
            ),
        ],
    );
    assert!(
        out.contains(&format!(
            "  claude    {} (install)\n",
            apps.join("claude-desktop.png").display()
        )),
        "{out}"
    );
    assert!(
        out.contains(&format!(
            "  hermes    {} (install)\n",
            assets.join("icon-master.svg").display()
        )),
        "{out}"
    );
}

#[test]
fn the_live_check_fixture_config_loads_and_names_every_logo() {
    let config = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/fixtures/logos/config.yaml"
    );
    let o = bin()
        .args(["--config", config, "doctor"])
        .output()
        .expect("run tde");
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    for a in ["claude", "hermes", "opencode", "pi"] {
        assert!(
            out.lines()
                .any(|l| l.starts_with(&format!("  {a} ")) && l.ends_with("(config)")),
            "{a}: {out}"
        );
    }
}

/// `tde` with its state directory (bookmarks.yaml) in `state`.
fn tde_state(config: &std::path::Path, state: &std::path::Path, args: &[&str]) -> Output {
    let mut cmd = bin();
    cmd.arg("--config")
        .arg(config)
        .args(args)
        .env("TDE_STATE_DIR", state);
    cmd.env_remove("TDE_CONFIG");
    cmd.output().expect("run tde")
}

#[test]
fn bookmark_export_prints_portal_bookmarks_as_config_yaml() {
    let dir = scratch("bookmark-export");
    let state = dir.join("state");
    let cfg = dir.join("config.yaml");
    // Nothing yet: no output, and the config is never written.
    let o = tde_state(&cfg, &state, &["bookmark", "export"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).is_empty());
    assert!(stderr(&o).contains("no bookmarks made in the portal yet"));
    fs::create_dir_all(&state).expect("state dir");
    fs::write(
        state.join("bookmarks.yaml"),
        "bookmarks:\n- name: api\n  target: project:example.com/team/api\n  key: a\n  auto: true\n",
    )
    .expect("write");
    let o = tde_state(&cfg, &state, &["bookmark", "export"]);
    assert_eq!(
        stdout(&o),
        "bookmarks:\n- name: api\n  target: project:example.com/team/api\n  key: a\n"
    );
    assert!(!cfg.exists());
}

#[test]
fn bookmark_export_does_not_repeat_config_bookmarks() {
    let dir = scratch("bookmark-export-config");
    let cfg = dir.join("config.yaml");
    fs::write(
        &cfg,
        "bookmarks:\n  - name: notes\n    target: project:example.com/team/notes\n    key: n\n",
    )
    .expect("write");
    let o = tde_state(&cfg, &dir.join("state"), &["bookmark", "export"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(!stdout(&o).contains("notes"), "{}", stdout(&o));
}

#[test]
fn a_config_bookmark_with_a_bad_or_repeated_letter_is_refused() {
    let dir = scratch("bookmark-config-bad");
    let cfg = dir.join("config.yaml");
    fs::write(&cfg, "bookmarks:\n  - {name: a, target: x:1, key: \"1\"}\n").expect("write");
    let o = tde(&["--config", cfg.to_str().expect("utf-8"), "config", "check"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("not a letter"), "{}", stderr(&o));
    fs::write(
        &cfg,
        "bookmarks:\n  - {name: a, target: x:1, key: k}\n  - {name: b, target: x:2, key: k}\n",
    )
    .expect("write");
    let o = tde(&["--config", cfg.to_str().expect("utf-8"), "config", "check"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("used twice"), "{}", stderr(&o));
}

#[test]
fn a_moved_auto_mark_is_written_down_so_its_notice_shows_once() {
    let dir = scratch("bookmark-notice");
    let state = dir.join("state");
    let cfg = dir.join("config.yaml");
    fs::create_dir_all(&state).expect("state dir");
    fs::write(&cfg, "bookmarks:\n  - {name: notes, target: x:1, key: a}\n").expect("write");
    fs::write(
        state.join("bookmarks.yaml"),
        "bookmarks:\n- {name: api, target: project:example.com/team/api, key: a, auto: true}\n",
    )
    .expect("write");
    let first = tde_state(&cfg, &state, &["jump", "z"]);
    assert!(
        stderr(&first).contains("api moved to 'b"),
        "{}",
        stderr(&first)
    );
    let second = tde_state(&cfg, &state, &["jump", "z"]);
    assert!(!stderr(&second).contains("moved"), "{}", stderr(&second));
    let file = fs::read_to_string(state.join("bookmarks.yaml")).expect("state file");
    assert!(file.contains("key: b"), "{file}");
}

#[test]
fn jump_fake_switches_to_the_bookmarked_item() {
    let dir = scratch("jump-fake");
    let o = tde_state(
        &dir.join("config.yaml"),
        &dir.join("state"),
        &["jump", "--fake", "i"],
    );
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(stdout(&o), "switch infra\n");
}

#[test]
fn jump_refuses_a_letter_that_is_not_a_mark_and_one_with_no_bookmark() {
    let dir = scratch("jump-bad");
    let cfg = dir.join("config.yaml");
    let state = dir.join("state");
    let o = tde_state(&cfg, &state, &["jump", "--fake", "7"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("not a letter"), "{}", stderr(&o));
    let o = tde_state(&cfg, &state, &["jump", "--fake", "x"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("no bookmark on 'x"), "{}", stderr(&o));
}

#[test]
fn jump_outside_a_multiplexer_says_there_is_none() {
    let dir = scratch("jump-nomux");
    let cfg = dir.join("config.yaml");
    let state = dir.join("state");
    fs::create_dir_all(&state).expect("state dir");
    // A bookmark whose target is not here: the message names it, nothing is run.
    fs::write(
        state.join("bookmarks.yaml"),
        "bookmarks:\n- {name: gone, target: \"session:nowhere:tmux/gone\", key: g}\n",
    )
    .expect("write");
    let o = tde_state(&cfg, &state, &["jump", "g"]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("'g is gone, which is not here now"),
        "{}",
        stderr(&o)
    );
}

#[test]
fn keys_export_prints_the_jump_lines_after_the_portal_lines() {
    let dir = scratch("keys-export-jump");
    let p = dir.join("config.yaml");
    let tmux = stdout(&tde_with(&p, &["keys", "export", "tmux"]));
    assert!(
        tmux.contains("bind-key \"'\" switch-client -T tde-jump"),
        "{tmux}"
    );
    assert!(
        tmux.contains(
            "bind-key -T tde-jump q run-shell -b \"tde jump q --client '#{client_name}'\""
        ),
        "{tmux}"
    );
    assert!(tmux.find("tde portal").expect("portal") < tmux.find("tde-jump").expect("jump"));
    let rex = stdout(&tde_with(&p, &["keys", "export", "rex"]));
    assert!(
        rex.contains("rex.bind(\"ctrl+b>'>q\", \"tde_jump_q\")"),
        "{rex}"
    );
    fs::write(&p, "keys:\n  jump: []\n").expect("write");
    let tmux = stdout(&tde_with(&p, &["keys", "export", "tmux"]));
    assert!(!tmux.contains("tde-jump"), "{tmux}");
    fs::write(&p, "keys:\n  jump: [\"C-s\"]\n").expect("write");
    let o = tde_with(&p, &["keys", "export", "tmux"]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("keys.jump: C-s is already bound by keys.launch"),
        "{}",
        stderr(&o)
    );
}

#[cfg(unix)]
#[test]
fn a_bookmark_made_in_the_portal_lands_in_the_state_file_and_is_never_the_config() {
    let dir = scratch("portal-bookmark-save");
    let home = dir.display();
    let cmd = format!(
        "env -u REX_SESSION -u REX_BLOCK -u ZELLIJ -u ZELLIJ_SESSION_NAME HOME={home} \
         XDG_CONFIG_HOME={home}/config TDE_STATE_DIR={home}/state TDE_CONFIG={home}/none.yaml \
         XDG_RUNTIME_DIR={home}/run \
         {} portal; echo CLOSED; sleep 30",
        env!("CARGO_BIN_EXE_tde")
    );
    let Some(t) = PrivateTmux::start_sized("bmsave", &cmd, 130) else {
        return;
    };
    // The portal draws before its sources load, and `m` on an empty list does
    // nothing: wait until the session row is selected and previewed.
    t.wait_for("%0", "SESSION · ");
    t.tmux(&["send-keys", "-t", "%0", "Escape"]);
    // Escape and the next key in one read parse as Alt-m: wait for normal mode.
    t.wait_for("%0", "NORMAL");
    t.tmux(&["send-keys", "-t", "%0", "m", "q"]);
    let file = dir.join("state").join("bookmarks.yaml");
    for _ in 0..50 {
        if file.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let text = fs::read_to_string(&file).expect("the portal wrote the state file");
    assert!(text.contains("key: q"), "{text}");
    assert!(!dir.join("config").join("tde").join("config.yaml").exists());
}

// Project sources: roots, zoxide, sesh and frecency (story tde-project-sources).

/// A git repo with one commit, in `dir`.
fn git_repo(dir: &std::path::Path) {
    fs::create_dir_all(dir).expect("repo dir");
    let ok = spawn("git")
        .arg("-C")
        .arg(dir)
        .args(["init", "-q", "-b", "main"])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .status()
        .expect("git init")
        .success();
    assert!(ok, "git init");
}

/// A `zoxide` that prints these `score path` lines, first on `PATH`.
#[cfg(unix)]
fn fake_zoxide(dir: &std::path::Path, lines: &[(f64, &std::path::Path)]) -> String {
    use std::os::unix::fs::PermissionsExt as _;
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).expect("bin dir");
    let body: String = lines
        .iter()
        .map(|(s, p)| format!("{s:>6.1} {}\n", p.display()))
        .collect();
    let script = format!(
        "#!/bin/sh\n[ \"$1 $2 $3\" = \"query --list --score\" ] || exit 2\ncat <<'EOF'\n{body}EOF\n"
    );
    let path = bin.join("zoxide");
    fs::write(&path, script).expect("write zoxide");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
    format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    )
}

#[cfg(unix)]
#[test]
fn snapshot_finds_repos_under_roots_and_directories_from_zoxide_and_sesh() {
    let dir = scratch("projects-snapshot");
    let src = dir.join("src");
    git_repo(&src.join("alpha"));
    git_repo(&src.join("group").join("beta"));
    git_repo(&src.join("node_modules").join("skipped"));
    fs::create_dir_all(dir.join("notes")).expect("notes");
    fs::create_dir_all(dir.join("scratch")).expect("scratch");
    let path = fake_zoxide(
        &dir,
        &[(40.0, &dir.join("notes")), (3.0, &src.join("alpha"))],
    );
    fs::write(
        dir.join("sesh.toml"),
        format!(
            "[[session]]\nname = \"scratchpad\"\npath = \"{}\"\nstartup_command = \"ls\"\n",
            dir.join("scratch").display()
        ),
    )
    .expect("sesh");
    let cfg = dir.join("config.yaml");
    fs::write(
        &cfg,
        format!(
            "projects:\n  roots: [\"{}\"]\n  zoxide: all\n  sesh_path: \"{}\"\n",
            src.display(),
            dir.join("sesh.toml").display()
        ),
    )
    .expect("config");
    let o = bin()
        .env("TDE_CONFIG", &cfg)
        .env("PATH", path)
        .env("TDE_STATE_DIR", dir.join("state"))
        .args(["snapshot"])
        .output()
        .expect("run tde");
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    let projects: Vec<&str> = out.lines().filter(|l| l.starts_with("project ")).collect();
    let has = |name: &str| projects.iter().any(|l| l.contains(&format!(" {name} ")));
    for name in ["alpha", "beta", "notes", "scratchpad"] {
        assert!(has(name), "{name} missing:\n{out}");
    }
    assert!(
        !out.contains("skipped"),
        "node_modules is not entered:\n{out}"
    );
    assert_eq!(projects.len(), 4, "{out}");
    // Nothing was written to the sesh config.
    assert!(
        fs::read_to_string(dir.join("sesh.toml"))
            .expect("sesh")
            .contains("scratchpad")
    );
    // By default zoxide adds repos only: notes, a plain directory, is left out.
    fs::write(
        &cfg,
        format!(
            "projects:\n  roots: [\"{}\"]\n  sesh_path: \"{}\"\n",
            src.display(),
            dir.join("sesh.toml").display()
        ),
    )
    .expect("config");
    let o = bin()
        .env("TDE_CONFIG", &cfg)
        .env("PATH", fake_zoxide(&dir, &[(40.0, &dir.join("notes"))]))
        .env("TDE_STATE_DIR", dir.join("state"))
        .args(["snapshot"])
        .output()
        .expect("run tde");
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    assert!(!out.contains(" notes "), "{out}");
    assert_eq!(
        out.lines().filter(|l| l.starts_with("project ")).count(),
        3,
        "{out}"
    );
}

#[test]
fn snapshot_shows_every_sesh_session_on_a_shared_directory_under_its_own_name() {
    let dir = scratch("projects-shared-path");
    fs::create_dir_all(dir.join("notes")).expect("notes");
    let notes = dir.join("notes").display().to_string();
    fs::write(
        dir.join("sesh.toml"),
        format!(
            "[[session]]\nname = \"notes\"\npath = \"{notes}\"\n\
             [[session]]\nname = \"reviews\"\npath = \"{notes}\"\nstartup_command = \"ls\"\n"
        ),
    )
    .expect("sesh");
    let cfg = dir.join("config.yaml");
    fs::write(
        &cfg,
        format!(
            "projects:\n  zoxide: false\n  sesh_path: \"{}\"\n  entries:\n    - name: journal\n      path: \"{notes}\"\n",
            dir.join("sesh.toml").display()
        ),
    )
    .expect("config");
    let o = bin()
        .env("TDE_CONFIG", &cfg)
        .env("TDE_STATE_DIR", dir.join("state"))
        .args(["snapshot"])
        .output()
        .expect("run tde");
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    let projects: Vec<&str> = out.lines().filter(|l| l.starts_with("project ")).collect();
    assert_eq!(projects.len(), 3, "{out}");
    // The config entry keeps the directory's id; each sesh name is its own project.
    // Ids are matched as whole tokens, so the bare directory id does not also match
    // `<dir>#notes`.
    let host = projects
        .iter()
        .find_map(|l| {
            l.split_whitespace()
                .find_map(|t| t.strip_prefix("project:"))
                .and_then(|t| t.split_once(':'))
                .map(|(h, _)| h.to_owned())
        })
        .expect("a local project id");
    for (name, id) in [
        ("journal", format!("project:{host}:{notes}")),
        ("notes", format!("project:{host}:{notes}#notes")),
        ("reviews", format!("project:{host}:{notes}#reviews")),
    ] {
        assert!(
            projects
                .iter()
                .any(|l| l.contains(&format!(" {name} ")) && l.split_whitespace().any(|t| t == id)),
            "{name} ({id}) missing:\n{out}"
        );
    }
}

#[test]
fn a_bookmark_stays_on_its_sesh_session_when_the_sessions_are_reordered() {
    let dir = scratch("projects-shared-path-mark");
    fs::create_dir_all(dir.join("notes")).expect("notes");
    let notes = dir.join("notes").display().to_string();
    let sesh = dir.join("sesh.toml");
    let cfg = dir.join("config.yaml");
    let state = dir.join("state");
    fs::write(
        &cfg,
        format!(
            "projects:\n  zoxide: false\n  sesh_path: \"{}\"\n",
            sesh.display()
        ),
    )
    .expect("config");
    // No multiplexer on PATH either: a jump that finds its row would otherwise start
    // that session on whatever tmux server the test runs beside.
    let empty = dir.join("empty-path");
    fs::create_dir_all(&empty).expect("empty PATH dir");
    let run = |args: &[&str]| {
        let mut cmd = bin();
        cmd.arg("--config")
            .arg(&cfg)
            .args(args)
            .env("TDE_STATE_DIR", &state)
            .env("PATH", &empty)
            .env_remove("TDE_CONFIG");
        cmd.output().expect("run tde")
    };
    let session = |name: &str| format!("[[session]]\nname = \"{name}\"\npath = \"{notes}\"\n");
    // Made while `notes` came first and so held the directory's id.
    fs::write(&sesh, session("notes") + &session("reviews")).expect("sesh");
    let o = run(&["snapshot"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    let plain = out
        .split_whitespace()
        .find(|t| t.starts_with("project:") && t.ends_with(&notes))
        .expect("the directory's id")
        .to_owned();
    fs::create_dir_all(&state).expect("state dir");
    fs::write(
        state.join("bookmarks.yaml"),
        format!("bookmarks:\n- {{name: notes, target: \"{plain}\", key: n}}\n"),
    )
    .expect("write");
    // The sessions swap: `reviews` now holds that id. With no multiplexer the jump
    // fails, naming the session it would have switched to.
    fs::write(&sesh, session("reviews") + &session("notes")).expect("sesh");
    let o = run(&["jump", "n"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("switch to notes"), "{}", stderr(&o));
    // The state file is not rewritten by a jump.
    let file = fs::read_to_string(state.join("bookmarks.yaml")).expect("state file");
    assert!(file.contains(&format!("\"{plain}\"")), "{file}");
}

#[test]
fn a_bad_roots_entry_or_depth_is_refused_with_the_field_named() {
    let dir = scratch("projects-bad-config");
    let cfg = dir.join("config.yaml");
    fs::write(&cfg, "projects:\n  depth: 99\n").expect("config");
    let o = bin()
        .env("TDE_CONFIG", &cfg)
        .args(["config", "check"])
        .output()
        .expect("run tde");
    assert!(!o.status.success());
    assert!(stderr(&o).contains("projects.depth"), "{}", stderr(&o));
}

#[test]
fn import_sesh_prints_config_yaml_and_never_writes_the_sesh_file() {
    let dir = scratch("projects-import-sesh");
    let sesh = dir.join("sesh.toml");
    let text = "[default_session]\nstartup_command = \"ls\"\n\n[[session]]\nname = \"api\"\npath = \"~/src/api\"\nstartup_command = \"nvim .\"\n\n[[session]]\nname = \"notes\"\npath = \"/path/to/notes\"\n";
    fs::write(&sesh, text).expect("sesh");
    let before = fs::metadata(&sesh)
        .and_then(|m| m.modified())
        .expect("mtime");
    let o = bin()
        .env_remove("TDE_CONFIG")
        .args(["import", "sesh", "--path"])
        .arg(&sesh)
        .output()
        .expect("run tde");
    assert!(o.status.success(), "{}", stderr(&o));
    let yaml = stdout(&o);
    assert!(yaml.starts_with("projects:\n  entries:\n"), "{yaml}");
    assert!(
        yaml.contains("name: api") && yaml.contains("startup_command: nvim ."),
        "{yaml}"
    );
    assert!(yaml.contains("name: notes"), "{yaml}");
    assert_eq!(
        yaml.matches("startup_command: ls").count(),
        1,
        "the default fills in: {yaml}"
    );
    assert_eq!(fs::read_to_string(&sesh).expect("sesh"), text);
    assert_eq!(
        fs::metadata(&sesh)
            .and_then(|m| m.modified())
            .expect("mtime"),
        before
    );
    // What it printed is what the config accepts.
    let cfg = dir.join("config.yaml");
    fs::write(&cfg, &yaml).expect("config");
    let o = bin()
        .env("TDE_CONFIG", &cfg)
        .args(["config", "check"])
        .output()
        .expect("run tde");
    assert!(o.status.success(), "{}", stderr(&o));
}

#[test]
fn import_sesh_without_a_file_says_so() {
    let dir = scratch("projects-import-missing");
    let o = bin()
        .env_remove("TDE_CONFIG")
        .args(["import", "sesh", "--path"])
        .arg(dir.join("none.toml"))
        .output()
        .expect("run tde");
    assert!(!o.status.success());
    assert!(stderr(&o).contains("no such file"), "{}", stderr(&o));
}

/// `text` as one shell word, in single quotes: a path with a space (the Rex app's
/// is `.../Rex Server.rex/...`) or a quote stays whole.
#[cfg(unix)]
fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// `tde portal --multi` in a private tmux window, state under `dir`, with the
/// projects config at `cfg`.
#[cfg(unix)]
fn projects_portal_cmd(dir: &std::path::Path, cfg: &std::path::Path, path: &str) -> String {
    let under = |sub: &str| sh_quote(&dir.join(sub).display().to_string());
    format!(
        "env -u REX_SESSION -u REX_BLOCK -u ZELLIJ -u ZELLIJ_SESSION_NAME HOME={} \
         XDG_CONFIG_HOME={} TDE_STATE_DIR={} TDE_CONFIG={} PATH={} \
         {} portal --multi; echo CLOSED; sleep 30",
        sh_quote(&dir.display().to_string()),
        under("config"),
        under("state"),
        sh_quote(&cfg.display().to_string()),
        sh_quote(path),
        sh_quote(env!("CARGO_BIN_EXE_tde"))
    )
}

#[cfg(unix)]
#[test]
fn opening_a_project_is_remembered_and_ranks_it_first_next_time() {
    let dir = scratch("projects-frecency");
    let src = dir.join("src");
    git_repo(&src.join("alpha"));
    git_repo(&src.join("beta"));
    let cfg = dir.join("config.yaml");
    fs::write(
        &cfg,
        format!(
            "projects:\n  roots: [\"{}\"]\n  zoxide: false\n  sesh: false\n",
            src.display()
        ),
    )
    .expect("config");
    let path = std::env::var("PATH").unwrap_or_default();

    // First run: nothing is known, so alpha leads. Open beta.
    let Some(t) = PrivateTmux::start_sized("fre1", &projects_portal_cmd(&dir, &cfg, &path), 130)
    else {
        return;
    };
    let screen = t.wait_for("%0", "beta");
    let line = |s: &str, n: &str| s.lines().position(|l| l.contains(n)).expect(n);
    assert!(line(&screen, "alpha") < line(&screen, "beta"), "{screen}");
    t.tmux(&["send-keys", "-t", "%0", "-l", "beta"]);
    t.tmux(&["send-keys", "-t", "%0", "Enter"]);
    t.wait_for("%0", "CLOSED");
    drop(t);
    let file = dir.join("state").join("frecency.json");
    let text = fs::read_to_string(&file).expect("the portal wrote frecency.json");
    assert!(text.contains("beta") && !text.contains("alpha"), "{text}");
    assert!(text.contains("\"count\": 1"), "{text}");

    // Second run loads the file: beta now leads.
    let Some(t) = PrivateTmux::start_sized("fre2", &projects_portal_cmd(&dir, &cfg, &path), 130)
    else {
        return;
    };
    let screen = t.wait_for("%0", "alpha");
    assert!(line(&screen, "beta") < line(&screen, "alpha"), "{screen}");
}

#[cfg(unix)]
#[test]
fn zoxide_scores_rank_directories_with_no_history_of_their_own() {
    let dir = scratch("projects-zoxide-rank");
    let src = dir.join("src");
    git_repo(&src.join("alpha"));
    git_repo(&src.join("beta"));
    let path = fake_zoxide(
        &dir,
        &[(80.0, &src.join("beta")), (1.0, &src.join("alpha"))],
    );
    let cfg = dir.join("config.yaml");
    fs::write(
        &cfg,
        format!(
            "projects:\n  roots: [\"{}\"]\n  sesh: false\n",
            src.display()
        ),
    )
    .expect("config");
    let Some(t) = PrivateTmux::start_sized("zrank", &projects_portal_cmd(&dir, &cfg, &path), 130)
    else {
        return;
    };
    let screen = t.wait_for("%0", "alpha");
    let line = |n: &str| screen.lines().position(|l| l.contains(n)).expect(n);
    assert!(
        line("beta") < line("alpha"),
        "zoxide's score feeds frecency:\n{screen}"
    );
    assert!(
        !dir.join("state").join("frecency.json").exists(),
        "zoxide's scores are read, never saved"
    );
}

#[test]
fn date_without_a_terminal_fails_fast_and_checks_its_flags() {
    let dir = scratch("date-no-tty");
    let p = dir.join("config.yaml");
    let p = p.to_str().expect("utf-8 path");
    let o = tde(&["--config", p, "date", "--fake"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("needs a terminal"), "{}", stderr(&o));
    let o = tde(&["date", "--today", "2026-02-30"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("no such date"), "{}", stderr(&o));
    let o = tde(&["date", "--anchor", "2026-11-03"]);
    assert!(!o.status.success(), "--anchor needs --cursor");
    let o = tde(&["date", "--help"]);
    assert!(o.status.success());
    assert!(stdout(&o).contains("--week-start"), "{}", stdout(&o));
}

#[test]
fn week_start_in_the_config_is_checked() {
    let dir = scratch("week-start-config");
    let p = dir.join("config.yaml");
    std::fs::write(&p, "ui:\n  week_start: friday\n").expect("write");
    let o = tde(&["--config", p.to_str().expect("utf-8"), "config", "check"]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("unknown variant `friday`"),
        "{}",
        stderr(&o)
    );
    std::fs::write(&p, "ui:\n  week_start: sunday\n").expect("write");
    let o = tde(&["--config", p.to_str().expect("utf-8"), "config", "check"]);
    assert!(o.status.success(), "{}", stderr(&o));
}

// ── tde worktree new, tde cd, tde new ─────────────────────────────────────────

/// `git -C <box>/<dir> args`, its trimmed standard output.
fn git_read(b: &GitBox, dir: &str, args: &[&str]) -> String {
    let mut cmd = spawn("git");
    cmd.arg("-C").arg(b.path(dir)).args(args);
    b.env(&mut cmd);
    let o = cmd.output().expect("run git");
    assert!(o.status.success(), "git {args:?}: {}", stderr(&o));
    stdout(&o).trim().to_owned()
}

/// Repos `api` and `web` pushed to bare remotes, then origin moves on (a commit
/// pushed from another clone) while the local `master` gains a commit of its own and
/// a dirty file: both stale and dirty, as a real default branch may be.
fn feature_box(name: &str) -> Option<GitBox> {
    let b = GitBox::new(name)?;
    for repo in ["api", "web"] {
        b.repo(repo);
        let other = format!("other-{repo}");
        let bare = b.path(&format!("remotes/{repo}.git"));
        b.git("", &["clone", "-q", bare.to_str().expect("utf-8"), &other]);
        fs::write(b.path(&other).join("NEW"), "from origin\n").expect("write");
        b.git(&other, &["add", "NEW"]);
        b.git(&other, &["commit", "-q", "-m", "on origin"]);
        b.git(&other, &["push", "-q", "origin", "master"]);
        fs::write(b.path(repo).join("LOCAL"), "local\n").expect("write");
        b.git(repo, &["add", "LOCAL"]);
        b.git(repo, &["commit", "-q", "-m", "local only"]);
        fs::write(b.path(repo).join("README"), "dirty\n").expect("write");
    }
    Some(b)
}

fn arg(b: &GitBox, rel: &str) -> String {
    b.path(rel).to_str().expect("utf-8").to_owned()
}

#[test]
fn worktree_new_branches_every_repo_from_the_fetched_origin_default() {
    let Some(b) = feature_box("wtn-fetched") else {
        return;
    };
    let out = b.ok(&[
        "worktree",
        "new",
        "big-change",
        &arg(&b, "api"),
        &arg(&b, "web"),
    ]);
    assert_eq!(out.matches("created  big-change/").count(), 2, "{out}");
    assert!(out.contains("from origin/master"), "{out}");
    for repo in ["api", "web"] {
        let wt = format!("home/worktrees/big-change/{repo}");
        let origin = git_read(&b, &format!("remotes/{repo}.git"), &["rev-parse", "master"]);
        assert_eq!(git_read(&b, &wt, &["rev-parse", "HEAD"]), origin, "{repo}");
        assert_eq!(
            git_read(&b, &wt, &["rev-parse", "--abbrev-ref", "HEAD"]),
            "big-change"
        );
        assert!(b.path(&wt).join("NEW").exists(), "origin's commit is there");
        assert!(
            !b.path(&wt).join("LOCAL").exists(),
            "never the local master"
        );
        // No upstream: a push must not go to master.
        let mut cmd = spawn("git");
        cmd.arg("-C")
            .arg(b.path(&wt))
            .args(["rev-parse", "--abbrev-ref", "@{upstream}"]);
        b.env(&mut cmd);
        assert!(
            !cmd.output().expect("git").status.success(),
            "{repo} has an upstream"
        );
    }
    let rows = b.ls_json();
    assert_eq!(rows.len(), 2);
    for r in &rows {
        assert_eq!(r["feature"], "big-change");
        assert_eq!(r["origin"], "tde");
        assert_eq!(r["base"], "origin/master");
        assert_eq!(r["branch"], "big-change");
        assert!(r["drift"].is_null(), "{r}");
    }

    // `tde cd`: the feature's directory, or one repo's worktree.
    assert_eq!(
        b.ok(&["cd", "big-change"]).trim(),
        arg(&b, "home/worktrees/big-change")
    );
    assert_eq!(
        b.ok(&["cd", "big-change", "web"]).trim(),
        arg(&b, "home/worktrees/big-change/web")
    );
    let o = b.tde(&["cd", "big-change", "docs"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("it has api, web"), "{}", stderr(&o));
    let o = b.tde(&["cd", "nope"]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("no worktrees recorded"),
        "{}",
        stderr(&o)
    );

    // The same feature again: the directory is taken, nothing changes.
    let o = b.tde(&["worktree", "new", "big-change", &arg(&b, "api")]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("already exists"), "{}", stderr(&o));
    assert_eq!(b.ls_json().len(), 2);
}

#[test]
fn worktree_new_dry_run_prints_every_step_and_changes_nothing() {
    let Some(b) = feature_box("wtn-dry") else {
        return;
    };
    let before = list_tree(&b.dir);
    let local = git_read(&b, "api", &["rev-parse", "origin/master"]);
    let out = b.ok(&[
        "worktree",
        "new",
        "big-change",
        &arg(&b, "api"),
        "--dry-run",
    ]);
    for want in [
        "would create  big-change/api",
        "fetch --quiet origin",
        "worktree add --quiet --no-track -b big-change",
        "origin/master",
        "record big-change/api in the worktree database",
    ] {
        assert!(out.contains(want), "{want}: {out}");
    }
    assert_eq!(list_tree(&b.dir), before, "nothing written");
    assert_eq!(
        git_read(&b, "api", &["rev-parse", "origin/master"]),
        local,
        "not even fetched"
    );
}

#[test]
fn worktree_new_takes_branch_base_and_ticket_and_refuses_bad_names() {
    let Some(b) = feature_box("wtn-names") else {
        return;
    };
    let api = arg(&b, "api");
    // A template with {ticket} needs --ticket.
    fs::write(
        b.path("config.yaml"),
        "worktree:\n  path: ~/wt/{ticket}/{repo}\n  branch: feat/{ticket}\n",
    )
    .expect("write");
    let o = b.tde(&["worktree", "new", "big-change", &api]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("pass --ticket"), "{}", stderr(&o));
    let o = b.tde(&["worktree", "new", "big-change", &api, "--ticket", "AB C"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("--ticket"), "{}", stderr(&o));
    let out = b.ok(&["worktree", "new", "big-change", &api, "--ticket", "ABC-12"]);
    assert!(out.contains("branch feat/ABC-12"), "{out}");
    assert!(b.path("home/wt/ABC-12/api").is_dir());
    let rows = b.ls_json();
    assert_eq!(rows[0]["work_item"], "ABC-12");
    assert_eq!(rows[0]["branch"], "feat/ABC-12");

    // --branch is checked, never rewritten; a feature must be a directory name.
    fs::write(b.path("config.yaml"), "").expect("write");
    let o = b.tde(&["worktree", "new", "x", &api, "--branch", "bad..name"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("cannot contain `..`"), "{}", stderr(&o));
    for bad in ["..", "-rf", "my feature"] {
        let o = b.tde(&["worktree", "new", "--", bad, &api]);
        assert!(!o.status.success(), "{bad}");
        assert!(
            stderr(&o).contains("is not a directory name"),
            "{bad}: {}",
            stderr(&o)
        );
    }
    // An existing branch is refused.
    let o = b.tde(&["worktree", "new", "y", &api, "--branch", "master"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("already exists"), "{}", stderr(&o));
    // Another host is not supported yet.
    let o = b.tde(&["worktree", "new", "y", &api, "-S", "my-host-elsewhere"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("not supported yet"), "{}", stderr(&o));

    // --base: the local master, on purpose.
    let out = b.ok(&[
        "worktree",
        "new",
        "local",
        &api,
        "--base",
        "master",
        "--branch",
        "feat/local",
    ]);
    assert!(out.contains("branch feat/local from master"), "{out}");
    assert!(b.path("home/worktrees/local/api/LOCAL").exists());
    assert_eq!(b.ls_json().len(), 2);
}

#[test]
fn worktree_new_asks_origin_for_its_default_branch() {
    let Some(b) = GitBox::new("wtn-default") else {
        return;
    };
    // A remote whose default branch is `trunk`, cloned (origin/HEAD set) and pushed
    // to (not set).
    fs::create_dir_all(b.path("remotes/api.git")).expect("mkdir");
    b.git("remotes/api.git", &["init", "-q", "--bare", "-b", "trunk"]);
    fs::create_dir_all(b.path("api")).expect("mkdir");
    b.git("api", &["init", "-q", "-b", "trunk"]);
    fs::write(b.path("api/README"), "x\n").expect("write");
    b.git("api", &["add", "README"]);
    b.git("api", &["commit", "-q", "-m", "init"]);
    let bare = arg(&b, "remotes/api.git");
    b.git("api", &["remote", "add", "origin", &bare]);
    b.git("api", &["push", "-q", "origin", "trunk"]);
    b.git("", &["clone", "-q", &bare, "cloned/api"]);
    let out = b.ok(&["worktree", "new", "one", &arg(&b, "api")]);
    assert!(out.contains("from origin/trunk"), "{out}");
    let out = b.ok(&["worktree", "new", "two", &arg(&b, "cloned/api")]);
    assert!(out.contains("from origin/trunk"), "{out}");

    // No origin and no --base: a clear error.
    fs::create_dir_all(b.path("lonely")).expect("mkdir");
    b.git("lonely", &["init", "-q", "-b", "master"]);
    b.git("lonely", &["commit", "-q", "--allow-empty", "-m", "init"]);
    let o = b.tde(&["worktree", "new", "three", &arg(&b, "lonely")]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("pass --base"), "{}", stderr(&o));
    let out = b.ok(&[
        "worktree",
        "new",
        "three",
        &arg(&b, "lonely"),
        "--base",
        "master",
    ]);
    assert!(out.contains("created  three/lonely"), "{out}");
}

#[test]
fn worktree_new_tracks_the_branch_in_a_git_spice_repo() {
    let have = spawn("git-spice")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !have {
        eprintln!("skipping: git-spice not installed");
        return;
    }
    let Some(b) = feature_box("wtn-spice") else {
        return;
    };
    b.git("api", &["stash", "-q"]);
    let mut init = spawn("git-spice");
    init.arg("-C").arg(b.path("api")).args([
        "repo",
        "init",
        "--trunk",
        "master",
        "--remote",
        "origin",
        "--no-prompt",
    ]);
    b.env(&mut init);
    let o = init.output().expect("git-spice repo init");
    assert!(o.status.success(), "{}", stderr(&o));
    let out = b.ok(&[
        "worktree",
        "new",
        "big-change",
        &arg(&b, "api"),
        "--dry-run",
    ]);
    assert!(
        out.contains("branch track big-change --base master --no-prompt"),
        "{out}"
    );
    let o = b.tde(&["worktree", "new", "big-change", &arg(&b, "api")]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stderr(&o).is_empty(), "{}", stderr(&o));
    let rows = b.ls_json();
    assert_eq!(rows[0]["steps"][0]["name"], "git-spice", "{}", rows[0]);
    assert_eq!(rows[0]["steps"][0]["state"], "done", "{}", rows[0]);
    let mut log = spawn("git-spice");
    log.arg("-C")
        .arg(b.path("home/worktrees/big-change/api"))
        .args(["log", "short", "--no-prompt"]);
    b.env(&mut log);
    let o = log.output().expect("git-spice log");
    assert!(
        stdout(&o).contains("big-change") || stderr(&o).contains("big-change"),
        "{}{}",
        stdout(&o),
        stderr(&o)
    );
}

/// The `tde` function from `tde shell init <shell>` turns `tde cd` into a real `cd`.
#[test]
fn shell_init_makes_tde_cd_change_directory() {
    let Some(b) = feature_box("wtn-shell") else {
        return;
    };
    b.ok(&[
        "worktree",
        "new",
        "big-change",
        &arg(&b, "api"),
        &arg(&b, "web"),
    ]);
    let bin_dir = PathBuf::from(env!("CARGO_BIN_EXE_tde"))
        .parent()
        .expect("bin dir")
        .to_owned();
    let path = std::env::join_paths(std::iter::once(bin_dir).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))
    .expect("PATH");
    let posix = r#"eval "$(command tde shell init SHELL)"; tde cd big-change web && pwd; tde cd nope || echo failed; pwd"#;
    let fish = r#"command tde shell init fish | source; tde cd big-change web; and pwd; tde cd nope; or echo failed; pwd"#;
    for (shell, script) in [("bash", posix), ("zsh", posix), ("fish", fish)] {
        if spawn(shell).arg("-c").arg("true").output().is_err() {
            eprintln!("skipping {shell}: not installed");
            continue;
        }
        let mut cmd = spawn(shell);
        // No rc files: the function comes from the script alone.
        match shell {
            "bash" => cmd.args(["--norc", "--noprofile"]),
            "zsh" => cmd.arg("-f"),
            _ => cmd.arg("--no-config"),
        };
        cmd.arg("-c")
            .arg(script.replace("SHELL", shell))
            .current_dir(b.path(""))
            .env("PATH", &path)
            .env("TDE_CONFIG", b.path("config.yaml"))
            .env("TDE_STATE_DIR", b.path("state"));
        b.env(&mut cmd);
        let o = cmd.output().expect("run shell");
        let lines: Vec<String> = stdout(&o).lines().map(str::to_owned).collect();
        let web = fs::canonicalize(b.path("home/worktrees/big-change/web")).expect("web");
        let canon = |s: &str| fs::canonicalize(s).unwrap_or_else(|_| PathBuf::from(s));
        assert_eq!(lines.len(), 3, "{shell}: {lines:?} {}", stderr(&o));
        assert_eq!(canon(&lines[0]), web, "{shell}");
        assert_eq!(lines[1], "failed", "{shell}");
        assert_eq!(canon(&lines[2]), web, "{shell}: a failed cd stays put");
    }
}

#[test]
fn new_story_makes_the_worktrees_then_the_session() {
    let Some(b) = feature_box("new-story") else {
        return;
    };
    let api = arg(&b, "api");
    // Nowhere to start a session: fails before any worktree is made. The default
    // `default_mux` is tmux on its default socket, so it is set to none: no test
    // may reach a real server.
    fs::write(b.path("config.yaml"), "default_mux: none\n").expect("write");
    let o = b.tde(&["new", "--story", "big-change", "--repo", &api]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("default_mux"), "{}", stderr(&o));
    assert!(!b.path("home/worktrees").exists());

    fs::write(b.path("config.yaml"), "default_mux: tmux\n").expect("write");
    let out = b.ok(&[
        "new",
        "--story",
        "big-change",
        "--repo",
        &api,
        "--dry-run",
        "--",
        "claude",
        "--resume",
    ]);
    assert!(out.contains("would create  big-change/api"), "{out}");
    assert!(
        out.contains("would start session big-change in ")
            && out.contains("home/worktrees/big-change/api on tmux: claude --resume"),
        "{out}"
    );
    assert!(!b.path("home/worktrees").exists());
    let o = b.tde(&["new", "--ticket", "ABC-1", "--dry-run"]);
    assert!(!o.status.success(), "--ticket needs --story");
    assert!(stderr(&o).contains("need --story"), "{}", stderr(&o));
}

/// `tde new --story` against a private tmux server: tde is "inside" it through
/// `$TMUX`, which names the private socket.
#[test]
fn new_story_starts_a_session_on_a_private_tmux() {
    let have_tmux = spawn("tmux")
        .arg("-V")
        .output()
        .is_ok_and(|o| o.status.success());
    if !have_tmux {
        assert!(
            std::env::var_os("TDE_REQUIRE_TMUX").is_none(),
            "TDE_REQUIRE_TMUX is set but tmux is not on PATH"
        );
        eprintln!("skipping: tmux is not on PATH");
        return;
    }
    let Some(b) = feature_box("new-tmux") else {
        return;
    };
    let sock = std::env::temp_dir().join(format!("tde-new-{}", std::process::id()));
    let sock_s = sock.to_str().expect("utf-8").to_owned();
    let tmux = |args: &[&str]| {
        let mut cmd = spawn("tmux");
        cmd.arg("-S")
            .arg(&sock_s)
            .arg("-f")
            .arg("/dev/null")
            .args(args)
            // A plain shell, not the user's: no rc file runs in the private server.
            .env("SHELL", "/bin/sh");
        cmd.output().expect("run tmux")
    };
    fs::write(b.path("config.yaml"), "default_mux: none\n").expect("write");
    let o = tmux(&["new-session", "-d", "-s", "base"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let mut cmd = bin();
    cmd.args(["new", "--story", "big-change", "--repo", &arg(&b, "api")])
        .env("TDE_CONFIG", b.path("config.yaml"))
        .env("TDE_STATE_DIR", b.path("state"))
        .env("TMUX", tmux_var(&sock));
    b.env(&mut cmd);
    let o = cmd.output().expect("run tde");
    let listed = tmux(&["list-sessions", "-F", "#{session_name} #{session_path}"]);
    let _ = tmux(&["kill-server"]);
    let _ = fs::remove_file(&sock);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(
        stdout(&o).contains("started session big-change"),
        "{}",
        stdout(&o)
    );
    let listed = stdout(&listed);
    let line = listed
        .lines()
        .find(|l| l.starts_with("big-change "))
        .unwrap_or_else(|| panic!("no session: {listed}"));
    assert!(line.ends_with("home/worktrees/big-change/api"), "{line}");
}

#[test]
fn worktree_repair_forget_must_name_a_record_and_ls_points_at_it() {
    let Some(b) = adopted_box("wt-forget-none") else {
        return;
    };
    let o = b.tde(&["worktree", "repair", "--forget", "no-such-feature"]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("no record has that path or feature"),
        "{}",
        stderr(&o)
    );
    let big = b.path("home/worktrees/big-change/api");
    fs::remove_dir_all(&big).expect("rm");
    fs::create_dir_all(&big).expect("mkdir");
    let out = b.ok(&["worktree", "ls"]);
    assert!(out.contains("repair --forget"), "{out}");
}

/// The remote renames its default branch after the clone: the clone's
/// `origin/HEAD` still says `master`, which no longer exists there. The remote's
/// answer wins, and offline the stale local answer is named as such and the exact
/// fetch fails loudly.
#[test]
fn worktree_new_follows_a_renamed_default_branch_and_fails_loudly_offline() {
    let Some(b) = GitBox::new("wtn-renamed") else {
        return;
    };
    b.repo("api");
    let bare = arg(&b, "remotes/api.git");
    b.git("", &["clone", "-q", &bare, "cloned/api"]);
    assert_eq!(
        git_read(
            &b,
            "cloned/api",
            &["symbolic-ref", "refs/remotes/origin/HEAD"]
        ),
        "refs/remotes/origin/master"
    );
    b.git("remotes/api.git", &["branch", "-m", "master", "main"]);
    b.git(
        "remotes/api.git",
        &["symbolic-ref", "HEAD", "refs/heads/main"],
    );

    let o = b.tde(&["worktree", "new", "fa", &arg(&b, "cloned/api")]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).contains("from origin/main"), "{}", stdout(&o));
    assert!(!stderr(&o).contains("stale"), "{}", stderr(&o));
    let main = git_read(&b, "remotes/api.git", &["rev-parse", "main"]);
    assert_eq!(
        git_read(&b, "home/worktrees/fa/api", &["rev-parse", "HEAD"]),
        main
    );

    // Offline: the stale origin/HEAD is used and named, and fetching `master`,
    // which the remote no longer has, fails before any worktree is made.
    b.git("", &["clone", "-q", &bare, "offline/api"]);
    b.git(
        "offline/api",
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/master",
        ],
    );
    b.git(
        "offline/api",
        &["update-ref", "refs/remotes/origin/master", "HEAD"],
    );
    b.git(
        "offline/api",
        &["remote", "set-url", "origin", &arg(&b, "remotes/gone.git")],
    );
    let o = b.tde(&["worktree", "new", "fb", &arg(&b, "offline/api")]);
    assert!(!o.status.success());
    let err = stderr(&o);
    assert!(err.contains("may be stale"), "{err}");
    assert!(err.contains("git fetch origin master"), "{err}");
    assert!(!b.path("home/worktrees/fb").exists());
}

/// A worktree deleted by hand and pruned leaves its record: a new worktree at that
/// path is refused, never reported as created over the old record.
#[test]
fn worktree_new_refuses_a_path_an_old_record_still_names() {
    let Some(b) = feature_box("wtn-stale-record") else {
        return;
    };
    let api = arg(&b, "api");
    b.ok(&["worktree", "new", "fa", &api]);
    let path = arg(&b, "home/worktrees/fa/api");
    fs::remove_dir_all(&path).expect("rm");
    b.git("api", &["worktree", "prune"]);
    let o = b.tde(&["worktree", "new", "fa", &api, "--branch", "fa-2"]);
    assert!(!o.status.success());
    let err = stderr(&o);
    assert!(
        err.contains("still recorded as fa/api") && err.contains("repair --forget"),
        "{err}"
    );
    assert!(!stdout(&o).contains("created"), "{}", stdout(&o));
    assert!(!b.path("home/worktrees/fa/api").exists(), "nothing made");
    // Forget the old record, and the path is free again.
    b.ok(&["worktree", "repair", "--forget", &path]);
    let out = b.ok(&["worktree", "new", "fa", &api, "--branch", "fa-2"]);
    assert!(out.contains("created  fa/api"), "{out}");
    let rows = b.ls_json();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["branch"], "fa-2");
}

// ---- tde config example / tde config init (story tde-config-init) ----

mod config_init {
    use super::*;
    use std::path::Path;
    use std::process::Stdio;

    /// `tde --config <path> config <args>` with no terminal on stdin, so nothing can
    /// prompt and nothing touches a real config.
    fn run(path: &Path, args: &[&str]) -> Output {
        bin()
            .arg("--config")
            .arg(path)
            .arg("config")
            .args(args)
            .stdin(Stdio::null())
            .output()
            .expect("run tde")
    }

    fn example() -> String {
        stdout(&run(Path::new("unused.yaml"), &["example"]))
    }

    fn backups(dir: &Path) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = fs::read_dir(dir)
            .expect("read dir")
            .map(|e| e.expect("entry").path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("config.yaml.bak-"))
            })
            .collect();
        v.sort();
        v
    }

    #[test]
    fn example_loads_cleanly_and_starts_with_the_modeline() {
        let dir = scratch("init-example");
        let text = example();
        assert!(
            text.starts_with("# yaml-language-server: $schema="),
            "{text}"
        );
        let path = dir.join("config.yaml");
        fs::write(&path, &text).expect("write");
        let o = run(&path, &["check"]);
        assert!(o.status.success(), "{}", stderr(&o));
        // The effective config of the example is the effective config of no file.
        let shown = stdout(&run(&path, &["show"]));
        let none = stdout(&run(&dir.join("absent.yaml"), &["show"]));
        assert_eq!(shown, none);
    }

    #[test]
    fn fresh_init_writes_the_example_and_creates_the_folder() {
        let dir = scratch("init-fresh");
        let path = dir.join("not").join("yet").join("config.yaml");
        let o = run(&path, &["init"]);
        assert!(o.status.success(), "{}", stderr(&o));
        assert_eq!(fs::read_to_string(&path).expect("written"), example());
        assert!(backups(path.parent().expect("dir")).is_empty());
    }

    #[test]
    fn init_refuses_over_a_file_and_says_how_to_proceed() {
        let dir = scratch("init-refuse");
        let path = dir.join("config.yaml");
        fs::write(&path, "icons: ascii\n").expect("write");
        let o = run(&path, &["init"]);
        assert!(!o.status.success());
        let err = stderr(&o);
        assert!(
            err.contains("--preserve") && err.contains("--force"),
            "{err}"
        );
        assert_eq!(fs::read_to_string(&path).expect("read"), "icons: ascii\n");
        assert!(backups(&dir).is_empty());
    }

    #[test]
    fn preserve_keeps_a_changed_value_adds_new_keys_and_backs_up() {
        let dir = scratch("init-preserve");
        let path = dir.join("config.yaml");
        let old = "icons: ascii\nmouse: true\nui:\n  week_start: sunday\n";
        fs::write(&path, old).expect("write");
        let o = run(&path, &["init", "--preserve", "--yes"]);
        assert!(o.status.success(), "{}", stderr(&o));
        let out = stdout(&o);
        assert!(out.contains("+default_mux: \"tmux\""), "diff shown: {out}");
        let new = fs::read_to_string(&path).expect("read");
        assert!(new.contains("\nicons: \"ascii\"\n"), "{new}");
        assert!(
            new.contains("\nmouse: true\n"),
            "a set default stays set: {new}"
        );
        assert!(new.contains("  week_start: \"sunday\"\n"), "{new}");
        assert!(
            new.contains("\ndefault_mux: \"tmux\"\n"),
            "new key added: {new}"
        );
        assert!(
            new.contains("# The multiplexer to use"),
            "doc comments: {new}"
        );
        let shown = |p: &Path| stdout(&run(p, &["show"]));
        let want = dir.join("want.yaml");
        fs::write(&want, old).expect("write");
        assert_eq!(shown(&path), shown(&want), "same effective config");
        let b = backups(&dir);
        assert_eq!(b.len(), 1, "{b:?}");
        assert_eq!(fs::read_to_string(&b[0]).expect("backup"), old);
    }

    #[test]
    fn force_backs_up_and_replaces_with_the_example() {
        let dir = scratch("init-force");
        let path = dir.join("config.yaml");
        fs::write(&path, "icons: ascii\n").expect("write");
        let o = run(&path, &["init", "--force", "--yes"]);
        assert!(o.status.success(), "{}", stderr(&o));
        assert_eq!(fs::read_to_string(&path).expect("read"), example());
        let b = backups(&dir);
        assert_eq!(b.len(), 1, "{b:?}");
        assert_eq!(fs::read_to_string(&b[0]).expect("backup"), "icons: ascii\n");
    }

    #[test]
    fn two_overwrites_in_one_second_make_two_backups() {
        let dir = scratch("init-backups");
        let path = dir.join("config.yaml");
        fs::write(&path, "icons: ascii\n").expect("write");
        for _ in 0..2 {
            let o = run(&path, &["init", "--force", "--yes"]);
            assert!(o.status.success(), "{}", stderr(&o));
            fs::write(&path, "icons: unicode\n").expect("write");
        }
        let b = backups(&dir);
        assert_eq!(b.len(), 2, "{b:?}");
        assert_eq!(fs::read_to_string(&b[0]).expect("first"), "icons: ascii\n");
    }

    #[test]
    fn a_rejected_file_stops_init_and_names_line_and_column() {
        let dir = scratch("init-rejected");
        let path = dir.join("config.yaml");
        let bad = "icons: nerd\ntheme:\n  accnet: red\n";
        fs::write(&path, bad).expect("write");
        let o = run(&path, &["init", "--preserve", "--yes"]);
        assert!(!o.status.success());
        assert!(stderr(&o).contains("config.yaml:3:3: "), "{}", stderr(&o));
        assert_eq!(fs::read_to_string(&path).expect("read"), bad);
        assert!(backups(&dir).is_empty());
        let dup = "icons: nerd\nicons: ascii\n";
        fs::write(&path, dup).expect("write");
        let o = run(&path, &["init", "--preserve", "--yes"]);
        assert!(!o.status.success());
        assert!(stderr(&o).contains("config.yaml:2:1: "), "{}", stderr(&o));
        assert_eq!(fs::read_to_string(&path).expect("read"), dup);
    }

    #[test]
    fn without_a_terminal_and_without_yes_init_refuses_and_names_the_flags() {
        let dir = scratch("init-no-tty");
        let path = dir.join("config.yaml");
        fs::write(&path, "icons: ascii\n").expect("write");
        for flag in ["--preserve", "--force"] {
            let o = run(&path, &["init", flag]);
            assert!(!o.status.success(), "{flag}");
            let err = stderr(&o);
            assert!(err.contains("--yes") && err.contains("--dry-run"), "{err}");
            assert_eq!(fs::read_to_string(&path).expect("read"), "icons: ascii\n");
            assert!(backups(&dir).is_empty());
        }
    }

    #[test]
    fn dry_run_shows_the_diff_and_writes_nothing() {
        let dir = scratch("init-dry");
        let path = dir.join("config.yaml");
        fs::write(&path, "icons: ascii\n").expect("write");
        for flag in ["--preserve", "--force"] {
            let o = run(&path, &["init", flag, "--dry-run"]);
            assert!(o.status.success(), "{}", stderr(&o));
            assert!(stdout(&o).contains("@@"), "{}", stdout(&o));
            assert_eq!(fs::read_to_string(&path).expect("read"), "icons: ascii\n");
            assert!(backups(&dir).is_empty());
        }
        let fresh = dir.join("fresh").join("config.yaml");
        let o = run(&fresh, &["init", "--dry-run"]);
        assert!(o.status.success(), "{}", stderr(&o));
        assert!(!dir.join("fresh").exists(), "no folder either");
    }

    #[test]
    fn config_d_is_never_touched() {
        let dir = scratch("init-config-d");
        let path = dir.join("config.yaml");
        fs::write(&path, "icons: ascii\n").expect("write");
        let drop_in = dir.join("config.d");
        fs::create_dir_all(&drop_in).expect("mkdir");
        fs::write(
            drop_in.join("10-mine.yaml"),
            "mouse: false\nui:\n  week_start: sunday\n",
        )
        .expect("write");
        fs::write(drop_in.join("notes.txt"), "keep me\n").expect("write");
        let snapshot = || {
            let mut v: Vec<(String, Vec<u8>)> = fs::read_dir(&drop_in)
                .expect("read")
                .map(|e| {
                    let p = e.expect("entry").path();
                    (p.display().to_string(), fs::read(&p).expect("read"))
                })
                .collect();
            v.sort();
            v
        };
        let before = snapshot();
        for flag in ["--preserve", "--force"] {
            let o = run(&path, &["init", flag, "--yes"]);
            assert!(o.status.success(), "{}", stderr(&o));
            assert_eq!(snapshot(), before, "{flag}");
        }
        // A drop-in's value is not folded into config.yaml.
        fs::write(&path, "icons: ascii\n").expect("write");
        let o = run(&path, &["init", "--preserve", "--yes"]);
        assert!(o.status.success(), "{}", stderr(&o));
        let new = fs::read_to_string(&path).expect("read");
        assert!(
            new.contains("\nmouse: true\n"),
            "mouse stays its default: {new}"
        );
        assert!(new.contains("\n  week_start: \"monday\"\n"), "{new}");
        assert_eq!(snapshot(), before);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_is_written_through_and_never_replaced() {
        use std::os::unix::fs::symlink;
        let dir = scratch("init-symlink");
        let real_dir = dir.join("dotfiles");
        fs::create_dir_all(&real_dir).expect("mkdir");
        let real = real_dir.join("config.yaml");
        fs::write(&real, "icons: ascii\n").expect("write");
        let cfg_dir = dir.join("xdg");
        fs::create_dir_all(&cfg_dir).expect("mkdir");
        let link = cfg_dir.join("config.yaml");
        symlink(&real, &link).expect("symlink");

        // No terminal and no --yes: refuse, say where it points, offer the print.
        let o = run(&link, &["init", "--preserve"]);
        assert!(!o.status.success());
        let err = stderr(&o);
        assert!(err.contains("config example"), "{err}");
        assert!(stdout(&o).contains("is a symlink to"), "{}", stdout(&o));
        assert!(
            stdout(&o).contains(&real.display().to_string()),
            "{}",
            stdout(&o)
        );
        assert_eq!(fs::read_to_string(&real).expect("read"), "icons: ascii\n");

        // --dry-run does not write and does not ask.
        let o = run(&link, &["init", "--preserve", "--dry-run"]);
        assert!(o.status.success(), "{}", stderr(&o));
        assert_eq!(fs::read_to_string(&real).expect("read"), "icons: ascii\n");

        for flag in ["--preserve", "--force"] {
            fs::write(&real, "icons: ascii\n").expect("write");
            let o = run(&link, &["init", flag, "--yes"]);
            assert!(o.status.success(), "{}", stderr(&o));
            assert!(
                fs::symlink_metadata(&link)
                    .expect("link")
                    .file_type()
                    .is_symlink(),
                "{flag}: the link must stay a link"
            );
            assert_eq!(fs::read_link(&link).expect("readlink"), real);
            let new = fs::read_to_string(&real).expect("read");
            assert!(new.contains("# The multiplexer to use"), "{flag}: {new}");
        }
        // The backup sits beside the link, not in the dotfiles folder.
        assert!(!backups(&cfg_dir).is_empty());
        assert!(backups(&real_dir).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_symlink_is_not_replaced_by_a_file() {
        use std::os::unix::fs::symlink;
        let dir = scratch("init-dangling");
        let link = dir.join("config.yaml");
        symlink(dir.join("missing").join("config.yaml"), &link).expect("symlink");
        let o = run(&link, &["init", "--yes"]);
        assert!(!o.status.success());
        assert!(stderr(&o).contains("does not exist"), "{}", stderr(&o));
        assert!(
            fs::symlink_metadata(&link)
                .expect("link")
                .file_type()
                .is_symlink()
        );
    }

    /// A stow-folded config folder: `$HOME/.config/tde` is a link into a dotfiles tree.
    /// Returns (home, the link, the dotfiles folder it points at, the state dir).
    #[cfg(unix)]
    fn folded(name: &str) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
        use std::os::unix::fs::symlink;
        let home = scratch(name);
        let dotfiles = home.join("dotfiles").join(".config").join("tde");
        fs::create_dir_all(&dotfiles).expect("mkdir");
        fs::create_dir_all(home.join(".config")).expect("mkdir");
        let link = home.join(".config").join("tde");
        symlink(&dotfiles, &link).expect("symlink");
        (home.clone(), link, dotfiles, home.join("state"))
    }

    #[cfg(unix)]
    fn run_home(home: &Path, state: &Path, args: &[&str]) -> Output {
        bin()
            .env("HOME", home)
            .env("TDE_STATE_DIR", state)
            .env(
                "TDE_CONFIG",
                home.join(".config").join("tde").join("config.yaml"),
            )
            .args(args)
            .stdin(Stdio::null())
            .output()
            .expect("run tde")
    }

    #[cfg(unix)]
    #[test]
    fn a_folded_config_folder_follows_the_symlink_rule() {
        let (home, link, dotfiles, state) = folded("init-folded");
        let real = dotfiles.join("config.yaml");
        fs::write(&real, "icons: ascii\n").expect("write");

        // No terminal, no --yes: refuse, say where it resolves, offer the print.
        let o = run_home(&home, &state, &["config", "init", "--preserve"]);
        assert!(!o.status.success());
        assert!(stdout(&o).contains("is a symlink to"), "{}", stdout(&o));
        assert!(stderr(&o).contains("config example"), "{}", stderr(&o));
        assert_eq!(fs::read_to_string(&real).expect("read"), "icons: ascii\n");

        // --dry-run: diff, no write.
        let o = run_home(&home, &state, &["config", "init", "--force", "--dry-run"]);
        assert!(o.status.success(), "{}", stderr(&o));
        assert_eq!(fs::read_to_string(&real).expect("read"), "icons: ascii\n");

        // --yes writes through; the folder stays a link; the backup is NOT in the
        // dotfiles tree.
        let o = run_home(&home, &state, &["config", "init", "--force", "--yes"]);
        assert!(o.status.success(), "{}", stderr(&o));
        assert!(
            fs::symlink_metadata(&link)
                .expect("link")
                .file_type()
                .is_symlink()
        );
        assert!(
            fs::read_to_string(&real)
                .expect("read")
                .contains("# The multiplexer")
        );
        assert!(
            backups(&dotfiles).is_empty(),
            "no backup inside the linked tree"
        );
        assert_eq!(backups(&state.join("config-backups")).len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_fresh_setup_does_not_write_into_a_folded_folder_without_asking() {
        let (home, _link, dotfiles, state) = folded("init-folded-setup");
        let o = run_home(&home, &state, &["setup"]);
        assert!(
            o.status.success(),
            "setup must not abort an install: {}",
            stderr(&o)
        );
        assert!(
            !dotfiles.join("config.yaml").exists(),
            "nothing written unasked"
        );
        assert!(stderr(&o).contains("config example"), "{}", stderr(&o));
        // Plain init refuses the same way.
        let o = run_home(&home, &state, &["config", "init"]);
        assert!(!o.status.success());
        assert!(!dotfiles.join("config.yaml").exists());
        // --yes creates it there.
        let o = run_home(&home, &state, &["config", "init", "--yes"]);
        assert!(o.status.success(), "{}", stderr(&o));
        assert!(dotfiles.join("config.yaml").exists());
    }

    #[cfg(unix)]
    #[test]
    fn setup_warns_and_succeeds_on_a_dangling_config_link_while_init_refuses() {
        use std::os::unix::fs::symlink;
        let dir = scratch("init-setup-dangling");
        let link = dir.join("config.yaml");
        symlink(dir.join("missing").join("config.yaml"), &link).expect("symlink");
        let o = setup(&dir, &[]);
        assert!(o.status.success(), "{}", stderr(&o));
        assert!(stderr(&o).contains("does not exist"), "{}", stderr(&o));
        assert!(
            fs::symlink_metadata(&link)
                .expect("link")
                .file_type()
                .is_symlink()
        );
        assert!(!run(&link, &["init"]).status.success());
    }

    #[cfg(unix)]
    #[test]
    fn a_folded_folder_with_a_gone_target_is_dangling_not_a_file_error() {
        use std::os::unix::fs::symlink;
        let home = scratch("init-folded-gone");
        fs::create_dir_all(home.join(".config")).expect("mkdir");
        let link = home.join(".config").join("tde");
        symlink("../gone/tde", &link).expect("symlink");
        let state = home.join("state");
        let o = run_home(&home, &state, &["setup"]);
        assert!(
            o.status.success(),
            "setup must not abort an install: {}",
            stderr(&o)
        );
        assert!(stderr(&o).contains("../gone/tde"), "{}", stderr(&o));
        assert!(stderr(&o).contains("does not exist"), "{}", stderr(&o));
        assert!(!stderr(&o).contains("os error"), "{}", stderr(&o));
        let o = run_home(&home, &state, &["config", "init", "--yes"]);
        assert!(!o.status.success());
        assert!(stderr(&o).contains("does not exist"), "{}", stderr(&o));
        assert!(
            fs::symlink_metadata(&link)
                .expect("link")
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn setup_with_home_puts_the_config_under_that_home_not_under_tde_config() {
        let dir = scratch("init-setup-home");
        let home = dir.join("home");
        let elsewhere = dir.join("elsewhere.yaml");
        let o = bin()
            .env("TDE_CONFIG", &elsewhere)
            .args(["setup", "--home"])
            .arg(&home)
            .stdin(Stdio::null())
            .output()
            .expect("run tde");
        assert!(o.status.success(), "{}", stderr(&o));
        assert!(
            home.join(".config")
                .join("tde")
                .join("config.yaml")
                .exists()
        );
        assert!(!elsewhere.exists(), "TDE_CONFIG is not touched");
    }

    #[test]
    fn preserve_keeps_number_looking_strings() {
        let dir = scratch("init-numeric");
        let path = dir.join("config.yaml");
        fs::write(
            &path,
            "worktree:\n  path: 1.10\nprojects:\n  ignore: [1e3, 0x10]\n",
        )
        .expect("write");
        let o = run(&path, &["init", "--preserve", "--yes"]);
        assert!(o.status.success(), "{}", stderr(&o));
        assert!(run(&path, &["check"]).status.success());
    }

    fn setup(dir: &Path, args: &[&str]) -> Output {
        bin()
            .arg("--config")
            .arg(dir.join("config.yaml"))
            .arg("setup")
            .args(args)
            .stdin(Stdio::null())
            .output()
            .expect("run tde")
    }

    #[test]
    fn setup_without_an_agent_runs_init_and_leaves_an_existing_file_alone() {
        let dir = scratch("init-setup");
        let path = dir.join("config.yaml");
        let o = setup(&dir, &[]);
        assert!(o.status.success(), "{}", stderr(&o));
        assert_eq!(fs::read_to_string(&path).expect("written"), example());
        fs::write(&path, "icons: ascii\n").expect("write");
        let o = setup(&dir, &[]);
        assert!(o.status.success(), "{}", stderr(&o));
        assert_eq!(fs::read_to_string(&path).expect("read"), "icons: ascii\n");
        assert!(backups(&dir).is_empty());
    }

    #[test]
    fn setup_with_an_agent_never_writes_the_config() {
        let dir = scratch("init-setup-agent");
        let home = dir.join("home");
        fs::create_dir_all(&home).expect("mkdir");
        let o = setup(&dir, &["claude", "--home", home.to_str().expect("utf-8")]);
        assert!(o.status.success(), "{}", stderr(&o));
        assert!(!dir.join("config.yaml").exists());
    }
}

// ---- tde configure (story tde-configure) ----

mod configure {
    use super::*;
    use std::path::Path;
    use std::process::Stdio;

    const MODELINE: &str = "# yaml-language-server: $schema=";

    /// `tde --config <path> configure <args>` with no terminal on stdin. HOME and
    /// XDG_CONFIG_HOME are the scratch directory too (the nearest one that exists
    /// above the config), a backstop so nothing can reach a real home.
    fn run(path: &Path, args: &[&str]) -> Output {
        run_with(path, args, &[])
    }

    fn run_with(path: &Path, args: &[&str], env: &[(&str, &Path)]) -> Output {
        let home = path
            .ancestors()
            .skip(1)
            .find(|d| d.is_dir())
            .expect("a scratch directory");
        let mut cmd = bin();
        cmd.env("HOME", home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("TDE_STATE_DIR", home.join("state"))
            .env_remove("TDE_CONFIG")
            .env_remove("CLAUDE_CONFIG_DIR");
        // The actions section probes the PATH (`gh extension list`): an empty one
        // here, never the developer's. A test that wants tools passes its own.
        let empty = home.join("empty-bin");
        fs::create_dir_all(&empty).expect("mkdir");
        cmd.env("PATH", &empty);
        for (k, v) in env {
            cmd.env(k, v);
        }
        cmd.arg("--config")
            .arg(path)
            .arg("configure")
            .args(args)
            .stdin(Stdio::null())
            .output()
            .expect("run tde")
    }

    fn backups(dir: &Path) -> usize {
        fs::read_dir(dir)
            .expect("dir")
            .filter(|e| {
                e.as_ref()
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .starts_with("config.yaml.bak-")
            })
            .count()
    }

    fn example() -> String {
        stdout(&bin().args(["config", "example"]).output().expect("run tde"))
    }

    #[test]
    fn a_reader_that_stops_early_is_not_a_crash() {
        // `tde configure --dry-run | head`: the pipe's reader has gone before
        // tde writes, so every write fails. That ends tde quietly, with success.
        let dir = scratch("configure-closed-pipe");
        let path = dir.join("config.yaml");
        let (reader, writer) = std::io::pipe().expect("pipe");
        drop(reader);
        let empty = dir.join("empty-bin");
        fs::create_dir_all(&empty).expect("mkdir");
        let o = bin()
            .env("HOME", &dir)
            .env("XDG_CONFIG_HOME", dir.join(".config"))
            .env("TDE_STATE_DIR", dir.join("state"))
            .env("PATH", &empty)
            .env_remove("TDE_CONFIG")
            .env_remove("CLAUDE_CONFIG_DIR")
            .arg("--config")
            .arg(&path)
            .args(["configure", "--dry-run"])
            .stdin(Stdio::null())
            .stdout(writer)
            .stderr(Stdio::piped())
            .output()
            .expect("run tde");
        let err = stderr(&o);
        assert!(o.status.success(), "{:?}: {err}", o.status);
        assert!(!err.contains("panicked"), "{err}");
        assert!(!path.exists());
    }

    #[test]
    fn with_no_terminal_it_refuses_and_writes_nothing() {
        let dir = scratch("configure-refuse");
        let path = dir.join("config.yaml");
        let o = run(&path, &[]);
        assert!(!o.status.success());
        let err = stderr(&o);
        assert!(err.contains("not a terminal"), "{err}");
        assert!(err.contains("--dry-run") && err.contains("--yes"), "{err}");
        assert!(err.contains("not read from a pipe"), "{err}");
        assert!(!path.exists());
        fs::write(&path, "icons: ascii\n").expect("write");
        let o = run(&path, &["keys"]);
        assert!(!o.status.success());
        assert_eq!(fs::read_to_string(&path).expect("read"), "icons: ascii\n");
    }

    #[test]
    fn dry_run_shows_the_diff_from_the_init_file_and_writes_nothing() {
        let dir = scratch("configure-dry");
        let path = dir.join("sub").join("config.yaml");
        let o = run(&path, &["--dry-run"]);
        assert!(o.status.success(), "{}", stderr(&o));
        let out = stdout(&o);
        assert!(out.contains(&format!("+{MODELINE}")), "{out}");
        assert!(out.contains("dry run: nothing written"), "{out}");
        // Every section ran, taking its default.
        for s in [
            "multiplexer",
            "hosts",
            "layout",
            "agent hooks",
            "keys",
            "theme",
            "groups",
            "actions",
            "dispatch",
        ] {
            assert!(out.contains(&format!(" {s} ──")), "{s}: {out}");
        }
        assert!(!dir.join("sub").exists());
    }

    #[test]
    fn yes_with_no_answer_changed_writes_nothing_not_even_the_modeline() {
        let dir = scratch("configure-yes");
        let path = dir.join("config.yaml");
        let old = "# my settings\nicons: ascii   # plain terminal\nmouse: false\n";
        fs::write(&path, old).expect("write");
        let o = run(&path, &["--yes"]);
        assert!(o.status.success(), "{}", stderr(&o));
        assert!(stdout(&o).contains("nothing to change"), "{}", stdout(&o));
        assert_eq!(fs::read_to_string(&path).expect("read"), old);
        assert_eq!(backups(&dir), 0);
        // The same in CRLF: not rewritten either.
        let crlf = old.replace('\n', "\r\n");
        fs::write(&path, &crlf).expect("write");
        let o = run(&path, &["--yes"]);
        assert!(o.status.success(), "{}", stderr(&o));
        assert_eq!(fs::read_to_string(&path).expect("read"), crlf);
    }

    #[cfg(unix)]
    #[test]
    fn with_no_terminal_the_first_run_keeps_the_documented_multiplexer() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = scratch("configure-mux-default");
        let bin_dir = dir.join("bin");
        fs::create_dir_all(&bin_dir).expect("mkdir");
        let zellij = bin_dir.join("zellij");
        fs::write(&zellij, "#!/bin/sh\n").expect("write");
        fs::set_permissions(&zellij, fs::Permissions::from_mode(0o755)).expect("chmod");
        let path = dir.join("config.yaml");
        // Only zellij on the PATH, and nobody to ask: tmux, the default, stays.
        let o = run_with(&path, &["--yes"], &[("PATH", &bin_dir)]);
        assert!(o.status.success(), "{}", stderr(&o));
        assert!(
            stdout(&o).contains("Found on PATH: zellij"),
            "{}",
            stdout(&o)
        );
        assert_eq!(fs::read_to_string(&path).expect("written"), example());
    }

    /// A scratch `bin` with these programs, each a script that prints `out`.
    #[cfg(unix)]
    fn fake_bin(dir: &Path, programs: &[(&str, &str)]) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let bin_dir = dir.join("bin");
        fs::create_dir_all(&bin_dir).expect("mkdir");
        for (name, out) in programs {
            let p = bin_dir.join(name);
            fs::write(&p, format!("#!/bin/sh\nprintf '{out}'\n")).expect("write");
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        bin_dir
    }

    #[cfg(unix)]
    #[test]
    fn actions_offer_the_presets_on_the_path_and_add_none_without_a_terminal() {
        let dir = scratch("configure-actions");
        let path = dir.join("config.yaml");
        fs::write(&path, example()).expect("write");
        // tuicr, lazygit, and gh with the dash extension.
        let bin_dir = fake_bin(
            &dir,
            &[
                ("tuicr", ""),
                ("lazygit", ""),
                (
                    "gh",
                    "gh act\\tnektos/gh-act\\tv1\\ngh dash\\tdlvhdr/gh-dash\\tv4\\n",
                ),
            ],
        );
        let o = run_with(&path, &["actions", "--dry-run"], &[("PATH", &bin_dir)]);
        assert!(o.status.success(), "{}", stderr(&o));
        let out = stdout(&o);
        assert!(out.contains(" actions ──"), "{out}");
        assert!(
            out.contains("No terminal: none added of tuicr, lazygit, gh-dash."),
            "{out}"
        );
        assert!(out.contains("nothing to change"), "{out}");
        // Not run in tmux (the test clears TMUX): no keys to import, and it says so.
        assert!(out.contains("Not in tmux"), "{out}");
        let o = run_with(&path, &["actions", "--yes"], &[("PATH", &bin_dir)]);
        assert!(o.status.success(), "{}", stderr(&o));
        assert_eq!(fs::read_to_string(&path).expect("read"), example());
        assert_eq!(backups(&dir), 0);
    }

    #[cfg(unix)]
    #[test]
    fn gh_dash_needs_the_extension_and_an_action_you_have_is_not_offered() {
        let dir = scratch("configure-actions-have");
        let path = dir.join("config.yaml");
        let mine = "actions:\n  - name: tuicr\n    run: tuicr\n";
        fs::write(&path, mine).expect("write");
        let bin_dir = fake_bin(
            &dir,
            &[
                ("tuicr", ""),
                ("lazydocker", ""),
                ("gh", "gh act\\tnektos/gh-act\\tv1\\n"),
            ],
        );
        let o = run_with(&path, &["actions", "--dry-run"], &[("PATH", &bin_dir)]);
        assert!(o.status.success(), "{}", stderr(&o));
        let out = stdout(&o);
        assert!(
            out.contains("No terminal: none added of lazydocker."),
            "{out}"
        );
        assert_eq!(fs::read_to_string(&path).expect("read"), mine);
        // Nothing on the PATH: nothing to add.
        let empty = dir.join("empty");
        fs::create_dir_all(&empty).expect("mkdir");
        let o = run_with(&path, &["actions", "--dry-run"], &[("PATH", &empty)]);
        assert!(o.status.success(), "{}", stderr(&o));
        assert!(stdout(&o).contains("Nothing to add."), "{}", stdout(&o));
    }

    #[test]
    fn yes_with_no_file_writes_the_init_file() {
        let dir = scratch("configure-fresh");
        let path = dir.join("config.yaml");
        let o = run(&path, &["theme", "--yes"]);
        assert!(o.status.success(), "{}", stderr(&o));
        assert_eq!(fs::read_to_string(&path).expect("written"), example());
        assert!(!dir.join("config.d").exists());
    }

    #[test]
    fn hooks_are_never_installed_without_a_terminal() {
        let dir = scratch("configure-hooks");
        let path = dir.join("config.yaml");
        fs::write(&path, example()).expect("write");
        let o = run(&path, &["hooks", "--yes"]);
        assert!(o.status.success(), "{}", stderr(&o));
        let out = stdout(&o);
        assert!(out.contains("tde setup <agent>"), "{out}");
        assert!(!out.contains("\ntde setup claude"), "{out}");
        assert_eq!(fs::read_to_string(&path).expect("read"), example());
        // The scratch HOME, where hooks would go, is untouched.
        assert!(!dir.join(".claude").exists());
        assert!(!dir.join(".config").join("opencode").exists());
        assert!(!dir.join(".pi").exists());
    }

    #[cfg(unix)]
    #[test]
    fn with_no_terminal_a_symlink_with_nothing_to_change_is_left_alone() {
        let dir = scratch("configure-link");
        let dots = dir.join("dotfiles");
        fs::create_dir_all(&dots).expect("mkdir");
        let real = dots.join("config.yaml");
        fs::write(&real, "mouse: false\n").expect("write");
        let conf = dir.join("conf");
        fs::create_dir_all(&conf).expect("mkdir");
        let link = conf.join("config.yaml");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");
        for args in [&["--dry-run"][..], &["--yes"]] {
            let o = run(&link, args);
            assert!(o.status.success(), "{}", stderr(&o));
            assert!(stdout(&o).contains("nothing to change"), "{}", stdout(&o));
        }
        assert!(
            fs::symlink_metadata(&link)
                .expect("link")
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(&real).expect("read"), "mouse: false\n");
    }

    // ---- at a terminal: a private tmux server's pane is the pty ----

    /// `tde <args>` in the one pane of a private tmux server, 200 columns wide, with
    /// HOME, XDG_CONFIG_HOME and the state directory all in `dir`. The pane prints
    /// `tde-exit=<code>` when tde ends. `None`: no tmux here (the test is skipped).
    #[cfg(unix)]
    fn in_pane(name: &str, dir: &Path, args: &str) -> Option<PrivateTmux> {
        let home = dir.display();
        let cmd = format!(
            "env -u TDE_CONFIG -u CLAUDE_CONFIG_DIR -u REX_SESSION -u REX_BLOCK -u ZELLIJ \
             -u ZELLIJ_SESSION_NAME HOME={home} XDG_CONFIG_HOME={home}/.config \
             TDE_STATE_DIR={home}/state XDG_RUNTIME_DIR={home}/run {} {args}; \
             echo tde-exit=$?; sleep 30",
            env!("CARGO_BIN_EXE_tde")
        );
        PrivateTmux::start_sized(name, &cmd, 200)
    }

    #[cfg(unix)]
    fn type_lines(t: &PrivateTmux, lines: &[&str]) {
        for l in lines {
            if !l.is_empty() {
                t.tmux(&["send-keys", "-t", "%0", "-l", l]);
            }
            t.tmux(&["send-keys", "-t", "%0", "Enter"]);
        }
    }

    #[cfg(unix)]
    #[test]
    fn at_a_terminal_a_link_offers_write_print_or_skip() {
        let dir = scratch("configure-pty-link");
        let dots = dir.join("dotfiles");
        fs::create_dir_all(&dots).expect("mkdir");
        let real = dots.join("config.yaml");
        fs::write(&real, "mouse: false\n").expect("write");
        let conf = dir.join("conf");
        fs::create_dir_all(&conf).expect("mkdir");
        let link = conf.join("config.yaml");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");
        let args = format!("--config {} configure theme --plain", link.display());
        for (n, answer) in ["p", "n", "w"].into_iter().enumerate() {
            let Some(t) = in_pane(&format!("cfg-link-{n}"), &dir, &args) else {
                return;
            };
            t.wait_for("%0", "Icon set");
            type_lines(&t, &["ascii"]);
            t.wait_for("%0", "w write through the link, p print the YAML, n skip");
            type_lines(&t, &[answer]);
            let screen = t.wait_for("%0", "tde-exit=0");
            let now = fs::read_to_string(&real).expect("read");
            match answer {
                "p" => {
                    assert!(screen.contains("icons: \"ascii\""), "{screen}");
                    assert_eq!(now, "mouse: false\n");
                }
                "n" => {
                    assert!(screen.contains("not written"), "{screen}");
                    assert_eq!(now, "mouse: false\n");
                }
                _ => {
                    assert!(now.starts_with(MODELINE), "{now}");
                    assert!(now.contains("icons: \"ascii\""), "{now}");
                    assert!(now.contains("mouse: false\n"), "{now}");
                }
            }
        }
        assert!(
            fs::symlink_metadata(&link)
                .expect("link")
                .file_type()
                .is_symlink()
        );
    }

    #[cfg(unix)]
    #[test]
    fn at_a_terminal_hooks_are_installed_only_after_the_confirmation() {
        let dir = scratch("configure-pty-hooks");
        let path = dir.join("config.yaml");
        fs::write(&path, example()).expect("write");
        let args = format!("--config {} configure hooks --plain", path.display());
        let settings = dir.join(".claude").join("settings.json");
        for (n, confirm) in ["", "n", "y"].into_iter().enumerate() {
            let Some(t) = in_pane(&format!("cfg-hooks-{n}"), &dir, &args) else {
                return;
            };
            t.wait_for("%0", "install its hooks?");
            // claude yes; opencode, pi and hermes take the default, which is no.
            type_lines(&t, &["y", "", "", ""]);
            let screen = t.wait_for("%0", "Install these hooks? (y/n) [n]");
            assert!(
                screen.contains("claude: ~/.claude/settings.json"),
                "{screen}"
            );
            assert!(!screen.contains("  pi: "), "{screen}");
            type_lines(&t, &[confirm]);
            let screen = t.wait_for("%0", "tde-exit=0");
            if confirm == "y" {
                assert!(settings.is_file(), "{screen}");
            } else {
                assert!(screen.contains("hooks: none installed"), "{screen}");
                assert!(!dir.join(".claude").exists(), "{screen}");
            }
            assert!(!dir.join(".pi").exists());
            assert_eq!(fs::read_to_string(&path).expect("read"), example());
        }
    }

    #[cfg(unix)]
    #[test]
    fn at_a_terminal_a_file_edited_meanwhile_is_not_overwritten() {
        let dir = scratch("configure-pty-stale");
        let path = dir.join("config.yaml");
        fs::write(&path, example()).expect("write");
        let args = format!("--config {} configure theme --plain", path.display());
        let Some(t) = in_pane("cfg-stale", &dir, &args) else {
            return;
        };
        t.wait_for("%0", "Icon set");
        let edited = format!("{}# edited meanwhile\n", example());
        fs::write(&path, &edited).expect("write");
        type_lines(&t, &["ascii"]);
        t.wait_for("%0", "Write ~/config.yaml? (y/n) [n]");
        type_lines(&t, &["y"]);
        let screen = t.wait_for("%0", "tde-exit=1");
        assert!(screen.contains("changed on disk"), "{screen}");
        assert_eq!(fs::read_to_string(&path).expect("read"), edited);
        assert_eq!(backups(&dir), 0);
    }

    #[cfg(unix)]
    #[test]
    fn at_a_terminal_the_first_install_goes_on_to_configure() {
        let dir = scratch("configure-pty-first");
        let path = dir.join("config.yaml");
        let args = format!("--config {} setup", path.display());
        let Some(t) = in_pane("cfg-first", &dir, &args) else {
            return;
        };
        // A terminal that fits it gets the full-screen form; q leaves it.
        t.wait_for("%0", "SECTIONS · 1 of 10");
        press(&t, &["q"]);
        let screen = t.wait_for("%0", "tde-exit=0");
        assert!(screen.contains("quit: nothing written"), "{screen}");
        // The init file stays as `tde config init` wrote it.
        assert_eq!(fs::read_to_string(&path).expect("read"), example());
    }

    /// Keys into the pane: `Enter`, `Space` and `Escape` by name, anything else as
    /// typed.
    #[cfg(unix)]
    fn press(t: &PrivateTmux, keys: &[&str]) {
        for k in keys {
            let _ = match *k {
                "Enter" | "Space" | "Escape" => t.tmux(&["send-keys", "-t", "%0", k]),
                _ => t.tmux(&["send-keys", "-t", "%0", "-l", k]),
            };
        }
    }

    #[cfg(unix)]
    #[test]
    fn full_screen_the_review_writes_only_on_w() {
        let dir = scratch("configure-pty-tui");
        let path = dir.join("config.yaml");
        let args = format!("--config {} configure theme", path.display());
        for (n, answer) in ["n", "w"].into_iter().enumerate() {
            fs::write(&path, example()).expect("write");
            let Some(t) = in_pane(&format!("cfg-tui-{n}"), &dir, &args) else {
                return;
            };
            t.wait_for("%0", "SECTIONS · 1 of 2");
            // icons: nerd → unicode → ascii, then the review.
            press(&t, &["l", "l"]);
            t.wait_for("%0", "+ icons: \"ascii\"");
            press(&t, &["Enter"]);
            t.wait_for("%0", "REVIEW AND WRITE");
            press(&t, &[answer]);
            let screen = t.wait_for("%0", "tde-exit=0");
            let now = fs::read_to_string(&path).expect("read");
            if answer == "w" {
                assert!(now.contains("icons: \"ascii\""), "{screen}");
                assert_eq!(backups(&dir), 1, "{screen}");
            } else {
                assert!(screen.contains("not written"), "{screen}");
                assert_eq!(now, example());
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn full_screen_hooks_and_a_dry_run() {
        let dir = scratch("configure-pty-tui-hooks");
        let path = dir.join("config.yaml");
        fs::write(&path, example()).expect("write");
        let args = format!("--config {} configure hooks --dry-run", path.display());
        let Some(t) = in_pane("cfg-tui-hooks", &dir, &args) else {
            return;
        };
        t.wait_for("%0", "[ ] claude");
        press(&t, &["Space"]);
        t.wait_for("%0", "[x] claude");
        t.wait_for("%0", "+ claude: ~/.claude/settings.json");
        press(&t, &["Enter", "Enter"]);
        let screen = t.wait_for("%0", "tde-exit=0");
        assert!(screen.contains("dry run: no hooks installed"), "{screen}");
        assert!(
            screen.contains("claude: ~/.claude/settings.json"),
            "{screen}"
        );
        assert!(!dir.join(".claude").exists(), "{screen}");
        assert_eq!(fs::read_to_string(&path).expect("read"), example());
    }

    /// `--fake` draws in the config's theme (here a `bg.focus` fill), so a theme can
    /// be captured on the form, and still writes nothing: not the config it read the
    /// theme from, no backup, nothing else in the directory.
    #[cfg(unix)]
    #[test]
    fn fake_takes_the_configs_look_and_writes_nothing() {
        let dir = scratch("configure-pty-fake");
        let path = dir.join("config.yaml");
        let text = "theme:\n  bg:\n    focus: color236\n";
        fs::write(&path, text).expect("write");
        let listing = |d: &Path| {
            let mut v: Vec<String> = fs::read_dir(d)
                .expect("read dir")
                .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
                .collect();
            v.sort();
            v
        };
        let before = listing(&dir);
        let home = dir.display();
        let cmd = format!(
            "env -u TDE_CONFIG -u CLAUDE_CONFIG_DIR -u REX_SESSION -u REX_BLOCK -u ZELLIJ \
             -u ZELLIJ_SESSION_NAME HOME={home} XDG_CONFIG_HOME={home}/.config \
             TDE_STATE_DIR={home}/state XDG_RUNTIME_DIR={home}/run COLORTERM=truecolor \
             {} --config {} configure --fake; echo tde-exit=$?; sleep 30",
            env!("CARGO_BIN_EXE_tde"),
            path.display()
        );
        let Some(t) = PrivateTmux::start_sized("cfg-fake", &cmd, 200) else {
            return;
        };
        t.wait_for("%0", "SECTIONS");
        // The focused pane is on the fill: color 236 behind it.
        let colored = t.tmux(&["capture-pane", "-p", "-e", "-t", "%0"]);
        assert!(colored.contains("48;5;236"), "no bg.focus fill:\n{colored}");
        press(&t, &["q"]);
        let screen = t.wait_for("%0", "tde-exit=0");
        assert!(screen.contains("sample: nothing written"), "{screen}");
        assert_eq!(fs::read_to_string(&path).expect("read"), text);
        assert_eq!(listing(&dir), before, "{screen}");
    }

    /// The form draws and takes keys at once; the preview spins until its draft is
    /// in (`--fake-delay` holds the first back).
    #[test]
    fn the_form_draws_before_its_preview_is_drafted() {
        let dir = scratch("configure-pty-delay");
        let path = dir.join("config.yaml");
        fs::write(&path, "theme: {}\n").expect("write");
        let home = dir.display();
        let cmd = format!(
            "env -u TDE_CONFIG -u CLAUDE_CONFIG_DIR -u REX_SESSION -u REX_BLOCK -u ZELLIJ \
             -u ZELLIJ_SESSION_NAME HOME={home} XDG_CONFIG_HOME={home}/.config \
             TDE_STATE_DIR={home}/state XDG_RUNTIME_DIR={home}/run \
             {} --config {} configure --fake --fake-delay 1500; echo tde-exit=$?; sleep 30",
            env!("CARGO_BIN_EXE_tde"),
            path.display()
        );
        let Some(t) = PrivateTmux::start_sized("cfg-delay", &cmd, 200) else {
            return;
        };
        let first = t.wait_for("%0", "SECTIONS");
        assert!(first.contains("drafting the preview"), "{first}");
        let done = t.wait_for("%0", "~/.config/tde/config.yaml");
        assert!(!done.contains("drafting the preview"), "{done}");
        press(&t, &["q"]);
        t.wait_for("%0", "tde-exit=0");
    }

    #[test]
    fn a_config_that_does_not_load_is_not_edited() {
        let dir = scratch("configure-bad");
        let path = dir.join("config.yaml");
        fs::write(&path, "nope: 1\n").expect("write");
        let o = run(&path, &["--yes"]);
        assert!(!o.status.success());
        assert!(stderr(&o).contains("config check"), "{}", stderr(&o));
        assert_eq!(fs::read_to_string(&path).expect("read"), "nope: 1\n");
    }

    #[test]
    fn an_unknown_section_is_refused() {
        let dir = scratch("configure-section");
        let o = run(&dir.join("config.yaml"), &["fonts", "--dry-run"]);
        assert!(!o.status.success());
        assert!(stderr(&o).contains("multiplexer"), "{}", stderr(&o));
    }

    #[test]
    fn first_install_points_at_configure_and_an_update_does_not() {
        let dir = scratch("configure-first-install");
        let setup = || {
            bin()
                .arg("--config")
                .arg(dir.join("config.yaml"))
                .arg("setup")
                .stdin(Stdio::null())
                .output()
                .expect("run tde")
        };
        let o = setup();
        assert!(o.status.success(), "{}", stderr(&o));
        assert!(stdout(&o).contains("tde configure"), "{}", stdout(&o));
        let o = setup();
        assert!(o.status.success(), "{}", stderr(&o));
        assert!(!stdout(&o).contains("tde configure"), "{}", stdout(&o));
    }
}

// ---- tde nav (story tde-nav-sidebar) ----

#[test]
fn nav_refuses_an_unknown_lens_and_names_the_known_ones() {
    let dir = scratch("nav-lens");
    let p = dir.join("config.yaml");
    fs::write(&p, "").expect("write");
    let o = tde(&[
        "--config",
        p.to_str().expect("utf-8"),
        "nav",
        "--lens",
        "nope",
    ]);
    assert!(!o.status.success());
    let err = stderr(&o);
    for name in ["host-project", "status-agent", "work-item-session"] {
        assert!(err.contains(name), "{err}");
    }
    // A known lens gets as far as the terminal check.
    let o = tde(&[
        "--config",
        p.to_str().expect("utf-8"),
        "nav",
        "--lens",
        "status",
    ]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("needs a terminal"), "{}", stderr(&o));
}

#[test]
fn nav_refuses_a_nav_key_on_the_prefix() {
    let dir = scratch("nav-keys");
    let p = dir.join("config.yaml");
    fs::write(&p, "keys:\n  nav:\n    C-b: nav:toggle\n").expect("write");
    let o = tde(&["--config", p.to_str().expect("utf-8"), "nav"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("prefix"), "{}", stderr(&o));
}

#[test]
fn keys_export_puts_the_nav_toggle_next_to_the_portal() {
    let dir = scratch("nav-export");
    let p = dir.join("config.yaml");
    fs::write(&p, "").expect("write");
    let o = tde(&[
        "--config",
        p.to_str().expect("utf-8"),
        "keys",
        "export",
        "tmux",
    ]);
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    let portal = out.find("bind-key C-s ").expect("portal bind");
    let nav = out
        .find("bind-key a run-shell -C \"set-option -gu @tde-key-")
        .expect("which-key bind");
    let jump = out.find("tde-jump").expect("jump");
    assert!(portal < nav && nav < jump, "{out}");
    assert!(out.contains("tde nav --toggle --client"), "{out}");
    // The sidebar toggle shares the nav's `a` table.
    assert!(
        out.contains("bind-key -T tde-nav c run-shell -b \"tde context --toggle --client"),
        "{out}"
    );
    let o = tde(&[
        "--config",
        p.to_str().expect("utf-8"),
        "keys",
        "export",
        "rex",
    ]);
    assert!(
        stdout(&o).contains(r#"rex.bind("ctrl+b>a>n", "tde_nav")"#)
            && stdout(&o).contains(r#"rex.bind("ctrl+b>a>c", "tde_context")"#),
        "{}",
        stdout(&o)
    );
    // Rebound, and refused on a key another bind starts with.
    fs::write(&p, "keys:\n  nav_toggle: [N]\n").expect("write");
    let o = tde(&[
        "--config",
        p.to_str().expect("utf-8"),
        "keys",
        "export",
        "tmux",
    ]);
    assert!(
        stdout(&o).contains("bind-key N run-shell -b \"tde nav --toggle"),
        "{}",
        stdout(&o)
    );
    fs::write(&p, "keys:\n  nav_toggle: [\"C-s n\"]\n").expect("write");
    let o = tde(&[
        "--config",
        p.to_str().expect("utf-8"),
        "keys",
        "export",
        "tmux",
    ]);
    assert!(!o.status.success(), "{}", stdout(&o));
}

#[test]
fn keys_export_binds_prefix_a_d_to_the_dashboard_and_reports_a_clash() {
    let dir = scratch("dash-export");
    let p = dir.join("config.yaml");
    fs::write(&p, "").expect("write");
    let export = |mux: &str| {
        tde(&[
            "--config",
            p.to_str().expect("utf-8"),
            "keys",
            "export",
            mux,
        ])
    };
    let o = export("tmux");
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    // `a d` shares the nav's `a` table with `a n` and `a a`: one bind of `a`.
    assert_eq!(out.matches("bind-key a ").count(), 1, "{out}");
    let line = out
        .lines()
        .find(|l| l.starts_with("bind-key -T tde-nav d "))
        .unwrap_or_else(|| panic!("no dash bind: {out}"));
    assert!(
        line.contains("display-popup -E") && line.contains("'tde dash --client #{client_name}'"),
        "{line}"
    );
    assert!(
        line.contains("'tde dash --full --client #{client_name}'"),
        "{line}"
    );
    let o = export("rex");
    assert!(
        stdout(&o).contains(r#"rex.bind("ctrl+b>a>d", "tde_dash")"#),
        "{}",
        stdout(&o)
    );
    // A key another tde bind holds is refused, never bound over it.
    for clash in ["\"a n\"", "\"a a\"", "\"C-s d\"", "a"] {
        fs::write(&p, format!("keys:\n  dash: [{clash}]\n")).expect("write");
        let o = export("tmux");
        assert!(!o.status.success(), "{clash}: {}", stdout(&o));
        assert!(stderr(&o).contains("keys.dash"), "{clash}: {}", stderr(&o));
    }
    // A user's own bind on the same sequence is a collision `keys --check` reports.
    let rex = dir.join("keys.lua");
    fs::write(&rex, "rex.bind(\"ctrl+b>a>d\", \"mine\")\n").expect("write");
    fs::write(&p, "").expect("write");
    let o = tde_with(
        &p,
        &["keys", "--check", "--rex", rex.to_str().expect("utf-8")],
    );
    assert_eq!(o.status.code(), Some(1), "{}", stdout(&o));
    assert!(
        stdout(&o)
            .lines()
            .any(|l| l.contains("keys.dash") && l.contains("keys.lua:1")),
        "{}",
        stdout(&o)
    );
}

#[test]
fn keys_export_built_in_view_keys_give_way_to_the_config() {
    let dir = scratch("keys-export-yield");
    let p = dir.join("config.yaml");
    let export = |p: &std::path::Path| {
        let o = tde(&[
            "--config",
            p.to_str().expect("utf-8"),
            "keys",
            "export",
            "tmux",
        ]);
        assert!(o.status.success(), "{}", stderr(&o));
        stdout(&o)
    };
    // The defaults: S, A, B and H open their views, C-s the whole portal.
    fs::write(&p, "{}\n").expect("write");
    let out = export(&p);
    for (key, view) in [
        ("S", "sessions"),
        ("A", "agents"),
        ("B", "bookmarks"),
        ("H", "history"),
    ] {
        let line = out
            .lines()
            .find(|l| l.starts_with(&format!("bind-key {key} ")))
            .unwrap_or_else(|| panic!("no bind for {key}: {out}"));
        assert!(line.contains(&format!("--view {view}")), "{key}: {line}");
    }
    // A config written before the sessions view existed keeps S on the whole portal.
    fs::write(&p, "keys:\n  launch: [C-s, S]\n").expect("write");
    let out = export(&p);
    assert!(!out.contains("--view sessions"), "{out}");
    assert_eq!(out.matches("bind-key S ").count(), 1, "{out}");
    // So does a table key: the nav on `S n` takes S from the sessions view.
    fs::write(&p, "keys:\n  nav_toggle: [\"S n\"]\n").expect("write");
    let out = export(&p);
    assert!(!out.contains("--view sessions"), "{out}");
    assert!(
        out.contains("bind-key S run-shell -C \"set-option -gu @tde-key-")
            && out.contains("tde keys --which-key"),
        "{out}"
    );
    assert!(
        out.contains("# tde: the built-in sessions view has no bind: S is in keys.nav_toggle."),
        "{out}"
    );
    // keys.jump, a view of the config's own and keys.attention take a key the same
    // way, and the export says which built-in gave it up.
    for (config, view, note) in [
        ("keys:\n  jump: [A]\n", "agents", "A is in keys.jump"),
        (
            "views:\n  mine: {mode: projects, key: B}\n",
            "bookmarks",
            "B is in a view of the config's own",
        ),
        (
            "keys:\n  attention: [\"H x\"]\n",
            "history",
            "H is in keys.attention",
        ),
    ] {
        fs::write(&p, config).expect("write");
        let out = export(&p);
        assert!(!out.contains(&format!("--view {view}")), "{config}: {out}");
        assert!(
            out.contains(&format!(
                "# tde: the built-in {view} view has no bind: {note}."
            )),
            "{config}: {out}"
        );
    }
    // Rex drops the same view, with a Lua comment.
    fs::write(&p, "keys:\n  launch: [C-s, S]\n").expect("write");
    let o = tde(&[
        "--config",
        p.to_str().expect("utf-8"),
        "keys",
        "export",
        "rex",
    ]);
    assert!(o.status.success(), "{}", stderr(&o));
    let rex = stdout(&o);
    assert!(!rex.contains("tde_portal_sessions"), "{rex}");
    assert!(
        rex.contains("-- tde: the built-in sessions view has no bind: S is in keys.launch."),
        "{rex}"
    );
    // A sequence of the config's that starts with a built-in's key takes it too: Rex
    // binds sequences, and `S` beside `S x` would shadow it.
    fs::write(&p, "keys:\n  launch: [C-s, \"S x\"]\n").expect("write");
    let o = tde(&[
        "--config",
        p.to_str().expect("utf-8"),
        "keys",
        "export",
        "rex",
    ]);
    assert!(o.status.success(), "{}", stderr(&o));
    let rex = stdout(&o);
    assert!(rex.contains("ctrl+b>shift+s>x"), "{rex}");
    assert!(!rex.contains("tde_portal_sessions"), "{rex}");
    // A view the config replaces is the config's own: its key still clashes.
    fs::write(
        &p,
        "keys:\n  launch: [C-s, S]\nviews:\n  sessions: {mode: sessions, key: S}\n",
    )
    .expect("write");
    let o = tde(&[
        "--config",
        p.to_str().expect("utf-8"),
        "keys",
        "export",
        "tmux",
    ]);
    assert!(!o.status.success(), "{}", stdout(&o));
    assert!(
        stderr(&o).contains("views.sessions.key: S is already bound by keys.launch"),
        "{}",
        stderr(&o)
    );
}

/// `tde nav ARGS` in a pane of a scratch home: TMUX comes from the private server.
#[cfg(unix)]
fn nav_cmd(dir: &std::path::Path, args: &str) -> String {
    let home = dir.display();
    format!(
        "env -u REX_SESSION -u REX_BLOCK -u REX_SERVER -u REX_CLIENT -u ZELLIJ \
         -u ZELLIJ_SESSION_NAME HOME={home} XDG_CONFIG_HOME={home}/config \
         TDE_STATE_DIR={home}/state TDE_CONFIG={home}/none.yaml {} nav {args}; \
         echo CLOSED; sleep 30",
        env!("CARGO_BIN_EXE_tde")
    )
}

/// A line run on the nav's `:` lands in `cmd-history` under the state directory,
/// and the portal's `:` offers it on `↑`: one history for every surface. Both run
/// live (not `--fake`, whose history is never saved) in a scratch home.
#[cfg(unix)]
#[test]
fn a_line_run_in_the_nav_is_offered_by_the_portal() {
    let dir = scratch("cmd-history-shared");
    let home = dir.display();
    let live = |verb: &str, args: &str| {
        format!(
            "env -u REX_SESSION -u REX_BLOCK -u REX_SERVER -u REX_CLIENT -u ZELLIJ \
             -u ZELLIJ_SESSION_NAME HOME={home} XDG_CONFIG_HOME={home}/config \
             TDE_STATE_DIR={home}/state TDE_CONFIG={home}/none.yaml {} {verb} {args}; \
             echo CLOSED; sleep 30",
            env!("CARGO_BIN_EXE_tde")
        )
    };
    let history = dir.join("state").join("cmd-history");
    let Some(t) = PrivateTmux::start_sized("hist-nav", &live("nav", ""), 60) else {
        return;
    };
    t.wait_for("%0", "? keys");
    t.tmux(&["send-keys", "-t", "%0", ":"]);
    t.tmux(&["send-keys", "-t", "%0", "-l", "lens status"]);
    t.wait_for("%0", ":lens status");
    t.tmux(&["send-keys", "-t", "%0", "Enter"]);
    t.wait_for("%0", "lens status");
    let saved = (0..50)
        .find_map(|_| {
            let text = std::fs::read_to_string(&history).ok();
            if text.is_none() {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            text
        })
        .expect("the nav saved its line");
    // Kept with its `:`, though the nav's prompt opened with it.
    assert_eq!(saved, ":lens status\n");
    t.tmux(&["send-keys", "-t", "%0", "q"]);
    t.wait_for("%0", "CLOSED");
    drop(t);

    let Some(t) = PrivateTmux::start_sized("hist-portal", &live("portal", "--start normal"), 130)
    else {
        return;
    };
    t.wait_for("%0", "NORMAL");
    t.tmux(&["send-keys", "-t", "%0", ":"]);
    t.wait_for("%0", "esc cancel");
    t.tmux(&["send-keys", "-t", "%0", "Up"]);
    // The prompt's own `:`, then the line without its `:`.
    let screen = t.wait_for("%0", "lens status");
    let prompt = screen
        .lines()
        .find(|l| l.contains("esc cancel"))
        .expect("the prompt row");
    assert!(prompt.contains(":  lens status"), "{screen}");
    assert!(!prompt.contains("::"), "{screen}");
    t.tmux(&["send-keys", "-t", "%0", "Escape"]);
}

#[cfg(unix)]
#[test]
fn nav_fake_starts_full_and_z_switches_to_condensed_and_back() {
    let dir = scratch("nav-fake-z");
    // On the host lens, whose first rows these steps walk.
    let Some(t) =
        PrivateTmux::start_sized("navz", &nav_cmd(&dir, "--fake --lens host-project"), 34)
    else {
        return;
    };
    let screen = t.wait_for("%0", "\u{f256} 3 ");
    assert!(screen.contains("lens host › project"), "{screen}");
    // Full: the deploy agent's permission card, inline, its command wrapped (under
    // the site project's heading, two columns in): the command starts on one row
    // and its flags continue on the rows below it.
    assert!(
        screen.contains("Allow Bash:") && screen.contains("./scripts/deploy.sh"),
        "full: {screen}"
    );
    let lines: Vec<&str> = screen.lines().collect();
    let cmd = lines
        .iter()
        .position(|l| l.contains("./scripts/deploy.sh"))
        .expect("the command's row");
    assert!(!lines[cmd].contains("--no-cache"), "wrapped: {screen}");
    assert!(
        lines[cmd + 1..].iter().any(|l| l.contains("--env")) || lines[cmd].contains("--env"),
        "full: {screen}"
    );
    assert!(
        lines[cmd + 1..].iter().any(|l| l.contains("--no-cache")),
        "the continuation on its own row: {screen}"
    );
    assert!(screen.contains("? keys"), "{screen}");
    t.tmux(&["send-keys", "-t", "%0", "z"]);
    // The mode line is drawn last: once it says `z full`, the frame is whole.
    let screen = t.wait_for("%0", "z full");
    assert!(screen.contains("condensed"), "{screen}");
    assert!(!screen.contains("Allow Bash"), "{screen}");
    t.tmux(&["send-keys", "-t", "%0", "z"]);
    t.wait_for("%0", "? keys");
    t.tmux(&["send-keys", "-t", "%0", "q"]);
    t.wait_for("%0", "CLOSED");
}

#[cfg(unix)]
#[test]
fn nav_fake_lens_picker_and_filter_answer_their_keys() {
    let dir = scratch("nav-fake-lens");
    let Some(t) = PrivateTmux::start_sized("navl", &nav_cmd(&dir, "--fake"), 34) else {
        return;
    };
    t.wait_for("%0", "\u{f256} 3 ");
    t.tmux(&["send-keys", "-t", "%0", "L"]);
    let screen = t.wait_for("%0", "esc close");
    assert!(screen.contains("NOR  \u{f256} 3"), "{screen}");
    assert!(screen.contains("LENSES"), "{screen}");
    t.tmux(&["send-keys", "-t", "%0", "2"]);
    t.wait_for("%0", "? keys");
    t.wait_for("%0", "lens status › agent");
    t.tmux(&["send-keys", "-t", "%0", "/"]);
    t.wait_for("%0", "esc cancel");
    t.tmux(&["send-keys", "-t", "%0", "-l", "cli"]);
    let screen = t.wait_for("%0", "/ cli");
    assert!(
        !screen.contains("api-refactor") && !screen.contains("site-deploy"),
        "{screen}"
    );
    // Esc waited on alone, so it never reads as Alt with the next key. The filter
    // goes: a block it hid shows again.
    t.tmux(&["send-keys", "-t", "%0", "Escape"]);
    t.wait_for("%0", "? keys");
    t.wait_for("%0", "site-deploy");
}

#[cfg(unix)]
#[test]
fn nav_fake_reply_sends_nothing_until_enter() {
    let dir = scratch("nav-fake-reply");
    // On the host lens, whose first rows these steps walk.
    let Some(t) =
        PrivateTmux::start_sized("navr", &nav_cmd(&dir, "--fake --lens host-project"), 34)
    else {
        return;
    };
    // `NOR` is on the first frame too, before the snapshot: wait for the count.
    t.wait_for("%0", "\u{f256} 3 ");
    // The first row is web's block, with one agent: r replies to it, once its
    // screen is read and shows no numbered menu.
    t.wait_for("%0", "r reply");
    t.tmux(&["send-keys", "-t", "%0", "r"]);
    let screen = t.wait_for("%0", "esc cancel");
    // At 34 columns the prompt is the agent's name alone.
    assert!(screen.contains("claude ›"), "{screen}");
    t.tmux(&["send-keys", "-t", "%0", "-l", "ADR 12"]);
    let screen = t.wait_for("%0", "› ADR 12");
    assert!(!screen.contains("sent to"), "{screen}");
    t.tmux(&["send-keys", "-t", "%0", "Enter"]);
    t.wait_for("%0", "sent to claude in web");
    // Esc cancels. After a send the screen is read again before the next reply.
    t.wait_for("%0", "r reply");
    t.tmux(&["send-keys", "-t", "%0", "r"]);
    t.wait_for("%0", "esc cancel");
    t.tmux(&["send-keys", "-t", "%0", "-l", "x"]);
    t.wait_for("%0", "› x");
    t.tmux(&["send-keys", "-t", "%0", "Escape"]);
    t.wait_for("%0", "nothing sent");
}

/// A blocked agent in a private tmux: a `cat` pane with a status hook recorded
/// for it, and the real nav beside it. `r` types into that pane and nowhere else.
#[cfg(unix)]
#[test]
fn nav_reply_types_into_the_agents_pane_on_a_private_tmux() {
    let dir = scratch("nav-live-reply");
    let state = dir.join("state");
    let Some(t) = PrivateTmux::start_sized("navlive", "cat", 120) else {
        return;
    };
    // A question, not a permission: a reply never goes into a numbered menu. After
    // the server is up: a status from before it started is an earlier pane's, and
    // the clock is in whole seconds.
    let o = tde_piped(
        &["hook", "claude", "Notification"],
        r#"{"session_id":"s1","notification_type":"elicitation_dialog","message":"Which ADR number?"}"#,
        &[
            ("TDE_STATE_DIR", state.to_str().expect("utf-8")),
            ("TMUX_PANE", "%0"),
        ],
    );
    assert!(o.status.success(), "{}", stderr(&o));
    t.tmux(&[
        "split-window",
        "-h",
        "-b",
        "-l",
        "34",
        "-t",
        "%0",
        &nav_cmd(&dir, ""),
    ]);
    // The first frame is drawn before the first snapshot lands: wait for it.
    let screen = t.wait_for("%1", "\u{f256} 1 need you");
    assert!(screen.contains("blocked"), "{screen}");
    // Focus on the agent's pane folds its card; back on the nav, it opens again
    // (the live source reports the nav's own pane as the focus, review R4).
    t.wait_for("%1", "Which ADR number?");
    t.tmux(&["select-pane", "-t", "%0"]);
    t.wait_for("%1", "answering in the pane");
    t.tmux(&["select-pane", "-t", "%1"]);
    t.wait_for("%1", "Which ADR number?");
    // Its screen read, with no menu on it: `r` replies.
    t.wait_for("%1", "r reply");
    t.tmux(&["send-keys", "-t", "%1", "r"]);
    t.wait_for("%1", "esc cancel");
    t.tmux(&["send-keys", "-t", "%1", "-l", "hi nav"]);
    let screen = t.wait_for("%1", "› hi nav");
    assert!(
        !screen.contains("zsh") && !screen.contains(" sh"),
        "the nav's own pane is not listed: {screen}"
    );
    let before = t.tmux(&["capture-pane", "-p", "-t", "%0"]);
    assert!(
        !before.contains("hi nav"),
        "nothing typed before Enter: {before}"
    );
    t.tmux(&["send-keys", "-t", "%1", "Enter"]);
    t.wait_for("%1", "sent to");
    // cat echoes what it was given, Enter included.
    t.wait_for("%0", "hi nav");
}

/// An agent killed after its turn failed sends no `SessionEnd`, and its pane is
/// reused: a program (a TUI, `cat`, `ssh`) now holds it. The pane is not idle, but
/// what holds it started after the agent last spoke, so the agent is gone: it no
/// longer counts as needing you. Before the program, the pane's own `sh` (started
/// with a command of its own, so never judged idle) keeps the agent. (A blocked
/// agent is exempt: it may have started that program itself; see the nav's tests.)
#[cfg(unix)]
#[test]
fn a_killed_agent_leaves_its_pane_once_a_program_holds_it_on_a_private_tmux() {
    let dir = scratch("stale-agent-pane");
    let Some(t) = PrivateTmux::start_sized("stale", "sh", 120) else {
        return;
    };
    let state = dir.join("state");
    let o = tde_piped(
        &["hook", "claude", "StopFailure"],
        r#"{"session_id":"s1","error":"rate_limit"}"#,
        &[
            ("TDE_STATE_DIR", state.to_str().expect("utf-8")),
            ("TMUX_PANE", "%0"),
        ],
    );
    assert!(o.status.success(), "{}", stderr(&o));
    let need_you = || {
        let o = t.tde_in(&dir, &["status", "--json"]);
        assert!(o.status.success(), "{}", stderr(&o));
        let v: serde_json::Value = serde_json::from_str(&stdout(&o)).expect("json");
        v["need_you"].as_i64().expect("need_you")
    };
    assert_eq!(
        need_you(),
        1,
        "the pane's sh started before the agent spoke"
    );
    // Clear of the start's rounding, then a program is typed at the pane's live shell:
    // a job of its own, the leader of the terminal's foreground group.
    std::thread::sleep(std::time::Duration::from_secs(4));
    t.tmux(&["send-keys", "-t", "%0", "cat", "Enter"]);
    for _ in 0..100 {
        if t.tmux(&[
            "display-message",
            "-p",
            "-t",
            "%0",
            "#{pane_current_command}",
        ])
        .trim()
            == "cat"
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(need_you(), 0, "cat started after the agent's last event");
}

#[cfg(unix)]
#[test]
fn nav_toggle_opens_and_closes_the_nav_in_a_private_tmux() {
    let dir = scratch("nav-toggle");
    let Some(t) = PrivateTmux::start_sized("navt", "sleep 60", 120) else {
        return;
    };
    let home = dir.display();
    let toggle = format!(
        "env -u REX_SESSION -u REX_BLOCK -u ZELLIJ -u ZELLIJ_SESSION_NAME HOME={home} \
         XDG_CONFIG_HOME={home}/config TDE_STATE_DIR={home}/state TDE_CONFIG={home}/none.yaml \
         XDG_RUNTIME_DIR={home}/run \
         {} nav --toggle",
        env!("CARGO_BIN_EXE_tde")
    );
    let count = || t.tmux(&["list-panes", "-F", "#{pane_id}"]).lines().count();
    t.tmux(&["run-shell", &toggle]);
    for _ in 0..50 {
        if count() == 2 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(count(), 2, "{}", t.tmux(&["list-panes"]));
    // The new pane is on the left, 34 wide, and runs the nav.
    let panes = t.tmux(&["list-panes", "-F", "#{pane_id} #{pane_left} #{pane_width}"]);
    let nav = panes
        .lines()
        .find(|l| l.split(' ').nth(1) == Some("0") && l.ends_with(" 34"))
        .unwrap_or_else(|| panic!("{panes}"));
    let id = nav.split(' ').next().expect("id").to_owned();
    t.wait_for(&id, "NOR");
    t.tmux(&["run-shell", &toggle]);
    for _ in 0..50 {
        if count() == 1 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(count(), 1, "{}", t.tmux(&["list-panes"]));
}

/// With `nav.share: all` (the default) the toggle acts in every session, as one
/// nav: from one session it opens a nav in the other's active window too, and
/// closes both again. `nav.share: none` keeps it to its own window.
#[cfg(unix)]
#[test]
fn nav_toggle_opens_and_closes_the_nav_in_every_session() {
    let dir = scratch("nav-toggle-all");
    let Some(t) = PrivateTmux::start_sized("navall", "sleep 60", 120) else {
        return;
    };
    t.tmux(&[
        "new-session",
        "-d",
        "-s",
        "second",
        "-x",
        "120",
        "-y",
        "30",
        "sleep 60",
    ]);
    let home = dir.display();
    let toggle = |config: &str| {
        format!(
            "env -u REX_SESSION -u REX_BLOCK -u ZELLIJ -u ZELLIJ_SESSION_NAME HOME={home} \
             XDG_CONFIG_HOME={home}/config TDE_STATE_DIR={home}/state TDE_CONFIG={home}/{config} \
             {} nav --toggle",
            env!("CARGO_BIN_EXE_tde")
        )
    };
    let all = || {
        t.tmux(&["list-panes", "-a", "-F", "#{pane_id}"])
            .lines()
            .count()
    };
    let wait = |want: usize| {
        for _ in 0..50 {
            if all() == want {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert_eq!(all(), want, "{}", t.tmux(&["list-panes", "-a"]));
    };
    // The default: one nav for each session.
    t.tmux(&["run-shell", &toggle("none.yaml")]);
    wait(4);
    // The other session has its nav too.
    let second = t.tmux(&["list-panes", "-t", "second", "-F", "#{pane_id}"]);
    assert_eq!(second.lines().count(), 2, "{second}");
    t.tmux(&["run-shell", &toggle("none.yaml")]);
    wait(2);
    // nav.share: none: this window alone.
    std::fs::write(dir.join("own.yaml"), "nav:\n  share: none\n").expect("config");
    t.tmux(&["run-shell", &toggle("own.yaml")]);
    wait(3);
    t.tmux(&["run-shell", &toggle("own.yaml")]);
    wait(2);
}

/// `nav.every_window`: `tde nav --fill tmux` (what the daemon runs when a window
/// appears) opens one nav in every window of every session, never in tde's own
/// control session, and leaves a window it has seen alone: a nav closed there stays
/// closed, until `--toggle` in that window, which acts there alone.
#[cfg(unix)]
#[test]
fn nav_fill_keeps_one_nav_in_every_window_and_a_closed_one_closed() {
    let dir = scratch("nav-fill");
    let Some(t) = PrivateTmux::start_sized("navfill", "sleep 60", 120) else {
        return;
    };
    t.tmux(&["new-window", "-d", "sleep 60"]);
    t.tmux(&[
        "new-session",
        "-d",
        "-s",
        "second",
        "-x",
        "120",
        "-y",
        "30",
        "sleep 60",
    ]);
    // tde's control session, as the daemon's control client makes it.
    t.tmux(&["new-session", "-d", "-s", "_tde", "sleep 60"]);
    t.tmux(&["set-option", "-t", "_tde", "@tde-control", "1"]);
    std::fs::write(dir.join("every.yaml"), "nav:\n  every_window: true\n").expect("config");
    let home = dir.display();
    let tde = |args: &str| {
        format!(
            "env -u REX_SESSION -u REX_BLOCK -u ZELLIJ -u ZELLIJ_SESSION_NAME HOME={home} \
             XDG_CONFIG_HOME={home}/config TDE_STATE_DIR={home}/state \
             TDE_CONFIG={home}/every.yaml XDG_RUNTIME_DIR={home}/run {} {args}",
            env!("CARGO_BIN_EXE_tde")
        )
    };
    let fill = tde("nav --fill tmux");
    let all = || {
        t.tmux(&["list-panes", "-a", "-F", "#{pane_id}"])
            .lines()
            .count()
    };
    let wait = |want: usize| {
        for _ in 0..50 {
            if all() == want {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert_eq!(all(), want, "{}", t.tmux(&["list-panes", "-a"]));
    };
    // Three user windows and `_tde`'s one: each user window gets a nav.
    wait(4);
    t.tmux(&["run-shell", &fill]);
    wait(7);
    // The user's pane keeps the focus: --fill never takes it.
    let active = t.tmux(&["display-message", "-p", "-t", "%0", "#{pane_active}"]);
    assert_eq!(active.trim(), "1", "{}", t.tmux(&["list-panes", "-a"]));
    let control = t.tmux(&["list-panes", "-s", "-t", "_tde", "-F", "#{pane_id}"]);
    assert_eq!(control.lines().count(), 1, "{control}");
    // Again: every window was seen, nothing changes.
    t.tmux(&["run-shell", &fill]);
    std::thread::sleep(std::time::Duration::from_millis(300));
    wait(7);
    // The user closes the nav of the first window; it stays closed.
    let navs = t.tmux(&["list-panes", "-t", "%0", "-F", "#{pane_id} #{@tde-nav}"]);
    let (nav, user) = {
        let rows: Vec<&str> = navs.lines().collect();
        let nav = rows
            .iter()
            .find(|l| l.ends_with(" 1"))
            .unwrap_or_else(|| panic!("{navs}"));
        let user = rows
            .iter()
            .find(|l| !l.ends_with(" 1"))
            .unwrap_or_else(|| panic!("{navs}"));
        (
            nav.split(' ').next().expect("id").to_owned(),
            user.split(' ').next().expect("id").to_owned(),
        )
    };
    t.tmux(&["kill-pane", "-t", &nav]);
    wait(6);
    t.tmux(&["run-shell", &fill]);
    std::thread::sleep(std::time::Duration::from_millis(300));
    wait(6);
    // A new window gets one.
    t.tmux(&["new-window", "-d", "-t", "=second:", "sleep 60"]);
    wait(7);
    t.tmux(&["run-shell", &fill]);
    wait(8);
    // A window no fill has seen yet: the toggle must leave it alone.
    let other = t
        .tmux(&[
            "new-window",
            "-d",
            "-t",
            "=second:",
            "-P",
            "-F",
            "#{pane_id}",
            "sleep 60",
        ])
        .trim()
        .to_owned();
    wait(9);
    // The toggle opens the closed one again, in its own window alone.
    t.tmux(&[
        "run-shell",
        &format!("TMUX_PANE={user} {}", tde("nav --toggle")),
    ]);
    wait(10);
    let left = t.tmux(&["list-panes", "-t", &other, "-F", "#{pane_id}"]);
    assert_eq!(left.lines().count(), 1, "{left}");
    // The toggled window is seen: the next fill gives only the new window a nav.
    t.tmux(&["run-shell", &fill]);
    wait(11);
    let first = t.tmux(&["list-panes", "-t", "%0", "-F", "#{pane_id}"]);
    assert_eq!(
        first.lines().count(),
        2,
        "{first}\n{}",
        t.tmux(&[
            "list-panes",
            "-a",
            "-F",
            "#{session_name} #{window_id} #{pane_id} #{@tde-nav} #{pane_current_command}"
        ])
    );
}

/// `nav.every_window` and `--toggle`: a nav an older tde build runs is the nav to
/// close, as `--fill` counts it, not a reason to open a second; and a window is
/// marked seen only once the toggle did what was asked there, so one whose nav
/// failed to open is left to a later fill.
#[cfg(unix)]
#[test]
fn nav_toggle_with_every_window_counts_an_older_builds_nav() {
    let dir = scratch("nav-toggle-every");
    let Some(t) = PrivateTmux::start_sized("navold", "sleep 60", 120) else {
        return;
    };
    std::fs::write(dir.join("every.yaml"), "nav:\n  every_window: true\n").expect("config");
    // An older build: another tde binary, at another path.
    std::fs::create_dir_all(dir.join("old")).expect("mkdir");
    let old = dir.join("old/tde");
    std::fs::copy(env!("CARGO_BIN_EXE_tde"), &old).expect("copy tde");
    let home = dir.display();
    let tde = |exe: &str, args: &str| {
        format!(
            "env -u REX_SESSION -u REX_BLOCK -u REX_SERVER -u ZELLIJ -u ZELLIJ_SESSION_NAME \
             HOME={home} XDG_CONFIG_HOME={home}/config TDE_STATE_DIR={home}/state \
             TDE_CONFIG={home}/every.yaml XDG_RUNTIME_DIR={home}/run {exe} {args}"
        )
    };
    let nav = t
        .tmux(&[
            "split-window",
            "-h",
            "-d",
            "-t",
            "%0",
            "-P",
            "-F",
            "#{pane_id}",
            // `exec`: the pane runs tde itself, as a nav tde opened does.
            &format!("exec {}", tde(old.to_str().expect("utf-8"), "nav")),
        ])
        .trim()
        .to_owned();
    t.tmux(&["set-option", "-p", "-t", &nav, "@tde-nav", "1"]);
    t.wait_for(&nav, "need you");
    let ids = |target: &str| t.tmux(&["list-panes", "-t", target, "-F", "#{pane_id}"]);
    let seen = |target: &str| {
        t.tmux(&["show-options", "-wqv", "-t", target, "@tde-nav-seen"])
            .trim()
            .to_owned()
    };
    let toggle = |pane: &str| {
        t.tmux_output(&[
            "run-shell",
            &format!(
                "TMUX_PANE={pane} {}",
                tde(env!("CARGO_BIN_EXE_tde"), "nav --toggle")
            ),
        ])
    };
    let o = toggle("%0");
    assert!(o.status.success(), "{}", stderr(&o));
    for _ in 0..50 {
        if ids("%0").lines().count() == 1 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(
        ids("%0").trim(),
        "%0",
        "the older nav is closed, none opened"
    );
    assert_eq!(seen("%0"), "1");
    // A window too narrow for any split: the toggle fails there, and the window
    // is not seen.
    let tiny = t
        .tmux(&[
            "new-session",
            "-d",
            "-s",
            "tiny",
            "-x",
            "2",
            "-y",
            "30",
            "-P",
            "-F",
            "#{pane_id}",
            "sleep 60",
        ])
        .trim()
        .to_owned();
    let o = toggle(&tiny);
    assert!(!o.status.success(), "the toggle failed there");
    assert_eq!(ids(&tiny).lines().count(), 1, "{}", ids(&tiny));
    assert_eq!(seen(&tiny), "", "a failed toggle leaves the window unseen");
    // A fill leaves it too, and says so with its own exit code: the daemon runs
    // a fill again later only on that code.
    let o = bin()
        .args([
            "--config",
            dir.join("every.yaml").to_str().expect("utf-8"),
            "nav",
            "--fill",
            "tmux",
        ])
        .env("HOME", &dir)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("TDE_STATE_DIR", dir.join("state"))
        .env("XDG_RUNTIME_DIR", dir.join("run"))
        .env("TMUX", t.tmux_var())
        .output()
        .expect("fill");
    assert_eq!(o.status.code(), Some(3), "{}", stderr(&o));
    assert_eq!(seen(&tiny), "");
}

/// `nav.every_window` end to end: the daemon, with no surface asking it anything,
/// opens a nav in every window of its tmux server, and in a window made after it
/// started.
#[cfg(unix)]
#[test]
fn the_daemon_keeps_a_nav_in_every_window() {
    let dir = scratch("nav-every-daemon");
    let Some(t) = PrivateTmux::start_sized("navday", "sleep 60", 120) else {
        return;
    };
    std::fs::write(dir.join("every.yaml"), "nav:\n  every_window: true\n").expect("config");
    let mut daemon = bin()
        .args([
            "--config",
            dir.join("every.yaml").to_str().expect("utf-8"),
            "daemon",
        ])
        .env("HOME", &dir)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("TDE_STATE_DIR", dir.join("state"))
        .env("XDG_RUNTIME_DIR", dir.join("run"))
        .env("TMUX", t.tmux_var())
        .env_remove("TMUX_PANE")
        .env_remove("REX_SESSION")
        .env_remove("REX_BLOCK")
        .env_remove("REX_SERVER")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("daemon");
    struct Stop<'a>(&'a mut std::process::Child);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let _stop = Stop(&mut daemon);
    let navs = |window: &str| {
        t.tmux(&["list-panes", "-t", window, "-F", "#{@tde-nav}"])
            .lines()
            .filter(|l| *l == "1")
            .count()
    };
    let wait = |window: &str| {
        for _ in 0..100 {
            if navs(window) == 1 {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("no nav in {window}: {}", t.tmux(&["list-panes", "-a"]));
    };
    wait("%0");
    let session = t
        .tmux(&["display-message", "-p", "-t", "%0", "#{session_id}"])
        .trim()
        .to_owned();
    let w = t
        .tmux(&[
            "new-window",
            "-d",
            "-t",
            &format!("{session}:"),
            "-P",
            "-F",
            "#{pane_id}",
            "sleep 60",
        ])
        .trim()
        .to_owned();
    wait(&w);
    // Settled: still one nav in each, none in tde's control session.
    std::thread::sleep(std::time::Duration::from_secs(1));
    assert_eq!(navs("%0"), 1);
    assert_eq!(navs(&w), 1);
    let control = t.tmux(&["list-panes", "-s", "-t", "_tde", "-F", "#{@tde-nav}"]);
    assert!(!control.lines().any(|l| l == "1"), "{control}");
    // The navs it opened talk to it, not to whatever daemon the tmux server's
    // environment names: that one would be a second daemon, filling too.
    #[cfg(target_os = "linux")]
    {
        let socket = format!("TDE_SOCKET={}", dir.join("run/tde/tde.sock").display());
        let state = format!("TDE_STATE_DIR={}", dir.join("state").display());
        let list = t.tmux(&["list-panes", "-a", "-F", "#{@tde-nav}\t#{pane_pid}"]);
        let pids: Vec<&str> = list.lines().filter_map(|l| l.strip_prefix("1\t")).collect();
        assert_eq!(pids.len(), 2, "{list}");
        for pid in pids {
            let env = std::fs::read(format!("/proc/{pid}/environ")).expect("environ");
            let env = String::from_utf8_lossy(&env);
            let vars: Vec<&str> = env.split('\0').collect();
            assert!(vars.contains(&socket.as_str()), "nav {pid}: {vars:?}");
            assert!(vars.contains(&state.as_str()), "nav {pid}: {vars:?}");
        }
    }
}

/// Review M2, R5 and R6: a pane running `tde nav` by hand, even one carrying a mark
/// an older tde left, is never closed by `--toggle`; and the nav clears a mark on
/// its pane when it exits.
#[cfg(unix)]
#[test]
fn nav_toggle_never_closes_a_pane_that_once_ran_the_nav() {
    let dir = scratch("nav-toggle-keep");
    let Some(t) = PrivateTmux::start_sized("navk", &nav_cmd(&dir, ""), 120) else {
        return;
    };
    t.wait_for("%0", "need you");
    // The stale mark of an older build, on a nav that is running by hand.
    t.tmux(&["set-option", "-p", "-t", "%0", "@tde-nav", "1"]);
    let home = dir.display();
    let toggle = format!(
        "env -u REX_SESSION -u REX_BLOCK -u ZELLIJ -u ZELLIJ_SESSION_NAME HOME={home} \
         XDG_CONFIG_HOME={home}/config TDE_STATE_DIR={home}/state TDE_CONFIG={home}/none.yaml \
         XDG_RUNTIME_DIR={home}/run \
         {} nav --toggle",
        env!("CARGO_BIN_EXE_tde")
    );
    let ids = || t.tmux(&["list-panes", "-F", "#{pane_id}"]);
    let wait_count = |n: usize| {
        for _ in 0..50 {
            if ids().lines().count() == n {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    };
    t.tmux(&["run-shell", &toggle]);
    wait_count(2);
    assert!(ids().contains("%0"), "the hand-run nav survives: {}", ids());
    assert_eq!(
        ids().lines().count(),
        2,
        "a new nav opened instead: {}",
        ids()
    );
    // Closing closes the new one only.
    let new = ids()
        .lines()
        .find(|l| *l != "%0")
        .expect("new pane")
        .to_owned();
    t.wait_for(&new, "NOR");
    t.tmux(&["run-shell", &toggle]);
    wait_count(1);
    assert_eq!(ids().trim(), "%0");
    // Quitting the nav clears the mark on its own pane.
    t.tmux(&["send-keys", "-t", "%0", "q"]);
    t.wait_for("%0", "CLOSED");
    // An unset option is an error to show-options: the call may fail, on purpose.
    let mark = t.tmux_output(&["show-options", "-p", "-t", "%0", "-v", "@tde-nav"]);
    assert_eq!(
        String::from_utf8_lossy(&mark.stdout).trim(),
        "",
        "the mark is gone"
    );
}

/// The review's M1 repro, end to end: a paste of "looks fine\r1" into a reply is
/// one line in the reply, sends nothing, and answers no card.
#[cfg(unix)]
#[test]
fn nav_fake_paste_stays_in_the_reply_line() {
    let dir = scratch("nav-fake-paste");
    // On the host lens, whose first rows these steps walk.
    let Some(t) =
        PrivateTmux::start_sized("navp", &nav_cmd(&dir, "--fake --lens host-project"), 34)
    else {
        return;
    };
    t.wait_for("%0", "\u{f256} 3 ");
    t.tmux(&["set-buffer", "-b", "navp", "looks fine\r1"]);
    // A paste with no line open is dropped whole.
    t.tmux(&["paste-buffer", "-p", "-b", "navp", "-t", "%0"]);
    t.wait_for("%0", "paste ignored");
    t.wait_for("%0", "r reply");
    t.tmux(&["send-keys", "-t", "%0", "r"]);
    t.wait_for("%0", "esc cancel");
    // `-p`: bracketed, as a terminal pastes into an app that asked for it.
    t.tmux(&["paste-buffer", "-p", "-b", "navp", "-t", "%0"]);
    let screen = t.wait_for("%0", "› looks fine 1");
    assert!(!screen.contains("sent to"), "{screen}");
    assert!(screen.contains("esc cancel"), "still typing: {screen}");
}

/// `tde portal ARGS` on this "machine": the private tmux it runs in, a scratch home.
#[cfg(unix)]
fn portal_live_cmd(dir: &std::path::Path, args: &str) -> String {
    let home = dir.display();
    format!(
        "env -u REX_SESSION -u REX_BLOCK -u REX_SERVER -u REX_CLIENT -u ZELLIJ \
         -u ZELLIJ_SESSION_NAME HOME={home} XDG_CONFIG_HOME={home}/config \
         TDE_STATE_DIR={home}/state TDE_CONFIG={home}/none.yaml {} portal {args}; \
         echo CLOSED; sleep 30",
        env!("CARGO_BIN_EXE_tde")
    )
}

/// The lines of a pane that read exactly `text`.
#[cfg(unix)]
fn lines_reading(screen: &str, text: &str) -> usize {
    screen.lines().filter(|l| l.trim() == text).count()
}

#[cfg(unix)]
#[test]
fn portal_fake_card_takes_two_presses_to_persist_and_refuses_a_stale_reply() {
    let dir = scratch("portal-card");
    let Some(t) = PrivateTmux::start_sized("pcard", &portal_cmd(&dir, ""), 130) else {
        return;
    };
    t.wait_for("%0", "Allow Bash: rm -rf dist/");
    // In search a digit is typed: the card says to leave it first.
    t.wait_for("%0", "esc, then 1-3 answer");
    t.tmux(&["send-keys", "-t", "%0", "Escape"]);
    t.wait_for("%0", "1 Yes   2 Always (2×)   3 No");
    // A paste is never keys: `\r1` approves nothing.
    t.tmux(&["set-buffer", "-b", "pcard", "fine\r1"]);
    t.tmux(&["paste-buffer", "-p", "-b", "pcard", "-t", "%0"]);
    let screen = t.wait_for("%0", "paste ignored");
    assert!(!screen.contains("sent to"), "{screen}");
    // A permission takes no reply: `r` opens nothing.
    t.tmux(&["send-keys", "-t", "%0", "r"]);
    let screen = t.wait_for("%0", "answer with a digit, or in the pane");
    assert!(!screen.contains("REPLY"), "{screen}");
    // "Always" lasts: the first press only arms it, in place.
    t.tmux(&["send-keys", "-t", "%0", "2"]);
    let screen = t.wait_for("%0", "2 Always · press again");
    assert!(!screen.contains("sent to"), "{screen}");
    t.tmux(&["send-keys", "-t", "%0", "Escape"]);
    t.wait_for("%0", "cancelled: nothing sent");
    t.tmux(&["send-keys", "-t", "%0", "2"]);
    t.wait_for("%0", "press again");
    // Past the least gap: a held key's repeat never confirms.
    std::thread::sleep(std::time::Duration::from_millis(1000));
    t.tmux(&["send-keys", "-t", "%0", "2"]);
    t.wait_for("%0", "sent to claude in api-refactor: yes, always");
    t.wait_for("%0", "✓ sent yes, always");
    // web's question has moved on by the time it is read again: nothing is sent.
    t.tmux(&["send-keys", "-t", "%0", "i"]);
    t.tmux(&["send-keys", "-t", "%0", "-l", "web"]);
    t.wait_for("%0", "2 of");
    t.tmux(&["send-keys", "-t", "%0", "Escape"]);
    t.wait_for("%0", "NORMAL");
    // The project ranks first; its session is next.
    t.tmux(&["send-keys", "-t", "%0", "j"]);
    t.wait_for("%0", "Which ADR number for this?");
    t.wait_for("%0", "r reply");
    t.tmux(&["send-keys", "-t", "%0", "r"]);
    t.wait_for("%0", "REPLY");
    t.tmux(&["send-keys", "-t", "%0", "-l", "ADR 12"]);
    let screen = t.wait_for("%0", "ADR 12");
    assert!(!screen.contains("claude in web: "), "{screen}");
    t.tmux(&["send-keys", "-t", "%0", "Enter"]);
    let screen = t.wait_for(
        "%0",
        "nothing sent · claude in web is asking something else now",
    );
    assert!(
        screen.contains("new Which branch should it go on?"),
        "{screen}"
    );
}

/// Record a claude hook for pane `%0` in `dir`'s state.
#[cfg(unix)]
fn hook_for_pane0(dir: &std::path::Path, event: &str, payload: &str) {
    let state = dir.join("state");
    let o = tde_piped(
        &["hook", "claude", event],
        payload,
        &[
            ("TDE_STATE_DIR", state.to_str().expect("utf-8")),
            ("TMUX_PANE", "%0"),
        ],
    );
    assert!(o.status.success(), "{}", stderr(&o));
}

/// A permission on a private tmux: a `cat` pane under an invented numbered prompt,
/// with a status hook recorded for it, a bystander `cat` pane, and the live portal in
/// a window of its own. The digit reaches the agent's pane, with no Enter, and no
/// other pane; `r` opens nothing on the menu.
#[cfg(unix)]
#[test]
fn portal_a_choice_reaches_only_the_agents_pane_on_a_private_tmux() {
    let dir = scratch("portal-live-choice");
    let prompt = "sh -c 'printf \"Run the build?\\n  1. Yes\\n  2. No\\n\"; exec cat'";
    let Some(t) = PrivateTmux::start_sized("pchoice", prompt, 130) else {
        return;
    };
    // After the server is up: a status from before it started is an earlier
    // pane's, and the clock is in whole seconds.
    hook_for_pane0(
        &dir,
        "PermissionRequest",
        r#"{"session_id":"s1","tool_name":"Bash"}"#,
    );
    t.wait_for("%0", "2. No");
    t.tmux(&["split-window", "-v", "-t", "%0", "cat"]);
    t.tmux(&["new-window", &portal_live_cmd(&dir, "")]);
    t.wait_for("%2", "1 need you");
    t.tmux(&["send-keys", "-t", "%2", "Escape"]);
    t.wait_for("%2", "1 Yes   2 No");
    // A reply would be a line and Enter into the menu: refused, nothing typed.
    t.tmux(&["send-keys", "-t", "%2", "r"]);
    t.wait_for("%2", "answer with a digit, or in the pane");
    t.tmux(&["send-keys", "-t", "%2", "1"]);
    t.wait_for("%2", "sent to");
    std::thread::sleep(std::time::Duration::from_millis(300));
    let agent = t.tmux(&["capture-pane", "-p", "-t", "%0"]);
    // Echoed once by the terminal; with an Enter cat would print it back too.
    assert_eq!(
        lines_reading(&agent, "1"),
        1,
        "no Enter after a digit: {agent}"
    );
    assert_eq!(
        lines_reading(&agent, "r"),
        0,
        "the refused `r` typed nothing: {agent}"
    );
    let bystander = t.tmux(&["capture-pane", "-p", "-t", "%1"]);
    assert!(
        bystander.trim().is_empty(),
        "nothing reaches another pane: {bystander}"
    );
}

/// A question on a private tmux: a `cat` pane with no menu, its hook, a bystander
/// `cat` pane, and the live portal. The reply reaches the agent's pane on Enter,
/// with Enter, and no other pane.
#[cfg(unix)]
#[test]
fn portal_a_reply_reaches_only_the_agents_pane_on_a_private_tmux() {
    let dir = scratch("portal-live-reply");
    let Some(t) = PrivateTmux::start_sized("preply", "cat", 130) else {
        return;
    };
    // After the server is up: a status from before it started is an earlier
    // pane's, and the clock is in whole seconds.
    hook_for_pane0(
        &dir,
        "Notification",
        r#"{"session_id":"s1","notification_type":"elicitation_dialog","message":"Which ADR number?"}"#,
    );
    t.tmux(&["split-window", "-v", "-t", "%0", "cat"]);
    t.tmux(&["new-window", &portal_live_cmd(&dir, "")]);
    t.wait_for("%2", "1 need you");
    t.tmux(&["send-keys", "-t", "%2", "Escape"]);
    // Its screen read, with no menu on it: `r` replies.
    t.wait_for("%2", "r reply");
    t.tmux(&["send-keys", "-t", "%2", "r"]);
    t.wait_for("%2", "REPLY");
    t.wait_for("%2", "enter send");
    t.tmux(&["send-keys", "-t", "%2", "-l", "hi portal"]);
    t.wait_for("%2", "hi portal");
    let before = t.tmux(&["capture-pane", "-p", "-t", "%0"]);
    assert!(
        !before.contains("hi portal"),
        "nothing before Enter: {before}"
    );
    t.tmux(&["send-keys", "-t", "%2", "Enter"]);
    t.wait_for("%2", "sent to");
    // cat echoes the line it was given: typed, then Enter, then printed back.
    t.wait_for("%0", "hi portal");
    std::thread::sleep(std::time::Duration::from_millis(300));
    let agent = t.tmux(&["capture-pane", "-p", "-t", "%0"]);
    assert_eq!(lines_reading(&agent, "hi portal"), 2, "{agent}");
    let bystander = t.tmux(&["capture-pane", "-p", "-t", "%1"]);
    assert!(
        bystander.trim().is_empty(),
        "nothing reaches another pane: {bystander}"
    );
}

#[test]
fn keys_export_adds_prefix_a_a_beside_the_nav_toggle() {
    let dir = scratch("attention-export");
    let p = dir.join("config.yaml");
    fs::write(&p, "").expect("write");
    let export = |mux: &str| {
        let o = tde(&[
            "--config",
            p.to_str().expect("utf-8"),
            "keys",
            "export",
            mux,
        ]);
        assert!(o.status.success(), "{}", stderr(&o));
        stdout(&o)
    };
    let out = export("tmux");
    // One `a` bind, the nav's; the attention key is the second key in its table.
    assert_eq!(out.matches("switch-client -T tde-nav").count(), 1, "{out}");
    assert!(out.contains("bind-key -T tde-nav n run-shell"), "{out}");
    assert!(out.contains("bind-key -T tde-nav a run-shell -C"), "{out}");
    assert!(out.contains("tde portal --attention"), "{out}");
    assert!(
        export("rex").contains(r#"rex.bind("ctrl+b>a>a", "tde_attention")"#),
        "{}",
        export("rex")
    );
    // Its own key, or none.
    fs::write(&p, "keys:\n  attention: [X]\n").expect("write");
    assert!(export("tmux").contains("bind-key X run-shell -C"));
    fs::write(&p, "keys:\n  attention: []\n").expect("write");
    assert!(!export("tmux").contains("--attention"));
    // The same keys as the nav toggle, or a key another bind uses, are refused.
    for bad in ["[\"a n\"]", "[C-s]", "[\"C-s a\"]"] {
        fs::write(&p, format!("keys:\n  attention: {bad}\n")).expect("write");
        let o = tde(&[
            "--config",
            p.to_str().expect("utf-8"),
            "keys",
            "export",
            "tmux",
        ]);
        assert!(!o.status.success(), "{bad}: {}", stdout(&o));
        assert!(stderr(&o).contains("keys.attention"), "{}", stderr(&o));
    }
}

#[test]
fn tde_keys_lists_the_attention_cycle_in_the_portal_and_the_nav() {
    let dir = scratch("attention-keys");
    let p = dir.join("config.yaml");
    fs::write(&p, "").expect("write");
    let o = tde(&["--config", p.to_str().expect("utf-8"), "keys"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    let line = |name: &str| {
        out.lines()
            .find(|l| l.starts_with(name))
            .unwrap_or_else(|| panic!("{name}: {out}"))
            .to_owned()
    };
    assert!(line("tde:attention-next").contains("] a"), "{out}");
    assert!(line("tde:attention-prev").contains("[ a"), "{out}");
    assert!(line("nav:attention-next").contains("] a"), "{out}");
}

#[test]
fn the_snapshot_schema_names_the_silent_state() {
    // The wire format lists `silent` (once `stalled`, still read) among the states, in the
    // file and in what `tde snapshot --schema` prints.
    let o = tde(&["snapshot", "--schema"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let printed: serde_json::Value = serde_json::from_str(&stdout(&o)).expect("json");
    let states = printed
        .pointer("/$defs/State/oneOf")
        .or_else(|| printed.pointer("/$defs/State/enum"))
        .expect("State in the schema")
        .to_string();
    assert!(states.contains("\"silent\""), "{states}");
    assert!(!states.contains("\"stalled\""), "{states}");
    // And the fake snapshot still reads as JSON with the state names it knows.
    let o = tde(&["snapshot", "--json", "--fake"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let _: serde_json::Value = serde_json::from_str(&stdout(&o)).expect("json");
}

#[test]
fn an_ansi_color_above_15_names_its_key_and_the_silent_color_loads() {
    let dir = scratch("silent-theme");
    let p = dir.join("config.yaml");
    fs::write(&p, "theme:\n  status:\n    silent: color202\n").expect("write");
    let o = tde(&["--config", p.to_str().expect("utf-8"), "theme"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).contains("status.silent"), "{}", stdout(&o));
    assert!(stdout(&o).contains("color202"), "{}", stdout(&o));
    // The old key still loads, and so does the old `status.stalled_after`.
    fs::write(&p, "theme:\n  status:\n    stalled: color202\n").expect("write");
    let o = tde(&["--config", p.to_str().expect("utf-8"), "theme"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).contains("color202"), "{}", stdout(&o));
    fs::write(&p, "status:\n  stalled_after: 30m\n").expect("write");
    let o = tde(&["--config", p.to_str().expect("utf-8"), "theme"]);
    assert!(o.status.success(), "{}", stderr(&o));
    // A name that is not a color is the loader's error, with its line.
    fs::write(&p, "theme:\n  status:\n    silent: color300\n").expect("write");
    let o = tde(&["--config", p.to_str().expect("utf-8"), "theme"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("color300"), "{}", stderr(&o));
    // And a silent_after that is not a duration.
    fs::write(&p, "status:\n  silent_after: soon\n").expect("write");
    let o = tde(&["--config", p.to_str().expect("utf-8"), "theme"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("status.silent_after"), "{}", stderr(&o));
}

/// `]a` in the real nav, on a private tmux server: blocked agents first, across hosts.
#[cfg(unix)]
#[test]
fn nav_fake_bracket_a_steps_through_what_needs_you() {
    let dir = scratch("nav-fake-cycle");
    let Some(t) = PrivateTmux::start_sized("navc", &nav_cmd(&dir, "--fake"), 60) else {
        return;
    };
    t.wait_for("%0", "\u{f256} 3 need you");
    t.tmux(&["send-keys", "-t", "%0", "-l", "]a"]);
    t.wait_for("%0", "1 of 3 need you · site-deploy");
    t.tmux(&["send-keys", "-t", "%0", "-l", "]a"]);
    t.wait_for("%0", "2 of 3 need you · web");
    t.tmux(&["send-keys", "-t", "%0", "-l", "]a"]);
    t.wait_for("%0", "3 of 3 need you · api-refactor");
    t.tmux(&["send-keys", "-t", "%0", "-l", "]a"]);
    // Then the one that wants a look: the finished agent. The silent `cli` agent is
    // on no walk.
    let screen = t.wait_for("%0", "1 of 1 to look at · api-docs-sync");
    assert!(!screen.contains("of 2 to look at"), "{screen}");
    // `[a` goes back.
    t.tmux(&["send-keys", "-t", "%0", "-l", "[a"]);
    t.wait_for("%0", "3 of 3 need you · api-refactor");
}

/// `tde portal --attention` (what `prefix a a` runs) on a private tmux server: it
/// opens on the first item that needs you, and `]a` goes on, never typing into a pane.
#[cfg(unix)]
#[test]
fn portal_fake_attention_opens_on_the_first_item_and_bracket_a_goes_on() {
    let dir = scratch("portal-attention");
    let Some(t) = PrivateTmux::start_sized("pattn", &portal_cmd(&dir, "--attention"), 130) else {
        return;
    };
    t.wait_for("%0", "1 of 3 need you · site-deploy");
    t.tmux(&["send-keys", "-t", "%0", "-l", "]a"]);
    let screen = t.wait_for("%0", "2 of 3 need you · web");
    // The mode did not change: `]` alone would have gone to Sessions.
    assert!(screen.contains("[All"), "{screen}");
    t.tmux(&["send-keys", "-t", "%0", "-l", "]a"]);
    t.wait_for("%0", "3 of 3 need you · api-refactor");
    t.wait_for("%0", "Allow Bash: rm -rf dist/");
}

/// A light palette, invented: a white background and a dark foreground, the ANSI
/// colors dark enough to read on it.
fn light_palette() -> String {
    let mut s = String::from("{\n  \"background\": \"#ffffff\",\n  \"foreground\": \"#202020\"");
    for i in 0..16 {
        s.push_str(&format!(",\n  \"color{i}\": \"#303030\""));
    }
    s.push_str("\n}\n");
    s
}

#[test]
fn the_default_silent_color_is_a_warning_on_a_light_palette_and_a_pale_one_you_set_fails() {
    let dir = scratch("theme-light");
    let palette = dir.join("colors.json");
    fs::write(&palette, light_palette()).expect("write");
    let check = |config: &str| {
        let path = dir.join("config.yaml");
        fs::write(&path, config).expect("write");
        tde(&[
            "--config",
            path.to_str().expect("utf-8"),
            "theme",
            "--check",
            "--palette",
            palette.to_str().expect("utf-8"),
        ])
    };
    // tde's own dim yellow is 3.4:1 on white, short of the 4.5:1 a state's word needs:
    // named, as a warning, never a failure.
    let o = check("");
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(
        stderr(&o).contains("warning: status.silent"),
        "{}",
        stderr(&o)
    );
    // A pale yellow written into the config is yours: it fails, under either name.
    let o = check("theme:\n  status:\n    silent: color229\n");
    assert!(!o.status.success());
    let o = check("theme:\n  status:\n    stalled: color229\n");
    assert!(!o.status.success());
    // A darker one reads on white (4.7:1): no warning, no failure.
    let o = check("theme:\n  status:\n    silent: color130\n");
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(!stderr(&o).contains("status.silent"), "{}", stderr(&o));
}

/// `tde theme` runs as a surface would: `theme.preset: auto` is tde's own palette at
/// truecolor with a known background, and the terminal's own colors otherwise.
#[test]
fn theme_names_the_preset_in_use_and_why() {
    let dir = scratch("theme-preset");
    let cfg = |yaml: &str| {
        let path = dir.join("config.yaml");
        fs::write(&path, yaml).expect("write");
        path
    };
    let run = |config: &Path, args: &[&str], bg: &str| {
        let o = bin()
            .args(["--config", config.to_str().expect("utf-8"), "theme"])
            .args(args)
            .env("COLORFGBG", bg)
            .output()
            .expect("run tde");
        (o.status.success(), stdout(&o), stderr(&o))
    };
    let auto = cfg("");
    let (ok, out, _) = run(&auto, &["--colors", "truecolor"], "15;0");
    assert!(ok);
    assert!(out.contains("preset: tde (dark): truecolor"), "{out}");
    assert!(
        out.contains("status.done") && out.contains("#2fd6b4"),
        "{out}"
    );
    let (_, out, _) = run(&auto, &["--colors", "truecolor"], "0;15");
    assert!(out.contains("preset: tde (light): truecolor"), "{out}");
    assert!(out.contains("#00"), "{out}");
    // 256 colors: the terminal's own, as before the palette.
    let (_, out, _) = run(&auto, &["--colors", "256"], "15;0");
    assert!(out.contains("preset: terminal: 256 colors"), "{out}");
    // `terminal` is the way out; `tde` forces the palette, at 256 its fallback slots.
    let terminal = cfg("theme:\n  preset: terminal\n");
    let (_, out, _) = run(&terminal, &["--colors", "truecolor"], "15;0");
    assert!(
        out.contains("preset: terminal: theme.preset: terminal"),
        "{out}"
    );
    let forced = cfg("theme:\n  preset: tde\n");
    let (_, out, _) = run(&forced, &["--colors", "256"], "15;0");
    assert!(
        out.contains("preset: tde (dark): theme.preset: tde"),
        "{out}"
    );
    assert!(out.contains("color204"), "{out}");
    // A token you set wins over the preset.
    let mine = cfg("theme:\n  accent: red\n");
    let (_, out, _) = run(&mine, &["--colors", "truecolor"], "15;0");
    let accent = out
        .lines()
        .find(|l| l.starts_with("accent"))
        .expect("accent");
    assert!(
        accent.contains("red") && !accent.contains("#d39cff"),
        "{accent}"
    );
    let done = out
        .lines()
        .find(|l| l.starts_with("status.done"))
        .expect("done");
    assert!(done.contains("#2fd6b4"), "the rest is the preset's: {done}");
}

/// The preset passes its own check on a dark and a light terminal: tde's colors are
/// measured against the palette's background, not the palette's ANSI colors.
#[test]
fn theme_check_passes_the_preset_on_dark_and_light_palettes() {
    let dir = scratch("theme-preset-check");
    let config = dir.join("config.yaml");
    fs::write(&config, "").expect("write");
    let palette = |name: &str, bg: &str, fg: &str| {
        let mut s = format!("{{\n  \"background\": \"{bg}\",\n  \"foreground\": \"{fg}\"");
        for i in 0..16 {
            s.push_str(&format!(",\n  \"color{i}\": \"{fg}\""));
        }
        s.push_str("\n}\n");
        let path = dir.join(name);
        fs::write(&path, s).expect("write");
        path
    };
    for (name, bg, fg, fgbg, want) in [
        (
            "mocha.json",
            "#1e1e2e",
            "#cdd6f4",
            "15;0",
            "preset tde (dark)",
        ),
        (
            "latte.json",
            "#eff1f5",
            "#4c4f69",
            "0;15",
            "preset tde (light)",
        ),
        (
            "white.json",
            "#ffffff",
            "#202020",
            "0;15",
            "preset tde (light)",
        ),
    ] {
        let p = palette(name, bg, fg);
        let o = bin()
            .args([
                "--config",
                config.to_str().expect("utf-8"),
                "theme",
                "--check",
            ])
            .args([
                "--colors",
                "truecolor",
                "--palette",
                p.to_str().expect("utf-8"),
            ])
            .env("COLORFGBG", fgbg)
            .output()
            .expect("run tde");
        assert!(o.status.success(), "{name}: {}", stderr(&o));
        assert!(stderr(&o).contains(want), "{name}: {}", stderr(&o));
        assert!(
            !stderr(&o).contains("on terminal background"),
            "{name}: nothing is too faint: {}",
            stderr(&o)
        );
    }
}

#[test]
fn setup_claude_adds_a_payload_free_tool_heartbeat_and_status_names_a_missing_one() {
    let home = scratch("setup-claude-beat");
    let h = home.to_str().expect("utf-8");
    let o = tde(&["setup", "claude", "--home", h]);
    assert!(o.status.success(), "{}", stderr(&o));
    let settings = home.join(".claude/settings.json");
    let v: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&settings).expect("read")).expect("json");
    let groups = v["hooks"]["PreToolUse"].as_array().expect("PreToolUse");
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["matcher"], "*");
    assert_eq!(
        groups[0]["hooks"][0]["command"],
        claude_hook("PreToolUse").as_str()
    );
    // An install from before the heartbeat is incomplete, and `--status` says which.
    let old = fs::read_to_string(&settings)
        .expect("read")
        .replace(&claude_hook("PreToolUse"), "true");
    fs::write(&settings, old).expect("write");
    let o = tde(&["setup", "claude", "--home", h, "--status"]);
    assert!(!o.status.success(), "{}", stdout(&o));
    assert!(stdout(&o).contains("PreToolUse"), "{}", stdout(&o));
    // Running setup again repairs it.
    let o = tde(&["setup", "claude", "--home", h]);
    assert!(o.status.success(), "{}", stderr(&o));
    let o = tde(&["setup", "claude", "--home", h, "--status"]);
    assert!(o.status.success(), "{}", stdout(&o));
}

/// `tde status --line --fake` at `w` columns, with a config that does not exist (the
/// defaults), piped.
fn status_line(w: &str, extra: &[&str]) -> String {
    let dir = scratch(&format!("status-{w}-{}", extra.len()));
    let p = dir.join("config.yaml");
    let p = p.to_str().expect("utf-8");
    let mut args = vec!["--config", p, "status", "--line", "--fake", "--width", w];
    args.extend_from_slice(extra);
    let o = tde(&args);
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    assert_eq!(out.lines().count(), 1, "one line: {out:?}");
    assert!(!out.contains('\x1b'), "no color when piped: {out:?}");
    out.trim_end_matches('\n').to_owned()
}

#[test]
fn status_line_drops_segments_as_the_width_shrinks() {
    use unicode_width::UnicodeWidthStr as _;
    let at = |w: &str| status_line(w, &[]);
    let wide = at("160");
    for part in [
        "Move v1 handlers to v2 routes",
        "MR !42",
        "stack 2/3",
        "stage",
        "health",
        "62%",
    ] {
        assert!(wide.contains(part), "{part}: {wide}");
    }
    // Labels shorten inside each drop level; env links give way to the whole title.
    let l130 = at("130");
    assert!(
        l130.contains("!42") && !l130.contains("MR !42") && l130.contains("stage"),
        "{l130}"
    );
    let l120 = at("120");
    assert!(
        l120.contains("Move v1 handlers to v2 routes")
            && l120.contains("MR !42")
            && !l120.contains("stage"),
        "{l120}"
    );
    let l80 = at("80");
    assert!(
        !l80.contains("stage")
            && !l80.contains("health")
            && l80.contains("2/3")
            && l80.contains('█'),
        "{l80}"
    );
    let l50 = at("50");
    assert!(
        !l50.contains("2/3") && !l50.contains('█') && l50.contains("62%"),
        "{l50}"
    );
    for (w, l) in [
        (160, &wide),
        (130, &l130),
        (120, &l120),
        (80, &l80),
        (50, &l50),
        (30, &at("30")),
        (16, &at("16")),
    ] {
        // The fake nav's count: `tde nav --fake` shows `3 need you`, led by the blocked glyph, too.
        assert!(l.ends_with("\u{f256} 3 need you  "), "{l}");
        assert_eq!(l.width(), w, "{l}");
    }
    assert_eq!(at("5000").width(), 1000, "clamped");
}

/// Decision 45: `tde status --line` run inside tmux reads it and never sets
/// anything. `tmux` here is a script first on PATH that logs its argv and answers
/// from a fixture: one session, one window, and pane `%2` focused (the bar's own is
/// `%1`), so the focused path runs too: the sidebar's lookup, then git-spice for
/// the pane's directory. No tmux server is reached, the default socket least of all.
#[cfg(unix)]
#[test]
fn status_never_sets_the_multiplexer_status_line() {
    use std::os::unix::fs::PermissionsExt as _;
    let Some(real_git) = spawn("sh")
        .args(["-c", "command -v git"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
    else {
        assert!(
            std::env::var_os("TDE_REQUIRE_GIT").is_none(),
            "TDE_REQUIRE_GIT is set but git is not installed"
        );
        eprintln!("skipping: git is not installed");
        return;
    };
    let dir = scratch("status-tmux-argv");
    let fake = dir.join("bin");
    let work = dir.join("work");
    fs::create_dir_all(&fake).expect("bin");
    fs::create_dir_all(&work).expect("work");
    let log = dir.join("argv.log");
    let git_log = dir.join("git.log");
    let write = |name: &str, body: String| {
        let script = fake.join(name);
        fs::write(&script, body).expect("script");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");
    };
    write(
        "tmux",
        format!(
            "#!/bin/sh\n\
             for a in \"$@\"; do printf '%s\\n' \"$a\" >> '{log}'; done\n\
             echo -- >> '{log}'\n\
             case \"$1 $2\" in\n\
             \"list-sessions -F\") echo '$1|~|1|~|1700000000|~|1699990000|~||~|work';;\n\
             \"list-windows -a\") echo '@1|~|1|~|$1|~|main';;\n\
             \"list-panes -a\") echo '%2|~|@1|~||~||~||~||~|0|~|4242|~|zsh|~|{work}';;\n\
             \"list-panes -s\") echo '1|~|1|~|%2';;\n\
             \"display-message -p\") echo 'work';;\n\
             esac\n",
            log = log.display(),
            work = work.display(),
        ),
    );
    write(
        "git",
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec '{real_git}' \"$@\"\n",
            git_log.display()
        ),
    );
    let path = format!(
        "{}:{}",
        fake.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let p = dir.join("config.yaml");
    let o = bin()
        .env_remove("TDE_CONFIG")
        .args([
            "--config",
            p.to_str().expect("utf-8"),
            "status",
            "--line",
            "--width",
            "60",
        ])
        .env("TMUX", tmux_var(&dir.join("sock")))
        .env("TMUX_PANE", "%1")
        .env("TDE_STATE_DIR", dir.join("state"))
        // git must not walk up into the repo this test runs in.
        .env("GIT_CEILING_DIRECTORIES", &dir)
        .env("PATH", path)
        .output()
        .expect("run tde");
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).contains("\u{f256} 0 need you"), "{}", stdout(&o));
    let log = fs::read_to_string(&log).expect("tde ran tmux at least once");
    let calls: Vec<Vec<&str>> = log
        .split("--\n")
        .filter(|c| !c.is_empty())
        .map(|c| c.lines().collect())
        .collect();
    assert!(
        calls.iter().any(|c| c.starts_with(&["list-panes", "-s"])),
        "focus was read: {calls:?}"
    );
    for argv in &calls {
        for a in argv {
            assert!(
                !(*a == "set"
                    || a.starts_with("set-")
                    || a.starts_with("setw")
                    || a.contains("status")),
                "tmux called with {argv:?}"
            );
        }
    }
    // The focused path ran: the pane's directory went to the git-spice lookup.
    let git = fs::read_to_string(&git_log).unwrap_or_default();
    let want = format!("-C {} --no-optional-locks rev-parse", work.display());
    assert!(
        git.lines()
            .any(|l| l.starts_with(&want) && l.contains("refs/spice/data")),
        "no git-spice lookup for the focused pane: {git}"
    );
}

#[test]
fn status_needs_line_or_json() {
    let o = tde(&["status"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("--line"), "{}", stderr(&o));
}

#[test]
fn status_json_has_every_fake_segment() {
    let dir = scratch("status-json");
    let p = dir.join("config.yaml");
    let o = tde(&[
        "--config",
        p.to_str().expect("utf-8"),
        "status",
        "--json",
        "--fake",
    ]);
    assert!(o.status.success(), "{}", stderr(&o));
    let v: serde_json::Value = serde_json::from_str(&stdout(&o)).expect("json");
    assert_eq!(v["need_you"], 3, "the fake nav's count");
    assert_eq!(v["stack"]["at"], 2);
    assert_eq!(v["code"]["id"], "!42");
    assert_eq!(v["quota"]["percent"], 62);
    assert_eq!(v["health"]["ok"], true);
}

#[test]
fn status_with_nothing_focused_prints_only_the_count() {
    let dir = scratch("status-live");
    let p = dir.join("config.yaml");
    let state = dir.join("state");
    let o = bin()
        .args([
            "--config",
            p.to_str().expect("utf-8"),
            "status",
            "--line",
            "--width",
            "40",
        ])
        .env_remove("TDE_CONFIG")
        .env("TDE_STATE_DIR", &state)
        .output()
        .expect("run tde");
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(
        stdout(&o),
        format!("{}\u{f256} 0 need you \n", " ".repeat(27))
    );
}

/// `tde layout ARGS` in a pane of a scratch home: TMUX comes from the private server.
#[cfg(unix)]
fn layout_cmd(dir: &std::path::Path, args: &str) -> String {
    let home = dir.display();
    format!(
        "env -u REX_SESSION -u REX_BLOCK -u ZELLIJ -u ZELLIJ_SESSION_NAME HOME={home} \
         XDG_CONFIG_HOME={home}/config TDE_STATE_DIR={home}/state TDE_CONFIG={home}/none.yaml \
         XDG_RUNTIME_DIR={home}/run \
         {} layout {args}",
        env!("CARGO_BIN_EXE_tde")
    )
}

/// `dev` in a private tmux window at 180 columns, around two panes already there: the
/// nav full height on the left at 34, the context sidebar on the right at 42, and a
/// live status bar as one full-width row at the bottom. Applied twice, nothing
/// doubles; `close` removes the three it opened and leaves the user's own panes.
#[cfg(unix)]
#[test]
fn layout_dev_opens_nav_context_and_a_live_bar_once_and_closes_only_its_own() {
    let dir = scratch("layout-dev");
    let Some(t) = PrivateTmux::start_sized("lay", "sleep 120", 180) else {
        return;
    };
    // The user's own second pane, beside the first.
    t.tmux(&["split-window", "-h", "-d", "sleep 120"]);
    let panes = || {
        t.tmux(&[
            "list-panes",
            "-F",
            "#{pane_id} #{pane_left} #{pane_top} #{pane_width} #{pane_height} #{@tde-layout} #{pane_active}",
        ])
    };
    let wait_count = |n: usize| {
        for _ in 0..50 {
            if panes().lines().count() == n {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("never {n} panes:\n{}", panes());
    };
    let focused = || {
        panes()
            .lines()
            .find(|l| l.ends_with(" 1"))
            .and_then(|l| l.split(' ').next())
            .map(str::to_owned)
    };
    let before = focused();
    t.tmux(&["run-shell", &layout_cmd(&dir, "apply dev")]);
    wait_count(5);
    let list = panes();
    let find = |mark: &str| -> Vec<String> {
        list.lines()
            .find(|l| l.split(' ').nth(5) == Some(mark))
            .unwrap_or_else(|| panic!("no {mark} pane:\n{list}"))
            .split(' ')
            .map(str::to_owned)
            .collect()
    };
    // id left top width height mark active
    let nav = find("dev/nav");
    assert_eq!(
        (&nav[1][..], &nav[2][..], &nav[3][..]),
        ("0", "0", "34"),
        "{list}"
    );
    let ctx = find("dev/context");
    assert_eq!(ctx[3], "42", "{list}");
    assert_eq!(ctx[1], (180 - 42).to_string(), "on the right edge: {list}");
    let bar = find("dev/status");
    assert_eq!(
        (&bar[1][..], &bar[3][..], &bar[4][..]),
        ("0", "180", "1"),
        "{list}"
    );
    // The nav and the sidebar stop above the bar: it runs under both.
    assert_eq!(nav[4], ctx[4], "{list}");
    assert_eq!(focused(), before, "focus stays where it was: {list}");
    t.wait_for(&nav[0], "NOR");
    t.wait_for(&ctx[0], "tde · context");
    // The bar is live: it draws in place, one row, the count at the right.
    let line = t.wait_for(&bar[0], "need you");
    assert_eq!(line.trim_end_matches('\n').lines().count(), 1, "{line:?}");
    // Again: the panes it opened are found and left, nothing doubles.
    t.tmux(&["run-shell", &layout_cmd(&dir, "apply dev")]);
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(panes().lines().count(), 5, "{}", panes());
    // A resize redraws the bar at its new width, still one row.
    // The count ends at the right edge (its chip's padding trimmed by the capture).
    let ends_at = |cols: usize| {
        let mut shown = String::new();
        for _ in 0..50 {
            shown = t.tmux(&["capture-pane", "-p", "-t", &bar[0]]);
            let row = shown.trim_end();
            let n = row.chars().count();
            if row.ends_with("need you") && n + 2 >= cols && n <= cols {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("the bar does not fill {cols} columns: {shown:?}");
    };
    ends_at(180);
    t.tmux(&["resize-window", "-x", "150"]);
    ends_at(150);
    // Close: the three it opened go, the user's two stay.
    t.tmux(&["run-shell", &layout_cmd(&dir, "close dev")]);
    wait_count(2);
    let left = panes();
    assert!(
        left.lines()
            .all(|l| l.split(' ').nth(5).is_none_or(str::is_empty)),
        "{left}"
    );
}

/// Only panes a layout opened are closed: a pane that runs `tde status --line
/// --follow` by hand, even marked as a layout's by an older tde, stays. It runs tde
/// (exec'd), so the start-command check is what keeps it.
#[cfg(unix)]
#[test]
fn layout_close_never_closes_a_pane_it_did_not_open() {
    let dir = scratch("layout-keep");
    let home = dir.display();
    // `exec`: the pane runs tde itself, as a layout's does, so only the start
    // command (`exec env …`, not this tde binary) tells it from one.
    let by_hand = format!(
        "exec env -u REX_SESSION -u REX_BLOCK -u ZELLIJ -u ZELLIJ_SESSION_NAME HOME={home} \
         XDG_CONFIG_HOME={home}/config TDE_STATE_DIR={home}/state TDE_CONFIG={home}/none.yaml \
         XDG_RUNTIME_DIR={home}/run \
         {} status --line --follow --fake",
        env!("CARGO_BIN_EXE_tde")
    );
    let Some(t) = PrivateTmux::start_sized("layk", &by_hand, 120) else {
        return;
    };
    t.wait_for("%0", "need you");
    assert_eq!(
        t.tmux(&[
            "display-message",
            "-p",
            "-t",
            "%0",
            "#{pane_current_command}"
        ])
        .trim(),
        "tde"
    );
    t.tmux(&["set-option", "-p", "-t", "%0", "@tde-layout", "dev/status"]);
    t.tmux(&["run-shell", &layout_cmd(&dir, "close")]);
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(t.tmux(&["list-panes", "-F", "#{pane_id}"]).trim(), "%0");
    // And apply opens a bar of its own beside it rather than taking it for one.
    t.tmux(&["run-shell", &layout_cmd(&dir, "apply dev")]);
    for _ in 0..50 {
        if t.tmux(&["list-panes"]).lines().count() == 4 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(
        t.tmux(&["list-panes"]).lines().count(),
        4,
        "{}",
        t.tmux(&["list-panes"])
    );
}

#[test]
fn layout_apply_says_what_it_cannot_do_and_fails() {
    let dir = scratch("layout-refuse");
    let p = dir.join("config.yaml");
    let p = p.to_str().expect("utf-8 path");
    // Outside any multiplexer.
    let o = tde(&["--config", p, "layout", "apply", "dev"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("not inside tmux"), "{}", stderr(&o));
    // zellij has no sized split in its adapter yet: said, not faked. (Rex has:
    // `layout_apply_opens_dev_as_rex_blocks_from_the_block_alone`.)
    let o = bin()
        .args(["--config", p, "layout", "apply", "dev"])
        .env("ZELLIJ", "0")
        .output()
        .expect("run");
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("tmux and Rex only for now, not zellij"),
        "{}",
        stderr(&o)
    );
    let o = tde(&["--config", p, "layout", "apply", "nope"]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("no layout named nope: known layouts are dev"),
        "{}",
        stderr(&o)
    );
}

#[test]
fn layout_list_shows_built_in_and_configured_layouts() {
    let dir = scratch("layout-list");
    let p = dir.join("config.yaml");
    fs::write(
        &p,
        "layouts:\n  dev:\n    panes:\n      - {surface: status, side: top}\n",
    )
    .expect("write");
    let o = tde(&["--config", p.to_str().expect("utf-8"), "layout", "list"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(stdout(&o), "dev\tstatus top 1\t(config)\n");
    fs::write(
        &p,
        "layouts:\n  dev:\n    panes:\n      - {surface: status, side: top}\n      - {surface: status, side: left}\n",
    )
    .expect("write");
    let o = tde(&["--config", p.to_str().expect("utf-8"), "layout", "list"]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("status is listed twice"),
        "{}",
        stderr(&o)
    );
}

#[test]
fn status_follow_needs_the_line_and_a_terminal() {
    let o = tde(&["status", "--json", "--follow", "--fake"]);
    assert!(!o.status.success());
    let o = tde(&["status", "--line", "--follow", "--fake"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("needs a terminal"), "{}", stderr(&o));
}

#[cfg(unix)]
impl PrivateTmux {
    /// `tde layout ARGS` run as if from pane `%0` of this server ($TMUX and
    /// $TMUX_PANE name it), in a scratch home, for its exit code and output.
    fn tde_in(&self, dir: &std::path::Path, args: &[&str]) -> Output {
        let tmux = self.tmux_var();
        bin()
            .args(args)
            .env("HOME", dir)
            .env("XDG_CONFIG_HOME", dir.join("config"))
            .env("TDE_STATE_DIR", dir.join("state"))
            .env("TDE_CONFIG", dir.join("none.yaml"))
            .env("TMUX", tmux)
            .env("TMUX_PANE", "%0")
            .output()
            .expect("run tde")
    }

    /// Each pane as `id left top width height mark`, once there are `n` of them.
    fn panes_once(&self, n: usize) -> Vec<Vec<String>> {
        let list = || {
            self.tmux(&[
                "list-panes",
                "-F",
                "#{pane_id} #{pane_left} #{pane_top} #{pane_width} #{pane_height} #{@tde-layout}",
            ])
        };
        for _ in 0..50 {
            if list().lines().count() == n {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let got = list();
        assert_eq!(got.lines().count(), n, "{got}");
        got.lines()
            .map(|l| l.split(' ').map(str::to_owned).collect())
            .collect()
    }
}

/// The pane marked `mark` in a [`PrivateTmux::panes_once`] listing.
#[cfg(unix)]
fn marked<'a>(panes: &'a [Vec<String>], mark: &str) -> &'a [String] {
    panes
        .iter()
        .find(|p| p.get(5).map(String::as_str) == Some(mark))
        .unwrap_or_else(|| panic!("no {mark} pane: {panes:?}"))
}

/// Review F1: closing one of dev's panes and applying again brings it back at its
/// size, keeps the others at theirs, and keeps the bar under everything.
#[cfg(unix)]
#[test]
fn layout_reapply_restores_a_closed_pane_and_keeps_every_size() {
    for gone in ["dev/nav", "dev/context"] {
        let dir = scratch(&format!("layout-reapply-{}", &gone[4..]));
        let Some(t) = PrivateTmux::start_sized(&format!("lr{}", &gone[4..7]), "sleep 120", 180)
        else {
            return;
        };
        let o = t.tde_in(&dir, &["layout", "apply", "dev"]);
        assert!(o.status.success(), "{}", stderr(&o));
        let panes = t.panes_once(4);
        t.tmux(&["kill-pane", "-t", &marked(&panes, gone)[0]]);
        t.panes_once(3);
        let o = t.tde_in(&dir, &["layout", "apply", "dev"]);
        assert!(o.status.success(), "{}", stderr(&o));
        let panes = t.panes_once(4);
        let nav = marked(&panes, "dev/nav");
        let ctx = marked(&panes, "dev/context");
        let bar = marked(&panes, "dev/status");
        assert_eq!((&nav[1][..], &nav[3][..]), ("0", "34"), "{gone}: {panes:?}");
        assert_eq!(ctx[3], "42", "{gone}: {panes:?}");
        assert_eq!(ctx[1], (180 - 42).to_string(), "{gone}: {panes:?}");
        // The bar is full width at the bottom, under the nav and the sidebar.
        assert_eq!(
            (&bar[1][..], &bar[3][..], &bar[4][..]),
            ("0", "180", "1"),
            "{gone}: {panes:?}"
        );
        assert_eq!(nav[4], ctx[4], "{gone}: {panes:?}");
    }
}

/// Review F2: `tde nav --toggle` takes a layout's nav for the nav and closes it,
/// rather than opening a second one beside it.
#[cfg(unix)]
#[test]
fn nav_toggle_closes_a_layouts_nav() {
    let dir = scratch("layout-nav-toggle");
    let Some(t) = PrivateTmux::start_sized("lnt", "sleep 120", 180) else {
        return;
    };
    let o = t.tde_in(&dir, &["layout", "apply", "dev"]);
    assert!(o.status.success(), "{}", stderr(&o));
    t.panes_once(4);
    let o = t.tde_in(&dir, &["nav", "--toggle"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let panes = t.panes_once(3);
    assert!(
        panes
            .iter()
            .all(|p| p.get(5).map(String::as_str) != Some("dev/nav")),
        "{panes:?}"
    );
    assert_eq!(marked(&panes, "dev/context")[3], "42", "{panes:?}");
}

/// Review F3: a window too small for the layout is refused before any split, with
/// a non-zero exit, and nothing is left behind.
#[cfg(unix)]
#[test]
fn layout_apply_refuses_a_window_too_small_and_opens_nothing() {
    for (cols, rows) in [(70_u16, 12_u16), (30, 8)] {
        let dir = scratch(&format!("layout-small-{cols}"));
        let name = format!("lsm{cols}");
        let Some(t) = PrivateTmux::start_sized(&name, "sleep 120", cols) else {
            return;
        };
        t.tmux(&["resize-window", "-y", &rows.to_string()]);
        let o = t.tde_in(&dir, &["layout", "apply", "dev"]);
        assert!(!o.status.success(), "{cols}x{rows}");
        assert!(
            stderr(&o).contains(&format!(
                "the window is {cols}x{rows}, and dev needs at least 118x7"
            )),
            "{}",
            stderr(&o)
        );
        assert_eq!(t.panes_once(1)[0][3], cols.to_string(), "untouched");
    }
}

/// Review F9: closing a layout with no panes here says so, and still succeeds.
#[cfg(unix)]
#[test]
fn layout_close_says_when_nothing_was_closed() {
    let dir = scratch("layout-close-none");
    let Some(t) = PrivateTmux::start_sized("lcn", "sleep 120", 120) else {
        return;
    };
    let o = t.tde_in(&dir, &["layout", "close", "nope"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(
        stderr(&o).contains("no panes of nope here, nothing closed"),
        "{}",
        stderr(&o)
    );
}

/// Review 2, item 1: once the private server is gone, `tde_in` refuses to run tde
/// rather than hand it an empty `$TMUX` socket, which tmux reads as the default
/// socket (the user's own server).
#[cfg(unix)]
#[test]
#[should_panic(expected = "refusing to run tde: private tmux server")]
fn tde_in_refuses_when_its_private_server_is_gone() {
    let dir = scratch("tde-in-gone");
    let Some(t) = PrivateTmux::start_sized("gone", "sleep 120", 120) else {
        // Without tmux there is no server to lose. This message is chosen to match
        // `expected` so the test does not fail on a machine with no tmux; CI sets
        // TDE_REQUIRE_TMUX, where start_sized fails instead of returning None, so
        // the real path (a killed server, then tde_in) always runs there.
        panic!("refusing to run tde: private tmux server (tmux is not on PATH)");
    };
    let _ = t.tmux_output(&["kill-server"]);
    let _ = t.tde_in(&dir, &["layout", "apply", "dev"]);
}

/// What tmux says of `pane`'s `@tde-nav` mark: empty when it is unset.
#[cfg(unix)]
fn nav_mark(t: &PrivateTmux, pane: &str) -> String {
    // An unset option is an error to show-options: the call may fail, on purpose.
    let o = t.tmux_output(&["show-options", "-p", "-t", pane, "-v", "@tde-nav"]);
    String::from_utf8_lossy(&o.stdout).trim().to_owned()
}

/// Story tde-nav-toggle-tmux-pane: run against a window that is not tmux's current
/// one, `nav --toggle` opens and closes the nav in the window of `$TMUX_PANE`.
#[cfg(unix)]
#[test]
fn nav_toggle_acts_in_the_window_of_tmux_pane_not_the_current_one() {
    let dir = scratch("nav-toggle-pane");
    let Some(t) = PrivateTmux::start_sized("ntp", "sleep 120", 120) else {
        return;
    };
    // A second window, now tmux's current one; %0 stays in the first.
    t.tmux(&["new-window", "sleep 120"]);
    let first = t
        .tmux(&["display-message", "-p", "-t", "%0", "#{window_id}"])
        .trim()
        .to_owned();
    let current = t
        .tmux(&["display-message", "-p", "#{window_id}"])
        .trim()
        .to_owned();
    assert_ne!(first, current, "the pane's window is not the current one");
    let count = |w: &str| {
        t.tmux(&["list-panes", "-t", w, "-F", "#{pane_id}"])
            .lines()
            .count()
    };
    let wait = |w: &str, n: usize| {
        for _ in 0..50 {
            if count(w) == n {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("{w} never had {n} panes: {}", t.tmux(&["list-panes", "-a"]));
    };
    let o = t.tde_in(&dir, &["nav", "--toggle"]);
    assert!(o.status.success(), "{}", stderr(&o));
    wait(&first, 2);
    assert_eq!(count(&current), 1, "nothing opened in the current window");
    let o = t.tde_in(&dir, &["nav", "--toggle"]);
    assert!(o.status.success(), "{}", stderr(&o));
    wait(&first, 1);
    assert_eq!(count(&current), 1);
}

/// Story tde-layout-apply-vs-toggle-nav, the nav first: `layout apply dev` takes a
/// nav `--toggle` opened on the left for its own (the same pane, re-marked and at
/// its size); one opened on the right is replaced by dev's on the left. Either way
/// there is one nav.
#[cfg(unix)]
#[test]
fn layout_apply_takes_a_toggled_nav_for_its_own() {
    for side in ["left", "right"] {
        let dir = scratch(&format!("layout-adopt-{side}"));
        let Some(t) = PrivateTmux::start_sized(&format!("lad{}", &side[..1]), "sleep 120", 180)
        else {
            return;
        };
        let o = t.tde_in(&dir, &["nav", "--toggle", "--side", side]);
        assert!(o.status.success(), "{}", stderr(&o));
        let panes = t.panes_once(2);
        let toggled = panes
            .iter()
            .find(|p| p[0] != "%0")
            .expect("the toggled nav")[0]
            .clone();
        assert_eq!(nav_mark(&t, &toggled), "1");
        let o = t.tde_in(&dir, &["layout", "apply", "dev"]);
        assert!(o.status.success(), "{side}: {}", stderr(&o));
        let panes = t.panes_once(4);
        let nav = marked(&panes, "dev/nav");
        let ctx = marked(&panes, "dev/context");
        let bar = marked(&panes, "dev/status");
        assert_eq!((&nav[1][..], &nav[3][..]), ("0", "34"), "{side}: {panes:?}");
        assert_eq!(ctx[3], "42", "{side}: {panes:?}");
        assert_eq!(ctx[1], (180 - 42).to_string(), "{side}: {panes:?}");
        assert_eq!(
            (&bar[1][..], &bar[3][..], &bar[4][..]),
            ("0", "180", "1"),
            "{side}: {panes:?}"
        );
        assert_eq!(nav[4], ctx[4], "the bar runs under both: {panes:?}");
        if side == "left" {
            assert_eq!(nav[0], toggled, "the same pane: {panes:?}");
        } else {
            assert_ne!(nav[0], toggled, "replaced: {panes:?}");
        }
        assert_eq!(nav_mark(&t, &nav[0]), "", "one mark, the layout's");
        // Toggling now closes the one nav, and again opens it in the layout's slot.
        t.wait_for(&nav[0], "NOR");
        let o = t.tde_in(&dir, &["nav", "--toggle"]);
        assert!(o.status.success(), "{}", stderr(&o));
        t.panes_once(3);
        let o = t.tde_in(&dir, &["nav", "--toggle"]);
        assert!(o.status.success(), "{}", stderr(&o));
        let panes = t.panes_once(4);
        let nav = marked(&panes, "dev/nav");
        assert_eq!((&nav[1][..], &nav[3][..]), ("0", "34"), "{side}: {panes:?}");
        assert_eq!(nav_mark(&t, &nav[0]), "", "the layout's nav: {panes:?}");
    }
}

/// Story tde-context-toggle, review: a sidebar key on another tde bind's keys, or
/// on the nav's `prefix a b` back key, is refused.
#[test]
fn keys_export_refuses_a_sidebar_key_another_bind_holds() {
    let dir = scratch("ctx-export-clash");
    for (keys, why) in [
        ("a n", "another tde bind"),
        ("a d", "another tde bind"),
        ("a b", "back key"),
        ("C-s", "another tde bind"),
    ] {
        let p = dir.join("config.yaml");
        fs::write(&p, format!("keys:\n  context_toggle: [\"{keys}\"]\n")).expect("write");
        let o = tde(&[
            "--config",
            p.to_str().expect("utf-8"),
            "keys",
            "export",
            "tmux",
        ]);
        assert!(!o.status.success(), "{keys}: {}", stdout(&o));
        let err = stderr(&o);
        assert!(
            err.contains("keys.context_toggle") && err.contains(why),
            "{keys}: {err}"
        );
    }
}

/// What tmux says of `pane`'s `@tde-context` mark: empty when it is unset.
#[cfg(unix)]
fn context_mark(t: &PrivateTmux, pane: &str) -> String {
    let o = t.tmux_output(&["show-options", "-p", "-t", pane, "-v", "@tde-context"]);
    String::from_utf8_lossy(&o.stdout).trim().to_owned()
}

/// Story tde-context-toggle: `context --toggle` opens the sidebar 42 wide on the
/// right, marked as tde's own, and closes it again.
#[cfg(unix)]
#[test]
fn context_toggle_opens_and_closes_the_sidebar_on_the_right() {
    let dir = scratch("ctx-toggle");
    let Some(t) = PrivateTmux::start_sized("ctt", "sleep 120", 120) else {
        return;
    };
    let o = t.tde_in(&dir, &["context", "--toggle"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let panes = t.panes_once(2);
    let side = panes
        .iter()
        .find(|p| p[0] != "%0")
        .unwrap_or_else(|| panic!("{panes:?}"));
    assert_eq!((&side[1][..], &side[3][..]), ("78", "42"), "{panes:?}");
    assert_eq!(context_mark(&t, &side[0]), "1");
    let o = t.tde_in(&dir, &["context", "--toggle"]);
    assert!(o.status.success(), "{}", stderr(&o));
    t.panes_once(1);
}

/// Story tde-context-toggle: with dev applied, `context --toggle` closes dev's
/// sidebar rather than opening a second, and opens it again in dev's slot.
#[cfg(unix)]
#[test]
fn context_toggle_closes_and_reopens_a_layouts_sidebar() {
    let dir = scratch("ctx-toggle-layout");
    let Some(t) = PrivateTmux::start_sized("ctl", "sleep 120", 180) else {
        return;
    };
    let o = t.tde_in(&dir, &["layout", "apply", "dev"]);
    assert!(o.status.success(), "{}", stderr(&o));
    t.panes_once(4);
    let o = t.tde_in(&dir, &["context", "--toggle"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let panes = t.panes_once(3);
    assert!(
        panes
            .iter()
            .all(|p| p.get(5).map(String::as_str) != Some("dev/context")),
        "{panes:?}"
    );
    let o = t.tde_in(&dir, &["context", "--toggle"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let panes = t.panes_once(4);
    let nav = marked(&panes, "dev/nav");
    let ctx = marked(&panes, "dev/context");
    let bar = marked(&panes, "dev/status");
    assert_eq!(nav[3], "34", "{panes:?}");
    assert_eq!((&ctx[1][..], &ctx[3][..]), ("138", "42"), "{panes:?}");
    assert_eq!(
        (&bar[1][..], &bar[3][..], &bar[4][..]),
        ("0", "180", "1"),
        "the bar runs under both: {panes:?}"
    );
    assert_eq!(
        context_mark(&t, &ctx[0]),
        "",
        "the layout's, not a toggled one"
    );
}

/// Story tde-context-toggle: `layout apply dev` takes a sidebar `--toggle` opened
/// for its own: the same pane, re-marked, and one sidebar in the window.
#[cfg(unix)]
#[test]
fn layout_apply_takes_a_toggled_sidebar_for_its_own() {
    let dir = scratch("ctx-adopt");
    let Some(t) = PrivateTmux::start_sized("cta", "sleep 120", 180) else {
        return;
    };
    let o = t.tde_in(&dir, &["context", "--toggle"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let panes = t.panes_once(2);
    let toggled = panes
        .iter()
        .find(|p| p[0] != "%0")
        .expect("the toggled sidebar")[0]
        .clone();
    let o = t.tde_in(&dir, &["layout", "apply", "dev"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let panes = t.panes_once(4);
    let ctx = marked(&panes, "dev/context");
    assert_eq!(ctx[0], toggled, "the same pane: {panes:?}");
    assert_eq!((&ctx[1][..], &ctx[3][..]), ("138", "42"), "{panes:?}");
    assert_eq!(context_mark(&t, &ctx[0]), "", "one mark, the layout's");
}

/// Story tde-layout-apply-vs-toggle-nav, the layout first: with dev applied and its
/// nav closed, `nav --toggle` opens the nav in dev's slot, as `layout apply` would:
/// 34 on the left, the sidebar kept at 42 and the bar full width under both.
#[cfg(unix)]
#[test]
fn nav_toggle_opens_the_nav_in_the_layouts_slot() {
    let dir = scratch("nav-toggle-slot");
    let Some(t) = PrivateTmux::start_sized("nts", "sleep 120", 180) else {
        return;
    };
    let o = t.tde_in(&dir, &["layout", "apply", "dev"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let panes = t.panes_once(4);
    t.wait_for(&marked(&panes, "dev/nav")[0], "NOR");
    let o = t.tde_in(&dir, &["nav", "--toggle"]);
    assert!(o.status.success(), "{}", stderr(&o));
    t.panes_once(3);
    let o = t.tde_in(&dir, &["nav", "--toggle"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let panes = t.panes_once(4);
    let nav = marked(&panes, "dev/nav");
    let ctx = marked(&panes, "dev/context");
    let bar = marked(&panes, "dev/status");
    assert_eq!((&nav[1][..], &nav[3][..]), ("0", "34"), "{panes:?}");
    assert_eq!(ctx[3], "42", "not squeezed: {panes:?}");
    assert_eq!(
        (&bar[1][..], &bar[3][..], &bar[4][..]),
        ("0", "180", "1"),
        "not cut by the nav: {panes:?}"
    );
    assert_eq!(nav[4], ctx[4], "{panes:?}");
    assert_eq!(
        nav_mark(&t, &nav[0]),
        "",
        "the layout's nav, not a toggled one"
    );
}

/// Story tde-layout-apply-vs-toggle-nav: a layout with no nav keeps its sizes when
/// `nav --toggle` opens one beside it.
#[cfg(unix)]
#[test]
fn nav_toggle_beside_a_layout_without_a_nav_keeps_its_sizes() {
    let dir = scratch("nav-toggle-side");
    fs::write(
        dir.join("none.yaml"),
        "layouts:\n  side:\n    panes:\n      - {surface: context, side: right}\n",
    )
    .expect("write");
    let Some(t) = PrivateTmux::start_sized("ntw", "sleep 120", 180) else {
        return;
    };
    let o = t.tde_in(&dir, &["layout", "apply", "side"]);
    assert!(o.status.success(), "{}", stderr(&o));
    t.panes_once(2);
    let o = t.tde_in(&dir, &["nav", "--toggle"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let panes = t.panes_once(3);
    assert_eq!(marked(&panes, "side/context")[3], "42", "{panes:?}");
    let nav = panes
        .iter()
        .find(|p| p[1] == "0" && p.get(5).is_none_or(String::is_empty))
        .unwrap_or_else(|| panic!("no nav on the left: {panes:?}"));
    assert_eq!(nav[3], "34", "{panes:?}");
}

/// Story tde-layout-reopen-row-budget: at exactly 7 rows, dev's minimum, the nav
/// closed and applied again comes back, the bar opened again under it, with every
/// size kept.
#[cfg(unix)]
#[test]
fn layout_reopen_at_seven_rows_brings_the_nav_back() {
    let dir = scratch("layout-reopen-7");
    let Some(t) = PrivateTmux::start_sized("lr7", "sleep 120", 180) else {
        return;
    };
    t.tmux(&["resize-window", "-y", "7"]);
    let o = t.tde_in(&dir, &["layout", "apply", "dev"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let panes = t.panes_once(4);
    let old_bar = marked(&panes, "dev/status")[0].clone();
    t.tmux(&["kill-pane", "-t", &marked(&panes, "dev/nav")[0]]);
    t.panes_once(3);
    let o = t.tde_in(&dir, &["layout", "apply", "dev"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let panes = t.panes_once(4);
    let nav = marked(&panes, "dev/nav");
    let ctx = marked(&panes, "dev/context");
    let bar = marked(&panes, "dev/status");
    assert_ne!(bar[0], old_bar, "the bar was opened again: {panes:?}");
    assert_eq!((&nav[1][..], &nav[3][..]), ("0", "34"), "{panes:?}");
    assert_eq!(ctx[3], "42", "{panes:?}");
    assert_eq!(
        (&bar[1][..], &bar[2][..], &bar[3][..], &bar[4][..]),
        ("0", "6", "180", "1"),
        "{panes:?}"
    );
    assert_eq!((&nav[4][..], &ctx[4][..]), ("5", "5"), "{panes:?}");
}

/// Story tde-layout-reopen-row-budget: a bar of 4 rows at its layout's minimum, 10
/// rows, cannot be opened again while the old one is up: refused before any split,
/// and the panes there are left as they were.
#[cfg(unix)]
#[test]
fn layout_reopen_of_a_tall_bar_at_its_minimum_is_refused() {
    let dir = scratch("layout-reopen-tall");
    fs::write(
        dir.join("none.yaml"),
        "layouts:\n  t:\n    panes:\n      - {surface: nav, side: left}\n      \
         - {surface: status, side: bottom, size: 4}\n",
    )
    .expect("write");
    let Some(t) = PrivateTmux::start_sized("lrt", "sleep 120", 180) else {
        return;
    };
    t.tmux(&["resize-window", "-y", "10"]);
    let o = t.tde_in(&dir, &["layout", "apply", "t"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let panes = t.panes_once(3);
    t.tmux(&["kill-pane", "-t", &marked(&panes, "t/nav")[0]]);
    let before = t.panes_once(2);
    let o = t.tde_in(&dir, &["layout", "apply", "t"]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains(
            "the window is 180x10, and t needs at least 75x11 to open status again while \
             the old pane is still up: nothing opened"
        ),
        "{}",
        stderr(&o)
    );
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(t.panes_once(2), before, "untouched");
}

/// Review 1 of !46, nits 1 and 2: with dev applied and the window since shrunk
/// below its minimum, `nav --toggle` opens a nav of its own rather than failing.
/// Back at full width, `layout apply` takes that nav over and opens the bar again,
/// so it runs under the nav at the full width of the window.
#[cfg(unix)]
#[test]
fn a_toggle_in_a_shrunk_window_falls_back_and_apply_takes_it_over_later() {
    let dir = scratch("nav-toggle-shrunk");
    let Some(t) = PrivateTmux::start_sized("ntk", "sleep 120", 180) else {
        return;
    };
    let o = t.tde_in(&dir, &["layout", "apply", "dev"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let panes = t.panes_once(4);
    t.wait_for(&marked(&panes, "dev/nav")[0], "NOR");
    let o = t.tde_in(&dir, &["nav", "--toggle"]);
    assert!(o.status.success(), "{}", stderr(&o));
    t.panes_once(3);
    t.tmux(&["resize-window", "-x", "100"]);
    let o = t.tde_in(&dir, &["nav", "--toggle"]);
    assert!(o.status.success(), "falls back: {}", stderr(&o));
    let panes = t.panes_once(4);
    let toggled = panes
        .iter()
        .find(|p| p[1] == "0" && p.get(5).is_none_or(String::is_empty))
        .unwrap_or_else(|| panic!("no nav of its own on the left: {panes:?}"))[0]
        .clone();
    assert_eq!(nav_mark(&t, &toggled), "1");
    t.wait_for(&toggled, "NOR");
    t.tmux(&["resize-window", "-x", "180"]);
    let o = t.tde_in(&dir, &["layout", "apply", "dev"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let panes = t.panes_once(4);
    let nav = marked(&panes, "dev/nav");
    let ctx = marked(&panes, "dev/context");
    let bar = marked(&panes, "dev/status");
    assert_eq!(nav[0], toggled, "taken over: {panes:?}");
    assert_eq!((&nav[1][..], &nav[3][..]), ("0", "34"), "{panes:?}");
    assert_eq!(ctx[3], "42", "{panes:?}");
    assert_eq!(
        (&bar[1][..], &bar[3][..], &bar[4][..]),
        ("0", "180", "1"),
        "the bar runs under the nav again: {panes:?}"
    );
    assert_eq!(nav[4], ctx[4], "{panes:?}");
}

/// Story tde-command-line: a line run with --fake goes through the send guard. The
/// sample's `web` agent has moved on to another question by the time the guard reads
/// it again, so it is skipped and named, and nothing is sent to it.
#[test]
fn cmd_send_skips_a_target_that_moved_on_and_names_it() {
    let dir = scratch("cmd-send-guard");
    let o = tde_with(
        &dir.join("config.yaml"),
        &["cmd", "--fake", ":send @agents:blocked \"yes\""],
    );
    assert_eq!(o.status.code(), Some(1), "a skip is not a clean send");
    assert_eq!(
        stderr(&o).trim(),
        "sent to site-deploy, api-refactor · skipped web: it is asking something else now"
    );
    // The CLI verb the line maps to does the same.
    let o = tde_with(&dir.join("config.yaml"), &["send", "--fake", "web", "yes"]);
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(
        stderr(&o).trim(),
        "nothing sent · skipped web: it is asking something else now"
    );
    let o = tde_with(
        &dir.join("config.yaml"),
        &["send", "--fake", "@api-refactor", "go", "on"],
    );
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(stdout(&o).trim(), "sent to api-refactor");
}

#[test]
fn cmd_lines_that_do_not_read_say_why() {
    let dir = scratch("cmd-errors");
    let run = |line: &str| {
        let o = tde_with(&dir.join("config.yaml"), &["cmd", "--fake", line]);
        assert_eq!(o.status.code(), Some(1), "{line}");
        stderr(&o).trim().to_owned()
    };
    assert_eq!(run(":nope"), "unknown command :nope");
    assert!(
        run(":filter x").starts_with(":filter is not a tde cmd command (:send, :new"),
        "a portal verb names the line's own"
    );
    assert_eq!(run(":send @nobody hi"), "@nobody names nothing here");
    assert_eq!(run(":send \"open"), "a \" quote is not closed");
    // `:tmux` with sample data runs nothing, and shows the argv it would.
    let o = tde_with(
        &dir.join("config.yaml"),
        &["cmd", "--fake", ":tmux display-message \"a b\""],
    );
    assert!(o.status.success());
    assert_eq!(
        stdout(&o).trim(),
        "would run tmux with argv [\"display-message\", \"a b\"] (sample data)"
    );
}

/// `:tmux` outside tmux would reach the default tmux server, which is not the
/// line's: it is refused, and no `tmux` runs with the user's words.
#[test]
fn tmux_from_the_command_line_outside_tmux_is_refused_and_runs_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("cmd-tmux-outside");
    let bin_dir = dir.join("bin");
    std::fs::create_dir_all(&bin_dir).expect("bin dir");
    let log = dir.join("tmux.log");
    let stand_in = bin_dir.join("tmux");
    std::fs::write(
        &stand_in,
        format!("#!/bin/sh\necho \"$*\" >> '{}'\n", log.display()),
    )
    .expect("write stand-in");
    std::fs::set_permissions(&stand_in, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let path = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let run = |tmux: Option<&str>| {
        let mut cmd = bin();
        cmd.arg("--config")
            .arg(dir.join("config.yaml"))
            .args(["cmd", ":tmux display-message sentinel-word"])
            .env("PATH", &path)
            .env("HOME", &dir)
            .env("TDE_STATE_DIR", dir.join("state"))
            .env_remove("TDE_CONFIG")
            .env_remove("TMUX")
            .env_remove("REX_SESSION");
        if let Some(t) = tmux {
            cmd.env("TMUX", t);
        }
        cmd.output().expect("run tde")
    };
    let asked = || {
        std::fs::read_to_string(&log)
            .unwrap_or_default()
            .contains("sentinel-word")
    };
    let o = run(None);
    let said = format!("{}{}", stdout(&o), stderr(&o));
    assert!(said.contains("not inside tmux"), "{said}");
    assert!(!asked(), "tmux ran with the user's words");
    // Inside tmux it runs, as before.
    let _ = run(Some("/path/to/socket,1,0"));
    assert!(asked(), "inside tmux the stand-in is asked");
}

#[test]
fn the_verb_table_in_the_docs_is_what_tde_cmd_prints() {
    let o = tde(&["cmd", "--verbs"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let doc = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/command-line.md"
    ))
    .expect("docs/command-line.md");
    assert!(doc.contains(&stdout(&o)), "docs/command-line.md is stale");
}

/// `prefix :` (decision 22): the line is a one-line pane along the whole bottom of
/// the window, it grows as completion shows, and `Esc` closes it and its pane.
#[cfg(unix)]
#[test]
fn cmd_open_is_one_full_width_line_at_the_bottom_and_esc_leaves_no_trace() {
    let Some(server) = PrivateTmux::start_sized("cmd-open", "sleep 600", 120) else {
        return;
    };
    let dir = scratch("cmd-open");
    // The line's own pane runs tde: in the scratch home, never the user's.
    for (k, v) in [
        ("HOME", dir.display().to_string()),
        ("TDE_STATE_DIR", dir.join("state").display().to_string()),
        ("XDG_CONFIG_HOME", dir.join("config").display().to_string()),
    ] {
        server.tmux(&["set-environment", "-g", k, &v]);
    }
    server.tmux(&["set-option", "-g", "remain-on-exit", "on"]);
    let o = server.tde_in(&dir, &["cmd", "--open"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let panes = || -> Vec<String> {
        server
            .tmux(&[
                "list-panes",
                "-F",
                "#{pane_id} #{pane_width} #{pane_height} #{pane_at_bottom} #{@tde-cmd}",
            ])
            .lines()
            .map(str::to_owned)
            .collect()
    };
    let line = panes()
        .into_iter()
        .find(|p| p.ends_with(" 1"))
        .expect("a pane marked @tde-cmd");
    let id = line.split(' ').next().expect("id").to_owned();
    assert_eq!(line, format!("{id} 120 1 1 1"), "{:?}", panes());
    server.wait_for(&id, "tab complete");
    // A second `prefix :` focuses the line rather than opening another.
    let o = server.tde_in(&dir, &["cmd", "--open"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(panes().len(), 2, "{:?}", panes());
    // `:` lists the verbs: the pane grows, and the panes above give it the room.
    server.tmux(&["send-keys", "-t", &id, "-l", ":"]);
    server.wait_for(&id, "send text to a target");
    let tall = |want: &str| {
        for _ in 0..50 {
            let h = server.tmux(&["display-message", "-p", "-t", &id, "#{pane_height}"]);
            if h.trim() == want {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("the line never was {want} rows: {:?}", panes());
    };
    tall("10");
    // `Esc` closes it, and the pane goes with it even with remain-on-exit on.
    server.tmux(&["send-keys", "-t", &id, "Escape"]);
    for _ in 0..50 {
        if panes().len() == 1 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let left = panes();
    assert_eq!(left.len(), 1, "{left:?}");
    assert!(left[0].starts_with("%0 120 30 1"), "{left:?}");
}

/// `:tmux <cmd>` passes its words to tmux as argv: a quoted space and a `;` reach
/// tmux as one argument, never split by a shell or by tmux's own parser.
#[cfg(unix)]
#[test]
fn cmd_tmux_passes_its_words_through_as_argv() {
    let Some(server) = PrivateTmux::start_sized("cmd-tmux", "sleep 600", 120) else {
        return;
    };
    let dir = scratch("cmd-tmux");
    let o = server.tde_in(
        &dir,
        &[
            "cmd",
            ":tmux set-option -g @tde-cmd-test \"a b; kill-server\"",
        ],
    );
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(
        server
            .tmux(&["show-options", "-gv", "@tde-cmd-test"])
            .trim_end(),
        "a b; kill-server"
    );
}

/// `prefix :` is tde's in tmux: `--check` does not report tmux's own prompt on `:`,
/// which the export moves to `prefix M-:`, but does report a user's binding there.
#[test]
fn keys_check_takes_the_colon_from_tmux_but_reports_a_users_own() {
    let dir = scratch("keys-check-colon");
    let rc = dir.join("tmux.conf");
    fs::write(&rc, "bind-key : command-prompt\n").expect("write");
    let o = keys_check_rc(&dir, &rc);
    let out = stdout(&o);
    assert!(!out.contains("prefix :"), "{out}");
    assert!(!out.contains("tmux prompt"), "{out}");
    fs::write(
        &rc,
        "bind-key : display-message mine\nbind-key M-: choose-tree\n",
    )
    .expect("write");
    let o = keys_check_rc(&dir, &rc);
    let out = stdout(&o);
    assert_eq!(o.status.code(), Some(1), "{out}");
    assert!(
        out.lines().any(|l| l.contains("prefix :")
            && l.contains("tde cmd")
            && l.contains("collides with bind-key : display-message mine")),
        "{out}"
    );
    assert!(
        out.lines().any(|l| l.contains("prefix M-:")
            && l.contains("tmux prompt")
            && l.contains("choose-tree")),
        "{out}"
    );
    // The export's own lines are no collision.
    let o = tde_with(&dir.join("config.yaml"), &["keys", "export", "tmux"]);
    assert!(stdout(&o).contains("bind-key M-: command-prompt\n"));
    fs::write(&rc, stdout(&o)).expect("write");
    let o = keys_check_rc(&dir, &rc);
    assert!(stdout(&o).contains("no collisions"), "{}", stdout(&o));
}

/// `tde dash` resolves its lens and tab before it looks for a terminal: an unknown
/// one is an error that names the known ones, `work-item` is its own lens, and the
/// older `work-item-session` is still found by its full name.
#[test]
fn dash_checks_its_lens_and_tab_before_the_terminal() {
    let dir = scratch("dash-lens");
    let p = dir.join("config.yaml");
    fs::write(&p, "").expect("write");
    let cfg = p.to_str().expect("utf-8");
    let o = tde(&["--config", cfg, "dash", "--lens", "nope"]);
    assert!(!o.status.success());
    let err = stderr(&o);
    assert!(err.starts_with("tde dash: unknown lens `nope`"), "{err}");
    for name in ["work-item", "work-item-session", "host-project"] {
        assert!(err.contains(name), "{err}");
    }
    for lens in ["work-item", "work-item-session", "work_item"] {
        let o = tde(&["--config", cfg, "dash", "--lens", lens, "--fake"]);
        assert!(!o.status.success());
        assert!(
            stderr(&o).contains("needs a terminal"),
            "{lens}: {}",
            stderr(&o)
        );
    }
    let o = tde(&["--config", cfg, "dash", "--tab", "nope"]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("one of overview, review"),
        "{}",
        stderr(&o)
    );
    let o = tde(&["dash", "--help"]);
    assert!(stdout(&o).contains("--full"), "{}", stdout(&o));
    assert!(
        !stdout(&o).contains("--empty"),
        "a capture aid, not in --help"
    );
}

#[cfg(unix)]
fn dash_cmd(dir: &std::path::Path, args: &str) -> String {
    nav_cmd(dir, "").replace(" nav ", &format!(" dash {args} "))
}

/// The sample dashboard in a private tmux: three cards across at 180 columns with
/// the decision column, the focus moves with `l`, `]` opens the next tab, and `q`
/// closes it. At 80 columns it is the list.
#[cfg(unix)]
#[test]
fn dash_fake_draws_cards_and_answers_its_keys() {
    let dir = scratch("dash-fake");
    let Some(t) = PrivateTmux::start_sized("dash", &dash_cmd(&dir, "--fake"), 180) else {
        return;
    };
    // The column's frame is drawn before the snapshot: wait for its entries, and
    // for the quota, which is read on its own.
    t.wait_for("%0", "NEEDS YOU");
    let screen = t.wait_for("%0", "62%");
    // Nerd glyphs by default: the words and counts, not the marks.
    assert!(
        screen.contains("3 need you") && screen.contains("1 silent"),
        "{screen}"
    );
    assert!(
        screen.contains("quota") && screen.contains("62%"),
        "{screen}"
    );
    let first = screen
        .lines()
        .find(|l| l.contains("NEEDS A DECISION"))
        .unwrap_or_default();
    assert!(
        first.contains("api v2 routes") && first.contains("api: iOS build"),
        "{screen}"
    );
    assert!(
        screen.contains("│▌story · in-progress · size M"),
        "{screen}"
    );
    t.tmux(&["send-keys", "-t", "%0", "l"]);
    t.wait_for("%0", "│▌story · in-progress · size S");
    t.tmux(&["send-keys", "-t", "%0", "g", "t"]);
    t.wait_for("%0", "Review is not built yet");
    t.tmux(&["send-keys", "-t", "%0", "q"]);
    t.wait_for("%0", "CLOSED");
    drop(t);

    let Some(t) = PrivateTmux::start_sized("dashl", &dash_cmd(&dir, "--fake"), 80) else {
        return;
    };
    let screen = t.wait_for("%0", "api v2 routes");
    assert!(screen.contains("jk move"), "{screen}");
    assert!(screen.contains("╭─ tde · dashboard"), "{screen}");
    assert!(
        screen.contains("api v2 routes") && screen.contains("│▌"),
        "{screen}"
    );
    // One frame: the entries and the cards under headings, not a column.
    assert!(!screen.contains("─ NEEDS A DECISION"), "{screen}");
    assert!(screen.contains("│▌WORK ITEMS"), "{screen}");
    t.tmux(&["send-keys", "-t", "%0", "q"]);
    t.wait_for("%0", "CLOSED");
}

/// The dashboard draws its frame before the snapshot: the column, a spinner where
/// the cards go and in the summary; the cards, then the quota, as they arrive
/// (`--fake-delay`).
#[cfg(unix)]
#[test]
fn dash_draws_before_its_parts_arrive_and_fills_in() {
    let dir = scratch("dash-load");
    let Some(t) =
        PrivateTmux::start_sized("dashload", &dash_cmd(&dir, "--fake --fake-delay 2000"), 180)
    else {
        return;
    };
    let first = t.wait_for("%0", "reading the hosts");
    assert!(first.contains("NEEDS A DECISION"), "{first}");
    assert!(!first.contains("reading the agents"), "one name: {first}");
    assert!(!first.contains("62%"), "{first}");
    let screen = t.wait_for("%0", "│▌story · in-progress · size M");
    assert!(screen.contains("3 need you"), "{screen}");
    t.wait_for("%0", "62%");
}

/// `--empty` honours `--fake-delay` too: the frame first, then the empty state.
#[cfg(unix)]
#[test]
fn dash_empty_waits_for_its_fake_delay() {
    let dir = scratch("dash-empty-load");
    let Some(t) = PrivateTmux::start_sized(
        "dashempty",
        &dash_cmd(&dir, "--fake --empty --fake-delay 1500"),
        120,
    ) else {
        return;
    };
    let first = t.wait_for("%0", "reading the hosts");
    assert!(first.contains("tde · dashboard"), "{first}");
    t.wait_for("%0", "need you");
}

/// The decision column in a private tmux: Tab focuses it, the approver's choices
/// are read off its (sample) pane, `1` answers it after the fresh read, `]a` walks
/// the entries, `v` switches the view. `--full` at 50 columns puts what needs you
/// first.
#[cfg(unix)]
#[test]
fn dash_fake_answers_from_the_decision_column() {
    let dir = scratch("dash-answer");
    let Some(t) = PrivateTmux::start_sized("dasha", &dash_cmd(&dir, "--fake"), 180) else {
        return;
    };
    t.wait_for("%0", "NEEDS YOU");
    t.tmux(&["send-keys", "-t", "%0", "Tab"]);
    // Focused, with its choices read: the footer offers the digits.
    let screen = t.wait_for("%0", "1-3 answer");
    assert!(screen.contains("Allow Bash: rm -rf dist/"), "{screen}");
    assert!(screen.contains("1 Yes"), "{screen}");
    t.tmux(&["send-keys", "-t", "%0", "1"]);
    t.wait_for("%0", "sent claude in api-refactor: yes");
    // `]a` goes on to the next entry; `g` alone waits, `gt` switches the tab.
    t.tmux(&["send-keys", "-t", "%0", "]", "a"]);
    t.wait_for("%0", "▌  Which ADR number for this?");
    t.tmux(&["send-keys", "-t", "%0", "v"]);
    t.wait_for("%0", "╭─ tde · dashboard ─");
    t.tmux(&["send-keys", "-t", "%0", "g"]);
    t.wait_for("%0", "g …");
    t.tmux(&["send-keys", "-t", "%0", "t"]);
    t.wait_for("%0", "Review is not built yet");
    t.tmux(&["send-keys", "-t", "%0", "q"]);
    t.wait_for("%0", "CLOSED");
    drop(t);

    let Some(t) = PrivateTmux::start_sized("dashp", &dash_cmd(&dir, "--fake --full"), 50) else {
        return;
    };
    // Not the footer (`tap` is there while the hosts are still being read): the
    // entries, which come with the sample's first frame.
    let screen = t.wait_for("%0", "api v2 routes");
    let at = |n: &str| {
        screen
            .lines()
            .position(|l| l.contains(n))
            .unwrap_or_else(|| panic!("no {n}:\n{screen}"))
    };
    assert!(at("NEEDS YOU") < at("api v2 routes"), "{screen}");
    assert!(screen.lines().all(|l| l.chars().count() <= 50), "{screen}");
    t.tmux(&["send-keys", "-t", "%0", "q"]);
    t.wait_for("%0", "CLOSED");
}

/// Story tde-nav-live-noise, on a private tmux server and real git: a `dev` layout's
/// three marked panes are tde's own, an unmarked pane where tde nav ran by hand is
/// not, and a workmux-named session in a linked worktree lands under its main
/// checkout's project, shown without the icon.
#[cfg(unix)]
#[test]
fn a_snapshot_marks_tde_panes_and_links_a_worktree_session_to_its_repo() {
    let Some(b) = GitBox::new("link-sessions") else {
        return;
    };
    b.repo("api");
    b.worktree("api", "worktrees/api/api-lint", "fix/lint");
    let Some(t) = PrivateTmux::start_sized("link", "sleep 600", 120) else {
        return;
    };
    let main = b.path("api");
    let lint = b.path("worktrees/api/api-lint");
    let (main, lint) = (main.to_str().expect("utf-8"), lint.to_str().expect("utf-8"));
    t.tmux(&["new-session", "-d", "-s", "api", "-c", main, "sleep 600"]);
    let lint_name = "\u{f418} api-lint";
    t.tmux(&[
        "new-session",
        "-d",
        "-s",
        lint_name,
        "-c",
        lint,
        "sleep 600",
    ]);
    // A pane counts as tde's while it runs tde: tde itself, waiting in its date
    // picker for a key, stands in. Not `sleep` under the name `tde`: macOS names a
    // linked program after its target, kills a copy of a system binary, and names
    // a script after its shell.
    let cfg = b.path("tde.yaml");
    std::fs::write(&cfg, "").expect("config");
    let tde_cmd = format!(
        "{} --config {} date",
        sh_quote(env!("CARGO_BIN_EXE_tde")),
        sh_quote(&cfg.display().to_string())
    );
    let mut marked = Vec::new();
    for surface in ["nav", "context", "status", "respawned"] {
        let cmd = if surface == "respawned" {
            "sleep 600"
        } else {
            tde_cmd.as_str()
        };
        // The window has room for four panes: the respawned one gets its own.
        let how = if surface == "respawned" {
            "new-window"
        } else {
            "split-window"
        };
        let id = t.tmux(&[
            how,
            "-d",
            "-P",
            "-F",
            "#{pane_id}",
            "-t",
            "api:",
            "-c",
            main,
            cmd,
        ]);
        let id = id.trim().to_owned();
        t.tmux(&[
            "set-option",
            "-p",
            "-t",
            &id,
            "@tde-layout",
            &format!("dev/{surface}"),
        ]);
        marked.push(id);
    }
    let by_hand = t.tmux(&[
        "split-window",
        "-d",
        "-P",
        "-F",
        "#{pane_id}",
        "-t",
        "api:",
        "-c",
        main,
        "sleep 600",
    ]);
    let by_hand = by_hand.trim().to_owned();

    // A pane tmux just forked reports `tmux` until its program execs, and counts as
    // tde's until then: wait for each to run what it was given.
    for (id, want) in marked.iter().zip(["tde", "tde", "tde", "sleep"]) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while t
            .tmux(&["display-message", "-p", "-t", id, "#{pane_current_command}"])
            .trim()
            != want
        {
            assert!(
                std::time::Instant::now() < deadline,
                "{id} never ran {want}"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    let mut cmd = bin();
    cmd.args(["snapshot", "--json"])
        .env("TDE_CONFIG", b.path("config.yaml"))
        .env("TDE_STATE_DIR", b.path("state"))
        .env("TMUX", t.tmux_var());
    b.env(&mut cmd);
    let o = cmd.output().expect("run tde");
    assert!(o.status.success(), "{}", stderr(&o));
    let s: serde_json::Value = serde_json::from_slice(&o.stdout).expect("json");
    let items = s["items"].as_array().expect("items");
    let find = |id: &str| -> &serde_json::Value {
        items
            .iter()
            .find(|i| i["id"].as_str().is_some_and(|i| i.ends_with(id)))
            .unwrap_or_else(|| panic!("no {id} in {s}"))
    };
    for (id, surface) in marked.iter().zip(["nav", "context", "status"]) {
        assert_eq!(
            find(&format!("tmux/{id}"))["chrome"],
            format!("dev/{surface}")
        );
    }
    // Marked, but running something else: the user's pane.
    assert!(find(&format!("tmux/{}", marked[3])).get("chrome").is_none());
    assert!(find(&format!("tmux/{by_hand}")).get("chrome").is_none());

    let session = find(&format!("tmux/{lint_name}"));
    assert_eq!(session["name"], "api-lint");
    let wt = |path: &str| {
        format!(
            "worktree:{}:{path}",
            session["host"].as_str().expect("host")
        )
    };
    assert_eq!(session["parents"], serde_json::json!([wt(lint)]));
    assert_eq!(find("tmux/api")["parents"], serde_json::json!([wt(main)]));
    let lint_wt = find(&wt(lint));
    let main_wt = find(&wt(main));
    assert_eq!(lint_wt["parents"], main_wt["parents"], "one project");
    let project = lint_wt["parents"][0].as_str().expect("project");
    assert_eq!(find(project)["name"], "api");
}

/// A tmux server of its own for a tde that runs outside tmux: with no `$TMUX`,
/// tmux and tde find the server through `$TMUX_TMPDIR`, so that is pointed at a
/// scratch directory and the server's socket is checked to be inside it. The
/// user's own server, under the real `$TMUX_TMPDIR`, is never reached. Killed on
/// drop.
#[cfg(unix)]
struct ScratchTmux {
    tmpdir: PathBuf,
}

#[cfg(unix)]
impl ScratchTmux {
    fn start(name: &str, session: &str) -> Option<Self> {
        if spawn("tmux").arg("-V").output().is_err() {
            assert!(
                std::env::var_os("TDE_REQUIRE_TMUX").is_none(),
                "TDE_REQUIRE_TMUX is set but tmux is not on PATH"
            );
            eprintln!("skipping: tmux is not on PATH");
            return None;
        }
        // Short: a Unix socket path is limited to about 100 bytes.
        let tmpdir = scratch(name);
        let server = Self { tmpdir };
        let ok = server
            .tmux()
            .args(["-f", "/dev/null", "new-session", "-d", "-s", session])
            .arg("sleep 600")
            .status()
            .expect("tmux")
            .success();
        assert!(ok, "scratch tmux server");
        let o = server
            .tmux()
            .args(["display-message", "-p", "#{socket_path}"])
            .output()
            .expect("tmux");
        let socket = PathBuf::from(String::from_utf8_lossy(&o.stdout).trim());
        assert!(
            o.status.success() && socket.is_absolute() && socket.starts_with(&server.tmpdir),
            "refusing: the scratch tmux server's socket {socket:?} is not under {:?}",
            server.tmpdir
        );
        Some(server)
    }

    /// tmux on this server only.
    fn tmux(&self) -> Command {
        let mut c = spawn("tmux");
        c.env("TMUX_TMPDIR", &self.tmpdir);
        c
    }

    /// tde outside tmux, on this server only, with `config`, and no terminal: its
    /// standard input, output and error are not a tty.
    fn tde(&self, config: &std::path::Path, args: &[&str]) -> Output {
        let mut cmd = bin();
        cmd.arg("--config")
            .arg(config)
            .args(args)
            .env("TMUX_TMPDIR", &self.tmpdir)
            .env("TDE_STATE_DIR", self.tmpdir.join("state"))
            .env_remove("TDE_CONFIG")
            .stdin(std::process::Stdio::null());
        cmd.output().expect("run tde")
    }
}

#[cfg(unix)]
impl Drop for ScratchTmux {
    fn drop(&mut self) {
        let _ = self.tmux().arg("kill-server").status();
    }
}

#[cfg(unix)]
#[test]
fn switch_outside_tmux_from_a_script_prints_the_attach_command_and_fails() {
    let Some(server) = ScratchTmux::start("sw-out", "api") else {
        return;
    };
    let config = server.tmpdir.join("config.yaml");
    fs::write(&config, "default_mux: tmux\n").expect("write config");
    let o = server.tde(&config, &["switch", "@sessions:api"]);
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    // The command alone on standard output, for the script; why on standard error.
    // The session is aimed at by tmux's own `$N` id, which a rename cannot move.
    let id = server
        .tmux()
        .args(["display-message", "-p", "-t", "=api:", "#{session_id}"])
        .output()
        .expect("tmux");
    let id = String::from_utf8_lossy(&id.stdout).trim().to_owned();
    assert!(id.starts_with('$'), "{id}");
    assert_eq!(stdout(&o), format!("tmux attach-session -t '{id}'\n"));
    assert!(stderr(&o).contains("to attach, run"), "{}", stderr(&o));
    // Nothing attached: the server still has no client.
    let clients = server
        .tmux()
        .args(["list-clients", "-F", "#{client_name}"])
        .output()
        .expect("tmux");
    assert!(clients.stdout.is_empty(), "{clients:?}");
}

/// The float's follower takes no client: `--client` is for `--toggle` and `--back`,
/// and given with `--follow` it is refused, never ignored.
#[test]
fn nav_follow_refuses_a_client() {
    let dir = scratch("nav-follow-client");
    let cfg = dir.join("config.yaml");
    let c = cfg.to_str().expect("utf-8 path");
    fs::write(&cfg, "default_mux: none\n").expect("write");
    let o = tde(&[
        "--config",
        c,
        "nav",
        "--follow",
        "/path/to/order.json",
        "--client",
        "my-client",
    ]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("cannot be used with"), "{}", stderr(&o));
}

#[test]
fn link_ties_a_checkout_to_a_work_item_from_any_directory_in_it() {
    let Some(b) = GitBox::new("link") else { return };
    b.repo("api");
    fs::create_dir_all(b.path("api/src")).expect("mkdir");
    let run = |dir: &str, args: &[&str]| {
        let mut all: Vec<&str> = args.to_vec();
        let d = b.path(dir);
        all.extend(["--dir", d.to_str().expect("utf-8")]);
        b.tde(&all)
    };
    let ok = |dir: &str, args: &[&str]| {
        let o = run(dir, args);
        assert!(o.status.success(), "tde {args:?}: {}", stderr(&o));
        stdout(&o)
    };
    assert!(ok("api", &["link"]).ends_with(": no link\n"));
    assert!(ok("api/src", &["link", "API-142"]).ends_with(": linked to API-142\n"));
    // The checkout's top directory holds it: every pane in the repo shares it.
    assert!(ok("api", &["link"]).ends_with(": linked to API-142\n"));
    assert!(ok("api", &["link", "API-150"]).ends_with(": linked to API-150\n"));
    assert!(ok("api/src", &["unlink"]).ends_with(": unlinked\n"));
    assert!(ok("api", &["unlink"]).ends_with(": no link to remove\n"));
    let bad = run("api", &["link", "not an id"]);
    assert!(!bad.status.success(), "a ticket id is checked");
    // Not under the box: the box is in this repo's `target/`.
    let plain = std::env::temp_dir().join(format!("tde-link-plain-{}", std::process::id()));
    fs::create_dir_all(&plain).expect("mkdir");
    let outside = b.tde(&["link", "API-1", "--dir", plain.to_str().expect("utf-8")]);
    let _ = fs::remove_dir_all(&plain);
    assert!(!outside.status.success());
    assert!(
        stderr(&outside).contains("not in a git checkout"),
        "{}",
        stderr(&outside)
    );
}

/// `tde observe --print` writes the command for the first source and opens
/// nothing: logs first, `--metrics` for metrics (story tde-observe).
#[test]
fn observe_print_writes_the_command_only() {
    let dir = scratch("observe-print");
    let config = dir.join("config.yaml");
    let o = tde_with(
        &config,
        &["observe", "--fake", "--host", "my-host", "api", "--print"],
    );
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(
        stdout(&o),
        "ssh -- my-host 'journalctl -u api.service -f -o json' \
         | jq -c '{t: .__REALTIME_TIMESTAMP, m: .MESSAGE}' | lnav\n"
    );
    // The others are listed on stderr, numbered for --source.
    assert!(
        stderr(&o).contains("6 sources; printed the first")
            && stderr(&o).contains("   3  logs traefik access log api.* hosts"),
        "{}",
        stderr(&o)
    );
    let o = tde_with(
        &config,
        &[
            "observe", "--fake", "--host", "my-host", "api", "--print", "--source", "coolify",
        ],
    );
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(
        stdout(&o),
        "ssh -- my-host 'docker logs -f --tail 500 -- api-app' 2>&1 | lnav\n"
    );
    assert_eq!(stderr(&o), "");
    let o = tde_with(
        &config,
        &[
            "observe", "--fake", "--host", "my-host", "api", "--print", "--source", "9",
        ],
    );
    assert!(!o.status.success());
    assert_eq!(stdout(&o), "");
    assert!(stderr(&o).contains("there are 6 sources"), "{}", stderr(&o));
    let o = tde_with(
        &config,
        &[
            "observe",
            "--fake",
            "--host",
            "my-host",
            "api",
            "--metrics",
            "--print",
        ],
    );
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).ends_with("| vd -f jsonl\n"), "{}", stdout(&o));
    assert!(stdout(&o).contains("/api/v1/allmetrics"), "{}", stdout(&o));
    assert!(!config.exists(), "observe never writes the config");
}

/// The SurfEmpty states, as `--print` says them: a down host, and a target no
/// adapter knows. Both exit 1 and print no command.
#[test]
fn observe_print_says_why_there_is_no_source() {
    let dir = scratch("observe-empty");
    let config = dir.join("config.yaml");
    let o = tde_with(
        &config,
        &[
            "observe", "--fake", "--down", "--fresh", "--host", "my-host", "api", "--print",
        ],
    );
    assert!(!o.status.success());
    assert_eq!(stdout(&o), "");
    assert!(
        stderr(&o).contains("my-host is down: ssh:"),
        "{}",
        stderr(&o)
    );
    assert!(
        stderr(&o).contains("there is no earlier list of them"),
        "{}",
        stderr(&o)
    );
    // Without --fresh the sample's last list, from 2h ago, stands in.
    let o = tde_with(
        &config,
        &[
            "observe", "--fake", "--down", "--host", "my-host", "api", "--print",
        ],
    );
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(
        stdout(&o).starts_with("ssh -- my-host 'journalctl -u api.service"),
        "{}",
        stdout(&o)
    );
    assert!(
        stderr(&o).contains("my-host is down (ssh: connect to host my-host port 22: No route to host); printing from the last list, 2h ago"),
        "{}",
        stderr(&o)
    );

    let o = tde_with(
        &config,
        &["observe", "--fake", "--host", "my-host", "thing", "--print"],
    );
    assert!(!o.status.success());
    assert_eq!(stdout(&o), "");
    assert!(
        stderr(&o).contains("No sources for \"thing\"")
            && stderr(&o).contains("(journald, docker, coolify)"),
        "{}",
        stderr(&o)
    );
}

/// `tde observe` with no target asks for one on a terminal (`prefix a o` runs it
/// bare); with `--print`, or off a terminal, there is no one to ask.
#[test]
fn observe_without_a_target_needs_a_terminal_to_ask() {
    let dir = scratch("observe-no-target");
    let config = dir.join("config.yaml");
    for args in [
        &["observe", "--fake", "--print"][..],
        &["observe", "--fake"][..],
    ] {
        let o = tde_with(&config, args);
        assert!(!o.status.success(), "{args:?}");
        assert_eq!(stdout(&o), "");
        assert!(stderr(&o).contains("give a TARGET"), "{}", stderr(&o));
    }
}

/// `observe.sources` from the config is offered beside the adapters' sources, with
/// the target and host filled in quoted; a down host still prints it.
#[test]
fn observe_print_uses_the_config_sources() {
    let dir = scratch("observe-config");
    let config = dir.join("config.yaml");
    fs::write(
        &config,
        "observe:\n  sources:\n    - name: app log\n      targets: [api]\n      \
         command: ssh {host} tail -F /var/log/{target}.log | lnav\n",
    )
    .expect("write config");
    // The sample host down: only the config's source is left, and it needs none.
    let down = [
        "observe", "--fake", "--down", "--host", "my-host", "api", "--print",
    ];
    let o = tde_with(&config, &down);
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(stdout(&o), "ssh my-host tail -F /var/log/api.log | lnav\n");
    assert!(stderr(&o).contains("my-host is down"), "{}", stderr(&o));
    // Not offered for a target it does not list.
    let o = tde_with(
        &config,
        &[
            "observe", "--fake", "--down", "--host", "my-host", "web", "--print",
        ],
    );
    assert!(!o.status.success());
    assert!(stderr(&o).contains("my-host is down"), "{}", stderr(&o));
}

/// `observe.providers` adds hosted providers' rows, kept to `--env`, with
/// `--project` over the config's: commands for this machine, never through ssh,
/// and no key in them. A bad provider is a config error naming it.
#[test]
fn observe_print_writes_the_providers_commands() {
    let dir = scratch("observe-providers");
    let config = dir.join("config.yaml");
    fs::write(
        &config,
        "observe:\n  providers:\n\
         \x20   - name: aws-prod\n      kind: cloudwatch\n      env: prod\n\
         \x20     service: /ecs/{target}-{env}\n      region: us-east-1\n\
         \x20   - name: gcp-staging\n      kind: gcp\n      env: staging\n\
         \x20     project: my-project\n\
         \x20   - name: dd\n      kind: datadog\n      env: staging\n\
         \x20 envs:\n    prod:\n      profile: prod\n",
    )
    .expect("write config");
    let print = |extra: &[&str]| {
        let mut args = vec![
            "observe", "--fake", "--down", "--fresh", "--host", "my-host", "api", "--print",
        ];
        args.extend(extra);
        tde_with(&config, &args)
    };
    let o = print(&["--env", "prod"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(
        stdout(&o),
        "aws logs tail --follow --since 10m --format short --profile prod --region us-east-1 -- /ecs/api-prod | lnav\n"
    );
    let o = print(&["--env", "staging", "--project", "other-project"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(
        stdout(&o).starts_with("gcloud beta logging tail ")
            && stdout(&o).contains("--project=other-project"),
        "{}",
        stdout(&o)
    );
    let o = print(&["--env", "staging", "--source", "datadog"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(
        stdout(&o).contains("\"$DD_API_KEY\"") && !stdout(&o).contains("ssh"),
        "{}",
        stdout(&o)
    );
    let o = print(&["--env", "prod;id"]);
    assert!(!o.status.success());
    // A provider that reads a key its kind does not: an error naming it.
    fs::write(
        &config,
        "observe:\n  providers:\n    - name: aws\n      kind: cloudwatch\n      index: x\n",
    )
    .expect("write config");
    let o = tde_with(&config, &["observe", "--fake", "api", "--print"]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("observe.providers[aws]: cloudwatch does not read `index`"),
        "{}",
        stderr(&o)
    );
}

/// A target or host that ssh or a shell would misread is refused before anything
/// runs; without a terminal the picker says so and points at `--print`.
#[test]
fn observe_refuses_options_and_needs_a_terminal() {
    let dir = scratch("observe-refuse");
    let config = dir.join("config.yaml");
    let o = tde_with(
        &config,
        &["observe", "--fake", "--host=-oProxyCommand=x", "api"],
    );
    assert!(!o.status.success());
    assert!(stderr(&o).contains("starts with `-`"), "{}", stderr(&o));
    let o = tde_with(&config, &["observe", "--fake", "api;reboot", "--print"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("use letters, digits"), "{}", stderr(&o));
    let o = tde_with(&config, &["observe", "--fake", "api"]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("--print prints the command"),
        "{}",
        stderr(&o)
    );
}

/// The last list end to end, through a stand-in `ssh` that runs the probe here
/// with stand-in `systemctl` and `docker`, then fails: the first run keeps the
/// names it found in the state directory, the second shows them for the down host,
/// and `--fresh` forgets them. No real host is asked.
#[cfg(unix)]
#[test]
fn observe_keeps_a_down_host_s_last_list_and_fresh_forgets_it() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = scratch("observe-last");
    let bin_dir = dir.join("bin");
    fs::create_dir_all(&bin_dir).expect("bin");
    let stub = |name: &str, body: &str| {
        let p = bin_dir.join(name);
        fs::write(&p, format!("#!/bin/sh\n{body}\n")).expect("stub");
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).expect("chmod");
    };
    // ssh: up while the flag file is there, else the host is down.
    let up = dir.join("up");
    stub(
        "ssh",
        &format!(
            "[ -e {} ] || {{ echo 'ssh: connect to host my-host port 22: No route to host' >&2; exit 255; }}\n\
             while [ \"$1\" != -- ]; do shift; done\nshift 2\nexec sh -c \"$*\"",
            up.display()
        ),
    );
    stub(
        "systemctl",
        r#"[ "$1" = --user ] || echo "api.service loaded active running API""#,
    );
    stub("docker", "exit 0");
    let state = dir.join("state");
    let path = format!("{}:/usr/bin:/bin", bin_dir.display());
    let run = |extra: &[&str]| {
        let mut cmd = bin();
        cmd.arg("--config")
            .arg(dir.join("config.yaml"))
            .args(["observe", "--host", "my-host", "api", "--print"])
            .args(extra)
            .env_remove("TDE_CONFIG")
            .env("TDE_STATE_DIR", &state)
            .env("PATH", &path);
        cmd.output().expect("run tde")
    };
    fs::write(&up, "").expect("up");
    let o = run(&[]);
    assert!(o.status.success(), "{}", stderr(&o));
    let first = stdout(&o);
    assert!(
        first.starts_with("ssh -- my-host 'journalctl -u api.service"),
        "{first}"
    );
    let kept: Vec<_> = fs::read_dir(state.join("observe"))
        .expect("observe dir")
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(kept, ["my-host.json"]);
    let text = fs::read_to_string(state.join("observe/my-host.json")).expect("kept");
    assert!(
        text.contains("api.service") && !text.contains("journalctl"),
        "{text}"
    );

    fs::remove_file(&up).expect("down");
    let o = run(&[]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(stdout(&o), first, "the last list's command");
    assert!(
        stderr(&o).contains("my-host is down (ssh: connect to host my-host port 22: No route to host); printing from the last list, just now"),
        "{}",
        stderr(&o)
    );
    let o = run(&["--fresh"]);
    assert!(!o.status.success());
    assert_eq!(stdout(&o), "");
    assert!(
        stderr(&o).contains("there is no earlier list of them"),
        "{}",
        stderr(&o)
    );
    assert!(!state.join("observe/my-host.json").exists(), "forgotten");

    // A list that cannot be read is said, not taken for none.
    fs::write(state.join("observe/my-host.json"), "{ nope").expect("corrupt");
    let o = run(&[]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("the last list could not be read"),
        "{}",
        stderr(&o)
    );
    assert!(!stderr(&o).contains("no earlier list"), "{}", stderr(&o));
}

/// A config with three actions, in a scratch directory: lazygit for any checkout,
/// review for a GitHub one with a change, notes for a file.
fn actions_config(name: &str) -> PathBuf {
    let dir = scratch(name);
    let path = dir.join("config.yaml");
    fs::write(
        &path,
        "actions:\n\
         \x20 - name: lazygit\n\
         \x20   run: lazygit -p {worktree}\n\
         \x20   when: {in: repo}\n\
         \x20   key: g\n\
         \x20 - name: review\n\
         \x20   run: tuicr {mr} --branch {branch}\n\
         \x20   when: {remote: [github]}\n\
         \x20   open: split\n\
         \x20 - name: notes\n\
         \x20   run: nvim {file}\n",
    )
    .expect("write config");
    path
}

fn run_with(config: &Path, args: &[&str]) -> Output {
    let mut all = vec!["--config", config.to_str().expect("utf-8 path"), "run"];
    all.extend_from_slice(args);
    tde(&all)
}

#[test]
fn tde_run_lists_each_action_and_whether_it_applies() {
    let config = actions_config("run-list");
    let o = run_with(&config, &["--fake", "--target", "web"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    assert!(out.starts_with("actions for web:\n"), "{out}");
    assert!(
        out.contains("lazygit  applies · popup · lazygit -p {worktree}"),
        "{out}"
    );
    assert!(out.contains("review   applies · split"), "{out}");
    assert!(
        out.contains("notes    hidden · {file} has no value here"),
        "{out}"
    );
    // An empty --set is no value: the list says so, as running it would.
    let o = run_with(&config, &["--fake", "--target", "web", "--set", "mr="]);
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    assert!(
        out.contains("review   hidden · {mr} has no value here"),
        "{out}"
    );
}

#[test]
fn tde_run_prints_every_value_quoted() {
    let config = actions_config("run-print");
    let o = run_with(&config, &["review", "--fake", "--target", "web", "--print"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(
        stdout(&o),
        "TDE_BRANCH='feat/login'; TDE_MR='12'; export TDE_BRANCH TDE_MR;\n\
         tuicr '12' --branch 'feat/login'\n"
    );
    // A hostile value stays one quoted word.
    let o = run_with(
        &config,
        &["notes", "--fake", "--set", "file=a'b; $(x) `y`", "--print"],
    );
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(
        stdout(&o),
        "TDE_FILE='a'\\''b; $(x) `y`'; export TDE_FILE;\nnvim 'a'\\''b; $(x) `y`'\n"
    );
}

#[test]
fn tde_run_with_a_variable_missing_runs_nothing_and_fails() {
    let config = actions_config("run-missing");
    // The pane has no change: review is hidden, never run with an empty {mr}.
    let o = run_with(&config, &["review", "--fake"]);
    assert!(!o.status.success());
    assert!(o.stdout.is_empty(), "{}", stdout(&o));
    assert!(
        stderr(&o).contains("tde run review: not for the pane you are in: {mr} has no value here"),
        "{}",
        stderr(&o)
    );
    // An empty --set is missing too.
    let o = run_with(&config, &["notes", "--fake", "--set", "file=", "--print"]);
    assert!(!o.status.success());
    assert!(o.stdout.is_empty(), "{}", stdout(&o));
}

#[test]
fn tde_run_opens_through_the_multiplexer_where_open_says() {
    let config = actions_config("run-open");
    let o = run_with(&config, &["review", "--fake", "--target", "web"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(
        stdout(&o),
        "open split review in /path/to/src/web: \
         TDE_BRANCH='feat/login'; TDE_MR='12'; export TDE_BRANCH TDE_MR;\n\
         tuicr '12' --branch 'feat/login' (sample data: nothing opened)\n"
    );
}

#[test]
fn tde_run_names_an_unknown_action_and_the_known_ones() {
    let config = actions_config("run-unknown");
    let o = run_with(&config, &["nosuch", "--fake"]);
    assert!(!o.status.success());
    assert_eq!(
        stderr(&o),
        "tde run: no action named \"nosuch\" (there are: lazygit, review, notes)\n"
    );
}

#[test]
fn an_action_key_is_bound_after_prefix_a_x() {
    let config = actions_config("run-keys");
    let o = tde(&[
        "--config",
        config.to_str().expect("utf-8"),
        "keys",
        "export",
        "tmux",
    ]);
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    // `x` opens the which-key over the actions' keys, then their table.
    assert!(
        out.lines().any(|l| l.starts_with("bind-key -T tde-nav x ")
            && l.contains("tde keys --which-key --actions")
            && l.contains("switch-client -T tde-actions")),
        "{out}"
    );
    assert!(
        out.contains(
            "bind-key -T tde-actions g run-shell -b \"tde run lazygit --target '#{pane_id}'\"\n"
        ),
        "{out}"
    );
}

#[test]
fn action_keys_in_every_scope_are_exported_listed_and_checked() {
    let dir = scratch("action-keys-scopes");
    fs::write(
        dir.join("tmux.conf"),
        "# fixture\nbind-key -n M-g display-popup lazygit\n",
    )
    .expect("write");
    let p = dir.join("config.yaml");
    fs::write(
        &p,
        "keys:\n  tmux: tmux.conf\n  global: {r: review}\n  root: {M-g: lazygit}\n  nav: {G: lazygit}\n\
         actions:\n  - name: lazygit\n    run: lazygit\n    bind: [{key: M-l, scope: context}]\n  \
         - name: review\n    run: tuicr\n    menu: [nav]\n",
    )
    .expect("write");
    let o = tde_with(&p, &["keys", "export", "tmux"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    assert!(
        out.contains(
            "bind-key -T tde-actions r run-shell -b \"tde run review --target '#{pane_id}'\"\n"
        ),
        "keys.global is after prefix a x: {out}"
    );
    assert!(
        out.contains("bind-key -n M-g run-shell -b \"tde run lazygit --target '#{pane_id}'\"\n"),
        "keys.root has no prefix: {out}"
    );
    assert!(out.contains("tde keys --which-key --actions"), "{out}");
    let o = tde_with(&p, &["keys", "export", "rex"]);
    let out = stdout(&o);
    assert!(
        out.contains("rex.bind(\"alt+g\", \"tde_run_lazygit\")"),
        "{out}"
    );
    assert!(out.contains(">a>x>r\", \"tde_run_review\")"), "{out}");

    let o = tde_with(&p, &["keys"]);
    let out = stdout(&o);
    assert!(
        out.contains("a x r") && out.contains("tde run review"),
        "{out}"
    );
    assert!(
        out.lines()
            .any(|l| l.starts_with("lazygit") && l.contains("M-g") && l.contains("no prefix")),
        "{out}"
    );
    assert!(
        out.lines()
            .any(|l| l.starts_with("lazygit") && l.contains("the nav (keys.nav.G)")),
        "{out}"
    );
    assert!(
        out.lines()
            .any(|l| l.starts_with("review") && l.contains("menus.nav")),
        "{out}"
    );

    let o = tde_with(&p, &["keys", "--check"]);
    assert_eq!(o.status.code(), Some(1), "{}", stdout(&o));
    let out = stdout(&o);
    assert!(
        out.lines().any(|l| l.contains("M-g")
            && l.contains("keys.root.M-g")
            && l.contains("display-popup lazygit (")
            && l.contains("tmux.conf:2)")),
        "{out}"
    );
}

/// Keys tmux reads as syntax, after a modifier and alone, load into a scratch tmux
/// server as the keys they are: `M-;` once failed with `unknown key: M-`.
#[cfg(unix)]
#[test]
fn action_keys_tmux_reads_as_syntax_load_into_tmux() {
    let dir = scratch("action-keys-syntax");
    let p = dir.join("config.yaml");
    let root = [
        "M-;", "M-\"", "M-'", "M-#", "M-$", "M-~", "M-{", "M-}", "M-\\", "C-#",
    ];
    let mut yaml = String::from("keys:\n  root:\n");
    for k in root {
        yaml.push_str(&format!("    '{}': lazygit\n", k.replace('\'', "''")));
    }
    yaml.push_str("  global: {';': lazygit, '\"': lazygit}\n");
    yaml.push_str("actions:\n  - name: lazygit\n    run: lazygit\n");
    fs::write(&p, yaml).expect("write");
    let o = tde_with(&p, &["keys", "export", "tmux"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let keys = dir.join("keys.conf");
    fs::write(&keys, stdout(&o)).expect("write");
    let Some(t) = PrivateTmux::start("action-syntax", "sleep 30") else {
        return;
    };
    t.tmux(&["source-file", keys.to_str().expect("utf-8")]);
    let bound = t.tmux(&["list-keys", "-T", "root"]);
    let runs = bound
        .lines()
        .filter(|l| l.contains("tde run lazygit"))
        .count();
    assert_eq!(runs, root.len(), "{bound}");
    let table = t.tmux(&["list-keys", "-T", "tde-actions"]);
    assert_eq!(
        table
            .lines()
            .filter(|l| l.contains("tde run lazygit"))
            .count(),
        2,
        "{table}"
    );
}

/// A `bind:` on a key a surface binds is refused when the config loads, so `tde
/// run` refuses it as the nav would, with the file, line and column.
#[test]
fn tde_run_refuses_a_bind_on_a_surface_key_with_its_line_and_column() {
    let dir = scratch("run-bind-override");
    let p = dir.join("config.yaml");
    fs::write(
        &p,
        "actions:\n  - name: lazygit\n    run: lazygit\n    bind: [{key: o, scope: nav}]\n",
    )
    .expect("write");
    let o = run_with(&p, &["lazygit", "--fake", "--print"]);
    assert!(!o.status.success(), "{}", stdout(&o));
    let err = stderr(&o);
    assert!(
        err.contains("config.yaml:4:12: actions[lazygit].bind[0]: o is the nav's nav:go"),
        "{err}"
    );
}

/// `tde keys --which-key --fake --actions` with no `--config` reads sample actions,
/// never the default config file: a broken one there is not even read.
#[test]
fn the_fake_actions_which_key_never_reads_the_default_config() {
    let dir = scratch("which-key-fake-actions");
    let conf = dir.join("config").join("tde");
    fs::create_dir_all(&conf).expect("dir");
    fs::write(conf.join("config.yaml"), "not_a_key: [\n").expect("write");
    let run = |args: &[&str]| {
        bin()
            .args(args)
            .env_remove("TDE_CONFIG")
            .env("HOME", &dir)
            .env("XDG_CONFIG_HOME", dir.join("config"))
            .output()
            .expect("run tde")
    };
    for args in [
        &["keys", "--which-key", "--fake", "--actions"][..],
        &["keys", "--which-key", "--fake"][..],
    ] {
        let o = run(args);
        let err = stderr(&o);
        // Off a terminal it stops there, after the actions are known: a sample
        // action has a key, so it never says there is none.
        assert!(err.contains("needs a terminal"), "{args:?}: {err}");
        assert!(!err.contains("config.yaml"), "{args:?}: {err}");
    }
    // Without --fake the default config is read, and its error shows.
    let o = run(&["keys", "--which-key", "--actions"]);
    assert!(stderr(&o).contains("config.yaml"), "{}", stderr(&o));
}

#[test]
fn a_bind_on_a_tde_key_is_refused_unless_it_overrides() {
    let dir = scratch("action-bind-override");
    let p = dir.join("config.yaml");
    let write = |extra: &str| {
        fs::write(
            &p,
            format!(
                "actions:\n  - name: lazygit\n    run: lazygit\n    bind: [{{key: x, scope: nav{extra}}}]\n"
            ),
        )
        .expect("write");
    };
    write("");
    let o = tde_with(&p, &["keys", "export", "tmux"]);
    assert!(!o.status.success());
    let err = stderr(&o);
    assert!(
        err.contains("actions[lazygit].bind[0]: x is the nav's nav:close")
            && err.contains("override: true"),
        "{err}"
    );
    write(", override: true");
    let o = tde_with(&p, &["keys", "export", "tmux"]);
    assert!(o.status.success(), "{}", stderr(&o));
    // An unknown name names its line and column.
    fs::write(&p, "keys:\n  global:\n    g: nosuch\n").expect("write");
    let o = tde_with(&p, &["keys"]);
    assert!(!o.status.success());
    let err = stderr(&o);
    assert!(
        err.contains("config.yaml:3:8: keys.global.g: no action named \"nosuch\""),
        "{err}"
    );
}

#[test]
fn hook_tde_writes_an_event_an_action_can_be_on_and_refuses_others() {
    let dir = scratch("hook-tde-notice");
    let state = dir.to_str().expect("utf-8");
    let o = tde_piped(
        &["hook", "tde", "pipeline.failed"],
        "",
        &[("TDE_STATE_DIR", state), ("TMUX_PANE", "%4")],
    );
    assert!(o.status.success(), "{}", stderr(&o));
    let log = read_events(&dir);
    assert!(
        log.contains(r#""type":"notice","event":"pipeline.failed""#),
        "{log}"
    );
    assert!(log.contains(r#""tmux":"%4""#), "{log}");
    let o = tde_piped(
        &["hook", "tde", "pipeline.fail"],
        "",
        &[("TDE_STATE_DIR", state)],
    );
    assert_eq!(o.status.code(), Some(2), "a typo is seen");
    assert!(stderr(&o).contains("mr.opened, pipeline.failed, plan.changed"));
    assert_eq!(read_events(&dir).lines().count(), 1);
}

/// A config with an action on `agent.done`, for the sample's finished agent.
fn suggest_config(name: &str) -> PathBuf {
    let dir = scratch(name);
    let path = dir.join("config.yaml");
    fs::write(
        &path,
        "actions:\n  - name: review\n    run: tuicr\n    on: [agent.done]\n    open: split\n",
    )
    .expect("write config");
    path
}

#[test]
fn the_status_bar_shows_the_suggested_action_in_its_line_and_json() {
    let config = suggest_config("status-suggested");
    let p = config.to_str().expect("utf-8");
    let o = tde(&["--config", p, "status", "--json", "--fake"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let v: serde_json::Value = serde_json::from_str(&stdout(&o)).expect("json");
    assert_eq!(v["suggestion"]["action"], "review", "{v}");
    assert_eq!(v["suggestion"]["event"], "agent.done", "{v}");
    let o = tde(&[
        "--config", p, "status", "--line", "--fake", "--width", "220",
    ]);
    assert!(
        stdout(&o).contains("! review · agent.done · "),
        "{}",
        stdout(&o)
    );
    // No action on an event: no segment, and null in the JSON.
    let o = tde(&["status", "--json", "--fake"]);
    let v: serde_json::Value = serde_json::from_str(&stdout(&o)).expect("json");
    assert!(v["suggestion"].is_null(), "{v}");
}

#[test]
fn run_suggested_opens_the_newest_suggestion_or_drops_it() {
    let config = suggest_config("run-suggested");
    let p = config.to_str().expect("utf-8");
    let o = tde(&["--config", p, "run", "--suggested", "--fake"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).contains("open split review"), "{}", stdout(&o));
    assert!(!stdout(&o).contains("focus off"), "{}", stdout(&o));
    let o = tde(&["--config", p, "run", "--suggested", "--no-focus", "--fake"]);
    assert!(
        stdout(&o).contains("open split review (focus off)"),
        "{}",
        stdout(&o)
    );
    let o = tde(&[
        "--config",
        p,
        "run",
        "--suggested",
        "--beside",
        "%3",
        "--fake",
    ]);
    assert!(o.status.success(), "{}", stderr(&o));
    // Its target is the suggestion's own row: never one given.
    let o = tde(&[
        "--config",
        p,
        "run",
        "--suggested",
        "--target",
        "%3",
        "--fake",
    ]);
    assert!(!o.status.success());
    let o = tde(&["--config", p, "run", "--suggested", "--dismiss", "--fake"]);
    assert!(
        stdout(&o).starts_with("dismissed review on "),
        "{}",
        stdout(&o)
    );
    // Dismissing opens nothing: where or how it would open is refused.
    for flag in [
        &["--beside", "%3"][..],
        &["--no-focus"],
        &["--here"],
        &["--print"],
    ] {
        let mut args = vec!["--config", p, "run", "--suggested", "--dismiss", "--fake"];
        args.extend_from_slice(flag);
        let o = tde(&args);
        assert_eq!(o.status.code(), Some(2), "{flag:?}: {}", stderr(&o));
        assert!(stderr(&o).contains("cannot be used with"), "{}", stderr(&o));
    }
    let o = tde(&["run", "--suggested", "--fake"]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("nothing is suggested"),
        "{}",
        stderr(&o)
    );
}

/// One-shot commands read for themselves: none starts a daemon, even where
/// surfaces would (no `TDE_DAEMON_AUTOSTART=0`).
#[test]
fn one_shot_commands_never_start_a_daemon() {
    let dir = scratch("one-shot-no-daemon");
    let state = dir.join("state");
    for args in [
        &["status", "--json"][..],
        &["status", "--line"][..],
        &["snapshot", "--json"][..],
    ] {
        let o = bin()
            .args(args)
            .env_remove("TDE_CONFIG")
            .env_remove("TDE_DAEMON_AUTOSTART")
            .env("TDE_STATE_DIR", &state)
            .output()
            .expect("run tde");
        assert!(o.status.code().is_some(), "{o:?}");
        assert!(
            !state.join("daemon.log").exists(),
            "tde {} started a daemon",
            args.join(" ")
        );
    }
}

/// `tde layout apply dev` in a private tmux whose inactive panes are dimmed: the
/// context sidebar and the status bar get their own `window-style` and
/// `window-active-style` (`default`), so they keep full color unfocused. The nav
/// keeps the window's style, and the window's, the session's and the global option
/// are never changed. With `ui.undim_sidebars: false` no pane gets one.
///
/// The processes in those panes never set it themselves: tde opened their panes
/// (`TDE_PANE_MARK` is in their environment from the split), so what is checked
/// right after `apply` returns is `apply`'s own doing, with no race on them starting.
#[cfg(unix)]
#[test]
fn layout_apply_keeps_the_follow_panes_undimmed_in_a_dim_tmux() {
    for undim in [true, false] {
        let name = if undim { "undim-on" } else { "undim-off" };
        let dir = scratch(&format!("layout-{name}"));
        let config = dir.join("config.yaml");
        fs::write(&config, format!("ui:\n  undim_sidebars: {undim}\n")).expect("write");
        let Some(t) = PrivateTmux::start_sized(name, "sleep 60", 200) else {
            return;
        };
        t.tmux(&["set-option", "-w", "-t", "%0", "window-style", "fg=#585555"]);
        let global = t.tmux(&["show-options", "-gw", "window-style"]);
        let session = t.tmux(&["show-options", "-w", "window-style"]);
        let o = bin()
            .arg("--config")
            .arg(&config)
            .args(["layout", "apply", "dev"])
            .env("HOME", &dir)
            .env("TDE_STATE_DIR", dir.join("state"))
            .env("TMUX", t.tmux_var())
            .env("TMUX_PANE", "%0")
            .output()
            .expect("run tde");
        assert!(o.status.success(), "{name}: {}", stderr(&o));
        let panes = t.tmux(&["list-panes", "-F", "#{pane_id} #{@tde-layout}"]);
        let id = |surface: &str| {
            panes
                .lines()
                .find(|l| l.ends_with(&format!(" dev/{surface}")))
                .and_then(|l| l.split_whitespace().next())
                .unwrap_or_else(|| panic!("{name}: no {surface} pane in {panes}"))
                .to_owned()
        };
        // The pane's own options, not what it inherits from the window.
        let own = |pane: &str| t.tmux(&["show-options", "-p", "-t", pane]);
        for surface in ["context", "status"] {
            let options = own(&id(surface));
            for option in ["window-style default", "window-active-style default"] {
                assert_eq!(
                    options.lines().any(|l| l.trim() == option),
                    undim,
                    "{name}: {surface} {option}: {options}"
                );
            }
        }
        let nav = own(&id("nav"));
        assert!(!nav.contains("window-style"), "{name}: nav: {nav}");
        // The mark is in the environment of the panes kept undimmed here, and only
        // theirs: a nav (or a command's pane) does not have it, so `tde context`
        // started in one still undims its own pane.
        #[cfg(target_os = "linux")]
        {
            let marked = |surface: &str| {
                let pid = t.tmux(&["display", "-p", "-t", &id(surface), "#{pane_pid}"]);
                let env = fs::read(format!("/proc/{}/environ", pid.trim())).unwrap_or_default();
                String::from_utf8_lossy(&env)
                    .split('\0')
                    .any(|v| v.starts_with("TDE_PANE_MARK="))
            };
            assert!(!marked("nav"), "{name}: nav");
            assert_eq!(marked("context"), undim, "{name}: context");
            assert_eq!(marked("status"), undim, "{name}: status");
        }
        let window = t.tmux(&["show-options", "-wv", "-t", "%0", "window-style"]);
        assert_eq!(window.trim(), "fg=#585555", "{name}");
        assert_eq!(
            t.tmux(&["show-options", "-gw", "window-style"]),
            global,
            "{name}"
        );
        assert_eq!(
            t.tmux(&["show-options", "-w", "window-style"]),
            session,
            "{name}"
        );
    }
}

/// `tde context --toggle` with no layout in the window opens the sidebar on its own
/// and keeps that pane undimmed itself (the process in it does not: tde opened it).
#[cfg(unix)]
#[test]
fn context_toggle_keeps_its_own_sidebar_undimmed() {
    let dir = scratch("toggle-undim");
    let config = dir.join("config.yaml");
    fs::write(&config, "ui:\n  undim_sidebars: true\n").expect("write");
    let Some(t) = PrivateTmux::start_sized("toggle-undim", "sleep 60", 200) else {
        return;
    };
    t.tmux(&["set-option", "-w", "-t", "%0", "window-style", "fg=#585555"]);
    let o = bin()
        .arg("--config")
        .arg(&config)
        .args(["context", "--toggle"])
        .env("HOME", &dir)
        .env("TDE_STATE_DIR", dir.join("state"))
        .env("TMUX", t.tmux_var())
        .env("TMUX_PANE", "%0")
        .output()
        .expect("run tde");
    assert!(o.status.success(), "{}", stderr(&o));
    let panes = t.tmux(&["list-panes", "-F", "#{pane_id} #{@tde-context}"]);
    let sidebar = panes
        .lines()
        .find(|l| l.ends_with(" 1"))
        .and_then(|l| l.split_whitespace().next())
        .unwrap_or_else(|| panic!("no sidebar in {panes}"))
        .to_owned();
    let options = t.tmux(&["show-options", "-p", "-t", &sidebar]);
    for option in ["window-style default", "window-active-style default"] {
        assert!(
            options.lines().any(|l| l.trim() == option),
            "{option}: {options}"
        );
    }
    assert!(
        !t.tmux(&["show-options", "-p", "-t", "%0"])
            .contains("window-style")
    );
}

/// `tde status --line --follow` in a pane tde did not open undims it while it runs,
/// and gives the pane its own style back when it stops, by `q` or `C-c`: unset
/// when it had none, the user's own pane value when it had one.
#[cfg(unix)]
#[test]
fn status_follow_in_a_hand_opened_pane_restores_its_style_on_exit() {
    let dir = scratch("follow-restore");
    let config = dir.join("config.yaml");
    fs::write(&config, "ui:\n  undim_sidebars: true\n").expect("write");
    let Some(t) = PrivateTmux::start_sized("follow-restore", "sleep 60", 120) else {
        return;
    };
    let exe = fs::canonicalize(env!("CARGO_BIN_EXE_tde")).expect("tde");
    // The shell waits for a line before it runs the bar, so a pane value can be set
    // first, and stays after the bar stops, so the pane can be read then.
    let cmd = format!(
        "read go; {} --config {} status --line --follow --fake; echo stopped; sleep 60",
        exe.display(),
        config.display()
    );
    // `q`, and `C-c` (a key in raw mode, not a signal): both restore.
    for (user, quit) in [(None, "q"), (Some("fg=red"), "q"), (Some("fg=red"), "C-c")] {
        let pane = t
            .tmux(&[
                "split-window",
                "-d",
                "-P",
                "-F",
                "#{pane_id}",
                "-t",
                "%0",
                &cmd,
            ])
            .trim()
            .to_owned();
        if let Some(v) = user {
            t.tmux(&["set-option", "-p", "-t", &pane, "window-style", v]);
        }
        let own = |option: &str| {
            t.tmux(&["show-options", "-pqv", "-t", &pane, option])
                .trim()
                .to_owned()
        };
        t.tmux(&["send-keys", "-t", &pane, "go", "Enter"]);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while own("window-style") != "default" || own("window-active-style") != "default" {
            assert!(
                std::time::Instant::now() < deadline,
                "{user:?}: never undimmed"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        t.tmux(&["send-keys", "-t", &pane, quit]);
        t.wait_for(&pane, "stopped");
        assert_eq!(own("window-style"), user.unwrap_or(""), "{user:?}");
        assert_eq!(own("window-active-style"), "", "{user:?}");
        t.tmux(&["kill-pane", "-t", &pane]);
    }
}

/// `tde theme` says which depth it draws at and why, and where each `#rrggbb` lands
/// at 256 colors; `--check` warns about a tint set as RGB on a 256-color terminal,
/// and not on a truecolor one.
#[test]
fn theme_reports_the_depth_and_where_rgb_lands_at_256_colors() {
    let dir = scratch("theme-depth");
    let path = dir.join("config.yaml");
    fs::write(&path, "theme:\n  bg:\n    selected: \"#2e3250\"\n").expect("write");
    let run = |colors: &str, extra: &[&str]| {
        let mut args = vec!["--config", path.to_str().expect("utf-8"), "theme"];
        args.extend_from_slice(extra);
        args.extend(["--colors", colors]);
        bin()
            .args(&args)
            .env_remove("TDE_CONFIG")
            .env_remove("TMUX")
            .env("HOME", &dir)
            .env("XDG_CACHE_HOME", dir.join("cache"))
            .output()
            .expect("run tde")
    };
    // The plain output: the depth line, and each RGB token's slot.
    let o = run("truecolor", &[]);
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(out.contains("colors: truecolor (--colors)"), "{out}");
    assert!(
        out.lines().any(|l| l.starts_with("bg.selected")
            && l.contains("#2e3250")
            && l.contains("→ color")),
        "{out}"
    );
    let o = run("256", &[]);
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(out.contains("colors: 256 colors (--colors)"), "{out}");
    assert!(!out.contains("→ color"), "already slots at 256: {out}");
    // --check: the depth line either way, the tint warning only at 256.
    let o = run("truecolor", &["--check"]);
    assert!(
        stderr(&o).contains("colors truecolor (--colors)"),
        "{}",
        stderr(&o)
    );
    assert!(
        !stderr(&o).contains("this terminal draws 256 colors"),
        "{}",
        stderr(&o)
    );
    let o = run("256", &["--check"]);
    let err = stderr(&o);
    assert!(
        err.contains("colors 256 colors (--colors); contrast measured at this depth"),
        "{err}"
    );
    assert!(
        err.contains(
            "warning: bg.selected is #2e3250, but this terminal draws 256 colors: it becomes color"
        ),
        "{err}"
    );
}
