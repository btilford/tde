# The focused section with `theme.bg.focus` set (docs/tapes/focus-bg.yaml): the
# focused card, column, pane or section on a faint panel, besides its border.focus
# frame, name or `▌`. The other scenes show the default, no fill.

# The dashboard: cards at 120, the list at 80, the phone at 50. Tab moves the focus
# to what needs a decision.
@scene focus-bg-dash sizes=120,80 cmd=dash args=--config docs/tapes/focus-bg.yaml
Shot focus-bg-dash
Tab
Sleep 300ms
Shot focus-bg-dash-decisions

@scene focus-bg-phone sizes=50 cmd=dash args=--full --config docs/tapes/focus-bg.yaml
Sleep 800ms
Shot focus-bg-dash-phone

# The date picker in History: the presets, then (Tab) the month.
@scene focus-bg-date sizes=120,50 args=--view history --config docs/tapes/focus-bg.yaml
Type "d"
Type "jjj"
Shot focus-bg-date-picker
Tab
Sleep 300ms
Shot focus-bg-date-grid

# configure --fake takes only its look from the config: the questions pane on the
# panel, the preview never focused.
@scene focus-bg-configure sizes=120 cmd=configure args=--config docs/tapes/focus-bg.yaml
Enter
Enter
Type "l"
Enter
Type " jjj "
Shot focus-bg-configure
