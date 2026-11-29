# The dashboard (story tde-dashboard-overview): `tde dash --fake`, a card per work
# item of the sample, sorted by attention. 3 across at 180 columns and 2 at 120,
# beside the "needs a decision" column; the list below 120.

@scene dash sizes=180,120,80,50 cmd=dash
Shot dash

# l moves the focus (▌ and the accent frame) one card on, j a row down.
@scene dash-focus sizes=180 cmd=dash
Type "lj"
Shot dash-focus

# ] opens the next tab: Review is another story's, and says which.
@scene dash-tab sizes=120 cmd=dash
Type "]"
Shot dash-review-tab

# No work items: the empty state (board SurfEmpty).
@scene dash-empty sizes=120,50 cmd=dash args=--empty
Shot dash-empty
