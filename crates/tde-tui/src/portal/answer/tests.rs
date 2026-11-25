//! The portal's card: keys, the two-press rule, the send guard and pastes. Sample
//! data and sample screens only; nothing reaches a multiplexer here.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tde_adapters::{Adapter, Fake};
use tde_core::{Graph, Profile, ProfileFilter};

use super::*;
use crate::card::{Choice, Reach};
use crate::entry::Entries;
use crate::preview::SamplePreviews;

const REFACTOR: &str = "agent:host-b:1";
const ASKED: &str = "approval: Bash: rm -rf dist/";

/// What a fresh read says: what the agent is blocked on, if it is.
type Said = Result<Option<Option<String>>, String>;

/// What the fresh read answers, and how often it was asked.
#[derive(Clone)]
struct Fresh(Arc<Mutex<(Said, usize)>>);

impl Fresh {
    fn blocked_on(message: &str) -> Self {
        Self::of(Ok(Some(Some(message.to_owned()))))
    }
    fn of(r: Said) -> Self {
        Self(Arc::new(Mutex::new((r, 0))))
    }
    fn asked(&self) -> usize {
        self.0.lock().expect("lock").1
    }
    fn read(
        &self,
    ) -> impl Fn(&ItemId) -> Result<Option<Option<String>>, String> + Send + Sync + 'static {
        let me = self.clone();
        move |_| {
            let mut g = me.0.lock().expect("lock");
            g.1 += 1;
            g.0.clone()
        }
    }
}

/// The mockup in normal mode, the cursor on api-refactor (blocked on `rm -rf`).
fn portal(fresh: &Fresh) -> Portal {
    let g = Graph::build(Fake::mockup().snapshot().expect("snapshot")).expect("graph");
    let mut p = Portal::new(
        Entries::build(&g.view(ProfileFilter::only(Profile::Personal))),
        tde_adapters::fake::FAKE_NOW,
    )
    .with_previews(SamplePreviews)
    .with_blocked_on(fresh.read());
    p.handle(Key::Esc);
    assert_eq!(
        p.cursor_entry().map(|e| e.name.as_str()),
        Some("api-refactor")
    );
    p
}

/// The card once its choices are read off the sample screen.
fn read(p: &mut Portal) -> CardShown {
    for _ in 0..300 {
        p.preview_tick();
        if let Some(c) = p.card_shown()
            && c.status != CardStatus::Reading
        {
            return c;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the choices were never read: {:?}", p.card_shown());
}

/// The answer the fresh read lets through, or `None` when it refused.
fn settle(p: &mut Portal) -> Option<Request> {
    for _ in 0..400 {
        if let Some(r) = p.checked() {
            return Some(r);
        }
        if !p.checking() {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the check never ended");
}

fn flash(p: &Portal) -> String {
    p.flash().unwrap_or_default().to_owned()
}

#[test]
fn the_card_shows_the_question_and_the_choices_read_for_it() {
    let fresh = Fresh::blocked_on(ASKED);
    let mut p = portal(&fresh);
    let c = read(&mut p);
    assert_eq!(c.agent, ItemId::new(REFACTOR));
    assert_eq!(c.card.question, "Allow Bash: rm -rf dist/");
    let shorts: Vec<String> = c.card.choices.iter().map(Choice::short).collect();
    assert_eq!(shorts, ["Yes", "Always (2×)", "No"]);
    assert!(c.card.choices[1].persists && !c.card.choices[0].persists);
}

#[test]
fn a_plain_yes_goes_after_one_press_with_no_enter() {
    let fresh = Fresh::blocked_on(ASKED);
    let mut p = portal(&fresh);
    read(&mut p);
    assert_eq!(p.handle(Key::Char('1')), Outcome::Continue);
    assert!(p.checking(), "checked before it is sent");
    assert!(flash(&p).starts_with("checking"), "{}", flash(&p));
    match settle(&mut p) {
        Some(Request::Answer {
            text,
            enter,
            target,
            agent,
            ..
        }) => {
            assert_eq!(text, "1");
            assert!(!enter, "a choice is a key: no Enter");
            assert_eq!(agent, ItemId::new(REFACTOR));
            assert_eq!(target.id, ItemId::new("pane:host-b:1"));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(fresh.asked(), 1);
}

#[test]
fn a_persisting_choice_needs_a_second_press_shown_in_place() {
    let fresh = Fresh::blocked_on(ASKED);
    let mut p = portal(&fresh);
    read(&mut p);
    p.handle(Key::Char('2'));
    assert!(!p.checking(), "one press sends nothing");
    assert!(flash(&p).starts_with("press 2 again"), "{}", flash(&p));
    assert_eq!(p.card_shown().and_then(|c| c.armed), Some('2'));
    // Another key drops it: the next `2` arms again, it does not send.
    p.handle(Key::Char('j'));
    p.handle(Key::Char('k'));
    p.handle(Key::Char('2'));
    assert!(!p.checking());
    p.handle(Key::Char('2'));
    assert!(p.checking());
    match settle(&mut p) {
        Some(Request::Answer { text, enter, .. }) => {
            assert_eq!((text.as_str(), enter), ("2", false))
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn esc_and_ctrl_c_cancel_a_choice_waiting_for_its_second_press() {
    let fresh = Fresh::blocked_on(ASKED);
    let mut p = portal(&fresh);
    read(&mut p);
    p.handle(Key::Char('2'));
    assert_eq!(
        p.handle(Key::Esc),
        Outcome::Continue,
        "esc cancels, does not close"
    );
    assert_eq!(flash(&p), "cancelled: nothing sent");
    assert_eq!(p.card_shown().and_then(|c| c.armed), None);
    p.handle(Key::Char('2'));
    assert_eq!(p.handle(Key::Ctrl('c')), Outcome::Continue);
    assert_eq!(p.card_shown().and_then(|c| c.armed), None);
    p.handle(Key::Char('2'));
    assert!(!p.checking(), "armed again, from the start");
    // With nothing to cancel, C-c closes as before.
    p.handle(Key::Esc);
    assert_eq!(p.handle(Key::Ctrl('c')), Outcome::Quit);
}

#[test]
fn a_stale_card_sends_nothing_and_shows_what_it_asks_now() {
    let fresh = Fresh::blocked_on("approval: Bash: rm -rf build/");
    let mut p = portal(&fresh);
    read(&mut p);
    p.handle(Key::Char('1'));
    assert_eq!(settle(&mut p), None, "nothing sent");
    assert!(
        flash(&p).contains("blocked on something else now: nothing sent"),
        "{}",
        flash(&p)
    );
    // The card follows the fresh read, and its choices are not the old ones.
    let c = p.card_shown().expect("card");
    assert_eq!(c.card.question, "Allow Bash: rm -rf build/");
    assert_eq!(c.status, CardStatus::Reading);
    assert!(c.card.choices.is_empty());
}

#[test]
fn choices_that_lag_the_message_take_no_digit() {
    let fresh = Fresh::blocked_on("approval: Bash: rm -rf build/");
    let mut p = portal(&fresh);
    read(&mut p);
    p.handle(Key::Char('1'));
    settle(&mut p);
    // The message changed; no screen has been read for it yet. Past the quiet spell
    // after a send, a digit is still no answer.
    std::thread::sleep(Duration::from_millis(600));
    let asked = fresh.asked();
    p.handle(Key::Char('1'));
    assert!(!p.checking(), "no digit until its choices are read");
    assert_eq!(fresh.asked(), asked);
    assert!(flash(&p).contains("nothing sent"), "{}", flash(&p));
}

#[test]
fn an_agent_no_longer_blocked_is_never_answered() {
    let fresh = Fresh::of(Ok(None));
    let mut p = portal(&fresh);
    read(&mut p);
    p.handle(Key::Char('1'));
    assert_eq!(settle(&mut p), None);
    assert!(
        flash(&p).contains("no longer blocked: nothing sent"),
        "{}",
        flash(&p)
    );
    assert_eq!(p.card_shown().map(|c| c.status), Some(CardStatus::Gone));
    p.handle(Key::Char('1'));
    assert!(!p.checking());
    assert_eq!(fresh.asked(), 1, "no second read: the card says so");
}

#[test]
fn a_read_that_fails_or_hangs_sends_nothing_and_never_holds_a_key() {
    let fresh = Fresh::of(Err("the event log is gone".to_owned()));
    let mut p = portal(&fresh);
    read(&mut p);
    p.handle(Key::Char('1'));
    assert_eq!(settle(&mut p), None);
    assert!(
        flash(&p).contains("the event log is gone: nothing sent"),
        "{}",
        flash(&p)
    );

    // A read that never comes back: the keys answer at once, and past the deadline
    // nothing is sent.
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let rx = Mutex::new(rx);
    let g = Graph::build(Fake::mockup().snapshot().expect("snapshot")).expect("graph");
    let mut p = Portal::new(
        Entries::build(&g.view(ProfileFilter::only(Profile::Personal))),
        tde_adapters::fake::FAKE_NOW,
    )
    .with_previews(SamplePreviews)
    .with_blocked_on(move |_| {
        let _ = rx.lock().expect("lock").recv();
        Ok(None)
    })
    .with_recheck(Duration::from_millis(80));
    p.handle(Key::Esc);
    read(&mut p);
    let at = std::time::Instant::now();
    p.handle(Key::Char('1'));
    p.handle(Key::Char('j'));
    p.handle(Key::Char('k'));
    assert!(at.elapsed() < Duration::from_millis(50), "keys never wait");
    assert!(p.checking());
    assert_eq!(settle(&mut p), None);
    assert!(
        flash(&p).contains("did not read in time: nothing sent"),
        "{}",
        flash(&p)
    );
    drop(tx);
}

#[test]
fn a_second_digit_while_checking_sends_nothing_more() {
    let fresh = Fresh::blocked_on(ASKED);
    let mut p = portal(&fresh);
    read(&mut p);
    p.handle(Key::Char('1'));
    p.handle(Key::Char('3'));
    assert!(flash(&p).contains("nothing sent"), "{}", flash(&p));
    assert!(matches!(settle(&mut p), Some(Request::Answer { text, .. }) if text == "1"));
    // Answered: its card takes no more keys while this portal is open.
    p.finish(
        &Request::Answer {
            agent: ItemId::new(REFACTOR),
            target: Target {
                id: ItemId::new("pane:host-b:1"),
                name: "claude in api-refactor".to_owned(),
                path: None,
            },
            text: "1".to_owned(),
            enter: false,
            what: "claude in api-refactor: yes".to_owned(),
        },
        Ok("sent to claude in api-refactor: yes".to_owned()),
    );
    assert_eq!(
        p.card_shown().map(|c| c.status),
        Some(CardStatus::Answered("yes".to_owned()))
    );
    std::thread::sleep(Duration::from_millis(600));
    p.handle(Key::Char('1'));
    assert!(!p.checking());
    assert!(flash(&p).starts_with("already answered"), "{}", flash(&p));
}

#[test]
fn r_opens_the_reply_which_sends_nothing_until_enter_and_then_with_enter() {
    let fresh = Fresh::blocked_on(ASKED);
    let mut p = portal(&fresh);
    p.handle(Key::Char('r'));
    assert!(matches!(
        p.overlay(),
        Some(Overlay::Prompt {
            kind: PromptKind::Reply,
            ..
        })
    ));
    for c in "keep dist".chars() {
        assert_eq!(p.handle(Key::Char(c)), Outcome::Continue);
    }
    assert!(!p.checking(), "nothing before Enter");
    assert_eq!(fresh.asked(), 0);
    p.handle(Key::Enter);
    match settle(&mut p) {
        Some(Request::Answer { text, enter, .. }) => {
            assert_eq!(text, "keep dist");
            assert!(enter, "a reply is a line: Enter");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn esc_and_ctrl_c_cancel_the_reply_and_an_empty_one_sends_nothing() {
    let fresh = Fresh::blocked_on(ASKED);
    let mut p = portal(&fresh);
    p.handle(Key::Char('r'));
    p.handle(Key::Char('x'));
    assert_eq!(p.handle(Key::Esc), Outcome::Continue);
    assert_eq!(flash(&p), "reply cancelled: nothing sent");
    assert!(p.overlay().is_none());
    p.handle(Key::Char('r'));
    p.handle(Key::Char('x'));
    assert_eq!(
        p.handle(Key::Ctrl('c')),
        Outcome::Continue,
        "C-c cancels, not quits"
    );
    assert_eq!(flash(&p), "reply cancelled: nothing sent");
    p.handle(Key::Char('r'));
    p.handle(Key::Enter);
    assert!(!p.checking());
    assert_eq!(flash(&p), "empty reply: nothing sent");
    assert_eq!(fresh.asked(), 0);
}

#[test]
fn a_paste_with_a_cr_and_a_digit_sends_nothing() {
    let fresh = Fresh::blocked_on(ASKED);
    let mut p = portal(&fresh);
    read(&mut p);
    // Normal mode, the card open: a paste is not keys.
    p.paste("looks fine\r1");
    assert!(!p.checking());
    assert!(flash(&p).starts_with("paste ignored"), "{}", flash(&p));
    assert_eq!(p.card_shown().and_then(|c| c.armed), None);
    assert_eq!(fresh.asked(), 0);
}

#[test]
fn a_pasted_reply_stays_in_the_input_on_one_line() {
    let fresh = Fresh::blocked_on(ASKED);
    let mut p = portal(&fresh);
    p.handle(Key::Char('r'));
    p.paste("looks fine\r1\n\u{1b}[A");
    match p.overlay() {
        Some(Overlay::Prompt {
            kind: PromptKind::Reply,
            text,
            ..
        }) => assert_eq!(text, "looks fine 1 [A"),
        other => panic!("{other:?}"),
    }
    assert!(!p.checking(), "a pasted Enter never sends");
    assert_eq!(flash(&p), "pasted as one line: ⏎ sends it");
}

#[test]
fn in_search_a_digit_is_typed_not_an_answer() {
    let fresh = Fresh::blocked_on(ASKED);
    let mut p = portal(&fresh);
    read(&mut p);
    p.handle(Key::Char('i'));
    p.handle(Key::Char('1'));
    assert_eq!(p.query(), "1");
    assert!(!p.checking());
    // A paste in search goes to the query, on one line.
    p.paste("2\r3");
    assert_eq!(p.query(), "12 3");
    assert!(!p.checking());
}

#[test]
fn where_the_multiplexer_cannot_type_a_key_digits_say_answer_in_the_pane() {
    let fresh = Fresh::blocked_on(ASKED);
    let mut p = portal(&fresh);
    p.set_reach(Reach {
        keys: false,
        reply: true,
    });
    let c = p.card_shown().expect("card");
    assert!(c.card.choices.is_empty(), "no digits offered");
    p.handle(Key::Char('1'));
    assert!(!p.checking());
    assert!(flash(&p).starts_with("answer in the pane"), "{}", flash(&p));
    // The reply still goes.
    p.handle(Key::Char('r'));
    assert!(p.overlay().is_some());
    p.handle(Key::Esc);
    // With no reply either, `r` says so.
    p.set_reach(Reach {
        keys: false,
        reply: false,
    });
    p.handle(Key::Char('r'));
    assert!(p.overlay().is_none());
    assert!(
        flash(&p).starts_with("reply not supported yet"),
        "{}",
        flash(&p)
    );
}

#[test]
fn without_a_fresh_read_nothing_is_ever_sent() {
    let g = Graph::build(Fake::mockup().snapshot().expect("snapshot")).expect("graph");
    let mut p = Portal::new(
        Entries::build(&g.view(ProfileFilter::only(Profile::Personal))),
        tde_adapters::fake::FAKE_NOW,
    )
    .with_previews(SamplePreviews);
    p.handle(Key::Esc);
    read(&mut p);
    p.handle(Key::Char('1'));
    assert!(!p.checking());
    assert!(flash(&p).contains("nothing sent"), "{}", flash(&p));
}

#[test]
fn rows_with_no_blocked_agent_keep_their_keys() {
    let fresh = Fresh::blocked_on(ASKED);
    let mut p = portal(&fresh);
    p.handle(Key::Char('j'));
    while p
        .cursor_entry()
        .is_some_and(|e| e.row != RowKind::Session || e.state == Some(State::Blocked))
    {
        p.handle(Key::Char('j'));
    }
    assert!(p.card_shown().is_none());
    p.handle(Key::Char('r'));
    assert!(matches!(
        p.overlay(),
        Some(Overlay::Prompt {
            kind: PromptKind::Rename,
            ..
        })
    ));
}
