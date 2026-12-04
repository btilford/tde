//! `tde shell init <shell>`: hooks for command start, end and exit code (decision 25),
//! and for tmux, the focus hook that marks an agent's result as seen (decision 26).
//! tmux has no "the user is looking" event, only focus changes, so a result that
//! lands in the pane already focused stays not-viewed until the pane is focused
//! again. Recording viewed when the portal switches to an agent is the follow-up
//! that closes that gap.
//! For zsh, bash and fish it also prints a `tde` function that turns `tde cd <feature>
//! [repo]` into a real `cd` (the binary can only print the path) and passes every
//! other command to the binary.
//! tde prints them; it never edits an rc file. Add `eval "$(tde shell init zsh)"`
//! (or the bash or fish form) to your own rc.
//!
//! Each hook runs `tde hook shell start|end` in the background, so a prompt never
//! waits on tde. The start payload is `{"shell": "<shell>", "command": "<program>"}`:
//! the shell's name and the name of the program the command line runs, its first
//! word past `VAR=value` assignments and wrappers (`sudo`, `env`, `time`, ...),
//! without its directory, cut to name characters in the shell itself. Arguments
//! never leave the shell, so neither does anything typed after the program. The end
//! payload is `{"exit_code": N}`.

use clap::ValueEnum;

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Shell {
    /// zsh, through add-zsh-hook.
    Zsh,
    /// bash 4.4 or later, through PS0 and PROMPT_COMMAND.
    Bash,
    /// fish, through the fish_preexec and fish_postexec events.
    Fish,
    /// tmux: focusing a pane marks its agent's result as seen (decision 26).
    Tmux,
}

const ZSH: &str = r#"# tde shell hooks (zsh): eval "$(tde shell init zsh)"
autoload -Uz add-zsh-hook
_tde_preexec() {
  local w p=
  for w in ${(z)1}; do
    case $w in
      *=*|sudo|doas|env|command|builtin|exec|nohup|time|nice) continue ;;
    esac
    p=${w##*/}; p=${p//[^A-Za-z0-9._+-]/}; break
  done
  { printf '{"shell":"zsh","command":"%s"}' "$p" | command tde hook shell start >/dev/null 2>&1 } &!
}
_tde_precmd() {
  local s=$?
  { printf '{"exit_code":%d}' "$s" | command tde hook shell end >/dev/null 2>&1 } &!
  return $s
}
add-zsh-hook preexec _tde_preexec
add-zsh-hook precmd _tde_precmd
"#;

const BASH: &str = r#"# tde shell hooks (bash 4.4+): eval "$(tde shell init bash)"
# PS0 runs after the line is read and in history: its program is the first word of
# the newest history entry (none when history is off).
_tde_preexec() {
  local n line w p=
  read -r n line <<<"$(HISTTIMEFORMAT= builtin history 1)"
  for w in $line; do
    case $w in
      *=*|sudo|doas|env|command|builtin|exec|nohup|time|nice) continue ;;
    esac
    p=${w##*/}; p=${p//[^A-Za-z0-9._+-]/}; break
  done
  (printf '{"shell":"bash","command":"%s"}' "$p" | command tde hook shell start >/dev/null 2>&1 &)
}
_tde_precmd() {
  local s=$?
  (printf '{"exit_code":%d}' "$s" | command tde hook shell end >/dev/null 2>&1 &)
  return $s
}
case ";${PROMPT_COMMAND-};" in
  *";_tde_precmd;"*) ;;
  *) PROMPT_COMMAND="_tde_precmd${PROMPT_COMMAND:+;$PROMPT_COMMAND}" ;;
esac
# An earlier version's hook, which sent no program: replaced, not doubled.
PS0="${PS0//'$(command tde hook shell start </dev/null >/dev/null 2>&1 &)'/}"
case "${PS0-}" in
  *_tde_preexec*) ;;
  *) PS0="${PS0-}"'$(_tde_preexec)' ;;
esac
"#;

const FISH: &str = r#"# tde shell hooks (fish): tde shell init fish | source
function _tde_preexec --on-event fish_preexec
    set -l p
    for w in (string split -n ' ' -- $argv[1])
        switch $w
            case '*=*' sudo doas env command builtin exec nohup time nice
                continue
        end
        set p (string replace -r '.*/' '' -- $w | string replace -ra '[^A-Za-z0-9._+-]' '')
        break
    end
    printf '{"shell":"fish","command":"%s"}' "$p" | command tde hook shell start >/dev/null 2>&1 &
    disown 2>/dev/null
end
function _tde_postexec --on-event fish_postexec
    printf '{"exit_code":%d}' $status | command tde hook shell end >/dev/null 2>&1 &
    disown 2>/dev/null
end
"#;

const TMUX: &str = r#"# tde (tmux): focusing a pane marks its agent's finished result as seen.
# Only focusing in counts: an agent that finishes in the pane you are already in
# stays "not viewed" until you leave and come back (or switch to it from the
# portal, once the portal records that).
#   tde shell init tmux > ~/.config/tmux/tde.conf
#   then, in your tmux.conf:  source-file -q ~/.config/tmux/tde.conf
# The hook sits at a fixed index of the pane-focus-in array rather than being
# appended (-a), so re-sourcing this file replaces it instead of adding a copy.
# Other tools that append with -a only fill empty slots, so they can never
# overwrite index 77, and tde never touches the slots they take.
set -g focus-events on
set-hook -g 'pane-focus-in[77]' 'run-shell -b "TMUX_PANE=#{pane_id} tde hook tmux viewed </dev/null >/dev/null 2>&1"'
"#;

/// `tde cd` as a real `cd`, for zsh and bash.
const POSIX_CD: &str = r#"# tde cd <feature> [repo]: change to a feature's worktree.
tde() {
  if [ "${1-}" = cd ]; then
    shift
    local _tde_dir
    _tde_dir="$(command tde cd "$@")" && builtin cd -- "$_tde_dir"
  else
    command tde "$@"
  fi
}
"#;

/// `tde cd` as a real `cd`, for fish.
const FISH_CD: &str = r#"# tde cd <feature> [repo]: change to a feature's worktree.
function tde
    if test "$argv[1]" = cd
        set -l _tde_dir (command tde cd $argv[2..-1]); or return
        builtin cd -- $_tde_dir
    else
        command tde $argv
    end
end
"#;

/// The script for `shell`: its hooks, and for a shell, the `tde cd` function.
pub fn init(shell: Shell) -> String {
    match shell {
        Shell::Zsh => format!("{ZSH}{POSIX_CD}"),
        Shell::Bash => format!("{BASH}{POSIX_CD}"),
        Shell::Fish => format!("{FISH}{FISH_CD}"),
        Shell::Tmux => TMUX.to_owned(),
    }
}
