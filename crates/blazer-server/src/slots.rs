//! llama-server slots, for the server's own surfaces.
//!
//! The scheduler and the pinned provider moved to
//! `blazer_common::slots` on 06-12 (lote 140): direct mode — the TUI talking
//! to a llama-server with no `blazer-server` in between — needs the same
//! bookkeeping, and two copies of it would drift. This module stays as the
//! path the server's code already uses (`crate::slots::…`), and adds nothing.

pub use blazer_common::slots::*;
