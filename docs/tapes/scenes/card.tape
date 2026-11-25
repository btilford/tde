# A blocked agent's inline card in the portal (story tde-blocked-card). The nav's
# sample data (`--fake-set nav`) has a question as well as a permission. The send
# guard reads the sample again "a moment later", when vol has moved on to another
# question, so the reply to its old card is refused. Every Escape is followed by a
# Sleep, so it never reads as Alt with the next key. C-c cancels a reply or a choice
# waiting for its second press before it closes the portal: such a scene ends with
# an Escape, so the runner's C-c closes it.

# A permission in the preview: the choices read off the agent's screen, the one
# that lasts marked `Always (2×)`.
@scene card-permission sizes=180,120 args=--fake-set nav
Escape
Sleep 300ms
Shot portal-card-permission

# The first press of a choice that lasts only arms it, in place.
@scene card-press-again sizes=120 args=--fake-set nav
Escape
Sleep 300ms
Type "2"
Shot portal-card-press-again
Escape
Sleep 300ms

# A question: answered with `r`.
@scene card-question sizes=120 args=--fake-set nav
Type "vol"
Sleep 300ms
Escape
Sleep 300ms
Type "j"
Shot portal-card-question
# The reply, in the mode line: nothing is sent until Enter.
Type "r"
Type "ADR 12, the routing one"
Shot portal-card-reply
# Enter: the fresh read says vol asks something else now, so nothing is sent and
# the card shows the new question.
Enter
Sleep 600ms
Shot portal-card-stale

# The phone has no preview: the cursor's card is inline, its choices as buttons.
@scene card-phone sizes=50 args=--fake-set nav
Escape
Sleep 300ms
Shot portal-card-phone
