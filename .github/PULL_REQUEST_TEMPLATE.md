## What and why

<!-- What changes, and what problem it solves. Link the issue if there is one. -->

## How this was written

<!-- Tick one. Not a judgement: a reviewer reads AI-written code differently from
     hand-written code, and guessing wrong wastes both our time. -->

- [ ] **Human-written**: I wrote this; any tooling was autocomplete-scale
- [ ] **AI-assisted**: an agent drafted or refactored parts, I directed and reviewed every line
- [ ] **AI-generated**: an agent produced substantially all of it; I have read it and can
      defend it in review

Whichever applies, you are the author. "The model wrote it" is not an answer to a review
comment.

## Size

<!-- Aim for under ~400 changed lines, excluding generated files and lockfiles. A guideline,
     not a gate. If this is over that and cannot be split, say why here. -->

- [ ] Under ~400 changed lines, or split, or the reason it can't be is below

## Testing

<!-- What you ran and what a reviewer should run. Behaviour only a human can see (a TUI
     surface, a terminal quirk): say what you saw. -->

## Checklist

- [ ] `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test --workspace` pass
- [ ] Changed how a surface looks? Compared against the mockups (`mise run media:shots`); no new images committed outside `docs/tapes/docs-shots.txt`
- [ ] Code stays portable: no Linux-only APIs outside `cfg`
- [ ] No secret, credential, hostname, private IP, home path or personal email in the diff **or the commit message**
