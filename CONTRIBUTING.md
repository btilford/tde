# Contributing

tde is a personal project and early (0.0.1). Issues and pull requests are welcome;
there is no SLA. For a vulnerability, see [SECURITY.md](SECURITY.md) and do not open
an issue.

## Before you start

For anything bigger than a small fix, open an issue first so the direction fits. The
design decisions and principles are in the [README](README.md) and `docs/`.

## Set up

Rust 1.97 or newer (`mise install` gets the pinned toolchain).

```sh
git clone <this repository>   # URL in the README
cd tde
cargo build
cargo run -p tde-cli -- portal --fake   # sample data; nothing touches your machine
```

Use `--config` or `TDE_CONFIG` with a scratch path when you test config. tde never
writes `~/.config/tde/config.yaml` except through `tde config init`.

## Checks

CI runs these on Linux; run them before you push:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --workspace
cargo deny check
```

Keep code portable: no Linux-only APIs outside `cfg`. macOS and Windows have no CI
runner, so also run `cargo check --target aarch64-apple-darwin` and
`cargo check --target x86_64-pc-windows-msvc` if you touch platform code.

## No private content

Two gates scan every commit, every commit message and the whole tree in CI:
`betterleaks` for credentials and `scripts/no-local-values.sh` for home paths, email
addresses, private IP addresses and phone numbers. Use placeholders in docs, tests and
examples: `/path/to/project`, `$HOME/...`, `my-host`, `user@example.com`, and the
RFC 5737 ranges `192.0.2.x`, `198.51.100.x`, `203.0.113.x`. Hooks run through `hk`:
`mise install && mise run hooks`. Never commit with `--no-verify`.

## Screenshots

Images are an allowlist: only `docs/demo.gif` and the shots listed in
`docs/tapes/docs-shots.txt`. If you changed how a surface looks, run
`mise run media:shots`, compare, and keep those captures out of git. Details in
[docs/media.md](docs/media.md).

## Pull requests

- Branch from `master`; Conventional Commits (`feat:`, `fix:`, `docs:` ...).
- Fill in the PR template, including how the change was written. AI-assisted work is
  fine; you are the author and answer for every line.
- Keep it small (about 400 changed lines, excluding generated files). Split it or say
  why it cannot be.
- All checks must pass before merge.

By contributing you agree your work is released under the [MIT license](LICENSE).
