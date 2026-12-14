//! Finding the sources of `tde observe` on a host (decision P7): systemd units
//! (journald), containers (docker, and the ones Coolify manages), a traefik proxy and
//! a netdata agent.
//!
//! One shell script asks for all of them in one run, on this machine or through one
//! `ssh` connection, so a host costs one round trip and one timeout. The runner bounds
//! it (`BoundedRunner` in the CLI): a host that does not answer is reported down,
//! never waited on. Nothing found is kept: the next run asks again (principle 7).

use tde_core::observe::{self, NO_ANSWER, Origin, Source, Viewer, sh_quote};
use tde_core::text::clean_line;

pub use tde_core::observe::Found;

use crate::Runner;

/// What the script prints before each part, and after the last one.
const JOURNALD: &str = "@tde-journald";
const JOURNALD_USER: &str = "@tde-journald-user";
const DOCKER: &str = "@tde-docker";
/// After docker's lines, with its exit status: `@tde-docker-exit 1`.
const DOCKER_EXIT: &str = "@tde-docker-exit";
const END: &str = "@tde-end";

/// The docker template of one container's line: name, image, whether Coolify
/// manages it, its compose service. Split on `|`, which none of them can hold.
const DOCKER_FORMAT: &str =
    r#"{{.Names}}|{{.Image}}|{{.Label "coolify.managed"}}|{{.Label "com.docker.compose.service"}}"#;

/// The script that lists units (the system's and the user's) and containers, for
/// `sh -c`. It holds no backslash, so quoted for ssh it reads the same in any
/// remote login shell (sh, bash, fish).
///
/// systemd's errors are dropped: a host without it, or without a user manager
/// over ssh, simply has no units. docker's are kept, with its exit status, when it
/// is installed: `permission denied` on its socket is a reason to show, not an
/// empty list.
pub fn script() -> String {
    format!(
        "echo {JOURNALD}; \
         systemctl list-units --type=service --all --no-legend --plain --no-pager 2>/dev/null; \
         echo {JOURNALD_USER}; \
         systemctl --user list-units --type=service --all --no-legend --plain --no-pager 2>/dev/null; \
         echo {DOCKER}; \
         if command -v docker >/dev/null 2>&1; then \
         docker ps --format {} 2>&1; echo {DOCKER_EXIT} $?; \
         fi; \
         echo {END}",
        sh_quote(DOCKER_FORMAT)
    )
}

/// How long ssh may take to connect, in seconds. The runner's own budget covers
/// the whole run, and kills it past that.
const CONNECT_TIMEOUT: &str = "ConnectTimeout=5";

/// The program and arguments that run [`script`]: `sh -c` here, through `ssh` on
/// `host`. ssh never asks for a password or a host key (`BatchMode`): it would wait
/// on a terminal the surface holds. `--` ends ssh's options before the host.
pub fn probe_argv(host: Option<&str>) -> (String, Vec<String>) {
    let script = script();
    match host {
        Some(h) => (
            "ssh".to_owned(),
            vec![
                "-o".to_owned(),
                "BatchMode=yes".to_owned(),
                "-o".to_owned(),
                CONNECT_TIMEOUT.to_owned(),
                "--".to_owned(),
                h.to_owned(),
                "sh".to_owned(),
                "-c".to_owned(),
                sh_quote(&script),
            ],
        ),
        None => ("sh".to_owned(), vec!["-c".to_owned(), script]),
    }
}

/// One container from `docker ps`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Container {
    name: String,
    image: String,
    coolify: bool,
    service: String,
}

/// Run the probe on `host` (this machine for `None`) and read what it printed.
/// `target` names the traefik and netdata sources, which are kept to it; `viewer`
/// is where the netdata rows go. What a host says about itself (ssh's error, a
/// docker error) comes back on one line, without control characters.
pub fn discover(runner: &dyn Runner, host: Option<&str>, target: &str, viewer: Viewer) -> Found {
    let (program, args) = probe_argv(host);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = match runner.run(&program, &args) {
        Ok(out) => out,
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
            return Found::Down(NO_ANSWER.to_owned());
        }
        Err(e) => return Found::Down(clean_line(&format!("{program}: {e}"))),
    };
    // ssh exits 255 for its own failures: no route, refused, no key.
    if !out.stdout.contains(END) {
        let why = last_line(&out.stderr)
            .unwrap_or_else(|| format!("{program} exited with {:?}", out.code));
        return Found::Down(why);
    }
    parse(&out.stdout, host, target, viewer)
}

/// The last line of `text` that is not blank, trimmed and cleaned for one line.
fn last_line(text: &str) -> Option<String> {
    text.lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .map(|l| clean_line(l.trim()))
}

/// docker's failure as the empty state says it: `docker: permission denied` for
/// its socket, else its last line.
fn docker_problem(lines: &[&str], code: &str) -> String {
    let text = lines.join("\n");
    if text.to_lowercase().contains("permission denied") {
        return "docker: permission denied (on its socket: is the user in the docker group?)"
            .to_owned();
    }
    match last_line(&text) {
        Some(l) => format!("docker: {l}"),
        None => format!("docker: exited with {code}"),
    }
}

/// Read the probe's output into sources. The traefik and netdata ones are kept to
/// `target`, and offered only when a unit or a container names it.
pub fn parse(text: &str, host: Option<&str>, target: &str, viewer: Viewer) -> Found {
    let mut part = "";
    let mut units = Vec::new();
    let mut user_units = Vec::new();
    let mut containers = Vec::new();
    let mut docker_other: Vec<&str> = Vec::new();
    let mut problems = Vec::new();
    let mut adapters = Vec::new();
    for line in text.lines() {
        let line = line.trim_end();
        if [JOURNALD, JOURNALD_USER, DOCKER, END].contains(&line) {
            part = line;
            continue;
        }
        if let Some(code) = line.strip_prefix(DOCKER_EXIT) {
            let code = code.trim();
            if code != "0" {
                problems.push(docker_problem(&docker_other, code));
            }
            continue;
        }
        if line.trim().is_empty() {
            continue;
        }
        if part == JOURNALD || part == JOURNALD_USER {
            // `api.service loaded active running API server`
            let unit = line.split_whitespace().next().unwrap_or_default();
            // systemd escapes anything odd in a name (`\x1b`), so a raw control
            // character or bidi mark is a host lying about its units: skip it, as it
            // would end up in a command `--print` writes to the terminal.
            if unit.ends_with(".service") && tde_core::text::is_clean(unit) {
                if part == JOURNALD {
                    units.push(unit.to_owned());
                } else {
                    user_units.push(unit.to_owned());
                }
            }
        } else if part == DOCKER {
            // A container's line has its three `|`; anything else is docker
            // talking (a warning, or why it failed).
            if line.matches('|').count() < 3 {
                docker_other.push(line);
                continue;
            }
            let mut f = line.split('|');
            let name = f.next().unwrap_or_default().trim();
            // docker names are `[a-zA-Z0-9][a-zA-Z0-9_.-]*`; the whole line is
            // checked, so no field brings a control character or bidi mark into a
            // command tde prints.
            if name.is_empty() || !tde_core::text::is_clean(line) {
                continue;
            }
            containers.push(Container {
                name: name.to_owned(),
                image: f.next().unwrap_or_default().trim().to_owned(),
                coolify: f.next().is_some_and(|v| v.trim() == "true"),
                service: f.next().unwrap_or_default().trim().to_owned(),
            });
        }
    }
    if !units.is_empty() || !user_units.is_empty() {
        adapters.push(Origin::Journald.name());
    }
    if !containers.is_empty() {
        adapters.push(Origin::Docker.name());
    }
    if containers.iter().any(|c| c.coolify) {
        adapters.push(Origin::Coolify.name());
    }
    let mut sources: Vec<Source> = units.iter().map(|u| observe::journald(host, u)).collect();
    sources.extend(user_units.iter().map(|u| observe::journald_user(host, u)));
    sources.extend(
        containers
            .iter()
            .map(|c| observe::docker(host, &c.name, &c.service, c.coolify)),
    );
    // traefik and netdata are offered for a service the host runs: one a unit or a
    // container already names. A target nothing names has no requests or charts.
    let known = sources.iter().any(|s| s.matches(target));
    if known {
        if let Some(proxy) = containers.iter().find(|c| image_is(&c.image, "traefik")) {
            adapters.push(Origin::Traefik.name());
            sources.push(observe::traefik(host, &proxy.name, target));
        }
        let netdata = containers.iter().any(|c| image_is(&c.image, "netdata"))
            || units.iter().any(|u| u == "netdata.service");
        if netdata {
            adapters.push(Origin::Netdata.name());
            sources.push(observe::netdata(host, target, viewer));
        }
    }
    Found::Up {
        sources,
        adapters,
        problems,
    }
}

/// Whether a docker image is `name`'s: `traefik:v3`, `netdata/netdata:stable`,
/// `registry.example.com/traefik`.
fn image_is(image: &str, name: &str) -> bool {
    let path = image.split(':').next().unwrap_or(image);
    path.rsplit('/').any(|part| part == name)
}

/// What the probe prints on the sample host of `tde observe --fake`: a few units,
/// an app and a proxy that Coolify runs, a database, and netdata.
pub const FAKE_PROBE: &str = "@tde-journald
api.service loaded active running API server
sshd.service loaded active running OpenSSH Daemon
netdata.service loaded active running Real time performance monitoring
@tde-journald-user
@tde-docker
api-app|ghcr.io/example/api:latest|true|api
coolify-proxy|traefik:v3.1|true|
db|postgres:16||db
@tde-docker-exit 0
@tde-end
";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CommandOutput, FixtureRunner};
    use tde_core::SignalKind;

    const SAMPLE: &str = FAKE_PROBE;

    fn up(text: &str, target: &str) -> (Vec<Source>, Vec<&'static str>, Vec<String>) {
        match parse(text, Some("my-host"), target, Viewer::Visidata) {
            Found::Up {
                sources,
                adapters,
                problems,
            } => (sources, adapters, problems),
            Found::Down(why) => panic!("down: {why}"),
        }
    }

    #[test]
    fn the_script_has_no_backslash_and_ssh_never_prompts() {
        assert!(!script().contains('\\'), "{}", script());
        let (program, args) = probe_argv(Some("my-host"));
        assert_eq!(program, "ssh");
        assert_eq!(
            &args[..6],
            [
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=5",
                "--",
                "my-host"
            ]
        );
        assert_eq!(args[6..8], ["sh", "-c"]);
        let (program, args) = probe_argv(None);
        assert_eq!(program, "sh");
        assert_eq!(args[1], script());
    }

    /// The script, run here by a real sh with stand-ins for systemctl and docker:
    /// the markers come out in order, and docker's failure is kept.
    #[cfg(unix)]
    #[test]
    fn the_script_runs_in_sh_and_keeps_docker_s_failure() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("tde-observe-probe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch");
        let stub = |name: &str, body: &str| {
            let p = dir.join(name);
            std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).expect("stub");
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        };
        stub(
            "systemctl",
            r#"if [ "$1" = --user ]; then echo "sync.service loaded active running Sync"; else echo "api.service loaded active running API"; fi"#,
        );
        stub(
            "docker",
            "echo 'permission denied while trying to connect to the Docker daemon socket' >&2; exit 1",
        );
        let path = format!("{}:/usr/bin:/bin", dir.display());
        let out = std::process::Command::new("sh")
            .args(["-c", &script()])
            .env("PATH", &path)
            .output()
            .expect("sh");
        let _ = std::fs::remove_dir_all(&dir);
        let text = String::from_utf8_lossy(&out.stdout);
        let (sources, adapters, problems) = up(&text, "api");
        assert_eq!(adapters, ["journald"], "{text}");
        assert_eq!(
            sources.iter().map(|s| s.label.as_str()).collect::<Vec<_>>(),
            ["api.service, follow", "sync.service (user), follow"]
        );
        assert_eq!(
            problems,
            ["docker: permission denied (on its socket: is the user in the docker group?)"]
        );
    }

    #[test]
    fn names_with_control_characters_or_bidi_marks_are_skipped() {
        let probe = "@tde-journald\n\
            api.service loaded active running API\n\
            api\u{1b}]0;owned\u{7}.service loaded active running x\n\
            api\u{202e}.service loaded active running x\n\
            @tde-docker\n\
            api-app|app:1|false|api\n\
            api\u{1b}[2J|app:1|false|api\n\
            @tde-end\n";
        let (sources, _, _) = up(probe, "api");
        assert!(
            sources.iter().all(|s| tde_core::text::is_clean(&s.command)),
            "{sources:?}"
        );
        assert_eq!(sources.len(), 2, "{sources:?}");
    }

    #[test]
    fn units_containers_traefik_and_netdata_become_sources() {
        let (sources, adapters, problems) = up(SAMPLE, "api");
        assert!(problems.is_empty());
        assert_eq!(
            adapters,
            ["journald", "docker", "coolify", "traefik", "netdata"]
        );
        let labels: Vec<_> = sources
            .iter()
            .map(|s| format!("{} {}", s.origin.name(), s.label))
            .collect();
        assert_eq!(
            labels,
            [
                "journald api.service, follow",
                "journald sshd.service, follow",
                "journald netdata.service, follow",
                "coolify api-app container (api)",
                "coolify coolify-proxy container",
                "docker db container",
                "traefik access log api.* hosts",
                "netdata my-host · api values",
            ]
        );
        let api: Vec<_> = sources.iter().filter(|s| s.matches("api logs")).collect();
        assert_eq!(api.len(), 3, "{api:?}");
        let metrics: Vec<_> = sources
            .iter()
            .filter(|s| s.kind == SignalKind::Metrics)
            .collect();
        assert_eq!(metrics.len(), 1);
    }

    #[test]
    fn user_units_are_listed_and_labelled() {
        let text = "@tde-journald\n@tde-journald-user\nsync.service loaded active running Sync\n\
                    @tde-docker\n@tde-end\n";
        let (sources, adapters, _) = up(text, "sync");
        assert_eq!(adapters, ["journald"]);
        assert_eq!(sources[0].label, "sync.service (user), follow");
        assert!(sources[0].command.contains("--user-unit sync.service"));
    }

    #[test]
    fn a_word_inside_another_name_is_not_the_target() {
        let text = "@tde-journald\nrapid.service loaded active running R\n\
                    netdata.service loaded active running N\n@tde-docker\n@tde-end\n";
        let (sources, adapters, _) = up(text, "api");
        assert_eq!(
            adapters,
            ["journald"],
            "no netdata for a target nothing names"
        );
        assert!(sources.iter().all(|s| !s.matches("api")), "{sources:?}");
    }

    #[test]
    fn docker_s_failure_is_a_problem_not_an_empty_list() {
        let text = "@tde-journald\n@tde-journald-user\n@tde-docker\n\
                    Cannot connect to the Docker daemon at unix:///var/run/docker.sock.\n\
                    @tde-docker-exit 1\n@tde-end\n";
        let (sources, adapters, problems) = up(text, "api");
        assert!(sources.is_empty() && adapters.is_empty());
        assert_eq!(
            problems,
            ["docker: Cannot connect to the Docker daemon at unix:///var/run/docker.sock."]
        );
        // A warning on a run that worked is not a problem, and not a container.
        let text = "@tde-journald\n@tde-docker\nWARNING: something\napi|x:1||\n\
                    @tde-docker-exit 0\n@tde-end\n";
        let (sources, _, problems) = up(text, "api");
        assert_eq!(sources.len(), 1);
        assert!(problems.is_empty());
    }

    #[test]
    fn a_target_nothing_names_gets_no_traefik_or_netdata_source() {
        let (sources, adapters, _) = up(SAMPLE, "thing");
        assert!(sources.iter().all(|s| !s.matches("thing")), "{sources:?}");
        assert_eq!(adapters, ["journald", "docker", "coolify"]);
    }

    #[test]
    fn a_host_with_neither_systemd_nor_docker_is_up_with_nothing() {
        let found = parse(
            "@tde-journald\n@tde-journald-user\n@tde-docker\n@tde-end\n",
            None,
            "api",
            Viewer::Plain,
        );
        assert_eq!(
            found,
            Found::Up {
                sources: Vec::new(),
                adapters: Vec::new(),
                problems: Vec::new(),
            }
        );
    }

    #[test]
    fn an_unreachable_host_is_down_with_ssh_s_reason_cleaned() {
        let (program, args) = probe_argv(Some("my-host"));
        let line = format!("{program} {}", args.join(" "));
        let r = FixtureRunner::new().with(
            &line,
            CommandOutput {
                code: Some(255),
                stdout: String::new(),
                stderr: "ssh: connect to host my-host port 22: \u{1b}[2JNo route to host\n"
                    .to_owned(),
            },
        );
        assert_eq!(
            discover(&r, Some("my-host"), "api", Viewer::Visidata),
            Found::Down("ssh: connect to host my-host port 22:  [2JNo route to host".to_owned())
        );
        let ok = FixtureRunner::new().with(&line, CommandOutput::ok(SAMPLE));
        assert!(matches!(
            discover(&ok, Some("my-host"), "api", Viewer::Visidata),
            Found::Up { .. }
        ));
    }

    #[test]
    fn images_match_by_their_last_path_part() {
        assert!(image_is("traefik:v3", "traefik"));
        assert!(image_is("registry.example.com/traefik", "traefik"));
        assert!(image_is("netdata/netdata:stable", "netdata"));
        assert!(!image_is("my-traefik-tools:1", "traefik"));
    }
}
