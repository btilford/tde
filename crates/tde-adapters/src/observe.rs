//! Finding the sources of `tde observe` on a host (decision P7): systemd units
//! (journald), containers (docker, and the ones Coolify manages), a traefik proxy and
//! a netdata agent.
//!
//! One shell script asks for all of them in one run, on this machine or through one
//! `ssh` connection, so a host costs one round trip and one timeout. The runner bounds
//! it (`BoundedRunner` in the CLI): a host that does not answer is reported down,
//! never waited on. Nothing found is kept: the next run asks again (principle 7).

use tde_core::observe::{self, Origin, Source, sh_quote};

use crate::Runner;

/// What the script prints before each part, and after the last one.
const JOURNALD: &str = "@tde-journald";
const DOCKER: &str = "@tde-docker";
const END: &str = "@tde-end";

/// The docker template of one container's line: name, image, whether Coolify
/// manages it, its compose service. Split on `|`, which none of them can hold.
const DOCKER_FORMAT: &str =
    r#"{{.Names}}|{{.Image}}|{{.Label "coolify.managed"}}|{{.Label "com.docker.compose.service"}}"#;

/// The script that lists units and containers, for `sh -c`. It holds no backslash,
/// so quoted for ssh it reads the same in any remote login shell (sh, bash, fish).
pub fn script() -> String {
    format!(
        "echo {JOURNALD}; \
         systemctl list-units --type=service --all --no-legend --plain --no-pager 2>/dev/null; \
         echo {DOCKER}; \
         docker ps --format {} 2>/dev/null; \
         echo {END}",
        sh_quote(DOCKER_FORMAT)
    )
}

/// How long ssh may take to connect, in seconds. The runner's own timeout covers
/// the whole run.
const CONNECT_TIMEOUT: &str = "ConnectTimeout=5";

/// The program and arguments that run [`script`]: `sh -c` here, through `ssh` on
/// `host`. ssh never asks for a password or a host key (`BatchMode`): it would wait
/// on a terminal the surface holds.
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
                h.to_owned(),
                "sh".to_owned(),
                "-c".to_owned(),
                sh_quote(&script),
            ],
        ),
        None => ("sh".to_owned(), vec!["-c".to_owned(), script]),
    }
}

/// What a probe of a host found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// The host answered: every source it has, for any target, and the adapters
    /// that answered (journald when `systemctl` printed units, docker when `docker`
    /// listed containers).
    Up {
        /// The sources, in the order units then containers then derived ones.
        sources: Vec<Source>,
        /// The adapters that answered, by name.
        adapters: Vec<&'static str>,
    },
    /// The host could not be reached, or the probe could not run: why.
    Down(String),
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
/// `target` names the traefik and netdata sources, which are kept to it.
pub fn discover(runner: &dyn Runner, host: Option<&str>, target: &str) -> Found {
    let (program, args) = probe_argv(host);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = match runner.run(&program, &args) {
        Ok(out) => out,
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
            return Found::Down("it did not answer in time".to_owned());
        }
        Err(e) => return Found::Down(format!("{program}: {e}")),
    };
    // ssh exits 255 for its own failures: no route, refused, no key.
    if !out.stdout.contains(END) {
        let why = out
            .stderr
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .map_or_else(
                || format!("{program} exited with {:?}", out.code),
                |l| l.trim().to_owned(),
            );
        return Found::Down(why);
    }
    parse(&out.stdout, host, target)
}

/// Read the probe's output into sources. The traefik and netdata ones are kept to
/// `target`, and offered only when a unit or a container names it.
pub fn parse(text: &str, host: Option<&str>, target: &str) -> Found {
    let mut part = "";
    let mut units = Vec::new();
    let mut containers = Vec::new();
    let mut adapters = Vec::new();
    for line in text.lines() {
        let line = line.trim_end();
        if [JOURNALD, DOCKER, END].contains(&line) {
            part = line;
            continue;
        }
        if line.trim().is_empty() {
            continue;
        }
        if part == JOURNALD {
            // `api.service loaded active running API server`
            let unit = line.split_whitespace().next().unwrap_or_default();
            if unit.ends_with(".service") {
                units.push(unit.to_owned());
            }
        } else if part == DOCKER {
            let mut f = line.split('|');
            let name = f.next().unwrap_or_default().trim();
            if name.is_empty() {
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
    if !units.is_empty() {
        adapters.push(Origin::Journald.name());
    }
    if !containers.is_empty() {
        adapters.push(Origin::Docker.name());
    }
    if containers.iter().any(|c| c.coolify) {
        adapters.push(Origin::Coolify.name());
    }
    let mut sources: Vec<Source> = units.iter().map(|u| observe::journald(host, u)).collect();
    for c in &containers {
        let mut s = observe::docker(host, &c.name, c.coolify);
        // A compose service's name is what a target usually is: searchable too.
        if !c.service.is_empty() && c.service != c.name {
            s.label = format!("{} container ({})", c.name, c.service);
            s.subject = format!("{} {}", c.name, c.service);
        }
        sources.push(s);
    }
    // traefik and netdata are offered for a service the host runs: one a unit or a
    // container already names. A target nothing names has no requests or charts.
    let known = sources.iter().any(|s| s.matches(target));
    if !known {
        return Found::Up { sources, adapters };
    }
    if let Some(proxy) = containers.iter().find(|c| image_is(&c.image, "traefik")) {
        adapters.push(Origin::Traefik.name());
        sources.push(observe::traefik(host, &proxy.name, target));
    }
    let netdata = containers.iter().any(|c| image_is(&c.image, "netdata"))
        || units.iter().any(|u| u == "netdata.service");
    if netdata {
        adapters.push(Origin::Netdata.name());
        sources.push(observe::netdata(host, target));
    }
    Found::Up { sources, adapters }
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
@tde-docker
api-app|ghcr.io/example/api:latest|true|api
coolify-proxy|traefik:v3.1|true|
db|postgres:16||db
@tde-end
";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CommandOutput, FixtureRunner};
    use tde_core::SignalKind;

    const SAMPLE: &str = FAKE_PROBE;

    #[test]
    fn the_script_has_no_backslash_and_ssh_never_prompts() {
        assert!(!script().contains('\\'), "{}", script());
        let (program, args) = probe_argv(Some("my-host"));
        assert_eq!(program, "ssh");
        assert_eq!(
            &args[..5],
            ["-o", "BatchMode=yes", "-o", "ConnectTimeout=5", "my-host"]
        );
        assert_eq!(args[5..7], ["sh", "-c"]);
        let (program, args) = probe_argv(None);
        assert_eq!(program, "sh");
        assert_eq!(args[1], script());
    }

    #[test]
    fn units_containers_traefik_and_netdata_become_sources() {
        let Found::Up { sources, adapters } = parse(SAMPLE, Some("my-host"), "api") else {
            panic!("up");
        };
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
                "netdata my-host · api cgroup",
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
    fn a_target_nothing_names_gets_no_traefik_or_netdata_source() {
        let Found::Up { sources, adapters } = parse(SAMPLE, Some("my-host"), "thing") else {
            panic!("up");
        };
        assert!(sources.iter().all(|s| !s.matches("thing")), "{sources:?}");
        assert_eq!(adapters, ["journald", "docker", "coolify"]);
    }

    #[test]
    fn a_host_with_neither_systemd_nor_docker_is_up_with_nothing() {
        let found = parse("@tde-journald\n@tde-docker\n@tde-end\n", None, "api");
        assert_eq!(
            found,
            Found::Up {
                sources: Vec::new(),
                adapters: Vec::new()
            }
        );
    }

    #[test]
    fn an_unreachable_host_is_down_with_ssh_s_reason() {
        let (program, args) = probe_argv(Some("my-host"));
        let line = format!("{program} {}", args.join(" "));
        let r = FixtureRunner::new().with(
            &line,
            CommandOutput {
                code: Some(255),
                stdout: String::new(),
                stderr: "ssh: connect to host my-host port 22: No route to host\n".to_owned(),
            },
        );
        assert_eq!(
            discover(&r, Some("my-host"), "api"),
            Found::Down("ssh: connect to host my-host port 22: No route to host".to_owned())
        );
        let ok = FixtureRunner::new().with(&line, CommandOutput::ok(SAMPLE));
        assert!(matches!(
            discover(&ok, Some("my-host"), "api"),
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
