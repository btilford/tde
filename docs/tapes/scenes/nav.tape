# The nav sidebar (story tde-nav-sidebar): `tde nav --fake`, the nav boards' hosts,
# sessions and agents. 42 columns is the sidebar width the captures support (the
# nav's own target is 34; its layout is unit-tested at 28, 34, 50 and 80), 50 the
# phone (`--full`). Every Escape is followed by a Sleep, so it never reads as Alt
# with the next key.

# Full (decision 42): session blocks, inline cards, host states. Rows carry no
# output: what an agent said is in the preview float (scene nav-float).
@scene nav-full sizes=42 cmd=nav
Shot nav-full

# Before the first snapshot (`--fake-delay`): the frame, and a spinner where the
# rows go.
@scene nav-loading sizes=42 cmd=nav args=--fake-delay 3000
Shot nav-loading

# The scenes that walk the rows run on the host lens (`--lens host-project`), whose
# first rows they step through; the nav opens on repo-worktree (nav-full above).
@scene nav-full-steps sizes=42 cmd=nav args=--lens host-project
# A blocked agent's inline card, then the card folded once its pane has focus
# (the sample's jump moves its made-up focus).
Type "/"
Type "refactor"
Enter
Sleep 300ms
Shot nav-blocked-card
Type "j"
Enter
Sleep 300ms
Shot nav-card-answering
Escape
Sleep 300ms
# A silent agent: off the cursor, its one row; on it, what to act on.
Type "/"
Type "cli"
Enter
Sleep 300ms
Shot nav-silent-off-cursor
Type "j"
Sleep 600ms
Shot nav-silent-on-cursor
Escape
Sleep 300ms
# Cached rows, a host still loading and one that is down.
Type "G"
Shot nav-hosts

# A session left in a removed worktree (story tde-nav-stale-panes-and-titles): dim,
# `worktree gone` on its head, its agent and its shell. The agents above carry their
# pane's title after the program.
@scene nav-worktree-gone sizes=42 cmd=nav
Type "/"
Type "old"
Enter
Sleep 300ms
Shot nav-worktree-gone

# Closing (story tde-nav-close-and-prune): `x` asks in the footer before it
# closes; `:prune` asks once for every leftover of a removed worktree. Nothing is
# closed: the shots stop at the question.
@scene nav-close sizes=42 cmd=nav
Type "/"
Type "web"
Enter
Sleep 300ms
Type "x"
Sleep 200ms
Shot nav-close

@scene nav-prune sizes=42 cmd=nav
Type ":prune"
Enter
Sleep 200ms
Shot nav-prune

# A root group folds like a block (story tde-nav-last-from-conversation): `k` onto
# its header selects it like any row, space folds it to one row that says what it
# hides; a click on the glyph does the same.
@scene nav-group-fold sizes=42 cmd=nav
Type "k"
Sleep 300ms
Shot nav-group-selected
Type " "
Sleep 300ms
Shot nav-group-folded

# Condensed (`--dense`, or z): one row per session, grouped by the lens.
@scene nav-condensed sizes=42 cmd=nav args=--dense
Shot nav-condensed

# L or :lens opens the picker, with the config's lenses too; 2 picks status. The
# cursor moves off the lens shown (●), so the two marks show apart.
@scene nav-lenses sizes=42 cmd=nav
Type "L"
Type "j"
Shot nav-lens-picker
Type "2"
Shot nav-lens-status

# / filters as it is typed.
@scene nav-filter sizes=42 cmd=nav args=--lens host-project
Type "/"
Type "api"
Shot nav-filter

# Sticky context (story tde-nav-density): stepped down until the list scrolls into
# a block, the rows it is under are pinned as one dim line on top
# (`host › project › session`). A filter that matches a worktree keeps its
# project's heading over it.
@scene nav-breadcrumb sizes=42 cmd=nav args=--lens host-project
Type "jjjjjjjjjjjjjjjjjjjj"
Sleep 300ms
Shot nav-breadcrumb

@scene nav-filter-parent sizes=42 cmd=nav args=--lens host-project
Type "/"
Type "lint"
Enter
Sleep 300ms
Shot nav-filter-parent

# r on an agent row: one line, typed into its pane only on Enter.
@scene nav-reply sizes=42 cmd=nav args=--lens host-project
Type "r"
Type "ADR 12, the routing one"
Shot nav-reply

# The phone (`--full`, decision 37): two-line tap targets, buttons for choices.
@scene nav-phone sizes=50 cmd=nav args=--full
Shot nav-phone
# The permission card as padded buttons, a blank row above and below.
Type "/"
Type "refactor"
Enter
Sleep 600ms
Shot nav-phone-card

# The attention cycle in the nav (story tde-attention-cycle): `]a` steps to the next
# agent that needs you, its block unfolded so the card shows, and the mode line says
# the place in the walk. Blocked first, then done; a silent agent is not on the walk.
@scene nav-cycle sizes=42 cmd=nav args=--lens host-project
Type "]a"
Sleep 300ms
Shot nav-cycle-1
Type "]a"
Sleep 300ms
Shot nav-cycle-2
# The third that needs you (host-b's api-refactor), then what wants a look.
Type "]a"
Sleep 300ms
Shot nav-cycle-3
Type "]a"
Sleep 300ms
Shot nav-cycle-done

# Condensed, the silent agent's row says it in a word as well as the dim yellow.
@scene nav-cycle-condensed sizes=42 cmd=nav args=--dense --lens host-project
Type "/"
Type "cli"
Enter
Sleep 300ms
Shot nav-silent-condensed

# A 16-color terminal: silent falls back to yellow, the word and glyph stay.
@scene nav-silent-16-colors sizes=42 cmd=nav args=--colors 16 --lens host-project
Type "/"
Type "cli"
Enter
Sleep 300ms
Type "j"
Sleep 300ms
Shot nav-silent-16-colors

# The preview float (story tde-nav-float-preview): p opens it beside the nav. In
# --fake the nav draws it itself, a framed box; on tmux it is a pane the nav owns,
# split off beside it, and on Rex a floating layer, with the same header and mirror.
# Its header is the row and its last answer (the docs agent's conversation, not its
# pane): a long one, so its first line and then its outcome at the end. The live
# mirror is under it. At 80 columns the float is narrower than the pane it mirrors:
# the pane's lines are cut at its edge, never wrapped.
@scene nav-float sizes=120,80 cmd=nav args=--lens host-project
Type "/"
Type "docs"
Enter
Sleep 300ms
Type "j"
Sleep 300ms
Type "p"
Sleep 900ms
Shot nav-float-open
# A blocked agent answers from its card with the float open, through the same
# fresh read before anything is typed: ]a walks to it, and the float follows. Its
# header is the question it waits on: two lines at most, its end kept.
Type "/"
Backspace 4
Enter
Sleep 300ms
Type "]a"
Sleep 900ms
Shot nav-float-blocked
# It follows the cursor: two steps on, another agent that needs you shows its own
# pane.
Type "]a]a"
Sleep 900ms
Shot nav-float-following
# The silent agent's last answer ends in a question: the header shows its first
# line, then that question whole (story tde-nav-last-answer-tail).
Type "/"
Type "cli"
Enter
Sleep 300ms
Type "j"
Sleep 900ms
Shot nav-float-question

# The phone (--full): the preview replaces the rows, and esc goes back to them.
@scene nav-phone-preview sizes=50 cmd=nav args=--full --lens host-project
Type "/"
Type "docs"
Enter
Sleep 300ms
Type "j"
Sleep 300ms
Type "p"
Sleep 900ms
Shot nav-phone-preview

# The silent agent's question at 50 columns (story tde-nav-answer-tail-polish):
# its card says it asked, and the preview shows the answer's first line, then the
# question with its start and its end.
@scene nav-phone-question sizes=50 cmd=nav args=--full --lens host-project
Type "/"
Type "cli"
Enter
Sleep 300ms
Type "j"
Sleep 300ms
Shot nav-phone-asked-card
Type "p"
Sleep 900ms
Shot nav-phone-question

# The float on rows that are not agents (story tde-nav-float-polish): a session
# row mirrors its active pane, and a pane row its own screen; neither has a
# conversation, so the header is the pane's last lines.
@scene nav-float-rows sizes=120 cmd=nav args=--lens host-project
Type "/"
Type "infra"
Enter
Sleep 300ms
Type "p"
Sleep 900ms
Shot nav-float-session
Type "l"
Sleep 300ms
Type "j"
Sleep 900ms
Shot nav-float-pane
# An agent whose conversation has said nothing yet: the header says so, muted.
Type "/"
Backspace 5
Type "billing"
Enter
Sleep 300ms
Type "j"
Sleep 900ms
Shot nav-float-nothing-said

# A 16-color terminal: the header's answer is plain text, the guide and the rule
# muted, as legible as the mirror under them.
@scene nav-float-16-colors sizes=120 cmd=nav args=--colors 16 --lens host-project
Type "/"
Type "docs"
Enter
Sleep 300ms
Type "j"
Sleep 300ms
Type "p"
Sleep 900ms
Shot nav-float-16-colors

# Spawn lineage (story tde-spawn-lineage): each spawn chain as a tree under its
# root. api-docs-sync › infra › billing-fix (nested); web › cli, inferred (`~`);
# site-deploy, inferred, under a parent that has ended (dim, `gone`); every other
# session at the top level. 42 is the sidebar, 120 a wide terminal.
@scene nav-lineage sizes=42,120 cmd=nav args=--lens lineage
Shot nav-lineage

# Renaming (story tde-nav-rename-items): `R` opens a line at the foot filled with
# the row's name; on a Claude Code agent idle at its prompt it becomes `/rename`.
# A pane row on tmux renames its window: the prompt says `window` and the line
# above it says `tmux window` (the fake infra window has one pane; with more it
# would add `· shared by N panes`). Nothing is renamed: the shots stop
# before `⏎`. At 34 columns too, the nav's own default width.
@scene nav-rename sizes=42,34 cmd=nav
Type "/"
Type "docs"
Enter
Sleep 300ms
Type "R"
Sleep 200ms
Shot nav-rename-session
Escape
Sleep 300ms
Type "j"
Sleep 300ms
Type "R"
Type "docs sync"
Sleep 200ms
Shot nav-rename-agent
Escape
Sleep 300ms
Escape
Sleep 300ms
Type "/"
Type "infra"
Enter
Sleep 300ms
Space
Sleep 300ms
Type "j"
Sleep 300ms
Type "R"
Sleep 200ms
Shot nav-rename-window

# What R says where it renames nothing, at the nav's own 34 columns: another
# agent (pi, first under the filter) is renamed in the agent, and a working one is
# busy. No line opens.
@scene nav-rename-refused sizes=34 cmd=nav
Type "/"
Type "cli"
Enter
Sleep 300ms
Type "j"
Sleep 300ms
Type "R"
Sleep 200ms
Shot nav-rename-other-agent
Type "j"
Sleep 300ms
Type "R"
Sleep 200ms
Shot nav-rename-busy
