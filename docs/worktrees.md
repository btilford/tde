# Worktrees

tde keeps a record of every worktree it manages, on every host (decision 9). The
record is the source of truth: cleanup and the `repo › worktree` lens trust it.
Git state is never stored; it is read fresh from each worktree.

## Records

Records live in a SQLite database, `$XDG_STATE_HOME/tde/tde.db` (by default
`~/.local/state/tde/tde.db`; `TDE_STATE_DIR` overrides the directory). tde creates
the database and migrates it forward on open (`PRAGMA user_version`), and refuses one
written by a newer tde.

A record holds:

| Field | What |
| --- | --- |
| `feature` | The feature (work item) the worktree belongs to |
| `repo` | The repo name |
| `host` | The host it lives on |
| `path` | Its directory, laid out by `worktree.path` ([config](config.md#worktrees)) |
| `repo_path` | The repo's main checkout, where `git worktree list` finds it again |
| `branch` | The branch checked out (none when detached) |
| `base` | The branch it was cut from |
| `work_item` | A link to the story, issue, handoff or plan |
| `created` | When it was created (unix seconds) |
| `origin` | `tde` (made by tde) or `adopted` |
| `steps` | The state of each setup step: `pending`, `running`, `done`, `failed`, `skipped` |

## `tde worktree ls [--feature F] [--json]`

Lists the records with their git state, read through `git` (never writing: every
call passes `--no-optional-locks`):

```console
$ tde worktree ls
FEATURE     REPO  BRANCH           STATE                       SYNC                PATH
big-change  api   feat/big-change  dirty 2                     1 to push           ~/worktrees/big-change/api
big-change  web   feat/big-change  clean                       pushed, 3 behind    ~/worktrees/big-change/web
spike       api   spike/try        missing                     -                   ~/worktrees/spike/api
docs        site  docs/intro       clean, branch now docs/new  no upstream         ~/worktrees/docs/site

2 records disagree with git: `tde worktree repair` fixes the records (it never touches files)
```

- **STATE**: `clean` or `dirty N` (changed, staged and untracked files), or a drift:
  `missing` (the directory is gone), `exists but is not a git worktree` (the
  directory is there but has no `.git`, or git places it in a different checkout),
  `branch now X` (another branch is checked out). A record on another host shows `on <host>`; its git state
  is not read from here.
- `error`: the state could not be read: git is not on `PATH`, refused the repo
  (`safe.directory`), or a path could not be checked. That says nothing about the
  worktree, so it is not drift. `ls` names the error on stderr and exits 1.
- **SYNC**: `pushed` when the upstream has every commit, `N to push`, `N behind`,
  `no upstream`, or `upstream gone`.

`--json` prints every record field plus `git` (`branch`, `upstream`,
`upstream_exists`, `ahead`, `behind`, `changes`, `dirty`, `pushed`; `null` when not
read), `drift` (`null`, or `{"kind": "missing" | "not-a-worktree" | "branch", ...}`)
and `error` (`null`, or why the state could not be read).

## `tde worktree adopt [REPO...] [--feature F] [--dry-run]`

Imports worktrees that already exist, so switching from workmux or worktrunk loses
nothing. For each repo (a checkout or any of its worktrees; the current directory by
default) it reads `git worktree list --porcelain` and records every linked worktree
not recorded yet. The main checkout is not a managed worktree and is skipped, as are
worktrees whose directory is gone.

The feature is `--feature` (a directory name: see [Names](config.md#names-what-is-rewritten-and-what-is-rejected)), else the one in the path (the `worktree.path` template run
backwards: `~/worktrees/big-change/api` is feature `big-change`), else the branch,
else the directory name.

Adopt is read-only on the file system: it runs `git worktree list` and writes only
tde's database. It reads git alone, not worktrunk or workmux metadata: both keep their
worktrees as plain git worktrees, so `git worktree list` sees all of them, and neither
documents a stable on-disk format for anything more. Adopted records have no `base`
or `work_item`.

## `tde worktree repair [--feature F] [--dry-run] [--forget PATH|FEATURE]`

Makes drifted records match git again. It changes records only and never touches
files.

- **moved**: the directory is gone, but the repo has the record's branch checked out
  in another worktree that no record names: the record follows it. Two stale
  records never move to the same path: the first takes it, the next is forgotten.
- **branch**: another branch is checked out: the record takes it.
- **gone**: the directory is gone, the repo is there, and git confirms it (the
  worktree is not listed, or git marks it prunable) with the branch nowhere else:
  the record is forgotten.
- **kept**: drifted, but nothing confirms the worktree is gone, so the record is
  left as is: a directory that exists but is not a git worktree (an empty mount
  point of an unmounted disk, say), a worktree whose repo is missing too, or one git
  still lists (locked). `--forget <path|feature>` forgets these, and only these:
  a record that matches git is never forgotten.

A record whose state cannot be read (git missing or refusing, an unreadable path)
is left exactly as it is, named on stderr, and `repair` exits 1.

`repair` reads the records and runs git with no lock held, then applies the fixes in
one short database transaction; a record that changed in between is skipped and
reported. `--dry-run` prints the same lines prefixed with `would`, changes nothing,
and takes no write lock.
