# README demo: a tour of every shipped feature, rendered to docs/demo.gif.
#
#   mise run media:demo
#
# Grows by one section per feature. A story that ships a user-visible feature adds
# its section here, in the order a new user would meet it, and re-renders. Keep each
# section short (aim for 5-10 seconds) so the whole tour stays under a minute.
# Sample data only (`--fake`): the demo must never show this machine.

Output docs/demo.gif

# 120 x 32 cells (see pixels() in scripts/media.py). Every Set goes before the env
# tape: VHS drops a Set that follows a command, and Env is a command.
Set Width 1151
Set Height 627
Source docs/tapes/settings.tape
Source target/media/env.tape

Hide
Type "clear"
Enter
Show

## Portal: open it (tde-portal-list-search)
Type "tde portal --fake"
Sleep 500ms
Enter
Sleep 2s

## Portal: fuzzy search, matches highlighted, ranking by need-you then recency
Type "bil"
Sleep 1.5s
Ctrl+U
Sleep 400ms
Type "apisync"
Sleep 1.5s
Ctrl+U
Sleep 600ms

## Portal: modes, gt and gT in normal mode
Escape
Sleep 600ms
Type "gt"
Sleep 1s
Type "gt"
Sleep 1s
Type "gt"
Sleep 1s
Type "gt"
Sleep 1s
Type "gT"
Sleep 800ms

## Portal: a capital per tab (S A P B H, * for All), the keys prefix S, A, B and H open
Type "S"
Sleep 1s
Type "*"
Sleep 1s
Type "P"
Sleep 800ms

## Portal: search within a mode, / to type again
Type "/"
Sleep 300ms
Type "fix"
Sleep 1.5s
Escape
Type "q"
Sleep 500ms

## Portal: keys and actions, j k to move, a for the actions menu (tde-portal-keys-actions)
Type "tde portal --fake"
Sleep 500ms
Enter
Sleep 1.5s
Escape
Sleep 300ms
Type "jjjj"
Sleep 800ms
Type "a"
Sleep 1.5s
Type "j"
Sleep 400ms
Type "j"
Sleep 800ms
Escape
Sleep 400ms

## Portal: which-key after g, ? for every key
Type "g"
Sleep 1.2s
Type "g"
Sleep 500ms
Type "?"
Sleep 1.2s
Type "kill"
Sleep 1.5s
Escape
Sleep 400ms

## Portal: v and space to multi-select, kill asks first
Type "vj"
Sleep 800ms
Space
Sleep 300ms
Type "jjj"
Space
Sleep 1s
Type "x"
Sleep 1.5s
Type "n"
Sleep 500ms
Ctrl+C
Sleep 600ms

## Portal: --multi --json prints the selection
Type "tde portal --fake --multi --json"
Sleep 500ms
Enter
Sleep 1.2s
Escape
Type " j "
Sleep 800ms
Enter
Sleep 2s

## Portal: previews for each row, C-/ hides them (tde-portal-layout-preview)
# `Type` with a raw 0x1f character sends C-/: VHS has no Ctrl+/.
Type "tde portal --fake --mode agents"
Sleep 500ms
Enter
Sleep 1.5s
Escape
Type "jjj"
Sleep 1.5s
Type ""
Sleep 1.2s
Type ""
Sleep 1s
Ctrl+C
Sleep 600ms

## Profiles: a work view shows work items only (tde-entity-model-adapters)
Type "tde portal --fake --profile work"
Sleep 500ms
Enter
Sleep 2s
Ctrl+C
Sleep 800ms

## Configure: full screen, a live diff, and nothing written until you say so (tde-configure)
Hide
Type "tde config init >/dev/null && clear"
Enter
Show
Type "tde configure theme"
Sleep 500ms
Enter
Sleep 1.5s
Type "ll"
Sleep 1s
Type "j"
Sleep 400ms
Type "llllll"
Sleep 2s
Enter
Sleep 2s
Type "n"
Sleep 1.5s
Type "clear"
Enter
Sleep 300ms

## Agent status: hooks merged into the agent's own config (tde-hook-status)
Type "tde setup claude"
Sleep 500ms
Enter
Sleep 1.5s
Type "tde setup claude --status"
Sleep 500ms
Enter
Sleep 3s
Type "clear"
Enter
Sleep 300ms

## Context sidebar: the focused pane's ticket, checks, plan, links, agents (tde-context-sidebar)
Type "tde context --fake"
Sleep 500ms
Enter
Sleep 2s
Type "gt"
Sleep 1.5s
Type "gt"
Sleep 1s
Type "gt"
Sleep 1s
Type "gt"
Sleep 1.2s
## The ticket's own tab, from its layout groups (tde-ticket-layout)
Type "gt"
Sleep 1.5s
Type "q"
Sleep 300ms
Type "tde context --fake --follow infra"
Sleep 500ms
Enter
Sleep 2s
Type "q"
Sleep 300ms
Type "clear"
Enter
Sleep 300ms

## Nav sidebar: every host, session and agent, by lens; z condenses (tde-nav-sidebar)
Type "tde nav --fake"
Sleep 500ms
Enter
# Held long enough to see a working agent's spinner turn and a blocked one's glyph
# pulse (tde-state-animations).
Sleep 4s
Type "z"
Sleep 1.5s
Type "z"
Sleep 1s
Type "L"
Sleep 1.2s
Type "2"
Sleep 1.5s
Type "r"
Sleep 500ms
Type "yes, the routing ADR"
Sleep 1s
Enter
Sleep 1.5s
Type "q"
Sleep 300ms
Type "clear"
Enter
Sleep 300ms

## Lineage lens: each spawn chain as a tree under its root, ~ inferred, an ended parent gone (tde-spawn-lineage)
Type "tde nav --fake --lens lineage"
Sleep 500ms
Enter
Sleep 2.5s
Type "jj"
Sleep 800ms
Type "h"
Sleep 1.2s
Type " "
Sleep 1.2s
Type "q"
Sleep 300ms
Type "clear"
Enter
Sleep 300ms

## Preview float: p peeks beside the nav and follows the cursor, the card still answers (tde-nav-float-preview)
Type "tde nav --fake --lens host-project"
Sleep 500ms
Enter
Sleep 2s
Type "/"
Type "docs"
Enter
Sleep 500ms
Type "j"
Sleep 800ms
Type "p"
Sleep 2.5s
Type "/"
Backspace 4
Enter
Sleep 500ms
Type "]a"
Sleep 2s
Type "]a"
Sleep 1.5s
Type "]a"
Sleep 2s
Escape
Sleep 1.2s
Type "q"
Sleep 300ms
Type "clear"
Enter
Sleep 300ms

## Rename in place: R on a session, a pane or an idle Claude Code agent, named where its name lives (tde-nav-rename-items)
Type "tde nav --fake --lens host-project"
Sleep 500ms
Enter
Sleep 2s
Type "/"
Type "docs"
Enter
Sleep 500ms
Type "R"
Sleep 1.2s
Escape
Sleep 500ms
Type "j"
Sleep 500ms
Type "R"
Sleep 400ms
Type "docs sync"
Sleep 1.5s
Escape
Sleep 500ms
Type "q"
Sleep 300ms
Type "clear"
Enter
Sleep 300ms

## A nav in every window: each new window gets one, and a nav you close stays closed (tde-nav-every-window)
# The setting, shown; then a private tmux with it on. The daemon runs `tde nav --fill`
# when a window appears; here a tmux hook stands in for it, and `--fake` gives the
# navs the sample data. Each pane runs `sh`, windows keep the names given, and the
# status line names no host. tde's keys are loaded, so prefix a n is the toggle.
Type `printf 'nav:\n  every_window: true\n' | tee "$XDG_CONFIG_HOME/every.yaml"`
Sleep 300ms
Enter
Sleep 1.8s
Hide
Type `export TDE_CONFIG="$XDG_CONFIG_HOME/every.yaml"; tde keys export tmux > "$XDG_CONFIG_HOME/keys.conf"`
Enter
Type `tmux -L tde-every -f /dev/null new-session -d -s demo -n main -x 120 -y 31 sh`
Enter
Type `tmux -L tde-every set -g default-command sh \; set -g automatic-rename off \; set -g allow-rename off \; set -g status-right '' \; set -g status-style 'bg=colour237,fg=colour250' \; set-environment -g TDE_CONFIG "$TDE_CONFIG" \; source-file "$XDG_CONFIG_HOME/keys.conf"`
Enter
Type `tmux -L tde-every set-hook -g after-new-window "run-shell -b 'tde nav --fill tmux --fake'"`
Enter
Type `tmux -L tde-every run-shell "tde nav --fill tmux --fake"`
Enter
Sleep 1.5s
Type "clear && tmux -L tde-every attach -t demo"
Enter
Sleep 1.5s
Show
Sleep 1.5s
# A new window (prefix c, named with prefix ,): its nav opens beside the shell, and
# the focus stays put.
Ctrl+B
Type "c"
Sleep 300ms
Ctrl+B
Type ","
Sleep 200ms
Ctrl+U
Type "second"
Enter
Sleep 2.5s
Ctrl+B
Type "c"
Sleep 300ms
Ctrl+B
Type ","
Sleep 200ms
Ctrl+U
Type "third"
Enter
Sleep 2.5s
# Close this window's nav with the toggle (prefix a n): it stays closed.
Ctrl+B
Type "a"
Sleep 1.2s
Type "n"
Sleep 2s
# Another new window gets its nav; back in the one before, none came back.
Ctrl+B
Type "c"
Sleep 300ms
Ctrl+B
Type ","
Sleep 200ms
Ctrl+U
Type "fourth"
Enter
Sleep 2.5s
Ctrl+B
Type "p"
Sleep 2.5s
Hide
Type "tmux kill-server"
Enter
Sleep 800ms
Type "unset TDE_CONFIG; clear"
Enter
Sleep 300ms
Show

## Status bar: one line, segments drop as it narrows, the need-you count stays (tde-status-bar)
Type "tde status --line --fake"
Sleep 500ms
Enter
Sleep 1.5s
Type "tde status --line --fake --width 80"
Sleep 500ms
Enter
Sleep 1.2s
Type "tde status --line --fake --width 50"
Sleep 500ms
Enter
Sleep 2s
Type "tde status --line --fake --width 24"
Sleep 500ms
Enter
Sleep 2s
Type "clear"
Enter
Sleep 300ms

## Answer a blocked agent from the portal: choices, two presses for "always" (tde-blocked-card)
Type "tde portal --fake"
Sleep 500ms
Enter
Sleep 2s
Escape
Sleep 1.2s
Type "2"
Sleep 1.5s
Type "2"
Sleep 2s
Type "q"
Sleep 300ms
Type "clear"
Enter
Sleep 300ms

## Attention cycle: ]a steps through what needs you, then what wants a look (tde-attention-cycle)
Type "tde portal --fake --attention"
Sleep 500ms
Enter
Sleep 2s
Type "]a"
Sleep 1.5s
Type "]a"
Sleep 1.5s
Type "]a"
Sleep 1.5s
Type "]a"
Sleep 2s
Type "[a"
Sleep 1.5s
Type "q"
Sleep 300ms
Type "clear"
Enter
Sleep 300ms
Type "tde nav --fake --lens host-project"
Sleep 500ms
Enter
Sleep 2s
Type "]a"
Sleep 1.2s
Type "]a"
Sleep 1.2s
Type "]a"
Sleep 1.5s
Type "q"
Sleep 300ms
Type "clear"
Enter
Sleep 300ms

## Portal views and the bind lines (tde-portal-placement)
Type "tde portal --fake --view bookmarks"
Sleep 500ms
Enter
Sleep 2s
Type "j"
Sleep 800ms
Type "q"
Sleep 500ms
Type "tde portal --fake --view search"
Sleep 500ms
Enter
Sleep 2s
Escape
Sleep 300ms
Escape
Sleep 500ms
Type "tde keys export tmux"
Sleep 500ms
Enter
Sleep 2.5s
Type "clear"
Enter
Sleep 300ms

## Layouts: the nav, the context sidebar and a live status bar in one command (tde-layouts)
# The sample's own private tmux: prefix C-b and an arrow move between its panes, and
# each surface takes its own keys there. Focus starts in the middle pane.
Type "tde layout apply dev --fake"
Sleep 500ms
Enter
Sleep 1.2s
# Into the nav: z condenses it, so every session fits; j moves down the rows.
Ctrl+B
Left
Sleep 800ms
Type "z"
Sleep 1.5s
Type "jj"
Sleep 1.2s
# Across to the context sidebar: gt steps through its tabs.
Ctrl+B
Right
Ctrl+B
Right
Sleep 800ms
Type "gt"
Sleep 1.2s
Type "gt"
Sleep 1.5s
# Back to the middle pane; its C-c ends the sample, off camera.
Ctrl+B
Left
Sleep 800ms
Hide
Ctrl+C
Sleep 800ms
Type "clear"
Enter
Sleep 300ms
Show

## Saved conversations: claude, pi, opencode and Hermes, by project (tde-agent-conversations)
Type "tde conversation ls --fake"
Sleep 500ms
Enter
Sleep 2.5s
Type "tde conversation show --fake 2026"
Sleep 500ms
Enter
Sleep 3s
Type "clear"
Enter
Sleep 300ms

## Tickets: any tracker through a command, the id from a branch (tde-ticket-sources)
Type "tde --config examples/ticket-sources/config.yaml ticket show --branch feat/DEMO-7-paint"
Sleep 500ms
Enter
Sleep 3s
Type "clear"
Enter
Sleep 300ms

## Bookmarks as vim marks (tde-bookmarks-marks)
Type "tde portal --fake"
Sleep 500ms
Enter
Sleep 2s
Escape
Sleep 300ms
Type "G"
Sleep 600ms
Type "b"
Sleep 1.5s
Type "'"
Sleep 1.5s
Escape
Sleep 300ms
Type "q"
Sleep 500ms
Type "tde jump --fake i"
Sleep 500ms
Enter
Sleep 2s
Type "clear"
Enter
Sleep 300ms

## Agents show what is live; a typed search reaches the rest (tde-live-agents-default)
Type "tde portal --fake --mode agents"
Sleep 500ms
Enter
Sleep 2.5s
Type "rate"
Sleep 2.5s
Escape
Sleep 300ms
Type "q"
Sleep 500ms
Type "clear"
Enter
Sleep 300ms

## Projects: roots, zoxide and sesh, with a preview and a frecency that is kept (tde-project-sources)
Type "tde portal --fake"
Sleep 500ms
Enter
Sleep 2s
Escape
Sleep 300ms
Type "gtgtgt"
Sleep 800ms
Type "j"
Sleep 2.5s
Type "j"
Sleep 2.5s
Type "q"
Sleep 500ms
Type "tde import sesh --path examples/sesh/sesh.toml"
Sleep 500ms
Enter
Sleep 3s
Type "clear"
Enter
Sleep 300ms

## Date picker: presets, a month grid, and relative text (tde-date-picker)
Type "tde date --fake"
Sleep 500ms
Enter
Sleep 1.5s
Type "jj"
Sleep 1.5s
Tab
Sleep 500ms
Type "vlll"
Sleep 1.5s
Type "/"
Sleep 300ms
Type "since mon"
Sleep 2s
Escape
Sleep 300ms
Ctrl+C
Sleep 500ms
Type "clear"
Enter
Sleep 300ms

## History: the week strip, groups, filters and the date picker (tde-history-view)
Type "tde portal --fake --view history"
Sleep 500ms
Enter
Sleep 2s
Type "hh"
Sleep 1s
Type "0"
Sleep 500ms
Type "g"
Sleep 1.2s
Type "ggg"
Sleep 500ms
Type "A"
Sleep 1.2s
Type "d"
Sleep 800ms
Type "jjj"
Sleep 800ms
Enter
Sleep 1.2s
Type "X"
Sleep 800ms
Type "q"
Sleep 500ms
Type "clear"
Enter
Sleep 300ms

## History row actions: pin, tag, hide, export (tde-history-actions)
Type "tde portal --fake --view history"
Sleep 500ms
Enter
Sleep 2s
Type "j"
Sleep 400ms
Type "a"
Sleep 1.5s
Escape
Sleep 400ms
Type "p"
Sleep 1s
Type "t"
Sleep 300ms
Type "review later"
Sleep 800ms
Enter
Sleep 1.2s
Type "j"
Sleep 400ms
Type "D"
Sleep 1s
Type ":filter hidden=yes"
Sleep 400ms
Enter
Sleep 1.2s
Type "D"
Sleep 800ms
Type ":filter hidden=no"
Enter
Sleep 800ms
Type "E"
Sleep 1.2s
Enter
Sleep 1s
Type "q"
Sleep 500ms
Type "clear"
Enter
Sleep 300ms

## The command line (tde-command-line)
Type "tde cmd --fake"
Sleep 500ms
Enter
Sleep 1.5s
Type ":"
Sleep 1s
Type "se"
Sleep 500ms
Tab
Sleep 600ms
Type "@agents:b"
Sleep 500ms
Tab
Sleep 800ms
Type `"yes"`
Sleep 1.5s
Enter
Sleep 3s
Up
Sleep 1s
Escape
Sleep 500ms
Type "clear"
Enter
Sleep 300ms

## :e opens a file from the row's directory, with path completion (tde-command-line)
Type "tde portal --fake"
Sleep 500ms
Enter
Sleep 1.5s
Type "api"
Sleep 500ms
Escape
Sleep 300ms
Type ":e "
Sleep 1.2s
Type "sr"
Sleep 400ms
Tab
Sleep 1s
Type "mn"
Sleep 600ms
Tab
Sleep 800ms
Enter
Sleep 2s
Type "q"
Sleep 500ms
Type "clear"
Enter
Sleep 300ms

## Keys: prefix a shows tde's which-key, ? lists every key, searchable (tde-keys-subprefix)
Type "tde keys --which-key --fake"
Sleep 500ms
Enter
Sleep 2.5s
Escape
Sleep 500ms
Type "tde keys --menu --fake"
Sleep 500ms
Enter
Sleep 2s
Type "split"
Sleep 2s
Ctrl+U
Sleep 300ms
Type "A"
Sleep 1.5s
Escape
Sleep 300ms
Ctrl+C
Sleep 500ms
Type "clear"
Enter
Sleep 300ms

## Your actions: the menu offers the ones that apply to the row, menus: orders it, keys: binds them, tde run lists and prints them (tde-custom-actions)
Type "tde --config docs/tapes/actions.yaml portal --fake"
Sleep 500ms
Enter
Sleep 1.5s
Escape
Down
Sleep 400ms
Type "a"
Sleep 2s
Escape
Sleep 300ms
Type ":run "
Sleep 400ms
Tab
Sleep 1.5s
Escape
Sleep 300ms
Ctrl+C
Sleep 500ms
Type "clear"
Enter
Sleep 300ms
Type "tde --config docs/tapes/actions.yaml run --fake --target web"
Sleep 500ms
Enter
Sleep 2s
Type "tde --config docs/tapes/actions.yaml run review --fake --target web --print"
Sleep 500ms
Enter
Sleep 2s
Type "clear"
Enter
Sleep 300ms
# `menus:` orders the portal's menu in sections; `keys:` binds an action with no prefix.
Type "tde --config docs/tapes/actions-menus.yaml portal --fake"
Sleep 500ms
Enter
Sleep 1.5s
Escape
Down
Sleep 400ms
Type "a"
Sleep 2s
Escape
Sleep 300ms
Ctrl+C
Sleep 500ms
Type "clear"
Enter
Sleep 300ms
Type "tde --config docs/tapes/actions-menus.yaml keys | grep -A3 'YOUR ACTIONS'"
Sleep 500ms
Enter
Sleep 2.5s
Type "clear"
Enter
Sleep 300ms
# Suggestions: an action `on: [agent.done]` is offered when an agent finishes. The
# nav's footer shows `! review`, `!` runs it on that row, and focus stays put.
Type "tde --config docs/tapes/actions-suggest.yaml nav --fake"
Sleep 500ms
Enter
Sleep 2s
Type "!"
Sleep 2s
Type "q"
Sleep 500ms
Type "clear"
Enter
Sleep 300ms
# The status bar shows it beside the count, for `prefix a !`.
Type "tde --config docs/tapes/actions-suggest.yaml status --line --fake"
Sleep 500ms
Enter
Sleep 2.5s
Type "clear"
Enter
Sleep 300ms
# Presets: `tde configure actions` offers the tools on the PATH, with tmux's keys for
# them. `--fake`: sample tools and binds, nothing written.
Type "tde configure actions --fake"
Sleep 500ms
Enter
Sleep 1.5s
Type " "
Sleep 1.5s
Type "q"
Sleep 800ms
Type "clear"
Enter
Sleep 300ms

## Dashboard: a card per work item, sorted by what needs you (tde-dashboard-overview)
Type "tde dash --fake"
Sleep 500ms
Enter
Sleep 2.5s
Type "l"
Sleep 800ms
Type "j"
Sleep 800ms
Type "]t"
Sleep 1.2s
Type "[t"
Sleep 800ms
Type "q"
Sleep 500ms
Type "clear"
Enter
Sleep 300ms

## Dashboard: answer what needs you from the decision column (tde-dashboard-overview)
Type "tde dash --fake"
Sleep 500ms
Enter
Sleep 2s
Tab
Sleep 1.2s
Type "2"
Sleep 1.5s
Type "2"
Sleep 1.5s
Type "]a"
Sleep 1s
Type "v"
Sleep 1.2s
Type "v"
Sleep 1.2s
Type "q"
Sleep 500ms
Type "clear"
Enter
Sleep 300ms

## Observe: the sources of a service, and the command tde writes for each (tde-observe)
Type "tde observe api --host my-host --fake"
Sleep 500ms
Enter
Sleep 2s
Type "jj"
Sleep 1.5s
Type "e"
Sleep 800ms
Type " -q"
Sleep 1.2s
Escape
Sleep 500ms
Type "G"
Sleep 2s
Type "q"
Sleep 500ms
Type "clear"
Enter
Sleep 300ms

## Observe: hosted providers by env, CloudWatch to Kibana (tde-observe)
Type "tde observe api --host my-host --fake --env prod"
Sleep 500ms
Enter
Sleep 2s
Type "jjj"
Sleep 1.5s
Type "E"
Sleep 1.5s
Type "q"
Sleep 500ms
Type "clear"
Enter
Sleep 300ms

## Observe: a down host keeps its last list, greyed, with its age (tde-observe)
Type "tde observe api --host my-host --fake --down"
Sleep 500ms
Enter
Sleep 2.5s
Type "j"
Sleep 1s
Type "?"
Sleep 1.5s
Type "?"
Sleep 500ms
Type "q"
Sleep 500ms
Type "clear"
Enter
Sleep 300ms
