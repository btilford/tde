# A nav in every window (story tde-nav-every-window): `nav.every_window: true` in a
# private tmux server of its own. The daemon runs `tde nav --fill` when a window
# appears; here a tmux hook stands in for it, and `--fake` gives the navs the sample
# data. The scene starts the server itself (`cmd=none`), opens a second window, and
# shows it with the nav the fill gave it, beside a shell that keeps the focus. It
# ends by detaching and killing that server, back at a bare prompt.

@scene nav-every-window sizes=120 cmd=none
Hide
Type `printf 'nav:\n  every_window: true\n' > "$XDG_CONFIG_HOME/every.yaml"; export TDE_CONFIG="$XDG_CONFIG_HOME/every.yaml"`
Enter
Type `tmux -L tde-every-shot -f /dev/null new-session -d -s shot -n main -x 120 -y 39 sh`
Enter
Type `tmux -L tde-every-shot set -g default-command sh \; set -g automatic-rename off \; set -g allow-rename off \; set -g status-right '' \; set -g status-style 'bg=colour237,fg=colour250' \; set-environment -g TDE_CONFIG "$TDE_CONFIG"`
Enter
Type `tmux -L tde-every-shot set-hook -g after-new-window "run-shell -b 'tde nav --fill tmux --fake'"`
Enter
Type `tmux -L tde-every-shot run-shell "tde nav --fill tmux --fake"`
Enter
Sleep 1.5s
Type `tmux -L tde-every-shot new-window -t shot -n second`
Enter
Sleep 2s
Type "clear && tmux -L tde-every-shot attach -t shot"
Enter
Sleep 2s
Show
Shot nav-every-window
Hide
Ctrl+B
Type "d"
Sleep 300ms
Type "tmux -L tde-every-shot kill-server; clear"
Enter
Sleep 300ms
