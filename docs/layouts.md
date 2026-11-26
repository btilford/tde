# Layouts

A layout opens tde's surfaces around the panes already in a window, with one command
(surface P9):

```sh
tde layout apply dev    # the nav, the context sidebar and the status bar
tde layout close dev    # close the panes it opened, and only those
tde layout close        # close the panes of every layout
tde layout list         # the layouts, built in and from the config
```

![the dev layout at 180 columns](screenshots/layout-dev-180.png)

`dev` is built in. It is the SurfWorkspace board: the nav on the left (34 columns,
full height), the context sidebar on the right (42 columns) and the status bar as one
full-width row along the bottom. The panes you had stay in the middle, and focus stays
where it was.

| Pane | Runs | Side | Size |
| --- | --- | --- | --- |
| nav | `tde nav` | left | 34 columns |
| context | `tde context` | right | 42 columns |
| status | `tde status --line --follow` | bottom | 1 row |

The status bar runs in [follow mode](status.md#follow-mode): it stays, redraws in
place and follows the pane focused in its window. tde never sets the tmux or Rex
status line (decision 45). The bar is always a pane of its own.

## Applying twice, and closing

Each pane a layout opens carries a mark (the tmux pane option `@tde-layout`, set to
`<layout>/<surface>`). `apply` opens only the surfaces the window does not have yet,
so a second `apply dev` opens nothing, and one after you closed the nav brings back
the nav alone. `close` removes marked panes that still run the tde that opened them. A
pane where you ran `tde nav` by hand is never one of them, even with a mark left on it.

## Your own layouts

`layouts:` in the config adds layouts, and one with a built-in's name replaces it:

```yaml
layouts:
  # dev with the nav on the right and the bar at the top.
  dev:
    panes:
      - surface: nav
        side: right
      - surface: status
        side: top
  # Only the bar.
  bar:
    panes:
      - {surface: status, side: bottom}
```

Each pane is a `surface` (`nav`, `context` or `status`), a `side` (`left`, `right`,
`top` or `bottom`) and an optional `size`: columns for `left` and `right`, rows for
`top` and `bottom`, from 1 to 500. The default size is the surface's own: 34 for the
nav, 42 for the context sidebar, 1 for the status bar.

Each pane spans the whole edge of the window it goes on, and panes open in the order
listed. So a later pane spans the ones before it: `dev` opens the bar last, and the
bar runs under the nav and the sidebar. A surface appears at most once in a layout. A
layout name uses letters, digits, `-` and `_`.

## Multiplexers

| Multiplexer | `tde layout apply` |
| --- | --- |
| tmux | split panes (`split-window -f`), focus left where it was |
| Rex | not yet: says so and exits non-zero |
| zellij | not yet: says so and exits non-zero |

The Rex and zellij adapters cannot open a pane at a size yet. Until they can, `apply`
and `close` there print `tmux only for now, not rex` (or `zellij`) and fail. They do
not fall back to something else. Outside any multiplexer they print `not inside tmux`.

## Keys

`tde keys export` has no key for a layout yet. Run `tde layout apply dev` from a shell,
or bind it yourself in `.tmux.conf`, on a key your config does not use already:

```
bind-key g run-shell -b "tde layout apply dev --client '#{client_name}'"
```

`--client` names the tmux client that pressed the key, so the layout opens in that
client's window.

## The sample

`tde layout apply dev --fake` shows the layout with the built-in sample data. It starts
a private tmux server of its own (`tmux -L`), never yours, at this terminal's size, and
attaches to it here. That server's own status line is off, so the picture shows the
layout and nothing else. C-c in the middle pane ends it, and the server and its socket
go with it. The screenshots above are taken this way.
