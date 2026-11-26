# The status bar (story tde-status-bar): `tde status --line --fake`, one line for a
# TDE block at the bottom of the window. Each board width prints it at the terminal's
# width. The narrow scene prints it at 40, 24 and 12 columns, each under the command
# that names its width, to show the end of the drop order: the title goes with its
# glyph, then the quota, then the MR; `? N need you` never drops. Each line fills its
# own width, so the count sits at that width's right edge, not the terminal's.

@scene status-line sizes=120,80,50 cmd=status args=--line
Shot status-line

@scene status-narrow sizes=50 cmd=status args=--line
Type "clear"
Enter
Sleep 300ms
Type "tde status --fake --line --width 40"
Enter
Sleep 800ms
Type "tde status --fake --line --width 24"
Enter
Sleep 800ms
Type "tde status --fake --line --width 12"
Enter
Sleep 800ms
Shot status-narrow

# Follow mode (story tde-layouts): `tde status --line --follow --fake` stays and
# redraws the line in place on the first row, as in the one-row pane a layout opens.
# No newline, so nothing scrolls, and the cursor is hidden while it runs.
@scene status-follow sizes=120 cmd=status args=--line --follow
Sleep 1s
Shot status-follow
