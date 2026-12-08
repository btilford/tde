# Security Policy

## Reporting a vulnerability

Report privately through GitHub's private vulnerability reporting: the **Report a
vulnerability** button under this repository's Security tab. Please do not open a
public issue for a vulnerability.
Include a description, the affected commit, and the smallest reproduction you can.
This is a personal project, so there is no SLA.

## Supported versions

Pre-release. Only the current `master` is supported.

## Secrets and private content

No credential and no machine-local value belongs in this repository. Two gates run
on every commit and in CI:

| Gate | Catches | Where |
| --- | --- | --- |
| `betterleaks` (`.betterleaks.toml`) | credentials: the default rule set plus custom rules for npm tokens, app passwords, literal `export SECRET=`, and literal credential values in JSON/YAML | pre-commit, commit-msg, CI (full history) |
| `scripts/no-local-values.sh` | private content that is not a credential: home paths, email addresses, private IPs, phone numbers; locally also the machine's untracked denylists of hostnames and names | pre-commit, commit-msg, CI (whole tree, shapes only) |

`scripts/no-local-values.sh` is maintained in this repo until a shared tool replaces
it in CI. It is pinned by `scripts/no-local-values.sha256`: refresh the pin after any
edit, and `scripts/test-no-local-values.sh` covers its failure modes. A line may opt
out of the shape checks with the marker `gate-allow`, and `.no-local-values.exclude`
may list skipped paths. CI also gates every commit message and the PR title and body
(`--range`). The gate fails, rather than passes, when git fails or it scanned
nothing. No list of private values, or of their hashes, is ever committed.

Exemptions are by form (a placeholder shape), never by path: a path allowlist would
also hide whatever that path ever held in history.

If you believe a credential was committed here at any point, report it privately as
above rather than opening an issue. History is published, and an issue is a pointer
to the blob.
