//! The shared card: the answers state, the reply line and the send guard. Invented
//! prompts only.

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

fn answers() -> Answers {
    let mut a = Answers::default();
    a.set_choices(
        &id("agent:h:1"),
        Some(ASK.to_owned()),
        parse_choices(&screen(&[
            "Run make clean?",
            "  1 yes   2 yes, and don't ask again   3 no",
        ])),
    );
    a
}

#[test]
fn a_plain_answer_goes_on_one_press_and_a_lasting_one_on_two() {
    let mut a = answers();
    let agent = id("agent:h:1");
    assert!(matches!(a.press(&agent, Some(ASK), '1', false), Press::Send(c) if c.key == '1'));
    let mut a = answers();
    assert!(matches!(
        a.press(&agent, Some(ASK), '2', false),
        Press::Armed(_)
    ));
    assert_eq!(a.armed(), Some(&(agent.clone(), '2')));
    assert!(matches!(a.press(&agent, Some(ASK), '2', false), Press::Send(c) if c.persists));
    // A click always takes two, even on a plain answer.
    let mut a = answers();
    assert!(matches!(
        a.press(&agent, Some(ASK), '1', true),
        Press::Armed(_)
    ));
    assert_eq!(a.press(&agent, Some(ASK), '9', false), Press::NoSuch);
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

fn verdict(now: Result<Option<Option<String>>, String>) -> Verdict {
    let read: BlockedOn = Arc::new(move |_| now.clone());
    let guard = Guard {
        agent: id("agent:h:1"),
        message: Some(ASK.to_owned()),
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
fn the_guard_sends_only_on_the_same_message() {
    assert_eq!(verdict(Ok(Some(Some(ASK.to_owned())))), Verdict::Same);
    assert_eq!(
        verdict(Ok(Some(Some("approval: other".to_owned())))),
        Verdict::Moved(Some("approval: other".to_owned()))
    );
    assert_eq!(verdict(Ok(Some(None))), Verdict::Moved(None));
    assert_eq!(verdict(Ok(None)), Verdict::Gone);
    assert_eq!(
        verdict(Err("no log".to_owned())),
        Verdict::Failed("no log".to_owned())
    );
    for v in [Verdict::Gone, Verdict::Late, Verdict::Moved(None)] {
        assert!(v.refusal().is_some_and(|s| s.ends_with("nothing sent")));
    }
    assert_eq!(Verdict::Same.refusal(), None);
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
