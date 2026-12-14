//! Finding the sources of `tde observe` on a host (decision P7): systemd units
//! (journald), containers (docker, and the ones Coolify manages), a traefik proxy and
//! a netdata agent.
//!
//! One shell script asks for all of them in one run, on this machine or through one
//! `ssh` connection, so a host costs one round trip and one timeout. The runner bounds
//! it (`BoundedRunner` in the CLI): a host that does not answer is reported down,
//! never waited on. What it finds is names only ([`Discovery`]); the CLI keeps the
//! last of those for a down host, never anything a service logged or measured.

use tde_core::observe::{Container, Discovery, NO_ANSWER, TraefikMetrics, Viewer, sh_quote};
use tde_core::text::clean_line;

pub use tde_core::observe::Found;

use crate::Runner;

/// What the script prints before each part, and after the last one.
const JOURNALD: &str = "@tde-journald";
const JOURNALD_USER: &str = "@tde-journald-user";
const DOCKER: &str = "@tde-docker";
/// After docker's lines, with its exit status: `@tde-docker-exit 1`.
const DOCKER_EXIT: &str = "@tde-docker-exit";
/// Before the traefik containers' arguments: `<name> <json array>`, one a line.
const TRAEFIK: &str = "@tde-traefik";
const END: &str = "@tde-end";

/// The docker template of one container's line: name, image, whether Coolify
/// manages it, its compose service, and last its labels (`k=v,k=v`), for the
/// traefik routers they define. Split on `|`, which none of the first four can
/// hold; the labels, which can (a rule's `||`), are the rest of the line.
const DOCKER_FORMAT: &str = r#"{{.Names}}|{{.Image}}|{{.Label "coolify.managed"}}|{{.Label "com.docker.compose.service"}}|{{.Labels}}"#;

/// The docker template of a container's name and image, for the traefik part.
const NAME_IMAGE: &str = "{{.Names}} {{.Image}}";

/// The docker template of a container's arguments, as one JSON array.
const ARGS: &str = "{{json .Args}}";

/// The script that lists units (the system's and the user's) and containers, and
/// the arguments of each traefik container (where its metrics are), for `sh -c`.
/// It holds no backslash, so quoted for ssh it reads the same in any remote login
/// shell (sh, bash, fish). A container's name is after `--` wherever it is an
/// argument.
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
         echo {TRAEFIK}; \
         docker ps --format {} 2>/dev/null | while read -r n i; do \
         case \"$i\" in *traefik*) echo \"$n $(docker inspect --format {} -- \"$n\" 2>/dev/null)\";; esac; \
         done; \
         fi; \
         echo {END}",
        sh_quote(DOCKER_FORMAT),
        sh_quote(NAME_IMAGE),
        sh_quote(ARGS),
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

/// Run the probe on `host` (this machine for `None`) and read what it printed.
/// `target` names the traefik and netdata sources, which are kept to it; `viewer`
/// is where the netdata rows go. What a host says about itself (ssh's error, a
/// docker error) comes back on one line, without control characters.
pub fn discover(runner: &dyn Runner, host: Option<&str>, target: &str, viewer: Viewer) -> Found {
    match probe(runner, host) {
        Ok((found, problems)) => up(&found, problems, host, target, viewer),
        Err(why) => Found::Down(why),
    }
}

/// Run the probe on `host` and read what it printed into names, with what failed
/// on the way (`docker: permission denied`), or why the host could not be asked,
/// on one line without control characters.
pub fn probe(runner: &dyn Runner, host: Option<&str>) -> Result<(Discovery, Vec<String>), String> {
    let (program, args) = probe_argv(host);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = match runner.run(&program, &args) {
        Ok(out) => out,
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
            return Err(NO_ANSWER.to_owned());
        }
        Err(e) => return Err(clean_line(&format!("{program}: {e}"))),
    };
    // ssh exits 255 for its own failures: no route, refused, no key.
    if !out.stdout.contains(END) {
        return Err(last_line(&out.stderr)
            .unwrap_or_else(|| format!("{program} exited with {:?}", out.code)));
    }
    Ok(read(&out.stdout))
}

/// The sources `found` makes for `target`, as a host that answered.
pub fn up(
    found: &Discovery,
    problems: Vec<String>,
    host: Option<&str>,
    target: &str,
    viewer: Viewer,
) -> Found {
    let (sources, adapters) = found.sources(host, target, viewer);
    Found::Up {
        sources,
        adapters,
        problems,
        note: None,
    }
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

/// Read the probe's output into sources, as a host that answered. The traefik and
/// netdata ones are kept to `target`, and offered only when a unit or a container
/// names it.
pub fn parse(text: &str, host: Option<&str>, target: &str, viewer: Viewer) -> Found {
    let (found, problems) = read(text);
    up(&found, problems, host, target, viewer)
}

/// Read the probe's output into names, and what failed on the way. A name with a
/// control character or bidi mark is dropped ([`Discovery::cleaned`]): systemd
/// escapes anything odd in a unit's name (`\x1b`), so a raw one is a host lying
/// about its units, and it would end up in a command `--print` writes.
pub fn read(text: &str) -> (Discovery, Vec<String>) {
    let mut part = "";
    let mut found = Discovery::default();
    let mut docker_other: Vec<&str> = Vec::new();
    let mut traefik_args: Vec<(&str, &str)> = Vec::new();
    let mut problems = Vec::new();
    for line in text.lines() {
        let line = line.trim_end();
        if [JOURNALD, JOURNALD_USER, DOCKER, TRAEFIK, END].contains(&line) {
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
            let unit = line
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_owned();
            if part == JOURNALD {
                found.units.push(unit);
            } else {
                found.user_units.push(unit);
            }
        } else if part == DOCKER {
            // A container's line has at least its three `|`; anything else is
            // docker talking (a warning, or why it failed).
            if line.matches('|').count() < 3 {
                docker_other.push(line);
                continue;
            }
            let mut f = line.splitn(5, '|');
            let fields: [&str; 4] = std::array::from_fn(|_| f.next().unwrap_or_default().trim());
            // docker names are `[a-zA-Z0-9][a-zA-Z0-9_.-]*`; a container whose
            // name, image or service has a control character or bidi mark is
            // dropped whole. Its labels give only router names, held to
            // `[A-Za-z0-9_-]` by `Discovery::cleaned`.
            if !fields.iter().all(|v| tde_core::text::is_clean(v)) {
                continue;
            }
            let [name, image, coolify, service] = fields;
            found.containers.push(Container {
                name: name.to_owned(),
                image: image.to_owned(),
                coolify: coolify == "true",
                service: service.to_owned(),
                traefik_names: traefik_names(f.next().unwrap_or_default()),
            });
        } else if part == TRAEFIK
            && let Some((name, args)) = line.split_once(' ')
        {
            traefik_args.push((name, args));
        }
    }
    for (name, args) in traefik_args {
        let is_proxy = found
            .containers
            .iter()
            .any(|c| c.name == name && tde_core::observe::image_is(&c.image, "traefik"));
        if is_proxy && let Some((address, port)) = metrics_address(args) {
            found.traefik_metrics.push(TraefikMetrics {
                proxy: name.to_owned(),
                port,
                address,
            });
        }
    }
    (found.cleaned(), problems)
}

/// The routers and services a container's labels define, from docker's `{{.Labels}}`
/// (`k=v,k=v`): the `<name>` of each `traefik.http.routers.<name>.…` and
/// `traefik.http.services.<name>.…` key, once each. A value holding a `,` can
/// make a fragment look like a key; a name that is not one is dropped later
/// ([`Discovery::cleaned`]).
///
/// [`Discovery::cleaned`]: tde_core::observe::Discovery::cleaned
pub fn traefik_names(labels: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for pair in labels.split(',') {
        let key = pair.split('=').next().unwrap_or_default().trim();
        let rest = key
            .strip_prefix("traefik.http.routers.")
            .or_else(|| key.strip_prefix("traefik.http.services."));
        if let Some((name, _)) = rest.and_then(|r| r.split_once('.'))
            && !name.is_empty()
            && !out.iter().any(|n| n == name)
        {
            out.push(name.to_owned());
        }
    }
    out
}

/// The address and port traefik serves its Prometheus metrics on, from the
/// container's arguments (`docker inspect`'s `.Args`, a JSON array), or `None`
/// when metrics are off. The address is empty for every address (`:8082`,
/// `0.0.0.0:8082`, `[::]:8082`), else the one the entry point names, without
/// brackets; [`Discovery::cleaned`] drops one that is not an address.
///
/// [`Discovery::cleaned`]: tde_core::observe::Discovery::cleaned
///
/// traefik's flags are case-insensitive. `--metrics.prometheus` (or any of its
/// options) turns them on, on the entry point `--metrics.prometheus.entrypoint`
/// names, `traefik` by default, whose address is `--entrypoints.<name>.address`,
/// `:8080` for `traefik`. A traefik configured from a file has none of these in its
/// arguments, and gets no request rate.
pub fn metrics_address(args_json: &str) -> Option<(String, u16)> {
    let args: Vec<String> = serde_json::from_str(args_json.trim()).ok()?;
    let mut on = false;
    let mut entry = "traefik".to_owned();
    let mut addresses: Vec<(String, String)> = Vec::new();
    for arg in &args {
        let (key, value) = arg.split_once('=').unwrap_or((arg, "true"));
        let key = key.to_lowercase();
        if key == "--metrics.prometheus" {
            on = !value.eq_ignore_ascii_case("false");
        } else if key == "--metrics.prometheus.entrypoint" {
            on = true;
            entry = value.to_lowercase();
        } else if key.starts_with("--metrics.prometheus.") {
            on = true;
        } else if let Some(rest) = key.strip_prefix("--entrypoints.")
            && let Some(name) = rest.strip_suffix(".address")
        {
            addresses.push((name.to_owned(), value.to_owned()));
        }
    }
    if !on {
        return None;
    }
    let address = addresses
        .iter()
        .rev()
        .find(|(name, _)| *name == entry)
        .map(|(_, a)| a.as_str())
        .or((entry == "traefik").then_some(":8080"))?;
    // `:8082`, `0.0.0.0:8082`, `:8082/tcp`, `[2001:db8::1]:8082`.
    let (bound, port) = address.split('/').next()?.rsplit_once(':')?;
    let port = port.parse::<u16>().ok().filter(|p| *p > 0)?;
    let bound = bound.trim_start_matches('[').trim_end_matches(']');
    let every = bound.is_empty()
        || bound
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_unspecified());
    Some((
        if every {
            String::new()
        } else {
            bound.to_owned()
        },
        port,
    ))
}

/// What the probe prints on the sample host of `tde observe --fake`: a few units,
/// an app and a proxy that Coolify runs, a database, and netdata.
pub const FAKE_PROBE: &str = "@tde-journald
api.service loaded active running API server
sshd.service loaded active running OpenSSH Daemon
netdata.service loaded active running Real time performance monitoring
@tde-journald-user
@tde-docker
api-app|ghcr.io/example/api:latest|true|api|coolify.managed=true,traefik.http.routers.http-0-abc123.rule=Host(`api.example.com`),traefik.http.services.http-0-abc123.loadbalancer.server.port=8080
coolify-proxy|traefik:v3.1|true||coolify.managed=true
db|postgres:16||db
@tde-docker-exit 0
@tde-traefik
coolify-proxy [\"--providers.docker=true\",\"--entrypoints.http.address=:80\",\"--entrypoints.metrics.address=:8082\",\"--metrics.prometheus.entrypoint=metrics\"]
@tde-end
";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CommandOutput, FixtureRunner};
    use tde_core::SignalKind;
    use tde_core::observe::{Source, image_is};

    const SAMPLE: &str = FAKE_PROBE;

    fn parsed_up(text: &str, target: &str) -> (Vec<Source>, Vec<&'static str>, Vec<String>) {
        match parse(text, Some("my-host"), target, Viewer::Visidata) {
            Found::Up {
                sources,
                adapters,
                problems,
                ..
            } => (sources, adapters, problems),
            other => panic!("not up: {other:?}"),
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
        let (sources, adapters, problems) = parsed_up(&text, "api");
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

    /// The traefik part, run by a real sh: a stand-in docker lists a traefik and
    /// an app, and `docker inspect` gives the proxy's arguments, so its metrics
    /// entry point becomes a request-rate source.
    #[cfg(unix)]
    #[test]
    fn the_script_finds_traefik_s_metrics_port_in_its_arguments() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("tde-observe-traefik-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch");
        let stub = |name: &str, body: &str| {
            let p = dir.join(name);
            std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).expect("stub");
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        };
        stub("systemctl", "exit 0");
        stub(
            "docker",
            r#"case "$1 $3" in
"ps {{.Names}} {{.Image}}") printf 'proxy traefik:v3\napi app:1\n' ;;
ps*) printf 'proxy|traefik:v3||\napi|app:1||api\n' ;;
inspect*) echo '["--metrics.prometheus=true","--entryPoints.traefik.address=:9100"]' ;;
esac"#,
        );
        let path = format!("{}:/usr/bin:/bin", dir.display());
        let out = std::process::Command::new("sh")
            .args(["-c", &script()])
            .env("PATH", &path)
            .output()
            .expect("sh");
        let _ = std::fs::remove_dir_all(&dir);
        let text = String::from_utf8_lossy(&out.stdout);
        let (found, problems) = read(&text);
        assert!(problems.is_empty(), "{problems:?}\n{text}");
        assert_eq!(
            found.traefik_metrics,
            [TraefikMetrics {
                proxy: "proxy".to_owned(),
                port: 9100,
                address: String::new(),
            }],
            "{text}"
        );
        let (sources, _, _) = parsed_up(&text, "api");
        let rate = sources
            .iter()
            .find(|s| s.label.starts_with("request rate"))
            .expect("a request rate");
        assert!(
            rate.command
                .contains("wget -qO- http://127.0.0.1:9100/metrics"),
            "{}",
            rate.command
        );
    }

    #[test]
    fn traefik_s_metrics_port_follows_its_flags() {
        let port = |args: &str| metrics_address(args).map(|(_, p)| p);
        assert_eq!(port(r#"["--metrics.prometheus=true"]"#), Some(8080));
        assert_eq!(port(r#"["--metrics.prometheus"]"#), Some(8080));
        assert_eq!(
            port(r#"["--metrics.prometheus.addEntryPointsLabels=true"]"#),
            Some(8080)
        );
        assert_eq!(
            port(
                r#"["--entrypoints.metrics.address=0.0.0.0:8082/tcp","--metrics.prometheus.entryPoint=metrics"]"#
            ),
            Some(8082)
        );
        // Off, unknown entry point, or not JSON: no request rate.
        assert_eq!(port(r#"["--metrics.prometheus=false"]"#), None);
        assert_eq!(port(r#"["--api.insecure=true"]"#), None);
        assert_eq!(
            port(r#"["--metrics.prometheus.entrypoint=metrics"]"#),
            None,
            "no address for that entry point"
        );
        assert_eq!(
            port(r#"["--metrics.prometheus","--entrypoints.traefik.address=:x"]"#),
            None
        );
        assert_eq!(port("not json"), None);
        // The entry point's address, when it names one.
        let at = |args: &str| metrics_address(args).map(|(a, _)| a);
        let with = |a: &str| {
            format!(r#"["--entrypoints.m.address={a}","--metrics.prometheus.entrypoint=m"]"#)
        };
        assert_eq!(at(&with(":8082")).as_deref(), Some(""));
        assert_eq!(at(&with("0.0.0.0:8082")).as_deref(), Some(""));
        assert_eq!(at(&with("[::]:8082")).as_deref(), Some(""));
        assert_eq!(
            at(&with("192.0.2.5:8082/tcp")).as_deref(),
            Some("192.0.2.5")
        );
        assert_eq!(
            at(&with("[2001:db8::1]:8082")).as_deref(),
            Some("2001:db8::1")
        );
    }

    #[test]
    fn a_metrics_address_that_is_not_one_is_dropped() {
        let text = "@tde-journald\n@tde-docker\nproxy|traefik:v3||\n@tde-docker-exit 0\n\
                    @tde-traefik\nproxy [\"--entrypoints.m.address=x;y:8082\",\"--metrics.prometheus.entrypoint=m\"]\n\
                    @tde-end\n";
        let (found, _) = read(text);
        assert!(found.traefik_metrics.is_empty(), "{found:?}");
        let text = text.replace("x;y", "192.0.2.5");
        let (found, _) = read(&text);
        assert_eq!(found.traefik_metrics[0].address, "192.0.2.5");
    }

    #[test]
    fn router_names_come_from_the_labels() {
        assert_eq!(
            traefik_names(
                "coolify.managed=true,traefik.http.routers.http-0-abc.rule=Host(`a.example.com`) || Host(`b.example.com`),\
                 traefik.http.routers.http-0-abc.entryPoints=http,traefik.http.services.svc-abc.loadbalancer.server.port=80,\
                 traefik.enable=true"
            ),
            ["http-0-abc", "svc-abc"]
        );
        assert!(traefik_names("").is_empty());
        // A line whose labels hold `|`: the container is still read, with its routers.
        let text = "@tde-journald\n@tde-docker\n\
                    abc-api|app:1|true|api|traefik.http.routers.http-0-abc.rule=Host(`a`) || Host(`b`),x=y\n\
                    @tde-docker-exit 0\n@tde-end\n";
        let (found, _) = read(text);
        assert_eq!(found.containers.len(), 1, "{found:?}");
        assert_eq!(found.containers[0].service, "api");
        assert_eq!(found.containers[0].traefik_names, ["http-0-abc"]);
    }

    #[test]
    fn metrics_of_a_container_that_is_not_traefik_are_ignored() {
        let text = "@tde-journald\napi.service loaded active running A\n@tde-docker\n\
                    api|app:1||\n@tde-docker-exit 0\n@tde-traefik\n\
                    api [\"--metrics.prometheus\"]\nghost [\"--metrics.prometheus\"]\n@tde-end\n";
        let (found, _) = read(text);
        assert!(found.traefik_metrics.is_empty(), "{found:?}");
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
        let (sources, _, _) = parsed_up(probe, "api");
        assert!(
            sources.iter().all(|s| tde_core::text::is_clean(&s.command)),
            "{sources:?}"
        );
        assert_eq!(sources.len(), 2, "{sources:?}");
    }

    #[test]
    fn units_containers_traefik_and_netdata_become_sources() {
        let (sources, adapters, problems) = parsed_up(SAMPLE, "api");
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
                "netdata my-host · dashboard",
                "traefik request rate api.*, over 10s",
            ]
        );
        let api: Vec<_> = sources.iter().filter(|s| s.matches("api logs")).collect();
        assert_eq!(api.len(), 3, "{api:?}");
        let metrics: Vec<_> = sources
            .iter()
            .filter(|s| s.kind == SignalKind::Metrics)
            .collect();
        assert_eq!(metrics.len(), 3, "values, dashboard, request rate");
    }

    #[test]
    fn user_units_are_listed_and_labelled() {
        let text = "@tde-journald\n@tde-journald-user\nsync.service loaded active running Sync\n\
                    @tde-docker\n@tde-end\n";
        let (sources, adapters, _) = parsed_up(text, "sync");
        assert_eq!(adapters, ["journald"]);
        assert_eq!(sources[0].label, "sync.service (user), follow");
        assert!(sources[0].command.contains("--user-unit sync.service"));
    }

    #[test]
    fn a_word_inside_another_name_is_not_the_target() {
        let text = "@tde-journald\nrapid.service loaded active running R\n\
                    netdata.service loaded active running N\n@tde-docker\n@tde-end\n";
        let (sources, adapters, _) = parsed_up(text, "api");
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
        let (sources, adapters, problems) = parsed_up(text, "api");
        assert!(sources.is_empty() && adapters.is_empty());
        assert_eq!(
            problems,
            ["docker: Cannot connect to the Docker daemon at unix:///var/run/docker.sock."]
        );
        // A warning on a run that worked is not a problem, and not a container.
        let text = "@tde-journald\n@tde-docker\nWARNING: something\napi|x:1||\n\
                    @tde-docker-exit 0\n@tde-end\n";
        let (sources, _, problems) = parsed_up(text, "api");
        assert_eq!(sources.len(), 1);
        assert!(problems.is_empty());
    }

    #[test]
    fn a_target_nothing_names_gets_no_traefik_or_netdata_source() {
        let (sources, adapters, _) = parsed_up(SAMPLE, "thing");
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
                note: None,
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
