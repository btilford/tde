# Projects

Projects and directories appear in the portal without new setup. Four sources feed one
set, and one directory is one project however many sources find it. The exception is a
directory you give more than one name, below.

| Source | What it gives | Config |
| --- | --- | --- |
| `projects.entries` | Named directories, with an optional startup command | `entries` |
| sesh | The sessions of your sesh config, read in place | `sesh`, `sesh_path` |
| Roots | Every git or jj repo under a directory, to a depth | `roots`, `depth`, `ignore` |
| zoxide | The directories you visit, and their scores | `zoxide` |

A directory takes its name from the first source in that order. Later sources only add
what it lacks, and zoxide adds its score.

### One directory, several names

sesh starts one session per `[[session]]`, so two sessions may share a directory and
differ in name and `startup_command`: `notes` (a shell) and `reviews` (`gh dash`), say.
tde does the same. Every name the config's `entries` or sesh give a directory is a
project of its own in the portal, and choosing it starts (or switches to) the session of
that name, with that entry's command.

- The **first** name keeps the directory's ids, the ones it has when it is named once
  (`project:example.com/team/api`, or `project:<host>:<path>`), so bookmarks and history
  on it still hold. It also takes the scan's root and zoxide's score.
- Each **further** name is `project:<host>:<path>#<name>`, on that host only.
- The same name and directory twice (a config entry and the sesh session it was
  imported from) is one project, and the config entry wins: its command, not sesh's.
- A config entry and a sesh session with **different** names on one directory both
  show. The config entry is first, so it keeps the directory's ids.

**The order of the names decides which one owns the directory's ids.** "First" means
the order of `entries`, then the order of the `[[session]]` blocks in `sesh.toml`. Swap
two sessions on one directory, or add a config entry for a directory sesh already
names, and the ids move to the other name.

- **Bookmarks follow their name.** A bookmark keeps the name it was made on, so when its
  id now belongs to another name, it goes to the name it was made on, in the same
  directory. The match is made each time tde loads the bookmarks. A bookmark made in
  the portal stores the new id only when that bookmark is saved again (given a letter,
  say); one in the config keeps its id and is matched each time. A bookmark whose name
  is no longer on that directory keeps the id.
- **A bookmark whose id is gone** is matched by name and kind, as before: first in its
  own directory, then any item of that name.
- **Frecency and zoxide's score follow the ids.** Visits are kept by id alone, with no
  name to check, so after a reorder the visit history counts for the name that is now
  first. To avoid it, keep the order of names on a shared directory stable.

```yaml
projects:
  roots: [~/src, ~/work]
  depth: 3                 # levels below a root; 1 is its children (default 3, at most 8)
  ignore: [archive, "*-old"]   # names; a leading or trailing * matches the other end
  zoxide: repos            # repos (default), all, or false
  sesh: true               # default
  entries:
    - name: notes
      path: ~/notes
      startup_command: nvim .
```

## While the portal loads

The portal draws at once, its search line ready for keys, and reads its rows on
workers: the multiplexer's sessions (with the agents' statuses on their panes),
History's saved conversations, the projects (with zoxide), then the bookmarks,
resolved once every other source is in. Each source fills in as it answers and the
rows re-rank around what you typed; the cursor stays on its row. The header has a
chip for each source while any is out (`sessions ⠹ · history ⠹ · projects ✓`, `✗`
for one that failed), each tab shows a spinner in place of its count until its
source is in (`History ⠹`), the search line counts the sources in (`██░░ 2/4`), and
the list ends with `history: loading…` for each. Below 60 columns the header counts
them instead of its chips (`⠹ 2/4`). With no row to show yet, the list leads with
what is being read (`⠹ loading history and projects…`) and says that nothing
matches only once every source is in. The bookmarks pane spins with the bookmarks'
chip until they are resolved. A source that has not answered in 30 seconds shows
the silent glyph (the hourglass in the nerd set) in its chip and tab, drawn in the warning color, and the list says it is still waited for; its
answer still lands when it comes. When a source fails, the bookmarks are not resolved
against the rest: they stay as stored, and their chip says why (`bookmarks ✗`). The
first-run tips wait until all are in. Keys that act on a session say `the sessions
are still loading` until the multiplexer has answered, and pane previews show
loading until then. What a source could not read is printed when the portal
closes. `ui.motion: false` stills the spinners ([Motion](config.md#motion)).

## Roots

A root is scanned for directories that hold `.git` (a directory, or the file a linked
worktree has) or `.jj`. A repo is a project and is not searched inside, so a repo's
vendored checkouts do not appear. The scan never enters hidden directories,
`node_modules`, `target`, or a name in `ignore`, and never follows a symbolic link. A root
that cannot be read is a warning; the rest still loads.

A repo with a git remote is the project for that remote (decision 5), so two clones of it
are one project with two checkouts. Any other directory is a project keyed by its path on
this host.

Paths are keyed as git reports them, with symbolic links resolved: a root, an entry or a
zoxide directory reached through a link is the same project as a session running in the
real directory, not a second one of the same name. A project with no remote is keyed by
that real path, so a bookmark made before tde resolved links, on a project reached
through one, points at the old id: bookmark it again.

## zoxide

`zoxide query --list --score` supplies directories and scores. The top 100 are used,
shallowest first. A directory inside a project counts for that project, where a project
is a repo, a config entry, a sesh session or a repo the roots scan found. `$HOME` itself
is skipped. zoxide's scores seed frecency (below) and are never written anywhere. Without
zoxide installed the source is skipped quietly.

What else zoxide adds depends on `projects.zoxide`:

| Value | A directory only zoxide knows |
| --- | --- |
| `repos` (default; `true` and `on` are the same) | is a project when it is a repo (git, jj, or a linked worktree). Any other directory only adds its score to the project it is inside. |
| `all` | is a project, repo or not. A plain directory takes in the plain directories under it (one project, not a `nodejs` → `24.1.0` → `bin` chain), never a repo: a repo below it is still a project. |
| `false` (or `off`) | zoxide is not asked. |

In both modes zoxide never adds a directory, repo or not:

- under a system directory, unless it is under your home: `/bin`, `/boot`, `/dev`,
  `/etc`, `/lib`, `/lib32`, `/lib64`, `/nix`, `/opt`, `/private`, `/proc`, `/root`,
  `/run`, `/sbin`, `/snap`, `/sys`, `/tmp`, `/usr`, `/var`, `/Library`, `/System`;
- under `~/Library` (macOS caches and app data);
- whose path below `$HOME` has a hidden part (`.cache`, `.local/share`, `.asdf`,
  `.cargo`, `.rustup`, `.npm`, and so build caches such as AUR clones under `.cache`),
  `node_modules`, `target`, or a name `projects.ignore` matches.

zoxide's score for such a directory still counts for the project it is inside, a
zoxide-only one included (`notes/.obsidian` counts for `notes`). To keep a repo from one
of these places, a `~/.dotfiles` for example, name it in `entries`, list it in sesh, or
put its parent in `roots`.

## sesh

tde reads `sesh.toml` in place (`$XDG_CONFIG_HOME/sesh/sesh.toml` unless `sesh_path` says
otherwise) and **never writes it**: it usually lives in dotfiles behind a symbolic link.
From each `[[session]]` it takes `name`, `path` and `startup_command`; a session without a
`startup_command` gets `[default_session]`'s. A session's name is the project's name, so
the session sesh would start and the one tde starts are the same, also when two sessions
share a path (see above). Everything else in the
file, `import` included, is ignored.

`tde import sesh [--path PATH]` prints the sessions as `projects.entries` YAML for you to
paste into the config. `tde import` never writes the config; only `tde config init` does.

## `startup_command`

A project's `startup_command` is typed into the first pane of a session **when tde
creates it**, the way sesh does, so the shell is still there when it ends. Switching to a
session that exists runs nothing. It goes through the multiplexer's own "send text"
action, and the text is one argument that no multiplexer reads as a command. Checked
against a real tmux server; Rex and zellij are covered by fixtures only.

## Preview

With the cursor on a project, the preview shows the project: its directory, its
startup command (`runs gh dash`) when it has one, the other names on the same
directory (`also: notes`) when there are any, then its branch, how far ahead of and
behind its upstream it is, how many files have changes, and the first lines of its
README, highlighted on the worker: Markdown headings, inline code and fenced blocks
by their language (`theme.syntax.*` in [config.md](config.md#theme)). Two names on one
directory share all but the first three lines, so those are what tell them apart.

```text
PROJECT · reviews
/path/to/src/notes
runs gh dash
also: notes

main · ↑2 ↓0 · 3 changed

# notes

Does a thing.
```

A short preview (the band above the results at 80 columns) puts the directory in its
title line and the command and the other names on one line:
`PROJECT · reviews · /path/to/src/notes`, then `runs gh dash · also: notes`.

Previews are read-only. git runs with `--no-optional-locks`. jj runs with
`--ignore-working-copy`, so it never snapshots the repo: its changed count is as of the
last jj command run there, and it has no ahead or behind. A colocated repo (`.jj` and
`.git`) is shown through jj, and through git if jj does not answer.

A preview never holds up the portal. It is read on a worker thread, at most three at a
time, while the pane says "Loading…". Each `git` or `jj` call gets 2 seconds before it is
killed with everything it started. The README is read only if it is a regular file (links
followed), and only its first 64 KiB. A preview not read within 5 seconds, a stalled
network mount say, shows as too slow and frees its slot, so the next row still loads. A
preview is read once per directory while the portal is open.

## Frecency

The portal ranks what you open often and lately (decision 26). The history is one file,
`frecency.json` in the state directory (`$TDE_STATE_DIR`, else `$XDG_STATE_HOME/tde`, else
`~/.local/state/tde`). The portal loads it at start and records a visit for each row it
opens (`Enter`, a bookmark jump, a new session, `--multi` output); a switch that fails is
not a visit. Several portals can be open at once: each visit takes a lock, re-reads the
file and merges, so none overwrites another. The file keeps the 2000 most recently opened
rows.

With an empty query, working rows and then silent rows rank above frecency rows. This
includes shell-hook commands such as a TUI or `ssh`, which report as working.

zoxide's score for a project is added to its own history, scaled so the best directory is
worth 0.2: less than a visit a week old (0.25). zoxide orders the rows you have never opened
here, and any visit outranks it. A file that cannot be parsed is
left alone: the portal says so, ranks from zoxide and memory, and does not save visits
until you fix or remove it.
