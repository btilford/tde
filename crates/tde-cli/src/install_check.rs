//! `tde doctor`: which `tde` the PATH finds, and whether it runs from anywhere.
//!
//! Agents' hooks, `tde keys export` and `tde shell init` call `tde` by name, from
//! whatever folder the agent or the multiplexer is in. A mise-managed Rust exposes the
//! cargo bin folder, so mise puts a shim named `tde` on the PATH, usually ahead of that
//! folder. The shim resolves only where a Rust version is set: with no global version,
//! `tde` works inside a project that pins Rust and fails everywhere else. This checks
//! for that case. It only reads: it runs `mise which tde` from a neutral folder.

use std::ffi::OsStr;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use tde_adapters::runner::Runner;

/// The program's file name on this platform.
const EXE: &str = if cfg!(windows) { "tde.exe" } else { "tde" };

/// The first `tde` in `path_var` (the PATH), when there is one.
pub fn on_path(path_var: Option<&OsStr>) -> Option<PathBuf> {
    std::env::split_paths(path_var?)
        .map(|dir| dir.join(EXE))
        .find(|p| p.is_file())
}

/// Whether `p` is a mise shim: a file in a `shims` folder under a `mise` folder.
fn is_mise_shim(p: &Path) -> bool {
    let parts: Vec<_> = p
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
        .collect();
    parts.windows(2).any(|w| w[0] == "mise" && w[1] == "shims")
}

/// The doctor's lines about the `tde` on the PATH. `neutral` is a folder with no
/// project config of its own (the temp folder), where the shim must still resolve.
pub fn report(path_var: Option<&OsStr>, runner: &dyn Runner, neutral: &Path) -> String {
    let mut out = String::new();
    let Some(found) = on_path(path_var) else {
        let _ = writeln!(
            out,
            "tde on PATH: not found (agents' hooks and the multiplexer bindings call `tde` by name)"
        );
        return out;
    };
    let _ = writeln!(out, "tde on PATH: {}", found.display());
    if !is_mise_shim(&found) {
        return out;
    }
    let dir = neutral.to_string_lossy();
    let resolves = runner
        .run("mise", &["-C", &dir, "which", "tde"])
        .is_ok_and(|o| o.success() && !o.stdout.trim().is_empty());
    if resolves {
        let _ = writeln!(out, "  a mise shim; it resolves outside projects too");
    } else {
        let _ = writeln!(
            out,
            "  warning: a mise shim that does not resolve outside a project that pins Rust,\n  \
             so hooks and bindings fail in other folders. Set a global Rust:\n  \
             `mise use -g rust@stable`, or put the cargo bin folder ahead of mise's shims."
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tde_adapters::runner::{CommandOutput, FixtureRunner};

    use super::*;

    /// A scratch PATH with `tde` in `rel` under a fresh folder, and the folder.
    fn path_with(name: &str, rel: &str) -> (std::ffi::OsString, PathBuf) {
        let root =
            std::env::temp_dir().join(format!("tde-install-check-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join(rel);
        fs::create_dir_all(&dir).expect("mkdir");
        fs::write(dir.join(EXE), "").expect("tde");
        let path = std::env::join_paths([root.join("empty"), dir]).expect("PATH");
        (path, root)
    }

    #[test]
    fn a_plain_install_needs_no_mise() {
        let (path, root) = path_with("plain", "cargo/bin");
        let out = report(Some(&path), &FixtureRunner::new(), &root);
        assert!(out.starts_with("tde on PATH: "), "{out}");
        assert!(out.contains("cargo"), "{out}");
        assert!(!out.contains("mise"), "{out}");
    }

    #[test]
    fn a_shim_that_fails_outside_projects_warns_with_the_fix() {
        let (path, root) = path_with("shim-broken", "mise/shims");
        let neutral = root.to_string_lossy().into_owned();
        let runner = FixtureRunner::new().with(
            &format!("mise -C {neutral} which tde"),
            CommandOutput::failed(1, "No version is set for shim: tde"),
        );
        let out = report(Some(&path), &runner, &root);
        assert!(out.contains("warning: a mise shim"), "{out}");
        assert!(out.contains("mise use -g rust@stable"), "{out}");
    }

    #[test]
    fn a_shim_that_resolves_everywhere_is_fine() {
        let (path, root) = path_with("shim-ok", "mise/shims");
        let neutral = root.to_string_lossy().into_owned();
        let runner = FixtureRunner::new().with(
            &format!("mise -C {neutral} which tde"),
            CommandOutput::ok("/path/to/cargo/bin/tde\n"),
        );
        let out = report(Some(&path), &runner, &root);
        assert!(out.contains("resolves outside projects too"), "{out}");
        assert!(!out.contains("warning"), "{out}");
    }

    #[test]
    fn no_mise_at_all_counts_as_a_shim_that_does_not_resolve() {
        let (path, root) = path_with("shim-no-mise", "mise/shims");
        let out = report(Some(&path), &FixtureRunner::new(), &root);
        assert!(out.contains("warning"), "{out}");
    }

    #[test]
    fn no_tde_on_the_path_says_so() {
        let out = report(None, &FixtureRunner::new(), Path::new("/"));
        assert!(out.contains("not found"), "{out}");
    }
}
