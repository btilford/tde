# The validation set at truecolor, on a dark and a light terminal (story
# tde-media-truecolor-light-scenes). Every other scene is 256 colors on Catppuccin Mocha.
# `colors=truecolor` sets COLORTERM, so Claude's clay `#d97757` is drawn as itself and
# not as palette slot 173; `bg=light` draws on Catppuccin Latte with COLORFGBG 0;15.
# Compare a change to the theme against these with `mise run media:shots`.
# They are validation captures, never committed.

@scene tc-portal-dark sizes=120,50 cmd=portal colors=truecolor bg=dark
Escape
Shot portal-normal-truecolor-dark

@scene tc-nav-dark sizes=42 cmd=nav colors=truecolor bg=dark
Shot nav-full-truecolor-dark

@scene tc-dash-dark sizes=120,50 cmd=dash colors=truecolor bg=dark
Shot dash-truecolor-dark

@scene tc-actions-dark sizes=50 cmd=portal colors=truecolor bg=dark args=--config docs/tapes/actions.yaml
Escape
Down
Type "a"
Sleep 1s
Shot portal-actions-menu-truecolor-dark

@scene tc-portal-light sizes=120,50 cmd=portal colors=truecolor bg=light args=--config docs/tapes/light-bg.yaml
Escape
Shot portal-normal-truecolor-light

@scene tc-nav-light sizes=42 cmd=nav colors=truecolor bg=light args=--config docs/tapes/light-bg.yaml
Shot nav-full-truecolor-light

@scene tc-dash-light sizes=120,50 cmd=dash colors=truecolor bg=light args=--config docs/tapes/light-bg.yaml
Shot dash-truecolor-light

@scene tc-actions-light sizes=50 cmd=portal colors=truecolor bg=light args=--config docs/tapes/actions.yaml
Escape
Down
Type "a"
Sleep 1s
Shot portal-actions-menu-truecolor-light

# The light status palette (btilford/tde#72): the status line and the portal on a
# light terminal with `theme.background: light`, at 256 colors.
@scene light-status sizes=120 cmd=status bg=light args=--line --config docs/tapes/light-bg.yaml
Shot status-line-light
