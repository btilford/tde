# Layouts

A layout opens tde's surfaces around the panes already in a window, with one command
(surface P9):

```sh
tde layout apply dev    # the nav, the context sidebar and the status bar
tde layout close dev    # close the panes it opened, and only those
tde layout close        # close the panes of every layout
tde layout list         # the layouts, built in and from the config
```

![the dev layout at 120 columns](screenshots/layout-dev-120.png)

`dev` is built in. It is the SurfWorkspace board: the nav on the left (34 columns,
full height), the context sidebar on the right (42 columns) and the status bar as one
full-width row along the bottom. The panes you had stay in the middle, and focus stays
where it was.

## How wide a window it needs

`dev` takes 34 + 42 columns and two borders, so your panes get the window's width
less 78. It is comfortable from **158 columns**, where they get 80. At 120 (the right
shot above) they get 42.

`apply` refuses a window narrower than **118 columns** or shorter than 7 rows: its
side panes plus 40 columns for yours, and its rows plus 5. The 40 columns are for all
the panes you already had together, not for each one: two panes side by side get
about 20 each. Below 40 columns an
agent's prompt and its answers wrap on almost every line. The refusal says the
window's size and what the layout needs, exits non-zero and opens nothing. A layout
of your own needs its own panes plus the same 40 by 5.

| Pane | Runs | Side | Size |
| --- | --- | --- | --- |
| nav | `tde nav` | left | 34 columns |
| context | `tde context` | right | 42 columns |
| status | `tde status --line --follow` | bottom | 1 row |

The status bar runs in [follow mode](status.md#follow-mode): it stays, redraws in
place and follows the pane focused in its window. tde never sets the tmux or Rex
status line (decision 45). The bar is always a pane of its own.

## Unfocused panes

The sidebar and the status bar follow another pane, so they are read while focus is
elsewhere. A tmux `window-style` that dims inactive panes (`fg=#585555`, say, to match
a window manager) would grey them nearly all the time. So in tmux, when `apply` (or
`tde context --toggle`) opens either, or finds it open, tde sets that pane's own
`window-style` and `window-active-style` to `default`: pane options set at run time
(`set-option -p`), never the window's or the session's, and never an rc file. The nav
and your own panes keep the window's style. `tde context` and
`tde status --follow` do the same for their own pane when they start inside tmux, so
a sidebar you opened by hand is covered too. When one of them stops (`q`, `C-c`, an
error), it puts back the pane's own style as it found it. If it is killed by a signal
instead (`kill`, `tmux respawn-pane -k`), a pane that outlives it stays undimmed; run
`tmux set-option -pu window-style` and `-pu window-active-style` in that pane to undo
it.

`ui.undim_sidebars: false` turns this off:

```yaml
ui:
  undim_sidebars: false
```

Inside tmux, text in every tde pane, the nav included, is drawn in an explicit color
(`theme.text.body`, [config.md](config.md#theme)), which tmux's inactive style does not
remap, so an unfocused nav or portal keeps its text readable either way. Outside tmux
that holds when the background is known (`theme.background`, or `COLORFGBG`);
otherwise tde keeps the terminal's own foreground, which nothing there remaps.

Rex fades unfocused panes by opacity, a setting of the app (Settings, Interface,
Inactive Panes), not a remap of the default color: tde neither sets nor overrides it.

## Applying twice, and closing

Each pane a layout opens carries a mark (the tmux pane option `@tde-layout`, set to
`<layout>/<surface>`). `apply` opens only the surfaces the window does not have yet,
so a second `apply dev` opens nothing, and one after you closed the nav brings back
the nav alone. `close` removes marked panes that still run the tde that opened them. A
pane where you ran `tde nav` by hand is never one of them, even with a mark left on it.

The same marks keep a layout out of what tde lists. The nav, the portal and the
dashboard never show a marked pane (a layout's, or a nav or command line tde opened
on its own) as one of the session's panes, and never take a session's directory from
one. A pane where you ran `tde nav` by hand carries no mark and is listed like any
other. Rex has no per-block option, so there the marks go in the block's label
(`tde · nav (dev)` for the `dev` layout's nav, `tde · nav` for one `tde nav --toggle`
opened: also the title Rex shows) and are read back from it. zellij
has neither, so a layout's panes there are listed.

Every pane of the layout is set back to its size after `apply` opens anything, so
bringing back a closed pane does not squeeze the others. When the pane that comes
back is a side pane, the bar is opened again after it, so it still runs under
everything. `tde layout close` with nothing to close says so on one line and exits 0.

When the pane that comes back is opened again beside its old one (the bar, after the
nav), the window holds both for a moment, so the room check counts the old one too,
with your panes squeezed to a row or a column each while it lasts. `dev` re-opens fine
at its 7-row minimum. A tall bar of your own, applied again at its layout's minimum
height, may not fit: `apply` refuses it before any split, says how big the window
must be, and leaves the panes there as they were.

## The nav toggle and a layout

`tde nav --toggle` (`prefix a n`) and a layout agree on one nav, in this window and,
with `nav.share: all` (the default), in every other session's active window as well
([nav.md](nav.md#one-nav-across-sessions)):

- **Toggle with a layout's nav open:** it closes the layout's nav instead of opening a
  second one.
- **Toggle with a layout applied and its nav closed:** it runs the whole of
  `tde layout apply` for that layout, so the nav opens in the layout's slot: the
  sidebar keeps its 42 columns, the bar is opened again so it still runs under
  everything, and focus stays where it was. Any other pane of the layout you closed
  (the context sidebar, say) comes back too. The nav runs with the config's lens and
  profile, and on the layout's side: the toggle's `--lens`, `--profile` and `--side`
  are ignored. If the window has since shrunk below the layout's minimum, it opens a
  nav of its own instead, as without a layout.
- **Toggle beside a layout with no nav:** it opens its own nav on `--side`, then sets
  the layout's panes back to their sizes.
- **`apply` with a toggled nav open:** the layout takes it for its own nav. On the
  layout nav's edge (the left, for `dev`) it keeps the pane, marks it as the layout's
  and sets it to the layout's size, and opens the bar again so it runs under the nav. On the other edge it opens the layout's nav and
  closes the toggled one once every split is up.

`tde context --toggle` (`prefix a c`) does the same for the sidebar, on the right:
it closes a layout's sidebar, opens a closed one in the layout's slot (bringing back
any other pane of the layout you closed, as the nav toggle does), and `apply`
takes a sidebar it opened for the layout's own.

`--toggle` acts in the window of the pane it runs in (`$TMUX_PANE`), so a `run-shell`
aimed at another window acts there. `--client`, as the `tde keys export` bind passes
it, names the window of the client that pressed the key instead.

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
| Rex | blocks (`session.new_split` at the top of the window's tiled layer), focus left where it was; the status line in the nav instead of a bar |
| zellij | not yet: says so and exits non-zero |

In Rex, tde finds its window from `$REX_BLOCK` (Rex sets no `$REX_SESSION` in its
terminals; tde asks `rex block inspect` for the block's session). Each block runs tde
itself (`shell: none`, no `login`), with this command's `PATH`, home and config.

The Rex app gives a block at least about 5 rows, so a 1-row status bar would be a band
of empty rows: in Rex a layout leaves the status bar out, and `apply` closes one an
earlier apply opened. It says so, and the nav shows the status line instead, just
above its footer ([nav.md](nav.md#the-status-line)).

Rex sizes a split by ratio, not by cells, and the app's padding and borders take a few
columns from every block. Rex reports no window size either. tde works both out from the
blocks along a row as the app shows them (each block's columns are its share of the
window less the padding), then sets each pane's ratio to give its terminal the columns
or rows it asks for. These depend on the screen, the window, the app's settings and
how many blocks there are, so tde measures them each time and never assumes them.
A pane's size is where it starts, not a size tde holds: resize the nav or the sidebar
in Rex as you like. When `apply` or `tde nav --toggle` / `tde context --toggle` opens a
pane, the new one gets its initial size and the panes already there keep the size they
had, yours if you resized them. A window resize stretches them with it, as Rex keeps
ratios.

The zellij adapter cannot open a pane at a size yet. Until it can, `apply` and `close`
there print `tmux and Rex only for now, not zellij` and fail. They do not fall back to
something else. Outside any multiplexer they print `not inside tmux or Rex`.

## Keys

`tde keys export` has no key for a layout yet. Run `tde layout apply dev` from a shell,
or bind it yourself in `.tmux.conf`, on a key your config does not use already:

```
bind-key g run-shell -b "tde layout apply dev --client '#{client_name}'"
```

`--client` names the tmux client that pressed the key, so the layout opens in that
client's window.

## The sample

`tde layout apply dev --fake` shows the layout with the built-in sample data. It
starts a private tmux server of its own (`tmux -L`), never yours, at this terminal's
size, and attaches to it here. That server's own status line is off, so the picture
shows the layout and nothing else. Its nav opens condensed (`tde nav --dense`), one
row per session, so the sample fits the window without a blocked card cut off
mid-list. C-c in the middle pane ends it, and the server and its socket go with it.
The screenshots above are taken this way.
