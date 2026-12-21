use ratatui::style::{Color as TuiColor, Style};
use tde_core::AgentIconMode;
use unicode_width::UnicodeWidthStr;

use super::*;

#[test]
fn passthrough_doubles_every_escape_and_wraps_once() {
    assert_eq!(passthrough("\x1b_Ga=q\x1b\\", false), "\x1b_Ga=q\x1b\\");
    assert_eq!(
        passthrough("\x1b_Ga=q\x1b\\", true),
        "\x1bPtmux;\x1b\x1b_Ga=q\x1b\x1b\\\x1b\\"
    );
}

#[test]
fn query_is_byte_exact_with_and_without_tmux() {
    assert_eq!(
        query(false).as_bytes(),
        b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[c"
    );
    // Both go to the outer terminal, in one passthrough: tmux would answer a bare
    // device attributes request itself, before the graphics reply.
    assert_eq!(
        query(true).as_bytes(),
        b"\x1bPtmux;\x1b\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\x1b\\\x1b\x1b[c\x1b\\"
    );
}

#[test]
fn upload_is_byte_exact_with_and_without_tmux() {
    // "PNG" in base64 is "UE5H".
    let id = 0x0300_002a;
    assert_eq!(
        upload(id, b"PNG", false).as_bytes(),
        b"\x1b_Ga=T,U=1,f=100,t=d,i=50331690,c=2,r=1,q=2,m=0;UE5H\x1b\\"
    );
    assert_eq!(
        upload(id, b"PNG", true).as_bytes(),
        b"\x1bPtmux;\x1b\x1b_Ga=T,U=1,f=100,t=d,i=50331690,c=2,r=1,q=2,m=0;UE5H\x1b\x1b\\\x1b\\"
    );
}

#[test]
fn upload_chunks_at_4096_base64_characters() {
    // 3072 bytes are exactly 4096 base64 characters; one byte more is a second chunk.
    let png = vec![0u8; 3073];
    let seq = upload(7, &png, false);
    let parts: Vec<&str> = seq.split("\x1b\\").filter(|p| !p.is_empty()).collect();
    assert_eq!(parts.len(), 2, "{parts:?}");
    let first = format!(
        "\x1b_Ga=T,U=1,f=100,t=d,i=7,c=2,r=1,q=2,m=1;{}",
        "A".repeat(4096)
    );
    assert_eq!(parts[0], first);
    assert_eq!(parts[1], "\x1b_Gq=2,m=0;AA==");
    // In tmux each chunk is wrapped on its own.
    let wrapped = upload(7, &png, true);
    assert_eq!(wrapped.matches("\x1bPtmux;").count(), 2);
    assert!(
        wrapped.ends_with("\x1b_Gq=2,m=0;AA==\x1b\x1b\\\x1b\\"),
        "{wrapped:?}"
    );
}

#[test]
fn placeholder_cells_spell_row_column_and_high_byte() {
    let id = 0x0300_002a;
    let [a, b] = placeholder_cells(id);
    assert_eq!(a, "\u{10EEEE}\u{305}\u{305}\u{310}");
    assert_eq!(b, "\u{10EEEE}\u{305}\u{30D}\u{310}");
    assert_eq!(id_color(id), TuiColor::Indexed(0x2a));
}

#[test]
fn image_ids_have_a_nonzero_high_byte_in_the_table_and_are_stable() {
    for png in [&b""[..], b"a", b"another logo", &[0xff; 100]] {
        let id = image_id(png);
        let high = id >> 24;
        assert!((1..32).contains(&high), "{id:#x}");
        assert_eq!(id & 0x00ff_ff00, 0, "{id:#x}");
        assert_eq!(id, image_id(png));
    }
    assert_ne!(image_id(b"one"), image_id(b"two"));
}

#[test]
fn plan_ids_are_unique_even_for_one_logo_used_twice() {
    let plan = Plan {
        logos: vec![
            ("claude".to_owned(), b"same".to_vec()),
            ("pi".to_owned(), b"same".to_vec()),
        ],
        ..Plan::default()
    };
    let ids = plan.ids();
    assert_ne!(ids[0].1, ids[1].1);
    assert_eq!(ids[0].1 >> 24, ids[1].1 >> 24);
    let (seq, slots) = plan.uploads();
    assert_eq!(seq.matches("a=T,").count(), 2, "each uploaded once");
    assert_eq!(slots.id("pi"), Some(ids[1].1));
    assert_eq!(slots.id("hermes"), None);
}

#[test]
fn the_slot_is_two_cells_for_logos_and_known_agents() {
    let slots = Slots::new(vec![("claude".to_owned(), 0x0100_0001)]);
    let muted = Style::new().fg(TuiColor::DarkGray);
    let w = |program: &str| -> usize {
        slots
            .spans(program, muted)
            .iter()
            .map(|s| s.content.width())
            .sum()
    };
    for program in ["claude", "hermes", "opencode", "pi", ""] {
        assert_eq!(w(program), 2, "{program:?}");
    }
    // Other programs keep their whole name: two letters cannot tell them apart.
    assert_eq!(w("codex"), 5);
    assert_eq!(
        slots.spans("copilot", muted),
        vec![Span::styled("copilot", muted)]
    );
    let img = slots.spans("claude", muted);
    assert_eq!(img.len(), 2);
    assert!(img.iter().all(|s| s.style.fg == Some(TuiColor::Indexed(1))));
    let text = slots.spans("opencode", muted);
    assert_eq!(text, vec![Span::styled("op", muted)]);
    assert_eq!(Slots::default().spans("claude", muted)[0].content, "cl");
}

#[test]
fn replies_are_read_from_partial_and_mixed_input() {
    assert_eq!(parse_reply(b""), None);
    assert_eq!(parse_reply(b"\x1b_Gi=31;OK"), None, "unterminated");
    assert_eq!(parse_reply(b"\x1b_Gi=31;OK\x1b\\"), Some(Reply::Ok));
    assert_eq!(
        parse_reply(b"\x1b_Gi=31;OK\x1b\\\x1b[?62;22;52c"),
        Some(Reply::Ok)
    );
    assert_eq!(
        parse_reply(b"\x1b_Gi=31;ENOTSUPPORTED:no\x1b\\\x1b[?62c"),
        Some(Reply::Error("ENOTSUPPORTED:no".to_owned()))
    );
    assert_eq!(parse_reply(b"\x1b[?62;22c"), Some(Reply::None));
    assert_eq!(parse_reply(b"\x1b[?62;22"), None, "attributes not ended");
    // A graphics reply after the attributes is not the answer to this probe.
    assert_eq!(
        parse_reply(b"\x1b[?62c\x1b_Gi=31;OK\x1b\\"),
        Some(Reply::None)
    );
    // At the timeout a graphics reply without its device attributes still counts.
    assert_eq!(final_reply(b"\x1b_Gi=31;OK\x1b\\"), Reply::Ok);
    assert_eq!(
        final_reply(b"\x1b_Gi=31;EINVAL\x1b\\"),
        Reply::Error("EINVAL".to_owned())
    );
    assert_eq!(final_reply(b"\x1b_Gi=31;OK"), Reply::None, "cut off");
    assert_eq!(final_reply(b""), Reply::None);
    // Other image ids are not ours.
    assert_eq!(
        parse_reply(b"\x1b_Gi=7;OK\x1b\\\x1b[?62c"),
        Some(Reply::None)
    );
}

fn env(tmux: bool, passthrough: Option<&str>) -> Env {
    Env {
        tmux,
        passthrough: passthrough.map(str::to_owned),
        client_term: tmux.then(|| "xterm-ghostty".to_owned()),
        focus_events: tmux.then(|| "1".to_owned()),
        tty: true,
    }
}

#[test]
fn each_fallback_reason() {
    use AgentIconMode::{Auto, Image, Text};
    let never = || -> Reply { panic!("the query must not run") };
    let d = decide(Text, &env(false, None), never);
    assert_eq!(
        (d.image, d.reason.as_str()),
        (false, "icons.agents is text")
    );
    let d = decide(Image, &env(true, Some("off")), never);
    assert!(d.image, "image forces past passthrough");
    let d = decide(Auto, &env(true, Some("off")), never);
    assert!(!d.image);
    assert!(
        d.reason.contains("tmux allow-passthrough is off"),
        "{}",
        d.reason
    );
    let d = decide(Auto, &env(true, None), never);
    assert!(
        !d.image && d.reason.contains("could not be read"),
        "{}",
        d.reason
    );
    let mut no_tty = env(false, None);
    no_tty.tty = false;
    let d = decide(Auto, &no_tty, never);
    assert_eq!((d.image, d.reason.as_str()), (false, "not a terminal"));

    let d = decide(Auto, &env(false, None), || Reply::None);
    assert_eq!(
        (d.image, d.reason.as_str()),
        (false, "no reply to the kitty graphics query")
    );
    let d = decide(Auto, &env(false, None), || {
        Reply::Error("ENOTSUPPORTED".to_owned())
    });
    assert!(
        !d.image && d.reason.ends_with("ENOTSUPPORTED"),
        "{}",
        d.reason
    );
    let d = decide(Auto, &env(false, None), || Reply::Ok);
    assert_eq!(
        (d.image, d.reason.as_str()),
        (true, "the terminal answered the kitty graphics query")
    );
}

#[test]
fn inside_tmux_the_terminal_is_never_queried() {
    // tmux gives the reply to its active pane: an agent beside tde would get it as
    // typed text. A known client terminal decides instead.
    use AgentIconMode::Auto;
    let never = || -> Reply { panic!("the query must not run inside tmux") };
    for p in ["on", "all"] {
        let d = decide(Auto, &env(true, Some(p)), never);
        assert_eq!(
            (d.image, d.reason.as_str()),
            (
                true,
                "tmux's client terminal xterm-ghostty draws kitty graphics (not queried)"
            )
        );
    }
}

#[test]
fn inside_tmux_only_known_kitty_terminals_get_logos() {
    use AgentIconMode::{Auto, Image};
    let never = || -> Reply { panic!("the query must not run") };
    let mut e = env(true, Some("on"));
    for t in [
        "xterm-ghostty",
        "xterm-kitty",
        "rex",
        "wezterm",
        "XTERM-KITTY",
    ] {
        assert!(kitty_terminal(t), "{t}");
    }
    for t in ["xterm-256color", "alacritty", "tmux-256color", ""] {
        assert!(!kitty_terminal(t), "{t}");
    }
    e.client_term = Some("xterm-256color".to_owned());
    let d = decide(Auto, &e, never);
    assert!(!d.image);
    assert_eq!(
        d.reason,
        "tmux's client terminal xterm-256color is not one known to draw kitty graphics (ghostty, kitty, rex, wezterm)"
    );
    e.client_term = None;
    let d = decide(Auto, &e, never);
    assert!(
        !d.image && d.reason.contains("client terminal could not be read"),
        "{}",
        d.reason
    );
    e.client_term = Some(String::new());
    assert!(decide(Auto, &e, never).reason.contains("could not be read"));
    assert!(decide(Image, &e, never).image, "image skips the check");
    // Outside tmux the terminal answers the device attributes itself: it is asked.
    let mut plain = env(false, None);
    plain.client_term = Some("xterm-256color".to_owned());
    assert!(decide(Auto, &plain, || Reply::Ok).image);
}

/// Keys as the terminal input parser makes them from bytes: `ESC x` is Alt+x.
fn keys(bytes: &str) -> Vec<(char, bool)> {
    let mut out = Vec::new();
    let mut it = bytes.chars();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            if let Some(n) = it.next() {
                out.push((n, true));
            }
        } else {
            out.push((c, false));
        }
    }
    out
}

fn through(f: &mut LateReply, bytes: &str) -> String {
    through_at(f, bytes, std::time::Instant::now())
}

fn through_at(f: &mut LateReply, bytes: &str, now: std::time::Instant) -> String {
    keys(bytes)
        .into_iter()
        .filter(|(c, alt)| !f.swallow(*c, *alt, now))
        .map(|(c, alt)| if alt { format!("M-{c}") } else { c.to_string() })
        .collect()
}

#[test]
fn a_late_reply_is_swallowed_once_and_only_right_after_the_probe() {
    use std::time::{Duration, Instant};
    let t0 = Instant::now();
    let armed = || LateReply::armed(t0);
    let reply = "\x1b_Gi=31;OK\x1b\\";

    let mut f = armed();
    assert_eq!(through_at(&mut f, &format!("{reply}jq"), t0), "jq");
    // Disarmed after one reply: Alt+_ is a key again.
    assert_eq!(through_at(&mut f, "\x1b_x", t0), "M-_x");

    let mut f = armed();
    assert_eq!(
        through_at(&mut f, "\x1b_Gi=31;ENOTSUPPORTED:x\x1b\\/", t0),
        "/",
        "an error reply too"
    );

    // The user's own key first: no reply is coming, so the filter stands down.
    let mut f = armed();
    assert_eq!(
        through_at(&mut f, &format!("j{reply}"), t0),
        "jM-_Gi=31;OKM-\\"
    );

    // After the window, Alt+_ is the user's.
    let mut f = armed();
    let late = t0 + LateReply::WINDOW + Duration::from_millis(1);
    assert_eq!(through_at(&mut f, "\x1b_ab", late), "M-_ab");
    assert_eq!(f, LateReply::default());
    // Inside the window it still counts.
    let mut f = armed();
    assert_eq!(through_at(&mut f, reply, t0 + LateReply::WINDOW), "");

    // Not armed (the probe answered in time, or never ran): nothing is swallowed.
    let mut f = LateReply::default();
    assert_eq!(through(&mut f, reply), "M-_Gi=31;OKM-\\");

    // A reply that never ends gives the keys back after a bound.
    let mut f = armed();
    let long = format!("\x1b_{}", "a".repeat(300));
    assert_eq!(through_at(&mut f, &long, t0), "a".repeat(300 - 257));
}
