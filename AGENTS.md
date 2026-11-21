# AGENTS.md

Guidance for coding agents working in this repo. `CLAUDE.md` is a symlink to this file.

## What this repo is

tde, a terminal development environment for projects, sessions and coding agents.
Status: planning. The Rust workspace (Cargo workspace: `tde-core`, `tde-proto`,
`tde-adapters`, `tde-store`, `tde-daemon`, `tde-cli`, `tde-tui`, `tde-mcp`) does not
exist yet; it is the first implementation story.

## Gates: read before your first commit

This is a public repo. Two gates guard every commit and every commit message, and
both run again in CI:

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

Run the gates by hand:

```sh
mise run lint:secrets   # betterleaks over tracked content
mise run lint:private   # private-content gate over the whole tree
mise run lint:history   # betterleaks over full history
hk check --all          # both, through hk
```

## Git

- Default branch `master`. Branch new work from fetched `origin/master`.
- Conventional Commits (`feat:`, `fix:`, `chore:`, `docs:` ...).
- Stacked branches through git-spice (`git-spice branch create`, `git-spice branch
  submit --no-prompt`), not raw `git push`.

## Once the workspace exists

Gates: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`cargo test --workspace`. Exact crate versions in `Cargo.toml` and a committed
`Cargo.lock`. The `clippy` step in `hk.pkl` is already wired and activates when
`Cargo.toml` appears; add the CI jobs in the same change.
