//! `tde host install <host>`: put this `tde` on a host (story tde-host-install).
//!
//! There is no release pipeline yet, so the only build there is to install is the
//! one that is running, and only on a host of the same system and architecture
//! (`uname -sm`). The binary goes to `~/.local/bin/tde` over scp, through a temporary
//! name: it is moved over the old one only after it has run `--version` on the host,
//! so an upgrade that does not run there leaves the working copy as it was. Every
//! command is a fixed string and nothing the host says is run.

use std::path::Path;

use tde_adapters::remote::{ask, copy};
use tde_adapters::runner::Runner;

/// Where the binary lives on the host, relative to its home directory.
const BIN_DIR: &str = ".local/bin";
const BIN: &str = ".local/bin/tde";
const BIN_NEW: &str = ".local/bin/tde.new";

/// A system and architecture, as `uname -sm` names them (an `arm64` is `aarch64`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Target {
    os: String,
    arch: String,
}

impl std::fmt::Display for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.os, self.arch)
    }
}

impl Target {
    /// The system this build runs on, when it is one there is an install for.
    pub(crate) fn here() -> Option<Self> {
        let os = match std::env::consts::OS {
            "linux" => "Linux",
            "macos" => "Darwin",
            _ => return None,
        };
        let arch = match std::env::consts::ARCH {
            a @ ("x86_64" | "aarch64") => a,
            _ => return None,
        };
        Some(Self {
            os: os.to_owned(),
            arch: arch.to_owned(),
        })
    }

    /// Read what `uname -sm` printed.
    fn from_uname(text: &str) -> Result<Self, String> {
        let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
        let words: Vec<&str> = line.split_whitespace().collect();
        let [os, arch] = words.as_slice() else {
            return Err("the host did not say what it is (`uname -sm`)".to_owned());
        };
        let arch = match *arch {
            "arm64" | "aarch64" => "aarch64",
            "x86_64" | "amd64" => "x86_64",
            other => other,
        };
        Ok(Self {
            os: tde_core::text::clean_line(os),
            arch: tde_core::text::clean_line(arch),
        })
    }
}

/// What an install did.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Installed {
    pub(crate) target: Target,
    /// The version line the host had, when it had `tde` there.
    pub(crate) was: Option<String>,
    /// The version line it has now.
    pub(crate) now: String,
    /// Whether a plain `tde` on the host's ssh command path finds it, which is how
    /// `tde host refresh` asks.
    pub(crate) on_path: bool,
}

/// The first non-blank line of `text`, cleaned.
fn first_line(text: &str) -> Option<String> {
    text.lines()
        .find(|l| !l.trim().is_empty())
        .map(|l| tde_core::text::clean_line(l.trim()))
}

/// The last non-blank line of `text`, cleaned: where a program says why it failed.
fn why(text: &str) -> Option<String> {
    text.lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .map(|l| tde_core::text::clean_line(l.trim()))
}

/// Run a fixed command on the host: its stdout when it exits 0, else why not.
fn run(
    runner: &dyn Runner,
    host: &str,
    remote: &str,
    reuse: Option<&Path>,
) -> Result<String, String> {
    let out = ask(runner, host, remote, reuse)?;
    if out.code == Some(0) {
        Ok(out.stdout)
    } else {
        Err(why(&out.stderr)
            .or_else(|| why(&out.stdout))
            .unwrap_or_else(|| format!("`{remote}` exited with {:?}", out.code)))
    }
}

/// Install the binary `exe`, which prints `version` for `--version` and is built for
/// `here`, on `host`.
pub(crate) fn install(
    runner: &dyn Runner,
    host: &str,
    exe: &Path,
    here: &Target,
    version: &str,
    reuse: Option<&Path>,
) -> Result<Installed, String> {
    let uname = run(runner, host, "uname -sm", reuse).map_err(|e| {
        format!("cannot tell what {host} is: {e} (only Linux and macOS hosts are supported)")
    })?;
    let target = Target::from_uname(&uname)?;
    if &target != here {
        return Err(format!(
            "{host} is {target} and this machine is {here}: there is no build for it (no \
             release pipeline yet, so tde only installs itself on a host like this one)"
        ));
    }
    let was = run(runner, host, &format!("{BIN} --version"), reuse)
        .ok()
        .and_then(|t| first_line(&t));
    run(runner, host, &format!("mkdir -p {BIN_DIR}"), reuse)
        .map_err(|e| format!("cannot make ~/{BIN_DIR} on {host}: {e}"))?;
    // From here a failure removes the half-installed copy and leaves the old one.
    let undo = |e: String| {
        let _ = ask(runner, host, &format!("rm -f {BIN_NEW}"), reuse);
        e
    };
    let sent = copy(runner, exe, host, BIN_NEW, reuse).map_err(undo)?;
    if sent.code != Some(0) {
        return Err(undo(format!(
            "cannot copy to {host}: {}",
            why(&sent.stderr).unwrap_or_else(|| format!("scp exited with {:?}", sent.code))
        )));
    }
    run(runner, host, &format!("chmod 755 {BIN_NEW}"), reuse).map_err(undo)?;
    let ran = run(runner, host, &format!("{BIN_NEW} --version"), reuse)
        .map_err(|e| undo(format!("the copy does not run on {host}: {e}")))?;
    let now = first_line(&ran).unwrap_or_default();
    if now != version {
        return Err(undo(format!(
            "the copy on {host} says `{now}`, not `{version}`: nothing was replaced"
        )));
    }
    run(runner, host, &format!("mv -f {BIN_NEW} {BIN}"), reuse)
        .map_err(|e| format!("cannot put it in place on {host}: {e}"))?;
    let on_path = run(runner, host, "tde --version", reuse)
        .ok()
        .and_then(|t| first_line(&t))
        .is_some_and(|l| l == version);
    Ok(Installed {
        target,
        was,
        now,
        on_path,
    })
}

/// What to say of an install, on lines.
pub(crate) fn report(host: &str, done: &Installed) -> String {
    let (verb, then) = match &done.was {
        Some(was) if *was == done.now => ("reinstalled", String::new()),
        Some(was) => ("installed", format!(", was {was}")),
        None => ("installed", String::new()),
    };
    let mut out = format!(
        "{host}: {verb} {} ({}) in ~/{BIN}{then}\n",
        done.now, done.target
    );
    if !done.on_path {
        out.push_str(&format!(
            "note: a plain `tde` does not find it on {host}'s ssh path, so `tde host refresh` \
             will still say there is no tde there; put ~/{BIN_DIR} on the PATH that ssh \
             commands get (for example in ~/.ssh/environment or the shell's non-interactive \
             startup file)\n"
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::io;
    use std::path::PathBuf;

    use tde_adapters::runner::CommandOutput;

    use super::*;

    const V: &str = "tde 1.2.3";

    fn here() -> Target {
        Target {
            os: "Linux".to_owned(),
            arch: "x86_64".to_owned(),
        }
    }

    /// A host that answers by what it is asked, and remembers every command.
    struct Host {
        calls: RefCell<Vec<String>>,
        uname: &'static str,
        /// What `tde --version` says at the old place: `None` is no tde there.
        old: Option<&'static str>,
        /// What the copy says for `--version`.
        copy: Result<&'static str, &'static str>,
        scp_fails: bool,
        on_path: bool,
        /// What a plain `tde --version` says when `on_path`.
        path_says: &'static str,
    }

    impl Host {
        fn new() -> Self {
            Self {
                calls: RefCell::default(),
                uname: "Linux x86_64\n",
                old: Some("tde 1.0.0\n"),
                copy: Ok("tde 1.2.3\n"),
                scp_fails: false,
                on_path: true,
                path_says: "tde 1.2.3\n",
            }
        }

        fn calls(&self) -> Vec<String> {
            self.calls.borrow().clone()
        }
    }

    impl Runner for Host {
        fn run(&self, program: &str, args: &[&str]) -> io::Result<CommandOutput> {
            // The command is the last word of ssh, the whole line of scp.
            let line = format!("{program} {}", args.join(" "));
            let cmd = if program == "ssh" {
                args.last().copied().unwrap_or("").to_owned()
            } else {
                line.clone()
            };
            self.calls.borrow_mut().push(cmd.clone());
            Ok(match cmd.as_str() {
                "uname -sm" => CommandOutput::ok(self.uname),
                ".local/bin/tde --version" => match self.old {
                    Some(v) => CommandOutput::ok(v),
                    None => CommandOutput::failed(127, "tde: not found"),
                },
                ".local/bin/tde.new --version" => match self.copy {
                    Ok(v) => CommandOutput::ok(v),
                    Err(e) => CommandOutput::failed(1, e),
                },
                "tde --version" if self.on_path => CommandOutput::ok(self.path_says),
                "tde --version" => CommandOutput::failed(127, "tde: command not found"),
                _ if program == "scp" && self.scp_fails => {
                    CommandOutput::failed(1, "Permission denied")
                }
                _ => CommandOutput::ok(""),
            })
        }

        fn read(&self, _path: &str) -> io::Result<String> {
            Err(io::Error::from(io::ErrorKind::NotFound))
        }
    }

    fn go(host: &Host) -> Result<Installed, String> {
        install(
            host,
            "me@vps",
            &PathBuf::from("/bin/tde-x"),
            &here(),
            V,
            None,
        )
    }

    #[test]
    fn a_host_like_this_one_gets_the_binary_through_a_temporary_name_then_in_place() {
        let host = Host::new();
        let done = go(&host).expect("installed");
        assert_eq!(done.was.as_deref(), Some("tde 1.0.0"));
        assert_eq!(done.now, "tde 1.2.3");
        assert!(done.on_path);
        let calls = host.calls();
        let at = |needle: &str| {
            calls
                .iter()
                .position(|c| c.contains(needle))
                .unwrap_or_else(|| panic!("no `{needle}` in {calls:?}"))
        };
        let exact = |cmd: &str| {
            calls
                .iter()
                .position(|c| c == cmd)
                .unwrap_or_else(|| panic!("no `{cmd}` in {calls:?}"))
        };
        assert!(at("uname -sm") < at("mkdir -p .local/bin"));
        assert!(at("mkdir -p .local/bin") < at("scp "));
        assert!(at("scp ") < at("chmod 755 .local/bin/tde.new"));
        assert!(at("chmod 755") < at(".local/bin/tde.new --version"));
        assert!(
            at(".local/bin/tde.new --version") < exact("mv -f .local/bin/tde.new .local/bin/tde")
        );
        let scp = &calls[at("scp ")];
        assert!(
            scp.ends_with("-- /bin/tde-x me@vps:.local/bin/tde.new"),
            "the options end before the file and the host: {scp}"
        );
    }

    #[test]
    fn a_host_of_another_kind_gets_nothing_and_is_told_why() {
        for uname in ["Linux aarch64\n", "Darwin arm64\n", "Linux armv7l\n"] {
            let host = Host {
                uname,
                ..Host::new()
            };
            let err = go(&host).expect_err(uname);
            assert!(err.contains("there is no build for it"), "{err}");
            assert!(
                !host
                    .calls()
                    .iter()
                    .any(|c| c.contains("scp") || c.contains("mkdir")),
                "nothing is sent to a host with no build: {:?}",
                host.calls()
            );
        }
        // An arm64 mac and an aarch64 Linux are told apart by system, not mixed up.
        let mac = Target::from_uname("Darwin arm64\n").expect("read");
        assert_eq!(mac.to_string(), "Darwin aarch64");
    }

    #[test]
    fn a_host_that_cannot_say_what_it_is_is_not_written_to() {
        let host = Host {
            uname: "\n",
            ..Host::new()
        };
        assert!(go(&host).expect_err("no answer").contains("did not say"));
        assert!(!host.calls().iter().any(|c| c.contains("scp")));
    }

    #[test]
    fn a_copy_that_does_not_run_there_is_removed_and_the_old_tde_stays() {
        let host = Host {
            copy: Err("GLIBC_2.39 not found"),
            ..Host::new()
        };
        let err = go(&host).expect_err("does not run");
        assert!(err.contains("does not run on me@vps"), "{err}");
        assert!(err.contains("GLIBC_2.39 not found"), "{err}");
        let calls = host.calls();
        assert!(
            calls.iter().any(|c| c == "rm -f .local/bin/tde.new"),
            "{calls:?}"
        );
        assert!(
            !calls.iter().any(|c| c.starts_with("mv ")),
            "the working copy is never replaced: {calls:?}"
        );
    }

    #[test]
    fn a_copy_that_says_another_version_is_not_put_in_place() {
        let host = Host {
            copy: Ok("tde 9.9.9\n"),
            ..Host::new()
        };
        let err = go(&host).expect_err("wrong version");
        assert!(err.contains("`tde 9.9.9`, not `tde 1.2.3`"), "{err}");
        assert!(!host.calls().iter().any(|c| c.starts_with("mv ")));
    }

    #[test]
    fn an_upload_scp_refuses_is_cleaned_up_and_says_what_scp_said() {
        let host = Host {
            scp_fails: true,
            ..Host::new()
        };
        let err = go(&host).expect_err("refused");
        assert!(
            err.contains("cannot copy to me@vps: Permission denied"),
            "{err}"
        );
        assert!(host.calls().iter().any(|c| c == "rm -f .local/bin/tde.new"));
    }

    #[test]
    fn a_first_install_says_so_and_an_unfindable_tde_is_flagged() {
        let host = Host {
            old: None,
            on_path: false,
            ..Host::new()
        };
        let done = go(&host).expect("installed");
        assert_eq!(done.was, None);
        assert!(!done.on_path);
        let said = report("vps", &done);
        assert!(
            said.starts_with("vps: installed tde 1.2.3 (Linux x86_64) in ~/.local/bin/tde\n"),
            "{said}"
        );
        assert!(
            said.contains("does not find it on vps's ssh path"),
            "{said}"
        );
    }

    #[test]
    fn an_older_tde_found_first_on_the_path_is_flagged_too() {
        let host = Host {
            path_says: "tde 0.9.0\n",
            ..Host::new()
        };
        let done = go(&host).expect("installed");
        assert!(!done.on_path, "a different tde answers to the plain name");
    }

    #[test]
    fn an_upgrade_names_the_old_version_and_a_repeat_says_reinstalled() {
        let done = go(&Host::new()).expect("upgraded");
        assert_eq!(
            report("vps", &done),
            "vps: installed tde 1.2.3 (Linux x86_64) in ~/.local/bin/tde, was tde 1.0.0\n"
        );
        let same = Host {
            old: Some("tde 1.2.3\n"),
            ..Host::new()
        };
        let done = go(&same).expect("again");
        assert!(report("vps", &done).starts_with("vps: reinstalled tde 1.2.3"));
    }
}
