// Re-export the factory so main.rs can call llm::create_provider().
// Everything else is imported directly from blazer_common::llm at call sites.
pub use blazer_common::llm::create_provider;
