# AGENTS.md

Guidance for coding agents working in this repo. `CLAUDE.md` is a symlink to this file.

## What this repo is

tde, a terminal development environment for projects, sessions and coding agents.
Status: early. The Cargo workspace is in place (`crates/`: `tde-core`, `tde-proto`,
`tde-adapters`, `tde-store`, `tde-daemon`, `tde-cli`, `tde-tui`, `tde-mcp`). The
binary `tde` is in `tde-cli`. Config, theme tokens and icon sets are in `tde-core`.
Most subcommands are stubs that print "not implemented yet".

## Gates: read before your first commit

This repo is published on GitHub. Two gates guard every commit and every commit message,
and both run again in CI:

1. **betterleaks** (`.betterleaks.toml`): credentials.
2. **`scripts/no-local-values.sh`**: private content that is not a credential.
   Home paths, email addresses, private IP addresses, phone numbers, and anything
   on the machine's untracked denylists (hostnames, employer and client names).

Hooks run through hk (`hk.pkl`). Where the dotfiles git package is stowed they are
registered globally through git config and need no install; otherwise run
`mise install && mise run hooks`. **Never run `hk install --global`.**

Rules:

- **Never commit with `--no-verify`.** If a gate fires, fix the content.
- Commit messages are scanned like files. Do not paste paths, hostnames, emails or
  log output with real values into a message.
- Use placeholders in docs, tests and examples: `/path/to/project`, `$HOME/...`,
  `my-host`, `example.com`, `user@example.com`, and the RFC5737 ranges
  `192.0.2.x`, `198.51.100.x`, `203.0.113.x`.
- Never add a `paths` allowlist to `.betterleaks.toml`. Exempt a false positive by
  its form (a regex on the line), and say why in a comment.
- No `.env`, `.mcp.json` or `.claude/settings.local.json` in commits; they are
  gitignored for that reason.

The private-content gate is maintained in this repo until a shared tool replaces it
in CI:

- After any edit to `scripts/no-local-values.sh`, refresh the pin
  (`sha256sum scripts/no-local-values.sh | cut -d' ' -f1 > scripts/no-local-values.sha256`)
  and run `mise run test:private-gate`; `--check-pin` fails on drift.
- Never commit a file of private values or of their hashes: a hash lets anyone
  confirm a guess. CI checks generic shapes only.
- Optional `.no-local-values.exclude` lists paths the gate skips.
- A line carrying the marker `gate-allow` opts out of the shape checks only (never
  the machine's denylists). Use it for a deliberate, documented false positive.
- CI gates every commit message plus the PR/MR title and body with
  `sh scripts/no-local-values.sh --range BASE HEAD` (prints SHAs, not content).

Run the gates by hand:

```sh
mise run lint:secrets   # betterleaks over tracked content
mise run lint:private   # private-content gate over the whole tree
mise run test:private-gate  # regression tests for the private-content gate
mise run lint:history   # betterleaks over full history
hk check --all          # both, through hk
```

## Git

- GitHub is the primary repo. Default branch `master`; branch new
  work from fetched `master` and open a pull request. `master` takes PRs only, with
  all checks green. Never push to it, never force-push.
- Conventional Commits (`feat:`, `fix:`, `chore:`, `docs:` ...).
- Stacked branches (where the git-spice tool tracks the repo) go through it
  (`git-spice branch create`), not hand-rebasing.

## Rust workspace

Gates: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`cargo test --workspace` and `cargo deny check`, all run in CI on Linux
(`.github/workflows/ci.yml`, `security.yml`). Locally, `hk.pkl` runs clippy on commit; run the rest by hand.

- Exact crate versions in `[workspace.dependencies]` and a committed `Cargo.lock`.
- No crate-level `#![allow(clippy::...)]` to get to green. Do not widen `deny.toml`.
- Keep code portable: no Linux-only APIs outside `cfg`. macOS (tier 1) and Windows
  (tier 2) have no CI runner yet; `cargo check --target aarch64-apple-darwin` and
  `--target x86_64-pc-windows-msvc` typecheck them from Linux.
- tde never writes `~/.config/tde/config.yaml` or any rc file. Tests use
  `--config` or `TDE_CONFIG` with a scratch path.

## Screenshots and the demo

Screenshots are validation, not history. Only a short list is committed.

- **Changed how a surface looks?** Run `mise run media:shots`. It captures every
  scene into `target/media/shots/` (gitignored). Compare the changed surfaces with
  the mockups and fix what differs. Never commit those captures.
- **Commit images only for the docs set.** `docs/tapes/docs-shots.txt` lists the
  shots in `docs/screenshots/`: one per surface, plus a few Linux/macOS pairs. If
  your change touched one of them, run `mise run media:docs` and commit the result.
  It rewrites only this OS's files (Linux: `<shot>.png`, macOS: `<shot>-macos.png`).
  Do not add to the list to illustrate a state: describe it in the doc instead.
  `scripts/check-images.sh` (hook and CI) rejects any other image.
- **Added a surface or a state?** Add a scene to `docs/tapes/scenes/` first.
- **Shipped a feature?** Add its section to `docs/tapes/demo.tape`, in the order a
  new user meets it, then run `mise run media:demo` and commit `docs/demo.gif`.
- **Then show the reviewer.** If the branch changed `docs/screenshots/` or
  `docs/demo.gif`, run `mise run media:mr` (see `docs/media.md`). For other changed
  surfaces, attach the captures from `target/media/shots/` to the PR by hand.

Captures use `--fake` sample data under a throwaway HOME in `target/`, never this
machine. Do not point a tape at real data, and never put a local path in a tape.
`docs/media.md` has the details. History of past screenshots lives outside the repo
(`mise run media:archive`).

## The site

`site/` is hand-written static HTML and CSS: no build step, no framework, no external
requests. `scripts/site-stage.sh` copies it to `target/site/` and adds
`docs/demo.gif` and `docs/screenshots/` as `assets/img/`. `scripts/site-check.sh` checks
every local link and anchor. Pages link to the repo as `@REPO@`, filled in by the
stage script (from `GITHUB_REPOSITORY` in CI); every other link is relative. The `pages` workflow runs both on PRs; it deploys only on
`master` and only when the repo variable `PAGES_PUBLISH` is `true`. Do not enable
Pages or set that variable.

Page text restates commands from `tde --help`; when a command or flag changes, change
the page too, or link to the doc instead of copying it.
