# Named layouts (story tde-layouts): `tde layout --fake apply dev`, the dev layout in
# a private tmux server of its own, attached in the capture's terminal. The nav on the
# left (34 columns, full height, condensed so no blocked card is cut off), the sample
# agent in the middle, the context sidebar on the right (42) and the status bar in
# follow mode as one full-width row at the bottom. The board widths 180 and 120: at
# 120 the middle pane narrows and the sidebars keep their columns. The capture's C-c,
# in the middle pane, ends the private server.

@scene layout-dev sizes=180,120 cmd=layout args=apply dev
Sleep 2s
Shot layout-dev
