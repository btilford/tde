# A blocked agent's inline card in the portal (story tde-blocked-card). The `--fake`
# sample, the one every surface shows, has a deploy agent asking to run a long
# command, with a choice that lasts for the session, beside the nav's agents. The send
# guard reads the sample again "a moment later": web has moved on to another question,
# so the reply to its old card is refused, and the deploy agent's host answers slowly,
# so `checking…` shows. Every Escape is followed by a Sleep, so it never reads as Alt
# with the next key. C-c cancels a reply or a choice waiting for its second press
# before it closes the portal: such a scene ends with an Escape, so the runner's C-c
# closes it.

# A permission in the preview: the choices read off the agent's screen, the one
# that lasts marked `Always (2×)`. The screen's own choice line is left out.
@scene card-permission sizes=180,120,80
Escape
Sleep 300ms
Shot portal-card-permission

# The first press of a choice that lasts only arms it, in place, keeping its label.
@scene card-press-again sizes=120
Escape
Sleep 300ms
Type "2"
Shot portal-card-press-again
Escape
Sleep 300ms

# A long command: the question wraps to two rows rather than cut it. "Yes, and allow
# Bash commands during this session" takes two presses: `Yes, session (2×)`.
@scene card-long sizes=120,50
Escape
Sleep 300ms
# Moved to, not searched for: a typed search counts every row in the tabs.
Type "jjjjjj"
Sleep 600ms
Shot portal-card-long
# A plain yes: checked against a fresh read (a slow host here), then sent.
Type "1"
Sleep 300ms
Shot portal-card-checking
Sleep 2s
Shot portal-card-sent

# A question: answered with `r`. Its screen ends at the question, with no menu.
@scene card-question sizes=120
Escape
Sleep 300ms
Type "jjjjjjj"
Sleep 600ms
Shot portal-card-question
# The reply, in the mode line: nothing is sent until Enter.
Type "r"
Type "ADR 12, the routing one"
Shot portal-card-reply
# Enter: the fresh read says web asks something else now, so nothing is sent and
# the card shows the new question.
Enter
Sleep 600ms
Shot portal-card-stale

# The phone has no preview: the cursor's card is inline, its choices as buttons.
@scene card-phone sizes=50
Escape
Sleep 300ms
Shot portal-card-phone
