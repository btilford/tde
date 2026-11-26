# The status bar (story tde-status-bar): `tde status --line --fake`, one line for a
# TDE block at the bottom of the window. Each board width prints it at the terminal's
# width; the narrow scene prints it at 40, 24 and 12 columns too, to show the drop order:
# env links, health, stack, then the quota bar (its percent stays). `? N need you`
# never drops.

@scene status-line sizes=120,80,50 cmd=status args=--line
Shot status-line

@scene status-narrow sizes=50 cmd=status args=--line --width 40
Type "tde status --fake --line --width 24"
Enter
Sleep 800ms
Type "tde status --fake --line --width 12"
Enter
Sleep 800ms
Shot status-narrow
