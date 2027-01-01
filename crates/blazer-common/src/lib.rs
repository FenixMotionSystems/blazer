pub mod access;
pub mod accounts;
pub mod agent_bus;
pub mod agentsmd;
/// One `ask_user` call: questions, options, previews and answers — the wire
/// shape every surface reads. See the module doc.
pub mod ask;
/// What an attachment may weigh, and the body that carries it to the runner.
pub mod attachment_limits;
pub mod atomic_write;
/// Turning an attached audio file into the container the provider takes (a
/// phone's m4a or a WhatsApp ogg becomes a 16 kHz mono WAV). One place, below
/// every surface — see the module doc.
pub mod audio_convert;
pub mod auth;
pub mod balance;
pub mod cache_diag;
pub mod chatgpt_oauth;
pub mod client_identity;
/// One change to one setting, and what a surface says about it: the diff the
/// card paints, and the file it was saved to (lote 135c).
pub mod config_change;
pub mod config_keys;
pub mod connectors;
pub mod context_tokens;
pub mod cost;
pub mod decision;
pub mod env;
/// The names files are stored and downloaded under, and the
/// `Content-Disposition` that carries them. Shared by the server's download
/// endpoints and the core's wire attachments — see the module doc.
pub mod file_names;
pub mod file_stamp;
/// A fake llama.cpp-style provider that counts open answer streams and records
/// the disconnects, for the tests of every surface that cancels a turn.
///
/// Compiled for this crate's own tests, and for another crate's tests only when
/// it asks for the `test-support` feature from its `[dev-dependencies]` — the
/// same shape as `test-barrier`. A normal build never compiles it.
#[cfg(any(test, feature = "test-support"))]
pub mod fake_llama;
pub mod generation;
pub mod image_limits;
pub mod key_uses;
/// English or Spanish, for the sentences written in the code.
pub mod lang;
pub mod ledger;
pub mod ledger_upload;
pub mod llm;
pub mod machine_guard;
pub mod model_search;
pub mod models_dev;
pub mod peer_relay;
pub mod permission_rules;
/// The person's own instructions, their nickname and the tone they chose
/// (lote 156): the block every surface's prompt carries when they wrote one.
pub mod personalization;
pub mod price_book;
pub mod probe;
pub mod prompting;
pub mod protocol;
pub mod provider_error;
pub mod provider_options;
pub mod providers_store;
pub mod public_net;
pub mod reasoning;
pub mod redact;
pub mod remote_session;
pub mod remote_sign;
pub mod responses;
pub mod retry;
pub mod routes_store;
pub mod runner_auth;
/// Per-model sampling: the `modelSampling` block, what each provider accepts,
/// and the one precedence the request body is built from.
pub mod sampling;
pub mod sandbox;
pub mod session_sync;
/// llama-server slot positions per provider: which conversation lives in which
/// slot, and which work is loose enough for the small one. Shared by the
/// server's relay and by the TUI's direct mode — see the module doc.
pub mod slots;
pub mod spend;
pub mod stream_guard;
pub mod text;
pub mod tools;
pub mod types;
pub mod usage;
/// Model variants: a model with a name of its own that points at a real model
/// and adds fields to the request body (`modelVariants`) — see the module doc.
pub mod variants;
/// The ear: audio in, text out — the server protocol, Voxtral by the
/// minute, and speech.cpp's worker. See the module doc.
pub mod voice;
pub mod wire_log;
pub mod workload;

pub use agentsmd::*;
pub use auth::*;
pub use env::*;
pub use file_names::*;
pub use generation::*;
pub use prompting::*;
pub use protocol::*;
pub use provider_error::{
    classify as classify_provider_error, describe as describe_provider_error,
    is_retryable as is_provider_error_retryable, ProviderErrorKind,
};
pub use retry::{backoff_delay, parse_retry_after, parse_retry_after_in_body, RetryConfig};
pub use tools::*;
pub use types::*;
