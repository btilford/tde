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

## `tde worktree new <FEATURE> [REPO...] [--branch B] [--base REF] [--ticket ID] [-S HOST] [--dry-run]`

Starts a feature: one worktree per repo (a checkout or any of its worktrees; the
current directory by default), at the `worktree.path` template, each on a new branch.

- **Base.** The fetched `origin/<default branch>`, unless `--base` names another ref.
  The default branch is what the remote says (`git ls-remote --symref origin HEAD`),
  so a default renamed since the clone is followed; only when origin cannot be
  reached is the local `origin/HEAD` used, with a warning that it may be stale. That
  branch is fetched by exact refspec (`refs/heads/<default>:refs/remotes/origin/<default>`),
  so a branch the remote no longer has fails the fetch. It never branches from the
  local default branch, which may be stale or dirty. A repo with no `origin` needs
  `--base`.
- **Branch.** `--branch` as given: an invalid name is refused with git's reason,
  never rewritten. Without it, the `worktree.branch` template (default `{feature}`),
  made a valid name. The branch has no upstream, so a push never lands on the base.
- **Ticket.** `--ticket ID` fills `{ticket}` in both templates and is recorded as the
  work item. A template with `{ticket}` and no `--ticket` is an error.
- **Feature.** One directory name (see
  [Names](config.md#names-what-is-rewritten-and-what-is-rejected)); refused, not
  rewritten, since `tde cd` looks it up by that name.
- **git-spice.** In a repo git-spice tracks (`refs/spice/data`), the branch is
  tracked with `git-spice branch track <branch> --base <default>`, so stack commands
  see it. A git-spice that is missing or fails leaves the worktree made and the
  `git-spice` step `skipped` or `failed`.
- **Host.** `-S` takes only this host for now.

It works in three phases, so a bad repo stops it before anything changes: plan
(read-only: names, paths, the default branch, a path or branch that already exists,
a path an old record still names, which `tde worktree repair --forget <path>` clears),
then fetch every repo and check every base, then `git worktree add` each, track it,
and record it. A worktree made but not recorded (the database failed) is reported as
such. `--dry-run` runs only the read-only probes of the plan, changes nothing, and
prints each command and step:

```console
$ tde worktree new big-change /path/to/api --dry-run
would create  big-change/api  ~/worktrees/big-change/api  (branch big-change from origin/master)
  git -C /path/to/api fetch --quiet origin +refs/heads/master:refs/remotes/origin/master
  git -C /path/to/api rev-parse --verify --quiet origin/master^{commit}
  git -C /path/to/api worktree add --quiet --no-track -b big-change /path/to/worktrees/big-change/api origin/master
  record big-change/api in the worktree database
```

## `tde cd <FEATURE> [REPO]`

Prints the directory of a feature's worktree on this host: the repo's, or without
`REPO`, the directory that holds all of the feature's worktrees
(`~/worktrees/big-change` with the default template). A program cannot change its
shell's directory, so `tde shell init <shell>` prints a `tde` function that makes
`tde cd` a real `cd` and passes every other command to the binary. tde never edits
an rc file; add the line yourself:

```sh
eval "$(tde shell init zsh)"     # zsh, ~/.zshrc
eval "$(tde shell init bash)"    # bash, ~/.bashrc
tde shell init fish | source     # fish, ~/.config/fish/config.fish
```

## `tde new [LABEL] [--story SLUG] [--repo PATH...] [-c DIR] [--dry-run] [-- COMMAND...]`

Starts a session in the multiplexer tde runs in, else `default_mux`, and switches to
it when inside one. With `--story`, it first runs `tde worktree new <SLUG>` for each
`--repo` (default `-c`, else the current directory; `--branch`, `--base` and
`--ticket` pass through) and starts the session in the worktree, or in the directory
that holds them. The session is named `LABEL`, else the story. `COMMAND` runs in it
instead of a shell, passed as arguments, never through a shell. With nowhere to start
a session, it fails before making any worktree.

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

## Sessions in a worktree

A session belongs to the checkout its first pane's directory is in (tde's own panes
do not count). A linked worktree's session is a worktree under the project of the
repo's main checkout, whatever made the worktree: `git worktree add`, workmux or
worktrunk. tde asks git (`rev-parse --git-common-dir`), so the nav's project lens
shows `api-lint` beside `api`, not as a project of its own. workmux names its sessions
`<icon> <worktree>`; tde shows them, and matches them to a project's session, without
the icon.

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
one short database transaction; a record that changed in between is skipped, printed
as `skipped`, and `repair` exits 1. A `--forget` that names no record is an error. `--dry-run` prints the same lines prefixed with `would`, changes nothing,
and takes no write lock.

## `tde worktree snapshot [WORKTREE|WORK-ITEM] [--sink S] [--output PATH|CMD] [--force] [--dry-run]`

Writes a markdown summary note for a worktree, so closing it loses nothing:

- **What was done**: the turns its agents finished, per session (agent and pane,
  how many, first and last time).
- **What is in progress**: the sessions whose latest state is not finished (a turn
  done, idle, or the session closed), with that state and when.
- **What is next**: finish each of those sessions, plus what `git status` says is
  left: uncommitted changes, unpushed commits, a branch with no upstream. Git is
  read only for a worktree on this host.
- **Links**: the record, path, branch and base, the work item as `[[link]]`, the
  `git log --oneline <base>..<branch>` command for its commits, and the event log
  the counts come from. Commits and metrics are linked, not copied.
- **Resume**: a shell block (`cd`, `git switch`) and a one-line prompt to paste to
  an agent.

The target is a record id, or a work item: every record linked to it, one note per
repo. With neither, the record whose path holds the current directory. Events are
read from the last 30 days of the event log.

Sinks:

- **vault** (default): `<id>.md` in `--output`, else `$TDE_SNAPSHOT_DIR`, else
  `worktree.snapshot_dir` from the config (see [config.md](config.md#worktrees)).
  With none set it writes nothing and exits 0, so it is safe to leave on.
- **directory**: the same file in `--output` (required).
- **command**: the note on the stdin of `--output` (required), run by `sh -c`
  (`cmd /C` on Windows).
- **off**: nothing.

The note id is `snapshot-<feature>-<repo>-<host>`, so running it again replaces the
same note, and the same feature on two machines makes two notes. `--force` keeps the
old one and writes `<id>-1.md` beside it. A failure exits 1; with several repos, the
others are still written.

When `TDE_SNAPSHOT_DIR` or `worktree.snapshot_dir` is set, `tde hook` runs
`tde worktree snapshot` in the background each time an agent reports `done`, in the
agent's directory. The agent never waits for it, and a snapshot that fails does not
reach it. A config that does not load starts no snapshot. Worktree cleanup will run
it too, once that command exists.

```console
$ TDE_SNAPSHOT_DIR=/path/to/vault/Inbox tde worktree snapshot 3 --dry-run
would write /path/to/vault/Inbox/snapshot-big-change-api-my-host.md (1406 bytes)
```
