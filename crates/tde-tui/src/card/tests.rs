//! The shared card: the answers state, the reply rule, the hint, the reply line and
//! the send guard. Invented prompts only.

use std::sync::Arc;
use std::time::Duration;

use super::*;

fn id(s: &str) -> ItemId {
    ItemId::new(s)
}

fn screen(lines: &[&str]) -> Vec<String> {
    lines.iter().map(|l| (*l).to_owned()).collect()
}

const ASK: &str = "approval: Bash: make clean";
const MENU: &[&str] = &[
    "Run make clean?",
    "  1 yes   2 yes, and don't ask again   3 no",
];

fn answers() -> Answers {
    let mut a = Answers::default();
    a.set_choices(
        &id("agent:h:1"),
        Some(ASK.to_owned()),
        parse_choices(&screen(MENU)),
    );
    a
}

/// Press `d` twice, the second time after the quiet a second thought takes: a
/// deliberate second press, never a held key's repeat.
fn twice(a: &mut Answers, agent: &ItemId, message: &str, d: char) -> Press {
    assert!(matches!(
        a.press(agent, Some(message), d, false),
        Press::Armed(_)
    ));
    std::thread::sleep(REPEAT + Duration::from_millis(20));
    a.press(agent, Some(message), d, false)
}

#[test]
fn a_plain_answer_goes_on_one_press_and_a_lasting_one_on_two() {
    let mut a = answers();
    let agent = id("agent:h:1");
    assert!(matches!(a.press(&agent, Some(ASK), '1', false), Press::Send(c) if c.key == '1'));
    let mut a = answers();
    assert!(matches!(twice(&mut a, &agent, ASK, '2'), Press::Send(c) if c.persists));
    // A click always takes two, even on a plain answer.
    let mut a = answers();
    assert!(matches!(
        a.press(&agent, Some(ASK), '1', true),
        Press::Armed(_)
    ));
    assert_eq!(a.press(&agent, Some(ASK), '9', false), Press::NoSuch);
}

#[test]
fn a_held_or_repeated_digit_never_confirms() {
    let mut a = answers();
    let agent = id("agent:h:1");
    // A held key: the first press, then auto-repeat every 30 ms for a second (it
    // starts ~500-660 ms in; every 30 ms from the start is the harder case).
    let at = Instant::now();
    let mut sent = 0;
    while at.elapsed() < Duration::from_secs(1) {
        if matches!(a.press(&agent, Some(ASK), '2', false), Press::Send(_)) {
            sent += 1;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    assert_eq!(sent, 0, "a held key never confirms");
    assert_eq!(a.armed(), Some((&agent, '2')), "still armed");
    // Let go, a pause, one press: that is a second thought.
    std::thread::sleep(REPEAT + Duration::from_millis(30));
    assert!(matches!(
        a.press(&agent, Some(ASK), '2', false),
        Press::Send(_)
    ));
}

#[test]
fn the_armed_choice_belongs_to_its_message_and_its_choices() {
    let agent = id("agent:h:1");
    // 2 armed on one prompt; a new prompt arrives whose 2 means something else.
    let mut a = answers();
    assert!(matches!(
        a.press(&agent, Some(ASK), '2', false),
        Press::Armed(_)
    ));
    let next = "approval: Bash: rm -rf out/";
    a.set_choices(
        &agent,
        Some(next.to_owned()),
        parse_choices(&screen(&["  1 yes   2 always   3 no"])),
    );
    assert_eq!(a.armed(), None, "a new message disarms");
    std::thread::sleep(REPEAT + Duration::from_millis(20));
    assert!(
        matches!(a.press(&agent, Some(next), '2', false), Press::Armed(_)),
        "the new prompt's 2 is armed afresh, never sent on the old press"
    );
    // The same message read again with other choices disarms too.
    let mut a = answers();
    a.press(&agent, Some(ASK), '2', false);
    a.set_choices(
        &agent,
        Some(ASK.to_owned()),
        parse_choices(&screen(&["  1 yes   2 yes, for this project   3 no"])),
    );
    assert_eq!(a.armed(), None);
    // And the same choices read again keep it.
    let mut a = answers();
    a.press(&agent, Some(ASK), '2', false);
    a.set_choices(&agent, Some(ASK.to_owned()), parse_choices(&screen(MENU)));
    assert_eq!(a.armed(), Some((&agent, '2')));
    // An armed digit is not offered on a card with another message.
    assert_eq!(a.armed_on(&agent, Some(next)), None);
}

#[test]
fn choices_read_for_another_message_are_never_offered() {
    let mut a = answers();
    let agent = id("agent:h:1");
    let other = "approval: Bash: rm -rf /tmp/x";
    assert!(a.card_of(&agent, Some(other)).choices.is_empty());
    assert_eq!(a.press(&agent, Some(other), '1', false), Press::Unknown);
    assert_eq!(
        a.press(&agent, Some("clarify: which one"), '1', false),
        Press::NotACard
    );
}

#[test]
fn a_question_whose_screen_is_a_menu_is_answered_like_an_approval() {
    let mut a = Answers::default();
    let agent = id("agent:h:1");
    // A bare message, no `approval:`: a question by its text.
    let msg = "Claude needs your permission";
    assert_eq!(card(Some(msg)).kind, CardKind::Question);
    a.set_choices(&agent, Some(msg.to_owned()), parse_choices(&screen(MENU)));
    let c = a.card_of(&agent, Some(msg));
    assert_eq!(c.kind, CardKind::Approval);
    assert_eq!(
        no_reply(&c, true),
        Some("answer with a digit, or in the pane")
    );
    assert!(matches!(
        a.press(&agent, Some(msg), '1', false),
        Press::Send(_)
    ));
}

#[test]
fn a_reply_goes_only_to_a_question_whose_screen_shows_no_menu() {
    let q = card(Some("clarify: Which ADR?"));
    assert_eq!(no_reply(&q, true), None);
    // Not read yet: it may be a menu.
    assert!(no_reply(&q, false).is_some());
    assert!(no_reply(&card(Some(ASK)), true).is_some());
    assert!(no_reply(&card(Some("sudo: password")), true).is_some());
}

#[test]
fn after_a_send_the_choices_are_read_again_and_digits_rest() {
    let mut a = answers();
    let agent = id("agent:h:1");
    a.sent(&agent);
    assert_eq!(a.press(&agent, Some(ASK), '1', false), Press::Quiet);
    assert!(!a.read(&agent, Some(ASK)));
    std::thread::sleep(QUIET + Duration::from_millis(20));
    assert_eq!(a.press(&agent, Some(ASK), '1', false), Press::Unknown);
}

#[test]
fn the_armed_chip_keeps_its_label() {
    let c = &parse_choices(&screen(MENU))[1];
    assert_eq!(press_again(c), "2 Always · press again");
}

fn hint_of(c: &Card, phase: &Phase, armed: bool, reach: Reach) -> String {
    hint(&HintFor {
        card: c,
        phase,
        reach,
        armed,
        insert: false,
        replying: false,
        keys: ("⏎", "r"),
    })
    .join(" · ")
}

#[test]
fn the_hint_never_offers_a_reply_on_a_menu() {
    let a = answers();
    let menu = a.card_of(&id("agent:h:1"), Some(ASK));
    let open = Phase::Open;
    let reach = Reach::default();
    assert_eq!(hint_of(&menu, &open, false, reach), "1-3 answer · ⏎ jump");
    assert_eq!(hint_of(&menu, &open, true, reach), "esc cancel");
    let q = card(Some("clarify: Which ADR?"));
    assert_eq!(hint_of(&q, &open, false, reach), "r reply · ⏎ jump");
    assert_eq!(
        hint_of(&q, &Phase::Reading, false, reach),
        "⋯ reading its screen · ⏎ jump"
    );
    // zellij: neither digits nor a reply.
    let zellij = Reach {
        keys: false,
        reply: false,
    };
    assert_eq!(
        hint_of(&card(Some(ASK)), &open, false, zellij),
        "answer in the pane · ⏎ jump"
    );
    assert_eq!(
        hint_of(&q, &open, false, zellij),
        "reply not supported yet · ⏎ jump"
    );
    // One choice: `1 answer`.
    let mut one = menu.clone();
    one.choices.truncate(1);
    assert_eq!(hint_of(&one, &open, false, reach), "1 answer · ⏎ jump");
    // While the reply is open, Enter sends: the card says so, not `⏎ jump`.
    let replying = hint(&HintFor {
        card: &q,
        phase: &open,
        reach,
        armed: false,
        insert: false,
        replying: true,
        keys: ("⏎", "r"),
    });
    assert_eq!(replying, ["replying below"]);
}

#[test]
fn a_paste_is_one_line_of_text_with_no_control_characters() {
    assert_eq!(
        clean_paste("looks fine\r1"),
        ("looks fine 1".to_owned(), true)
    );
    assert_eq!(
        clean_paste("a\tb\u{1b}[A\u{7}"),
        ("a b[A".to_owned(), false)
    );
    assert_eq!(clean_paste("trailing\n"), ("trailing".to_owned(), true));
    let mut t = String::new();
    assert!(edit(&mut t, Key::Char('x')));
    assert!(edit(&mut t, Key::Backspace) && t.is_empty());
    assert!(!edit(&mut t, Key::Enter), "Enter is never an edit");
}

fn blocked(message: &str, since: i64) -> Blocked {
    Blocked {
        message: Some(message.to_owned()),
        since: Some(since),
    }
}

fn verdict(now: Read) -> Verdict {
    let read: BlockedOn = Arc::new(move |_| now.clone());
    let guard = Guard {
        agent: id("agent:h:1"),
        message: Some(ASK.to_owned()),
        since: Some(100),
    };
    let mut r = Recheck::start(&read, guard, ());
    loop {
        match r.poll() {
            Ok((_, _, v)) => return v,
            Err(again) => r = again,
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn the_guard_sends_only_on_the_same_message_since_the_same_time() {
    assert_eq!(verdict(Ok(Some(blocked(ASK, 100)))), Verdict::Same);
    assert_eq!(
        verdict(Ok(Some(blocked("approval: other", 100)))),
        Verdict::Moved(blocked("approval: other", 100))
    );
    // Answered in the pane, then the same prompt again: a new block, not this one.
    assert_eq!(
        verdict(Ok(Some(blocked(ASK, 160)))),
        Verdict::Moved(blocked(ASK, 160))
    );
    assert_eq!(verdict(Ok(None)), Verdict::Gone);
    assert_eq!(
        verdict(Err("no log".to_owned())),
        Verdict::Failed("no log".to_owned())
    );
    for v in [
        Verdict::Gone,
        Verdict::Late,
        Verdict::Moved(blocked(ASK, 1)),
    ] {
        assert!(
            v.refusal("claude in vol")
                .is_some_and(|s| s.starts_with("nothing sent · "))
        );
    }
    assert_eq!(
        Verdict::Moved(blocked(ASK, 1))
            .refusal("claude in vol")
            .as_deref(),
        Some("nothing sent · claude in vol is asking something else now")
    );
    assert_eq!(Verdict::Same.refusal("x"), None);
}

#[test]
fn a_read_that_never_answers_is_late_and_never_waited_on() {
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let rx = std::sync::Mutex::new(rx);
    let read: BlockedOn = Arc::new(move |_| {
        let _ = rx.lock().expect("lock").recv();
        Ok(None)
    });
    let guard = Guard {
        agent: id("agent:h:1"),
        message: None,
        since: None,
    };
    let at = Instant::now();
    let mut r = Recheck::with_deadline(&read, guard, (), Duration::from_millis(40));
    let v = loop {
        match r.poll() {
            Ok((_, _, v)) => break v,
            Err(again) => r = again,
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    assert_eq!(v, Verdict::Late);
    assert!(at.elapsed() < Duration::from_secs(1));
    drop(tx);
}
