# Keys, the actions menu, which-key and multi-select (story tde-portal-keys-actions).
# Same format as portal.tape. The portal opens in insert mode on the All tab.

# The actions key (a in normal mode, Tab in insert) replaces the preview at 80 columns and wider, and is a bottom sheet at 50.
@scene actions
Tab
Shot portal-actions

@scene kill-confirm sizes=120,50
Escape
Type "x"
Shot portal-kill-confirm

# which-key after a pending key, and the marks after '.
@scene which-key sizes=120,50
Escape
Type "g"
Shot portal-which-key
Escape
Type "'"
Shot portal-which-key-marks

# ? opens every key, tde's and the multiplexer's, and filters as you type.
@scene key-menu sizes=120,50
Escape
Type "?"
Shot portal-key-menu
Type "mode"
Shot portal-key-menu-filter

# v for a range, space to keep it, then space on single rows.
@scene multi-select sizes=120,50
Escape
Type "vj"
Shot portal-visual
Space
Type "jj"
Space
Shot portal-multi-select

@scene command-line sizes=120
Escape
Type ":mode projects"
Shot portal-command-line

# b bookmarks the row on the next free letter; the letter shows in yellow on the row
# and in the bookmarks pane, and the bar says which one it took, letter first
# (`'c bookmarked api-ios-build`). The row is the cached session on the down host,
# api-ios-build, selected by searching for its name, never by its position, so a
# change to the sample data cannot move the selection.
@scene marked sizes=120,50
Type "api-ios-build"
Escape
Sleep 300ms
Type "b"
Shot portal-marked

# tde's own which-key after the sub-prefix (`prefix a`, board SurfKeys): what the tmux
# bind runs, along the bottom. Three across, two at 50 columns.
@scene sub-which-key sizes=120,50 cmd=keys args=--which-key
Shot keys-which-key

# The key menu (`prefix a ?`, `tde keys --menu`, board SurfKeys): every key, grouped
# TDE and the current multiplexer (tmux's sample keys with --fake). "split" finds
# tmux's splits, each as what it does with its command on the right, and says TDE
# has none; C-y copies the bind line and says so; "A" finds the capital key first (smart case).
# At 50 columns the command column and the group notes go (SurfPhoneMore).
@scene keys-menu sizes=120,50 cmd=keys args=--menu
Shot keys-menu
Type "split"
Shot keys-menu-split
Ctrl+Y
Shot keys-menu-copied
Ctrl+U
Type "A"
Shot keys-menu-capital

# Loading (`--fake-delay`): tde's keys at once, the multiplexer's group spinning
# (on the search line, and in its place below tde's) until its keys land at 4s.
# The query typed meanwhile stays.
@scene keys-menu-loading sizes=120,50 cmd=keys args=--menu --fake-delay 4000
Type "split"
Shot keys-menu-loading
Sleep 3s
Shot keys-menu-loaded
