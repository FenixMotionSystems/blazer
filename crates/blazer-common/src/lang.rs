//! The language the program speaks to the person, for the sentences that are
//! written in the code instead of in a translation file.
//!
//! The terminal interface has its Fluent files. Everything below it (the
//! command line, the agents' host, the notices of the agent loop) wrote its
//! sentences straight into the code, and in Spanish only: somebody who
//! installed the English beta got `blazer --help` in a language they could not
//! read. Each of those sentences is now written twice, side by side, and this
//! module says which one goes out:
//!
//! ```
//! use blazer_common::tx;
//! let name = "vega";
//! assert_eq!(tx!("no agent called {name}", "no hay ningún agente {name}"),
//!            "no hay ningún agente vega");
//! ```
//!
//! One process speaks one language, set once at start-up. A process that never
//! sets it speaks Spanish: that is the server, which serves several people at
//! once and cannot decide with a process-wide switch.
//!
//! Text that a model reads is not for this module: it does not change with the
//! person's language.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};

static SPANISH: AtomicBool = AtomicBool::new(true);

thread_local! {
    static FOR_THIS_TEST: Cell<Option<bool>> = const { Cell::new(None) };
}

/// Choose the language of this process.
pub fn set_spanish(spanish: bool) {
    SPANISH.store(spanish, Ordering::Relaxed);
}

pub fn spanish() -> bool {
    FOR_THIS_TEST
        .get()
        .unwrap_or_else(|| SPANISH.load(Ordering::Relaxed))
}

/// Run `work` in one language, on this thread only. For tests: they run at the
/// same time, and the switch of the process belongs to all of them.
pub fn with_spanish<T>(spanish: bool, work: impl FnOnce() -> T) -> T {
    struct Restore(Option<bool>);
    impl Drop for Restore {
        fn drop(&mut self) {
            FOR_THIS_TEST.set(self.0);
        }
    }
    let _restore = Restore(FOR_THIS_TEST.replace(Some(spanish)));
    work()
}

/// The English or the Spanish text, when it carries no values.
pub fn pick(english: &'static str, spanish_text: &'static str) -> &'static str {
    if spanish() {
        spanish_text
    } else {
        english
    }
}

/// `format!` in the person's language: `tx!("English", "Español", values…)`.
/// Both texts take the same values, in the same order.
#[macro_export]
macro_rules! tx {
    ($english:literal, $spanish:literal $(, $($value:tt)*)?) => {
        if $crate::lang::spanish() {
            ::std::format!($spanish $(, $($value)*)?)
        } else {
            ::std::format!($english $(, $($value)*)?)
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sentence_goes_out_in_the_language_that_was_chosen() {
        let count = 3;
        let say = || tx!("{count} files in {}", "{count} ficheros en {}", "/tmp");
        assert_eq!(with_spanish(false, say), "3 files in /tmp");
        assert_eq!(with_spanish(true, say), "3 ficheros en /tmp");
        assert_eq!(with_spanish(false, || pick("yes", "sí")), "yes");
    }

    #[test]
    fn nobody_choosing_means_spanish_and_a_test_gives_it_back() {
        assert!(spanish());
        with_spanish(false, || assert!(!spanish()));
        assert!(spanish());
    }
}
