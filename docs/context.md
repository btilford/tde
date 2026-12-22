# The context sidebar

`tde context` shows the work item of the focused pane: its ticket, checks, plan,
links and the agents on it, without searching for them (decisions 43, 43a).

```sh
tde context                      # follow the focused pane
tde context --tab checks         # open on a tab
tde context --follow api-refactor  # stay on one session or pane (name or item id)
tde context --full               # the 50-column layout, for a phone
tde context --fake               # the built-in sample data
tde context --ticket DEMO-7      # pin one ticket, whatever has focus
tde context --branch feat/DEMO-7 # pin the ticket a branch points at
tde context --worktree /path/to/wt  # pin a worktree's ticket
tde context --toggle             # open or close the sidebar in this tmux window
```

`--ticket`, `--branch` and `--worktree` each pin the sidebar like `--follow TARGET`:
they conflict with `--follow` and with each other. A bad id or branch is refused,
never rewritten.

It is drawn for a 42-column pane; `--full` is the 50-column layout, where the Ticket
tab lists the acceptance criteria, links and agents instead of counting them.

![the Checks tab](screenshots/context-checks-42.png)

## Keys

| Key | What |
| --- | --- |
| `gt` `gT` | next and previous tab (also Tab and Shift-Tab) |
| `{n}gt` `{n}gT` | tab `n`, counted from 1; back `n` tabs (vim's count: `3gt`) |
| `gg` | the top |
| `A` | Checks: every repo's items, or only this worktree's |
| `r` | fetch the ticket again, past its cache |
| `:` | the command line: `:link`, `:unlink`, `:q` ([command-line.md](command-line.md)) |
| `j` `k` | scroll |
| `c` | hide (close; also `q` and Esc) |

## While it loads

The sidebar draws at once, before it reads anything: not the panes, not even this
host's name or which multiplexer it runs in. The panes, where focus is, the ticket,
the agents' todo lists and the branch's change are each read in the background, and
each part not there yet shows a spinner where it goes (`⠹ reading the ticket…`),
under the tab bar's place, dimmed until the ticket says which tabs it has. A part
that cannot be read says why (`✗ the ticket: …`) and the empty state follows it. A
part that has arrived stays as it is while it is read again. A multiplexer slow to
say where focus is says so on the problem line, and each focus read gives up after
two seconds. Keys work from the first frame; `:link` and `:unlink` run in the
background too (`⋯ running :link`, then what they did).

`--follow TARGET` waits for the first read of the panes to find its target; a name
that matches nothing says so on the problem line (no pane or session named
`TARGET`) and the sidebar stays open. It no longer exits nonzero before drawing.
`ui.motion: false` in the config draws a still glyph instead of the spinner, and the
sidebar then redraws only as what it shows changes ([config.md](config.md#motion)).

## Following focus

The sidebar asks the multiplexer which pane has focus twice a second, and installs
no hooks: tmux `list-panes -s` (the active pane of the active window of its own
session), Rex `window ls` (the focused block of the active window). Focus on the
sidebar itself keeps what it shows. zellij cannot report focus yet, so there it
stays on the pane it opened on.

A pane finds its work item through the pane, then its session, then its worktree,
whichever the work item source links.

## Tabs

A tab shows only when it has data: Ticket needs a work item, Checks acceptance
criteria, plan tasks or agent todos, Plan a plan or handoff, Links links, and Agents
agents. With none, the sidebar shows its empty state.

Links also has the focused branch's own MR (or PR) and stack, with or without a work
item: `MR !36` with its pipeline on the right (`✓ pipeline`, `✗ pipeline`,
`pipeline running`) and its state when it is not open (`MR !36 draft`, `merged`,
`closed`), then `stack 2/3`. They come from git-spice or a gh stack, and the forge
(`glab`, `gh`), as the [status bar](status.md)'s do, and a work item that links the
same change or a stack keeps its own row. With no work item, Links is the one tab.

A ticket's own tab groups ([config.md](config.md#layout-cards-and-tabs)) come after
Agents, and show only when something is in them. When the tabs do not fit on one row
they wrap onto the next, each label whole, so at the default 42 columns every tab is
readable and none is hidden. `--tab` names the built-in tabs.

Agents lists each agent on the work with its state, the name its session has in
the agent after its icon (as in the nav: Claude Code's `/rename`, else its own
title for the conversation), the title its
pane carries (Claude Code's is the conversation's) and where it runs. An agent in a removed
worktree has no state and says `worktree gone`, as in the nav
([nav.md](nav.md#rows)), with its age. A title that only repeats the work item's, or the agent's name, is
left out. On a pane in a removed worktree, or a session whose every pane is, the
sidebar says `Worktree gone` and to close it, instead of offering to start work there.

The key hints along the bottom drop whole when the pane is narrow, least needed first:
`r refresh`, then `c hide`, then `A all repos`. A hint is never cut in half.

Checks starts from the ticket's acceptance criteria and the plan's or handoff's
tasks. It grows from the agents' todo lists, read from the event log: an agent item
with a check's words ticks that check, any other is added with source `agent`. Each
item shows where it came from and who ticked it. For work that spans several repos it
shrinks to this worktree's repo, and counts the rest; `A` shows them all.

Agent todo lists come from:

| Agent | Event |
| --- | --- |
| Claude Code | `PostToolUse` for `TodoWrite`, `TaskCreate` and `TaskUpdate` (`tde setup claude` installs it with that matcher, so no other tool's output reaches tde) |
| opencode | `todo.updated` (the plugin from `tde setup opencode`) |
| pi | none: pi has no todo tool or event |

## Work items

tde owns no work data. Work items come from a source (`WorkItemSource` in
`tde-core`): the sample data with `--fake`, and on a real machine the ticket source
commands of `tickets.sources` ([config.md](config.md#tickets)). With none configured,
every pane shows the empty state.

The Ticket tab shows the ticket's id and where it came from (`from branch`), its
custom fields in `position` order, its cards (titled, bordered blocks of grouped
fields and sections), its relationships, and its latest comment and activity. A copy kept after a failed or timed-out fetch is marked `stale` with the
reason; a ticket still being fetched shows `loading`. With a daemon running, the
sidebar asks the daemon for the ticket and runs no source itself: the daemon runs each
source once for every surface ([daemon.md](daemon.md#ticket-sources)).

`tde ticket show [ID] [--branch NAME] [--worktree PATH] [--source NAME] [--json]`
prints the same ticket for scripts.

### Linking a checkout to a work item

The sidebar finds a pane's ticket from its branch name, its worktree directory, or a
link. When the branch does not name the ticket, link the checkout by hand:

```sh
:link API-142            # in the sidebar: the checkout of the pane it shows
tde link API-142         # from a shell: the checkout of the current directory
tde link                 # print the link
tde unlink               # remove it (`:unlink` in the sidebar)
```

A link belongs to the checkout, not the pane: it is keyed by the checkout's top
directory (`git rev-parse --show-toplevel`) on this host, so every pane in the repo
or worktree, in any subdirectory, shares it. It is tde's own state, in `tde.db` under
tde's state directory, and nothing is written to the ticket source. A link wins over
the worktree record's work item (`tde worktree new --story`), and both win over the
branch name and the worktree path.

## Opening and closing it

`prefix a c` shows or hides the sidebar: `tde keys export` binds it
(`keys.context_toggle`, default `a c`, beside the nav's `prefix a n`) to
`tde context --toggle`. In tmux that opens the sidebar as a full-height pane 42
columns wide on the right of the window, or closes the one there.

It agrees with a layout on one sidebar, the way `tde nav --toggle` does
([layouts.md](layouts.md#the-nav-toggle-and-a-layout)): with a layout's sidebar open it
closes that one; with a layout applied and its sidebar closed it runs the whole of
`tde layout apply`, so the sidebar opens in the layout's slot and any other pane of
the layout you closed (the nav, say) comes back too; and `tde layout apply` takes a sidebar the toggle opened for its own.
`tde layout apply dev` opens it with the nav and the status bar.

In tmux the sidebar keeps its full colors when unfocused, whatever the window's
inactive `window-style` (`ui.undim_sidebars`, on by default: see
[layouts.md](layouts.md#unfocused-panes)).

`--toggle` works in tmux and Rex ([layouts.md](layouts.md#multiplexers) says how Rex
sizes it). In Rex the export binds the action `tde_context`, which your `keys.lua`
defines beside `tde_nav`.
