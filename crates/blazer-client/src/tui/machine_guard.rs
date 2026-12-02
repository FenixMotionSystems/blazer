//! The TUI's doors out of the process — the browser, the desktop notifier and
//! the clipboard — and the one question they all ask first.
//!
//! On 01-12 the suite opened two real «continue in Codex» login tabs on the
//! desktop and left sub-agent files in the real `~/.blazer`. The general
//! barrier lives in [`blazer_common::machine_guard`]; this is the TUI's way in,
//! so a door reads `if machine_guard::barred() { … }` and no door has to know
//! how a test build is detected. `cfg!(test)` here is the TUI's own test
//! build; the feature covers the case where the TUI is the one linking a
//! crate under test.

pub(crate) use blazer_common::machine_guard::MachineExit;

/// Whether this build must stay inside the process.
pub(crate) fn barred() -> bool {
    cfg!(test) || blazer_common::machine_guard::active()
}

/// Note a door that was closed instead of opened. In a normal build nothing
/// calls this: `barred()` is false.
pub(crate) fn stopped(exit: MachineExit) {
    blazer_common::machine_guard::record(exit);
}
