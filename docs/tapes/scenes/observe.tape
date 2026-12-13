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

# The host is down (board SurfEmpty): no list is kept, so none is shown.
@scene observe-down sizes=120,50 cmd=observe args=--down --host my-host api
Shot observe-down

# No adapter knows the target (board SurfEmpty); / searches every source.
@scene observe-none sizes=120,50 cmd=observe args=--host my-host thing
Shot observe-none
