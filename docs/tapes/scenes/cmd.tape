# The command line (story tde-command-line): `tde cmd --fake`, drawn at the bottom of
# the terminal as in the one-line pane `prefix :` opens. The sample has three blocked
# agents; when the send guard reads them again, `web` has moved on to another
# question, so a send to `@agents:blocked` skips it and says so.

# `:` lists the verbs, with what each does and an example: six rows, three at 50
# columns, where the keys move under the line.
@scene cmd-complete sizes=120,80,50 cmd=cmd
Type ":"
Shot cmd-complete

# `@a` completes the target groups, with how many each names, then the names.
@scene cmd-targets sizes=120,50 cmd=cmd
Type ":send @a"
Shot cmd-targets

# The targets typed: each row with its state and question, and what ⏎ does.
@scene cmd-send-preview sizes=120,80,50 cmd=cmd
Type `:send @agents:blocked "yes"`
Shot cmd-send-preview

# ⏎: sent to the two still blocked on what they asked, `web` skipped and named.
@scene cmd-guard-skip sizes=120,50 cmd=cmd
Type `:send @agents:blocked "yes"`
Enter
Sleep 2.5s
Shot cmd-guard-skip

# Loading (`--fake-delay`): the line takes keys at once; while the targets are read
# it spins where their rows go, then fills them in.
@scene cmd-loading sizes=120,50 cmd=cmd args=--fake-delay 4000
Type ":send @a"
Shot cmd-loading
Sleep 3s
Shot cmd-loaded

# The portal's `:` is the same line: its completion stands over the mode line.
@scene portal-cmd sizes=120,50
Escape
Type ":mode "
Shot portal-cmd-complete

# `:e ` in the portal lists the row's directory: directories first, ending in `/`,
# dotfiles hidden. Under --fake it is the sample's invented tree, read from nothing
# on disk. Then `src/mn` matches fuzzily inside `src/`.
@scene portal-cmd-edit sizes=120,50
Type "api"
Escape
Type ":e "
Shot portal-cmd-edit
Type "src/mn"
Shot portal-cmd-edit-fuzzy
