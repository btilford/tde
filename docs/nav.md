# The nav sidebar

`tde nav` is a narrow pane (34 columns in a layout) that lists every host, session
and agent, grouped by a lens (`L` or `:lens` switches; `lineage` shows what spawned
each session, [lineage.md](lineage.md)). `--dense` (or `z`) shows one
row per session (`nav.start: condensed` in the config opens it that way, and
`--no-dense` opens it full anyway); `--full` is the phone's layout, with two-line rows
to tap, never condensed.

![The nav](screenshots/nav-full-42.png)

The nav draws at once and reads its hosts in the background: until the first
snapshot arrives its body says `⠹ reading the hosts…`, with a turning spinner (the
footer's count is `⠹ need you` until there is one), and a host still loading says so
on its header. A first snapshot that fails says why (`✗ the hosts: …`) and is tried
again at the next read. Keys work meanwhile; a jump or a reply before the first
snapshot says `still reading the hosts`, and `no multiplexer available` once it
found none.

## Rows

Each agent and each pane is one row: its state, its name and its age. The cursor's
row has the bar (`▌`) in the first column and is drawn bold.

- **Blocked** agents show their answer card under the row, selected or not: the
  question, the choices (a digit answers the cursor's card) and the hints. `]a`
  walks the agents that need you (waiting on you or in error), then those that
  want a look (done and not seen), and opens each one's card. A silent agent is
  not on the walk: tde has heard nothing from it, which is not a problem.
- **A collapsed row says one of three things**, the same in the nav, the portal and the
  dashboard. If anything under it needs you, the most urgent of that rolls up: blocked
  (which includes an agent whose hooks reported it is waiting on input), then error,
  then done and not seen. A folded group header and a card show that state's glyph and
  word; a condensed session shows its glyph and its agent's program; a session folded
  in the full nav (`▸`) shows its glyph and age on the right and its count after its
  name. Silent, working and idle agents never roll up:
  the row shows no state glyph, but a count of the level directly beneath it in muted
  text: a group counts its sessions (`3 sessions`), a session its windows (`1 window`,
  `2 windows`; tde's own panes do not count a window), or `2 panes` where its
  multiplexer has no windows. The condensed nav keeps the agent after the count
  (`1 pane · claude`). Agents are not counted apart, so there is no `+N`. A silent agent
  says `silent` on its own row, not on its session's. A row whose host is down or still
  loading shows the quiet glyph and `cached`, never what it last said, on every surface (a
  folded nav host header over caches counts its sessions instead: `HOST-D · 1 session`).
- **Every other row is its one line**: its state, what it is blocked on and its
  age. No row shows an agent's output; that is the preview float's job. A silent
  agent under the cursor adds what to act on: `no output · ⏎ jump · p peek` (without
  `p peek` while the float is open).

- **An agent's name** is the name its session has in the agent: the one the user
  set (Claude Code's `/rename`, pi's `/name`), else the title Claude Code generated
  for the conversation. The row shows it in place of the program, after the
  program's icon, and the program only when the session has no name. Each agent
  tde knows has its own icon in every icon set (a letter in `ascii`: `L`, `T`, `D`,
  `M`), so the program still shows without color. A name too long for the row is
  cut after a word (`Invoice…`), and the lines under the row say it whole, wrapped
  (up to three lines), with the pane's title, when it says something else, on the
  line after it. tde reads the name from the
  agent's own store (the session's transcript) on every refresh, so a rename shows
  without restarting the agent or the nav. No hook fires on a rename: it shows when
  the nav next reads, within about 10 seconds. opencode and Hermes store titles
  they generate themselves, which tde cannot tell from a name the user set: their
  rows show the program. The name is also what `/` filters on (with the program),
  what the dashboard's cards say, and what the nav's messages call the agent
  (`ui-port in cli`); a condensed row (`z`) keeps the program.
- **An agent's title** follows its name, dimmed: `claude · Routing ADR`. It is
  the title the program gave its tmux pane (Claude Code sets the conversation's
  title there). Where it does not fit whole it is cut after a word (`Routing…`),
  and left out when its first word does not fit or less than eight columns of it
  would show. When the row has no room for it, as in the default 34-column nav
  where the icon, the state and the age fill the line, it takes the line under
  the row, dimmed, in the room of the whole row. A pane titled with only the host, the command,
  `Claude Code` (before a conversation has a title) or a shell's title (`~/src: zsh`,
  `user@host: ~`, `cargo test ~/src`) has no title. Rex and zellij panes have none yet.
  A title that only repeats the agent's name is left out when the row shows the
  name whole: compared on one line, without case, and ignoring any leading
  characters that are not letters or digits (Claude Code's `✳ `). A name cut (`…`)
  repeats any title it begins.
- **A pane's name** leads its row when it has one of its own: a Rex block's
  label, or the name of a tmux window someone named (`deploy logs · fish mise`).
  A tmux window that still follows its program's name (`nvim`) adds nothing, so
  it is left out. It is what `R` renames ([Renaming](#renaming)).
- **A pane's row** names its shell and what it runs: `fish mise` while `mise run
  build` runs, and still after it ends, until the next command. The shell hooks
  track a command's state too, so a command the nav lists as working or failed is an
  agent row, and it is named the same way rather than `shell`. That needs tde's
  shell hooks (`tde shell init zsh|bash|fish`), which send only the shell's name
  and the program's: the first word of the command line past `VAR=value` and
  wrappers such as `sudo`, without its directory. Arguments never leave the shell.
  Without the hooks a row shows the pane's foreground program, as before. In the
  `nerd` icon set the glyph is the shell's (fish, zsh, bash, PowerShell, else a
  terminal); the plain sets keep the pane glyph.
- **A removed worktree's leftovers** are dimmed and say `worktree gone` where the
  state would be: an agent or a pane whose directory was deleted (`… (deleted)`) or
  moved into workmux's `.workmux_trash_…`. Its agent has no state: what it last
  reported is not what it is now, so it shows no state glyph, offers no card and
  never counts as needing you. A session whose every pane is gone says it
  on its head too, `gone` where `worktree gone` would cut its name, and so does its
  condensed row, without the program. Close them; the directory is not where the
  session is, and nothing places the session under a project.

- **A project's worktrees** sit under it, never beside it as projects of their own,
  in a lens whose rows are projects (`host › project`). A project with one session
  of its own name shows that session's row. One with a single worktree's session
  shows it on one row, `api ⑂ api-docs-sync`; where that row has no room for both
  names, the project's goes first (`⑂ api-docs-sync`). Two or more sessions sit two
  columns in under the project's heading (`▣ tools`): the one named like the project
  first, then its worktrees (`⑂ tools-lint`). The heading is a label whose name
  starts where its sibling sessions' names do: no fold glyph, no cursor stop, and it
  counts nothing. A filter that matches a worktree's session keeps its heading over
  it, and a filter with the project's name shows its sessions. (In the
  `project › worktree` lens the project is a header and its worktrees are rows of
  their own, most urgent first; none of this applies there.)
- **The name comes first.** Where a row is narrow (a layout's nav), what is beside
  the session's name gives way before it: the agent's program, then a cached host's
  name after its sign (`⋯`, `✗`), then the sign.

- **A killed agent has no row.** An agent's state comes from its hooks, and one
  that was killed or crashed sends no `SessionEnd`, so tde also checks its tmux
  pane:
  - a status from before the tmux server started is of an earlier pane with the
    same id (tmux numbers panes from `%0` again after a restart);
  - a pane where only its own shell runs is idle: it was started as a plain shell
    (or with tmux's `default-command`), a shell is in its foreground, and no job
    holds the terminal. The agent typed into it has exited;
  - the program that holds the pane's terminal started after the agent last
    reported: a TUI (`aerc`), `sudo` at its prompt, `ssh` or a REPL run in the
    pane once the agent was gone. An agent runs before it reports anything, so
    that program is not it, whatever its name (pi and opencode run as `node`).
    This holds in a Rex block too. On another Rex server, tde asks that server's
    own host with one `ps` each time it reads the server's blocks (through
    `rex.exec.session`, 1 second at most); if it cannot, that check is skipped.
    The `ps` counts only when it ran on the server's own boot (it prints the
    boot id, and the server reads its own). A block that runs on another of that
    server's hosts (`rex new --host`) is not checked. On Linux, while the daemon
    runs, a clock step never makes a program read as started later: start times
    count from the earliest boot time the daemon has read, plus the time since
    boot. A tde started after the step reads the new boot time. This is not so on
    macOS, where the times come from the clock as it is now. A blocked agent is the exception: one waiting on you may have
    handed the terminal to a program it started (`$EDITOR`, a shell), so it keeps
    its row and its question.

  A pane started with a command of its own (`sh -c 'claude; zsh'`) can show its
  shell while the agent runs, and an agent run by a wrapper script is a job of its
  own, so neither is judged idle, and both started before the agent did. An agent
  suspended with Ctrl-Z leaves its pane idle, so it has no row until `fg`.
  Under a terminal wrapper that shows its child's name to tmux, the wrapper always
  holds the terminal, so only the command decides, and an agent run by a wrapper
  script there reads as a shell.
  A pane made before `default-command` changed counts as started with a command
  of its own.

  An agent resumed in a pane whose old agent was killed (`claude --resume`) gets a
  row at once: the pane's command is the agent's own program (`claude`; `pi`,
  `opencode` and `hermes` where they show their own name) and it started after the old status last spoke, so the old
  status is replaced by a new one. It claims only what tde knows: idle since the
  program started, quiet after 15 minutes, never stalled on elapsed time alone,
  with none of the old run's question or session. Its first event takes over. One
  that carries the old session id (Claude sends `SessionStart` with source
  `resume` on `--resume`) goes on with that session's name and history, and a
  session start clears what the old process left (a block, a turn, an unseen
  result). A new session id is a new session. An agent that runs as `node` (pi,
  opencode) cannot be told from other programs by its name, and has no row until
  it reports. A blocked old agent keeps its row and question as before, unless its status is
  of an earlier pane with the same id (from before the tmux server started).

  The nav reads tmux and git again every 5 seconds, all within 4 seconds. A tmux
  read that takes longer keeps the last rows on screen and says why, and the next
  refresh tries again; a git that takes longer leaves its session unplaced until
  it answers.

## Suggested actions

An action with `on:` whose event just happened in a pane ([suggestions](actions.md#suggestions-on-and-auto))
is offered first in the footer, `! review api`. `!` runs it on that row, wherever the
cursor is, and focus stays on the nav. `nothing suggested` when there is none.

## Renaming

`R` renames the row under the cursor where its name lives, not in tde: tde keeps
no name of its own. A line opens at the foot of the nav, filled with the name the
row has (`rename session › web`; for an agent, its session's name, empty when the
agent has none). The line above it says where the name goes (`tmux window · shared
by 2 panes`, `rex block label`, `types /rename into claude in web`) for as long as
it is open. `⏎` renames, `esc` cancels, `Ctrl-U` clears the line, and an empty name
is refused with the line kept open. A pasted name is one line. The prompt names
the agent and its session where the nav is wide enough (`rename claude in web › `);
in the default 34-column nav it keeps only the noun (`window › `, `claude › `),
and the footer shows the short count (`? 3`) so `⏎ rename` stays in view. A
refusal is drawn in the attention colour.

Text typed into an agent (an agent's `/rename`, and a reply with `r`) is never
typed over a draft: right before, tde reads the agent's screen, and if its input
line holds text you typed and have not sent, nothing is typed (`web has a draft in
its prompt: send or clear it there first`). A grey or dim hint there is not a
draft. A screen with no input line tde knows (an agent other than Claude Code, a
question in its place) is typed into as before.

| Row | What `R` renames |
| --- | --- |
| A session | the session: tmux `rename-session`, `rex session rename` |
| A pane | tmux: the window it is in (`rename-window`: tmux names no pane, so every pane in that window shares the name; the prompt says `window`). Rex: the block's label (`rex block rename`; the prompt says `block`) |
| A Claude Code agent | its session in the agent: `/rename <name>` typed into its pane |
| Another agent | refused: `pi: rename it in pi itself` |
| A heading, a host that is down or cached | refused, with why |

The name goes to tmux or Rex as one argument, never through a shell: `;`, `$(…)`
or quotes in it are only characters. tmux reads formats in a new name, so a `#`
is doubled for it and the name stays as typed. A name starting with `-`, or
holding a control character, is refused. A Rex block tde opened (a layout's nav,
a preview float) carries tde's marks in its label: it is never a row, and the Rex
adapter refuses to rename it or to give any block a label that reads as tde's.

**An agent is typed into only while it is idle at its prompt**: idle, or done with
its turn. `R` on an agent that is working, silent or asking something opens no
line and says why (`ui-port is busy: try later`; the row already says `working`,
so the message does not). On `⏎` its state
is checked again in the snapshot, then read once more from the status log, past
every cache, right before `/rename` is typed: anything but idle or done, or a read
that fails, types nothing. Nor does a name that the agent's prompt would read as
more than a name: a control character, a trailing `\` (it makes the Enter a new
line) or an `@` (it opens Claude Code's file picker); the line stays open to fix
it. Text already typed at the agent's own prompt would be
joined to the line, so rename from the nav when the prompt is empty. A rename of a
Rex block that runs an agent renames the block's label; the agent's session keeps
its name (its row's `R` renames that).

**Both ways.** A rename made in tmux, in Rex or in the agent (`/rename` typed
there) shows the same way as one made from the nav: each row reads its name from
its source on every refresh, so the new name shows within one refresh, with no
restart of the nav. `:rename @<session> <name>` renames a session from the
portal's command line or `tde cmd` (not the nav's `:` line).

## Closing

`x` closes the row under the cursor: an agent's pane, a pane, or on a session's
head the whole session. An agent alone in its session's only pane closes the
session with it, so that is what it asks. It asks first: the footer turns to
`CLOSE?`, the question is drawn in the error color above it (`close session web?
y/n`), and `y` closes. Any other key, or a click, keeps it, unlike the portal's
kill card, which waits for `y` or `n`: in the nav a stray key must never close.
`X` closes without asking, except a session that holds tde's own panes (this nav,
a layout's sidebar), which close with it: that one always asks
(`close session web + tde's panes?`). Only this machine's rows close; another
host's, or one that is down, say so before asking.

`:prune` closes every leftover of a removed worktree on this machine: a session
whose every pane is gone goes whole, and in any other session its gone panes. The
question names the first two and counts the rest (`close session old-flags,
claude in api +2?`). It covers every leftover, not only the rows the `/` filter
or a fold shows. `:prune!` does not ask, unless one of them holds tde's own
panes: then the one question covers all of them.

In the portal, `x` kills the session after asking; `X` kills one at once, and asks
for several, so a slip on a selection never kills them all.

## The preview float

`p` opens a preview beside the nav, and `p` or `esc` closes it. It never takes
focus: the keys stay in the nav, and the float follows the cursor. While it is open
the footer says `p/esc close  o go`, and `? keys` where the nav is wide enough,
whatever the status line above it says.

![The float open](screenshots/nav-float-open-120.png)

It has two parts:

1. **The header**: the row (`api-docs-sync/claude`), its state and age, and what
   it last said, in up to three lines. That is the agent's **saved conversation**
   when tde knows it (claude, opencode, pi and Hermes stores): its last assistant
   message, with markdown fences, table pipes, heading marks and emphasis removed.
   An answer that fits three lines shows whole. A longer one shows **how it starts
   and how it ends**: its first line, then `…` and its last lines, where the
   outcome usually is. When it ends in a question, the ending is that question, the
   last sentence, so what you are asked is never cut off by the preamble. tde keeps
   the first and the last 280 characters of each message for this, never more.
   A **blocked** agent's header is one line: the question it waits on, as its card
   asks it (`Allow ./scripts/deploy.sh …`). Its dialog's choices are the card's to
   answer, not the header's. When its status names no question (the card says only
   `Waiting on you`, `Wants approval` or `Wants a password`), the header is the
   pane's last line that is neither one of those choices nor the harness's chrome
   (box rules, status and mode lines), the same chrome the other headers skip.
   An agent with no conversation, and a pane that runs no agent, show the last lines
   of the pane instead, without the harness drawing around them (input boxes and
   rules, status lines, context gauges, hints, dialog option rows, the prompt you
   typed). A blocked session's header leaves out its dialog's choices too
   (`1. Yes`, `❯ 2. …`, or `1 yes  2 no` on one row). Any other pane keeps its
   numbered lines.
2. **The live mirror**: the pane's screen, with its colors, read again every second
   while the float is open. A session's row mirrors its active pane.

**Following.** The float is told a row once the cursor has rested on it for 150 ms,
the last row winning, so holding `j` reads no screen on the way. A pane never has
two reads out at once. With the float closed nothing is read for it: no capture and
no conversation store.

**A row that goes away** (its session closed, its host went down) is not mirrored
from its last read: the float stops reading that pane and says the row is gone
until the cursor settles on another.

**Answering.** A blocked agent answers from its card in the nav with the float
open: a digit, or `r` for a reply. The answer goes out only after a fresh read
still says the agent is asking the same thing, as without the float.

An agent is linked to its conversation:

1. by the session id its hooks report, when a conversation of that program has it;
2. else by its pane's directory: the one conversation of its program there that
   changed after the agent started, and that no other agent's session id names.

When two conversations could be the agent's, or two agents could share one, the
header says `nothing said yet` rather than the wrong text. While an agent's
conversation is being looked up, the header shows `│ ⋯`. The stores are read for
the agent the float shows, again when it changes, and at most every 30 seconds
otherwise (5 when a store reported a problem, whose warning shows meanwhile).

### Focus

The float closes when the nav loses focus: you move to another pane or window, the
client switches session, or a go (`o`) leaves. It opens again only on `p`, never by
itself when focus comes back. The nav knows about the move two ways:

- **Focus reports** from the terminal: immediate, for every kind of move, the
  client switching session included. tmux sends them only with
  `set -g focus-events on`.
- **The focus poll** (every half second): a move to another pane or window of the
  nav's own session. With `focus-events off` this is what closes the float; a
  client that switches to another session leaves it open until you come back.

### Go and back

`⏎` jumps to the row's pane, as before. `o` ("go") does the same after closing the
float and remembering the nav's pane. `tde nav --back` returns to it, through the
same switch a jump uses, and only while that pane is still a nav (marked as one, or
running tde): a pane since closed or reused is never switched to, and the stale
record is dropped. `tde keys export tmux` binds it beside the nav toggle, in the
same key table:

```tmux
bind-key -T tde-nav b run-shell -b "tde nav --back --client '#{client_name}'"
```

With the default `prefix a n` nav toggle that is `prefix a b` (no bind when the
toggle's own second key is `b`). On Rex, bind `tde nav --back` to a key in
`keys.lua`. In `--fake`, which keeps no record, a go says nothing about back.

The float is peek and go is the real pane: tde never moves or swaps a pane, and
never nests an attach in a popup.

### Where the float draws

| Where the nav runs | The float |
|---|---|
| tmux | A pane split off beside the nav with no focus change (`split-window -d`). It halves the pane next to the nav, or takes all but the nav's 34 columns when the nav is alone in its window. Marked as tde's own, so it is never a row. |
| Rex | A floating layer opened with `focus: false`, closed with `session.close_layer`. |
| zellij | None: zellij's floating panes take focus when they open. The toggle says so. |
| No multiplexer | None. The toggle says why. |
| `--full` (the phone) | Over the rows, in the nav itself. `esc` goes back to them, and `j`/`k` move to the next row, which it follows. The footer offers `p peek`. |
| `--fake` | Beside the rows, in the nav itself (the screenshots). |

![The phone's preview](screenshots/nav-phone-preview-50.png)

The pane or layer runs a follower, `tde nav --follow <order file>`, which the nav
drives through that file (in tde's state directory) and which exits once the file
or the nav's process is gone, removing the file in the second case. It draws at the
nav's `--colors`. So the float closes on `p`, `esc`, focus loss, a go,
`q`, and with a nav that is killed outright.

## Folds

**Scrolled into a block**, the rows the top line is under (its host, project and
session, and in an agent's card the agent) are off the screen, so the body's first
row says them, dimmed, after an arrow: `↑ HOST-A › web › claude`, cut from the left
when it is too long. It is not a row: the cursor
skips it and a click on it does nothing. It shows only while those rows are
scrolled off, and takes the one row.

`space` or `tab` folds and unfolds the row under the cursor, `l` unfolds and `h`
folds; a click on a fold glyph (`▾`, `▸`) does the same. A session folds to one row.

A lens's **root groups** (the bold headers: hosts, statuses, projects) fold the same
way. Every root row keeps the cursor's column, so a header never moves when the
cursor lands on it, and a selected header has the bar and a bold label like any
selected row. Folded, a header says what needs you under it (`· ? blocked`: the most
urgent of blocked, error, done and not seen, as any collapsed row does), else how many
sessions it holds (`· 6 sessions`; `· empty` for a header with none). Agents are not
counted. Each lens keeps its own folds. `]a` unfolds a folded group to reach
an agent that needs you, and while a filter is typed every group is open.

In the `nerd` icon set a **host header** leads with its operating system's glyph:
Apple, Windows, FreeBSD, or on Linux the distribution's (Arch, CachyOS, Manjaro,
EndeavourOS, Ubuntu, Debian, Fedora, NixOS, Alpine; Tux for any other). The host
reports its OS, and on Linux `/etc/os-release`'s `ID`. The plain sets and a host
that reports none draw the header as before.

`↓ N more` at the bottom counts the rows below the fold: agents, panes and session
heads. A root header is not one of them.

## One nav across sessions

A pane or a Rex block belongs to one session, so each session runs a nav of its own.
With `nav.share: all` (the default) they act as one nav: they share the lens, the
folds, the filter and the row the cursor is on. Change any of them in one nav and the
navs in your other sessions show the same within half a second, so after a switch
the nav there is already where you left it. A jump writes the cursor before it
switches, so the nav in the session you land in has it.

- **Only what you do is shared.** A nav writes the state after your key, click or
  paste, never after a snapshot: a nav whose rows are a moment behind cannot move
  the cursor of the one you are using. The last write wins.
- **Each nav keeps** its scroll, `--dense`, `--no-dense` and `--full`, which depend on the size of
  its pane, and anything open in it: a filter being typed, the `:` line, the lens
  picker, the preview float.
- **A row it does not show** (a lens or filter that hides it, a snapshot that has not
  caught up) puts the cursor on the nearest row, as when a row goes away.
- **`--lens`** opens the nav on that lens, and the other navs follow it.
- **Where:** `nav.yaml` in the state dir (`$TDE_STATE_DIR`, else
  `$XDG_STATE_HOME/tde`, else `~/.local/state/tde`). One machine's navs share it; a
  remote host's navs share their own. A file tde cannot read is ignored, and the next
  change replaces it.

**Opening and closing together.** `tde nav --toggle` (`prefix a n`) acts in every
session too: with a nav in this window it closes the nav of every session's active
window, and with none it opens one in each (in a layout's slot where a layout with a
nav is applied there, as in this window). A window that already has what was asked
is left alone, another window of this session is never touched, and a session that
fails is said and passed over. A session started later gets its nav at the next
toggle.

`nav.share: none` in the config gives each nav its own state, and the toggle acts in
its own window alone, as before. `--fake` never shares.

## A nav in every window

`nav.every_window: true` keeps a nav in every window of every session (Rex: every tab),
without a toggle:

```yaml
nav:
  every_window: true
```

- **The daemon places them**, only in the multiplexer it was started in (tmux or Rex;
  started in neither, it places none). When it reads a window it has not seen before,
  including every window on its first read, it runs `tde nav --fill`, which opens a nav
  where `tde nav --toggle` would: in a layout's slot, else a pane of its own on the left.
  No nav looks for windows itself, so twenty windows cost the multiplexer what one nav
  does: every nav reads the daemon, which reads the multiplexer once.
- **A window is handled once.** A window that gets a nav, or has one already, is
  marked seen (tmux: the window option `@tde-nav-seen`; Rex: `nav-seen-rex` in the state
  dir, one line per window, keyed by the Rex server), and `--fill` never touches it
  again. Close a nav and it stays closed. A nav from another tde build, still running
  from before an upgrade, counts as one.
- **The navs it opens use this daemon.** They get its state dir and socket
  (`TDE_SOCKET`), not the multiplexer server's environment, so they never start a
  second daemon that would fill too. Only panes that run tde get the socket: a pane
  opened for your own command (`tde observe`, the pager of `tde cmd`) does not.
- **A window left without a nav is tried again.** Rex sizes only the session the app
  shows, so a tab of a session not on screen gets no nav yet; a window too small to
  split gets none either. It is left unseen, and the daemon runs `--fill` again after
  5 seconds, then waits twice as long each time (at most 5 minutes) until every window
  has a nav. What it could not do is logged once per window, not at every try. Press
  the toggle there to open one at once.
- **The toggle acts in its own window** while this is on: `prefix a n` closes or opens
  this window's nav (one from an older tde build too), whatever `nav.share` says. Once
  the toggle succeeds, the window counts as seen; a toggle that fails leaves it unseen.
- **What it costs.** Measured on Linux, idle, release build: one window, about 0.4% of
  one core for the nav and the daemon together; twenty windows, about 4%, with tmux's
  own server at about 3%. macOS is alike (about 4.8% for twenty). In Rex each nav adds
  about 0.2% to the Rex server and makes no `rex` calls of its own. The cost grows with
  the number of navs, not with the number of tmux reads: the daemon reads tmux once for
  all of them.
- **tde's own control session** (`_tde`) never gets one.
- **The README demo** stands a tmux hook in for the daemon (`tde nav --fill tmux --fake`
  on `after-new-window`), so its navs show the sample data.
- The daemon must be running: any nav or surface starts it, or `tde daemon --ensure`.
  It reads the option when it starts, so restart it after changing it.
- **One daemon serves every multiplexer.** A nav names its server (its tmux socket,
  or its Rex server, when Rex sets `$REX_SERVER`), so a daemon started from tmux
  serves the navs in Rex too, and the other way round. When it cannot (see
  [daemon.md](daemon.md#limitations-1)), the nav polls the multiplexer itself and says
  so where a problem shows (`rex: this surface polls rex itself:` and why), and `tde
  daemon status` lists the server under `not served`.

## The status line

In Rex the nav carries the [status line](status.md) just above its footer: a layout
there has no status bar, because the app gives a block at least about 5 rows. It is
the bar's line for the pane focused in the nav's window (the work item, its MR and
pipeline, the stack, environments, health, quota), read every 3 seconds on a worker
like the bar's own. Focus on the nav keeps the pane focused before it.

- **Only when it has something to say.** The footer already counts what needs you,
  so the line leaves out its own `? N need you`, and with nothing else to show it
  takes no row.
- **The body comes first.** A nav too short to keep a row or two of body beside it
  draws no line.
- **`nav.status_line`** in the config: `auto` (the default) in Rex only, `always` in
  every multiplexer, `never`.
