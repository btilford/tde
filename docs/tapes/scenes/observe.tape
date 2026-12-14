# Observe (story tde-observe, board SurfObserve): `tde observe api --host my-host
# --fake`, the sources of `api` on the sample host, logs first, and the command tde
# wrote for the selected one. The sample never runs ssh.

@scene observe sizes=120,50 cmd=observe args=--host my-host api
Shot observe

# j moves to the traefik source: its command breaks at each pipe, not inside jq.
@scene observe-traefik sizes=120 cmd=observe args=--host my-host api
Type "jj"
Shot observe-traefik

# e edits the command before opening it.
@scene observe-edit sizes=120 cmd=observe args=--host my-host api
Type "e"
Type " -q"
Shot observe-edit

# ? says where the sources come from and how to add your own.
@scene observe-help sizes=80 cmd=observe args=--host my-host api
Type "?"
Shot observe-help

# G moves to traefik's request rate, read twice from its metrics endpoint.
@scene observe-rate sizes=120 cmd=observe args=--host my-host api
Type "G"
Shot observe-rate

# The host is down (board SurfEmpty): the last list, from 2h ago, greyed; y copies
# the commands anyway.
@scene observe-down sizes=120,50 cmd=observe args=--down --host my-host api
Shot observe-down

# Down with --fresh: the last list forgotten, so there is none to show.
@scene observe-down-fresh sizes=120,50 cmd=observe args=--down --fresh --host my-host api
Shot observe-down-fresh

# The phone's layout (board SurfPhoneMore): rows to tap and a button to open.
@scene observe-full sizes=50 cmd=observe args=--full --host my-host api
Shot observe-full

# The phone's layout with the host down: the last list greyed, no button.
@scene observe-full-down sizes=50 cmd=observe args=--full --down --host my-host api
Shot observe-full-down

# No adapter knows the target (board SurfEmpty); / searches every source.
@scene observe-none sizes=120,50 cmd=observe args=--host my-host thing
Shot observe-none

# Hosted providers (observe.providers; the sample's: CloudWatch and Elasticsearch
# in prod, Datadog and Dash0 in staging) follow the host's rows, labelled by env.
# --env prod keeps prod's; jjj selects CloudWatch's `aws logs tail`.
@scene observe-providers sizes=120 cmd=observe args=--host my-host --env prod api
Type "jjj"
Shot observe-providers

# E steps through the providers' environments: prod, staging, then all.
@scene observe-env sizes=120 cmd=observe args=--host my-host api
Type "EE"
Shot observe-env
