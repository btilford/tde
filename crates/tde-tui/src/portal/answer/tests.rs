//! The portal's card: keys, the two-press rule, the reply rule, the send guard and
//! pastes. Sample data and sample screens only; nothing reaches a multiplexer here.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tde_adapters::fake::FAKE_NOW;
use tde_adapters::{Adapter, Fake};
use tde_core::{Graph, Profile, ProfileFilter};

use super::*;
use crate::card::{Choice, REPEAT, Reach};
use crate::entry::Entries;
use crate::preview::SamplePreviews;

const REFACTOR: &str = "agent:host-b:1";
const ASKED: &str = "approval: Bash: rm -rf dist/";
/// When the refactor agent's block began, in the sample.
const SINCE: i64 = FAKE_NOW - 2 * 60;

fn blocked(message: &str, since: i64) -> Blocked {
    Blocked {
        message: Some(message.to_owned()),
        since: Some(since),
    }
}

/// What the fresh read answers, and how often it was asked.
#[derive(Clone)]
struct Fresh(Arc<Mutex<(card::Read, usize)>>);

impl Fresh {
    fn blocked_on(message: &str) -> Self {
        Self::of(Ok(Some(blocked(message, SINCE))))
    }
    fn of(r: card::Read) -> Self {
        Self(Arc::new(Mutex::new((r, 0))))
    }
    fn asked(&self) -> usize {
        self.0.lock().expect("lock").1
    }
    fn read(&self) -> impl Fn(&ItemId) -> card::Read + Send + Sync + 'static {
        let me = self.clone();
        move |_| {
            let mut g = me.0.lock().expect("lock");
            g.1 += 1;
            g.0.clone()
        }
    }
}

fn sample(data: Fake, fresh: &Fresh) -> Portal {
    let g = Graph::build(data.snapshot().expect("snapshot")).expect("graph");
    Portal::new(
        Entries::build(&g.view(ProfileFilter::only(Profile::Personal))),
        FAKE_NOW,
    )
    .with_previews(SamplePreviews)
    .with_blocked_on(fresh.read())
}

/// The mockup in normal mode, the cursor on api-refactor (blocked on `rm -rf`).
fn portal(fresh: &Fresh) -> Portal {
    let mut p = sample(Fake::mockup(), fresh);
    p.handle(Key::Esc);
    assert_eq!(
        p.cursor_entry().map(|e| e.name.as_str()),
        Some("api-refactor")
    );
    p
}

/// The nav's sample in normal mode, the cursor on web (a question).
fn on_web(fresh: &Fresh) -> Portal {
    let mut p = sample(Fake::nav(), fresh);
    for c in "web".chars() {
        p.handle(Key::Char(c));
    }
    p.handle(Key::Esc);
    while p
        .cursor_entry()
        .is_some_and(|e| e.name != "web" || e.row != RowKind::Session)
    {
        p.handle(Key::Char('j'));
    }
    p
}

/// The card once its screen is read.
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
    panic!("the screen was never read: {:?}", p.card_shown());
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

fn gap() {
    std::thread::sleep(REPEAT + Duration::from_millis(30));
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
    // A numbered menu never offers a reply.
    assert_eq!(c.hint, ["1-3 answer", "⏎ jump"]);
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
    let c = p.card_shown().expect("card");
    assert_eq!(c.armed, Some('2'));
    assert_eq!(c.hint, ["esc cancel"], "said once, on the chip");
    // Another key drops it: the next `2` arms again, it does not send.
    p.handle(Key::Char('j'));
    p.handle(Key::Char('k'));
    p.handle(Key::Char('2'));
    assert!(!p.checking());
    // A held key's repeat does not confirm.
    p.handle(Key::Char('2'));
    assert!(!p.checking());
    assert!(flash(&p).starts_with("too soon"), "{}", flash(&p));
    gap();
    p.handle(Key::Char('2'));
    assert!(p.checking());
    match settle(&mut p) {
        Some(Request::Answer { text, enter, .. }) => {
            assert_eq!((text.as_str(), enter), ("2", false));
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
    gap();
    p.handle(Key::Char('2'));
    assert!(!p.checking(), "armed again, from the start");
    // With nothing to cancel, C-c closes as before.
    p.handle(Key::Esc);
    assert_eq!(p.handle(Key::Ctrl('c')), Outcome::Quit);
}

#[test]
fn r_on_a_permission_card_opens_nothing_and_sends_nothing() {
    let fresh = Fresh::blocked_on(ASKED);
    let mut p = portal(&fresh);
    read(&mut p);
    p.handle(Key::Char('r'));
    assert!(p.overlay().is_none(), "no input on a menu");
    assert_eq!(flash(&p), "answer with a digit, or in the pane");
    // Typed on: a key, never a line into the menu.
    for c in "looks fine".chars() {
        p.handle(Key::Char(c));
    }
    p.handle(Key::Enter);
    assert!(!p.checking());
    assert_eq!(fresh.asked(), 0);
}

/// Screens for the card's tests: by what `mode` says, a slow read, a failed one,
/// or web's question, then a numbered menu once `menu` is set.
#[derive(Debug)]
struct Screens {
    mode: &'static str,
    menu: Arc<std::sync::atomic::AtomicBool>,
}

impl crate::preview::Previews for Screens {
    fn project(&self, _: &str) -> tde_core::ProjectPreview {
        tde_core::ProjectPreview::default()
    }
    fn screen(&self, _: &ItemId) -> Result<String, String> {
        match self.mode {
            "slow" => {
                std::thread::sleep(Duration::from_secs(2));
                Ok(String::new())
            }
            "fail" => Err("pane gone".to_owned()),
            _ if self.menu.load(std::sync::atomic::Ordering::SeqCst) => {
                Ok("Which ADR number for this?\n  1. 11\n  2. 12\n".to_owned())
            }
            _ => Ok("Which ADR number for this?\n> ".to_owned()),
        }
    }
}

/// web (a question) over screens read through `screens`.
fn web_over(
    fresh: &Fresh,
    mode: &'static str,
    deadline: Duration,
) -> (Portal, Arc<std::sync::atomic::AtomicBool>) {
    let menu = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let g = Graph::build(Fake::nav().snapshot().expect("snapshot")).expect("graph");
    let state = crate::preview::PreviewState::with(Screens {
        mode,
        menu: Arc::clone(&menu),
    })
    .with_deadline(deadline)
    .with_ttl(Duration::from_millis(5));
    let mut p = Portal::new(
        Entries::build(&g.view(ProfileFilter::only(Profile::Personal))),
        FAKE_NOW,
    )
    .with_preview_state(state)
    .with_blocked_on(fresh.read());
    for c in "web".chars() {
        p.handle(Key::Char(c));
    }
    p.handle(Key::Esc);
    while p
        .cursor_entry()
        .is_some_and(|e| e.name != "web" || e.row != RowKind::Session)
    {
        p.handle(Key::Char('j'));
    }
    (p, menu)
}

/// The card once it leaves `Reading`.
fn settled_card(p: &mut Portal) -> CardShown {
    for _ in 0..400 {
        p.preview_tick();
        if let Some(c) = p.card_shown()
            && c.status != CardStatus::Reading
        {
            return c;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("never settled: {:?}", p.card_shown());
}

#[test]
fn r_before_the_screen_is_read_opens_nothing() {
    let fresh = Fresh::blocked_on("clarify: Which ADR number for this?");
    let (mut p, _) = web_over(&fresh, "slow", Duration::from_secs(5));
    // When in doubt, no free text: it may be a menu.
    assert_eq!(p.card_shown().map(|c| c.status), Some(CardStatus::Reading));
    p.handle(Key::Char('r'));
    assert!(p.overlay().is_none());
    assert!(flash(&p).starts_with("still reading"), "{}", flash(&p));
}

#[test]
fn a_screen_that_did_not_read_is_unknown_never_no_menu() {
    // Failed, and timed out: neither says there is no menu.
    for (mode, deadline) in [
        ("fail", Duration::from_secs(5)),
        ("slow", Duration::from_millis(40)),
    ] {
        let fresh = Fresh::blocked_on("clarify: Which ADR number for this?");
        let (mut p, _) = web_over(&fresh, mode, deadline);
        let c = settled_card(&mut p);
        assert_eq!(c.status, CardStatus::Unread, "{mode}");
        assert_eq!(c.hint, ["answer in the pane", "⏎ jump"], "{mode}");
        p.handle(Key::Char('r'));
        assert!(p.overlay().is_none(), "{mode}: no reply");
        p.handle(Key::Char('1'));
        assert!(!p.checking(), "{mode}: no digit");
        assert_eq!(fresh.asked(), 0);
    }
}

#[test]
fn a_menu_that_shows_up_while_the_reply_is_typed_takes_no_reply() {
    let fresh = Fresh::blocked_on("clarify: Which ADR number for this?");
    let (mut p, menu) = web_over(&fresh, "menu", Duration::from_secs(5));
    assert_eq!(settled_card(&mut p).hint, ["r reply", "⏎ jump"]);
    p.handle(Key::Char('r'));
    for c in "looks fine".chars() {
        p.handle(Key::Char(c));
    }
    // The agent's screen turns into a numbered menu meanwhile.
    menu.store(true, std::sync::atomic::Ordering::SeqCst);
    for _ in 0..400 {
        p.preview_tick();
        if p.card_shown().is_some_and(|c| c.has_choices()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    p.handle(Key::Enter);
    assert!(!p.checking(), "nothing sent");
    assert_eq!(fresh.asked(), 0);
    assert_eq!(
        flash(&p),
        "nothing sent · answer with a digit, or in the pane"
    );
    // The line stays, to copy or to drop with esc.
    match p.overlay() {
        Some(Overlay::Prompt {
            kind: PromptKind::Reply,
            text,
            ..
        }) => assert_eq!(text, "looks fine"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_stale_card_sends_nothing_and_shows_what_it_asks_now_marked_new() {
    let fresh = Fresh::blocked_on("approval: Bash: rm -rf build/");
    let mut p = portal(&fresh);
    read(&mut p);
    p.handle(Key::Char('1'));
    assert_eq!(settle(&mut p), None, "nothing sent");
    assert_eq!(
        flash(&p),
        "nothing sent · claude in api-refactor is asking something else now"
    );
    // The card follows the fresh read, and its choices are not the old ones.
    let c = p.card_shown().expect("card");
    assert_eq!(c.card.question, "Allow Bash: rm -rf build/");
    assert!(c.new, "marked new");
    assert_eq!(c.status, CardStatus::Reading);
    assert!(c.card.choices.is_empty());
}

#[test]
fn the_same_prompt_asked_again_is_a_new_card() {
    // Answered in the pane, then the same text again: a later block.
    let fresh = Fresh::of(Ok(Some(blocked(ASKED, SINCE + 30))));
    let mut p = portal(&fresh);
    read(&mut p);
    p.handle(Key::Char('1'));
    assert_eq!(settle(&mut p), None, "nothing sent");
    assert!(
        flash(&p).ends_with("is asking something else now"),
        "{}",
        flash(&p)
    );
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
    assert_eq!(
        flash(&p),
        "nothing sent · claude in api-refactor is no longer blocked"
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
    assert_eq!(flash(&p), "nothing sent · the event log is gone");

    // A read that never comes back: the keys answer at once, and past the deadline
    // nothing is sent.
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let rx = Mutex::new(rx);
    let g = Graph::build(Fake::mockup().snapshot().expect("snapshot")).expect("graph");
    let mut p = Portal::new(
        Entries::build(&g.view(ProfileFilter::only(Profile::Personal))),
        FAKE_NOW,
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
    assert!(flash(&p).ends_with("did not read in time"), "{}", flash(&p));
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
    assert!(
        flash(&p).starts_with("nothing sent · already answered"),
        "{}",
        flash(&p)
    );
}

#[test]
fn r_on_a_question_opens_the_reply_which_sends_nothing_until_enter() {
    let fresh = Fresh::of(Ok(Some(blocked(
        "clarify: Which ADR number for this?",
        FAKE_NOW - 6 * 60,
    ))));
    let mut p = on_web(&fresh);
    let c = read(&mut p);
    assert_eq!(c.hint, ["r reply", "⏎ jump"]);
    p.handle(Key::Char('r'));
    assert!(matches!(
        p.overlay(),
        Some(Overlay::Prompt {
            kind: PromptKind::Reply,
            ..
        })
    ));
    // While it is open, Enter sends: the card does not say `⏎ jump`.
    assert_eq!(
        p.card_shown().map(|c| c.hint),
        Some(vec!["replying below".to_owned()])
    );
    for c in "ADR 12".chars() {
        assert_eq!(p.handle(Key::Char(c)), Outcome::Continue);
    }
    assert!(!p.checking(), "nothing before Enter");
    assert_eq!(fresh.asked(), 0);
    p.handle(Key::Enter);
    match settle(&mut p) {
        Some(Request::Answer { text, enter, .. }) => {
            assert_eq!(text, "ADR 12");
            assert!(enter, "a reply is a line: Enter");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn esc_and_ctrl_c_cancel_the_reply_and_an_empty_one_sends_nothing() {
    let fresh = Fresh::blocked_on("clarify: Which ADR number for this?");
    let mut p = on_web(&fresh);
    read(&mut p);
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
    assert_eq!(
        flash(&p),
        "paste ignored: r opens a reply on a question, / the search"
    );
    assert_eq!(p.card_shown().and_then(|c| c.armed), None);
    assert_eq!(fresh.asked(), 0);
}

#[test]
fn a_pasted_reply_stays_in_the_input_on_one_line() {
    let fresh = Fresh::blocked_on("clarify: Which ADR number for this?");
    let mut p = on_web(&fresh);
    read(&mut p);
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
    assert_eq!(
        p.card_shown().map(|c| c.hint),
        Some(vec!["esc, then 1-3 answer".to_owned()])
    );
    p.handle(Key::Char('1'));
    assert_eq!(p.query(), "1");
    assert!(!p.checking());
    // A paste in search goes to the query, on one line.
    p.paste("2\r3");
    assert_eq!(p.query(), "12 3");
    assert!(!p.checking());
}

#[test]
fn in_visual_mode_the_card_offers_no_keys() {
    let fresh = Fresh::blocked_on(ASKED);
    let mut p = portal(&fresh);
    read(&mut p);
    p.handle(Key::Char('v'));
    assert!(p.card_shown().is_some_and(|c| c.hint.is_empty()));
}

#[test]
fn where_the_multiplexer_cannot_type_a_key_digits_say_answer_in_the_pane() {
    let fresh = Fresh::blocked_on(ASKED);
    let mut p = portal(&fresh);
    // zellij: neither a digit nor a reply.
    p.set_reach(Reach {
        keys: false,
        reply: false,
    });
    let c = read(&mut p);
    assert!(c.card.choices.is_empty(), "no digits offered");
    assert_eq!(c.hint, ["answer in the pane", "⏎ jump"]);
    p.handle(Key::Char('1'));
    assert!(!p.checking());
    assert!(flash(&p).starts_with("answer in the pane"), "{}", flash(&p));
    p.handle(Key::Char('r'));
    assert!(p.overlay().is_none());
    // A question: the reply is not supported yet.
    let fresh = Fresh::blocked_on("clarify: Which ADR number for this?");
    let mut p = on_web(&fresh);
    p.set_reach(Reach {
        keys: false,
        reply: false,
    });
    let c = read(&mut p);
    assert_eq!(c.hint, ["reply not supported yet", "⏎ jump"]);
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
        FAKE_NOW,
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
    // Rename is `R` (P14); `r` is the card's reply only.
    p.handle(Key::Char('R'));
    assert!(matches!(
        p.overlay(),
        Some(Overlay::Prompt {
            kind: PromptKind::Rename,
            ..
        })
    ));
}

#[test]
fn a_send_that_fails_leaves_the_row_in_the_count_and_the_cycle() {
    let fresh = Fresh::blocked_on(ASKED);
    let mut p = portal(&fresh);
    let all = p.need_you();
    read(&mut p);
    p.handle(Key::Char('1'));
    let req = settle(&mut p).expect("sent");
    assert_eq!(p.need_you(), all - 1, "checking: out of the count");
    p.finish(&req, Err("the pane is gone".to_owned()));
    assert_eq!(p.need_you(), all, "back in the count");
    assert!(p.can_cycle());
    assert!(flash(&p).contains("the pane is gone"), "{}", flash(&p));
    let c = read(&mut p);
    assert_ne!(c.status, CardStatus::Checking("1".to_owned()));
}

#[test]
fn an_answer_that_went_out_stays_out_of_the_count_for_the_same_ask() {
    let fresh = Fresh::blocked_on(ASKED);
    let mut p = portal(&fresh);
    let all = p.need_you();
    read(&mut p);
    p.handle(Key::Char('1'));
    let req = settle(&mut p).expect("sent");
    p.finish(&req, Ok("sent 1".to_owned()));
    assert_eq!(p.need_you(), all - 1);
}
