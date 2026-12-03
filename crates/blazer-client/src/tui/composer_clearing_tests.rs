//! Running an order leaves the composer empty, always.
//!
//! Reported 03-12: `/new` — and, the person suspected, some other order — stayed
//! written in the box after being run, as if it were a message still waiting to
//! be sent. The box belongs to what is being written, never to what has already
//! been asked, so this walks the WHOLE table of orders instead of trusting one
//! report: a row that leaves its line behind fails by name.

use crate::tui::test_env::HomeGuard;
use crate::tui::utils::COMMANDS;
use crate::tui::{App, AppStatus};
use blazer_common::llm::ImageAttachment;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// The composer as it is when the person presses Enter on an order: the line
/// itself, and a picture pasted beside it.
fn app_with_composer_holding(line: &str) -> App {
    let mut app = App::default();
    let key = app.active_session_id.clone().expect("default session");
    let session = app.sessions.get_mut(&key).expect("the session");
    session.input = line.to_string();
    session.input_cursor = session.input.len();
    session
        .pending_images
        .push(ImageAttachment::from_path("/tmp/adjunta.png"));
    app
}

/// Why the composer is not clean after `line`, or `None` when it is.
fn composer_dirt(app: &App, session_key: &str, line: &str) -> Option<String> {
    let Some(session) = app.sessions.get(session_key) else {
        return Some(format!("«{line}»: the session it was typed in is gone"));
    };
    if !session.input.is_empty() {
        return Some(format!(
            "«{line}» stayed written in the composer: {:?}",
            session.input
        ));
    }
    if session.input_cursor != 0 {
        return Some(format!("«{line}» left its cursor in the composer"));
    }
    if !session.pending_images.is_empty() {
        return Some(format!(
            "«{line}» kept {} picture(s) it was never going to send",
            session.pending_images.len()
        ));
    }
    None
}

/// Run one order from a full composer and say what it left behind, if
/// anything. A panic counts as dirt: the order died and the box kept its line,
/// and the report has to name the row instead of hiding it.
fn run_order_from_a_full_composer(line: &str, busy: bool) -> Option<String> {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let mut app = app_with_composer_holding(line);
        let key = app.active_session_id.clone().unwrap();
        if busy {
            app.status = AppStatus::Generating;
            if let Some(session) = app.sessions.get_mut(&key) {
                session.is_agent_running = true;
            }
        }
        app.execute_or_queue_command(line.to_string());
        composer_dirt(&app, &key, line)
    }));
    match outcome {
        Ok(dirt) => dirt,
        Err(payload) => {
            let message = payload
                .downcast_ref::<&str>()
                .map(|text| (*text).to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "panic".to_string());
            Some(format!("«{line}» panicked: {message}"))
        }
    }
}

/// One spelling per order. The family spellings resolve to these same rows
/// (`/status recap` is `/recap`), so the table is the whole list.
///
/// `/probe` is the one row left out: its handler talks to the provider over the
/// network and needs a Tokio runtime to do it, which a test build has no
/// business providing. It comes through the same door as every other order
/// (`execute_or_queue_command`), so the invariant is checked for it too.
fn every_order() -> Vec<String> {
    COMMANDS
        .iter()
        .filter(|row| row.name != "probe")
        .map(|row| format!("/{}", row.name))
        .collect()
}

/// The order runs here and now (idle agent): the box it came from is left
/// empty, pictures included.
#[test]
fn every_order_empties_the_composer_it_was_typed_in() {
    let _home = HomeGuard::new();
    let dirty: Vec<String> = every_order()
        .iter()
        .filter_map(|line| run_order_from_a_full_composer(line, false))
        .collect();
    println!("{dirty:#?}");
    assert!(
        dirty.is_empty(),
        "orders that left the composer dirty: {dirty:#?}"
    );
}

/// The order cannot run yet — the agent is busy — so it waits. Waiting is not
/// writing either: the box is empty the moment Enter was pressed.
#[test]
fn an_order_that_waits_its_turn_also_leaves_the_composer_empty() {
    let _home = HomeGuard::new();
    let dirty: Vec<String> = every_order()
        .iter()
        .filter_map(|line| run_order_from_a_full_composer(line, true))
        .collect();
    println!("{dirty:#?}");
    assert!(
        dirty.is_empty(),
        "orders that left the composer dirty: {dirty:#?}"
    );
}

/// A family spelling (`/status recap`) is the row (`/recap`) once normalised,
/// and leaves the same empty box behind.
#[test]
fn a_family_spelling_empties_the_composer_too() {
    let _home = HomeGuard::new();
    let mut app = app_with_composer_holding("/status recap");
    let key = app.active_session_id.clone().unwrap();

    app.execute_or_queue_command("/status recap".into());

    assert_eq!(composer_dirt(&app, &key, "/status recap"), None);
}

/// An order that did not come from the box — one launched from `/help`, or from
/// any other door that runs a spelling the person did not type — does not take
/// what was being written there with it: the box belongs to the draft, and the
/// draft is not that order's.
#[test]
fn an_order_that_did_not_come_from_the_box_leaves_the_draft_alone() {
    let _home = HomeGuard::new();
    let mut app = app_with_composer_holding("una idea a medias");
    let key = app.active_session_id.clone().unwrap();

    app.execute_or_queue_command("/help".to_string());

    let session = app.sessions.get(&key).expect("the session");
    assert_eq!(
        session.input, "una idea a medias",
        "the draft was being written: the order never came from the box"
    );
}
