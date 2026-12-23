# The validation set on both backgrounds, and at both depths (stories
# tde-media-truecolor-light-scenes, tde-theme-preset-tde). A scene with no option is
# truecolor on Catppuccin Mocha, tde's own palette (`theme.preset: auto`).
# `colors=256` is the terminal's own colors, as before the preset; `bg=light` draws on
# Catppuccin Latte with COLORFGBG 0;15. Compare a change to the theme against these
# with `mise run media:shots`. They are validation captures, never committed.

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

@scene tc-actions-light sizes=50 cmd=portal colors=truecolor bg=light args=--config docs/tapes/actions-light.yaml
Escape
Down
Type "a"
Sleep 1s
Shot portal-actions-menu-truecolor-light

# The light status palette (#72): the status line on a light terminal with
# `theme.background: light`, at 256 colors (the terminal's colors) and at truecolor
# (tde's light palette).
@scene light-status sizes=120 cmd=status bg=light args=--line --config docs/tapes/light-bg.yaml
Shot status-line-light

@scene light-status-truecolor sizes=120 cmd=status colors=truecolor bg=light args=--line --config docs/tapes/light-bg.yaml
Shot status-line-light-truecolor

# 256 colors: the terminal's own colors, on a dark and a light terminal. The preset
# is not drawn here (`theme.preset: auto`), so these are what tde drew before it.
@scene t256-portal-dark sizes=120 colors=256
Escape
Shot portal-normal-256-dark

@scene t256-portal-light sizes=120 colors=256 bg=light args=--config docs/tapes/light-bg.yaml
Escape
Shot portal-normal-256-light
