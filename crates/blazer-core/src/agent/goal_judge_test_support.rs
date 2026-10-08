//! A minimal fake `LlmProvider` for testing anything that makes a bounded,
//! single-message LLM call (like the Goal Mode judge). No such test double
//! existed anywhere in this crate before — every other test either avoids
//! calling an LlmProvider at all, or only exercises the two real client
//! implementations directly.
use std::future::Future;
use std::pin::Pin;

use blazer_common::llm::{ChatInput, LlmHealth, LlmProvider, StreamEvent};
use tokio_util::sync::CancellationToken;

pub(crate) struct FakeLlmProvider {
    pub response: String,
}

impl LlmProvider for FakeLlmProvider {
    fn health(&self) -> Pin<Box<dyn Future<Output = anyhow::Result<LlmHealth>> + Send + '_>> {
        Box::pin(async {
            Ok(LlmHealth {
                status: "ok".to_string(),
                slots_idle: None,
                slots_processing: None,
            })
        })
    }

    fn stream_completion(
        &self,
        _input: ChatInput,
        _cancel: CancellationToken,
    ) -> tokio::sync::mpsc::Receiver<StreamEvent> {
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        let response = self.response.clone();
        tokio::spawn(async move {
            let _ = tx.send(StreamEvent::Token { content: response }).await;
            let _ = tx
                .send(StreamEvent::Done {
                    tokens_predicted: 0,
                    tokens_evaluated: 0,
                    duration_ms: 0,
                    finish_reason: None,
                })
                .await;
        });
        rx
    }
}
