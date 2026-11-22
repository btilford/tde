//! `tde shell init <shell>`: hooks for command start, end and exit code (decision 25).
//! tde prints them; it never edits an rc file. Add `eval "$(tde shell init zsh)"`
//! (or the bash or fish form) to your own rc.
//!
//! Each hook runs `tde hook shell start|end` in the background, so a prompt never
//! waits on tde. The end payload is `{"exit_code": N}`; the command line itself is
//! never sent.

use clap::ValueEnum;

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Shell {
    /// zsh, through add-zsh-hook.
    Zsh,
    /// bash 4.4 or later, through PS0 and PROMPT_COMMAND.
    Bash,
    /// fish, through the fish_preexec and fish_postexec events.
    Fish,
}

const ZSH: &str = r#"# tde shell hooks (zsh): eval "$(tde shell init zsh)"
autoload -Uz add-zsh-hook
_tde_preexec() { command tde hook shell start </dev/null >/dev/null 2>&1 &! }
_tde_precmd() {
  local s=$?
  { printf '{"exit_code":%d}' "$s" | command tde hook shell end >/dev/null 2>&1 } &!
  return $s
}
add-zsh-hook preexec _tde_preexec
add-zsh-hook precmd _tde_precmd
"#;

const BASH: &str = r#"# tde shell hooks (bash 4.4+): eval "$(tde shell init bash)"
_tde_precmd() {
  local s=$?
  (printf '{"exit_code":%d}' "$s" | command tde hook shell end >/dev/null 2>&1 &)
  return $s
}
case ";${PROMPT_COMMAND-};" in
  *";_tde_precmd;"*) ;;
  *) PROMPT_COMMAND="_tde_precmd${PROMPT_COMMAND:+;$PROMPT_COMMAND}" ;;
esac
case "${PS0-}" in
  *"tde hook shell start"*) ;;
  *) PS0="${PS0-}"'$(command tde hook shell start </dev/null >/dev/null 2>&1 &)' ;;
esac
"#;

const FISH: &str = r#"# tde shell hooks (fish): tde shell init fish | source
function _tde_preexec --on-event fish_preexec
    command tde hook shell start </dev/null >/dev/null 2>&1 &
    disown 2>/dev/null
end
function _tde_postexec --on-event fish_postexec
    printf '{"exit_code":%d}' $status | command tde hook shell end >/dev/null 2>&1 &
    disown 2>/dev/null
end
"#;

/// The hook script for `shell`.
pub const fn init(shell: Shell) -> &'static str {
    match shell {
        Shell::Zsh => ZSH,
        Shell::Bash => BASH,
        Shell::Fish => FISH,
    }
}
