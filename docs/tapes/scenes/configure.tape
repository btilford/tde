# `tde configure` full screen (story tde-configure, board SurfConfigure): the
# sections with their progress, the questions of one, and a live preview of the YAML
# diff. `--fake` is a first install with tmux on the PATH and the config behind a
# stow link; nothing is read from this machine and nothing is written. 180 and 120
# columns draw three panes, 80 two (the section list goes).

# The board's state: section 4, agent hooks, one checked. The earlier sections were
# answered with Enter, so the list marks them done.
@scene configure-hooks sizes=180,120,80 cmd=configure
Enter
Enter
Type "l"
Enter
Type " jjj "
Shot configure-hooks

# The layout section: how the nav opens, the context sidebar, the status line, the
# preview. The preview follows each answer.
@scene configure-layout sizes=180,120 cmd=configure
Type "3ljl"
Shot configure-layout

# Theme colors with a live swatch: status.blocked moved off its default.
@scene configure-theme sizes=180,120 cmd=configure
Type "6jllllll"
Shot configure-theme

# A typed value: the multiplexer prefix, in insert mode.
@scene configure-keys sizes=120 cmd=configure
Type "5ji"
Shot configure-keys-typing

# The last step: the summary, then w, p or n. `9` is the last section, dispatch;
# Enter goes on to the review.
@scene configure-review sizes=180,120,80 cmd=configure
Type "3l9"
Enter
Shot configure-review

# The actions section: presets for the tools on the PATH (`--fake`: tuicr, lazygit
# and `gh dash`), and tmux's keys for them, one checked.
@scene configure-actions sizes=120 cmd=configure
Type "8 "
Shot configure-actions

# `?`: the keys.
@scene configure-help sizes=120 cmd=configure
Type "?"
Shot configure-help

# Loading (`--fake-delay`): the form at once, the preview pane spinning until the
# first draft is in.
@scene configure-loading sizes=120 cmd=configure args=--fake-delay 4000
Shot configure-loading
Sleep 3s
Shot configure-loaded
