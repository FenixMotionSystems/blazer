//! A ceiling on what one piece of work may spend, whoever ends up spending it.
//!
//! The agent's loop is not the only one calling a model: a sub-agent, a
//! summary, a goal's judge or a look at an image do it too, each from its own
//! corner, and some never reach the ledger. What they share is the provider
//! they call. So the meter wraps the provider ([`SpendMeter::wrap`]): nothing
//! gets to the model around it, and everything wrapped by one meter shares one
//! ceiling.
//!
//! The price of a call is known when it ends. A ceiling can therefore be passed
//! by the calls that were already running when it was reached, and by no more:
//! the next one is refused before it leaves.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::cost::{ModelCost, TokenUsage};
use crate::ledger::{self, UnpricedKind};
use crate::llm::{ChatInput, LlmHealth, LlmProvider, StreamEvent};

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SpendLimits {
    pub max_cost_usd: Option<f64>,
    /// Calls to a model, sub-agents' included.
    pub max_calls: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SpendStop {
    Cost { spent: f64, max: f64 },
    Calls { max: u64 },
}

impl std::fmt::Display for SpendStop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cost { spent, max } => {
                write!(f, "spending limit reached: ${spent:.4} of ${max:.4}")
            }
            Self::Calls { max } => write!(f, "limit of {max} model calls reached"),
        }
    }
}

/// What a model costs, for somebody about to promise a ceiling on it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Price {
    Known(ModelCost),
    /// A known zero: it runs here, or a subscription covers it.
    Free,
    /// Nobody knows. A ceiling in money means nothing with it.
    Unknown,
}

pub fn price_of(provider: &str, model: &str) -> Price {
    match ledger::model_cost(provider, model) {
        Some(cost) => Price::Known(cost),
        None if ledger::unpriced_kind(provider, model) == UnpricedKind::Unknown => Price::Unknown,
        None => Price::Free,
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Spent {
    pub cost_usd: f64,
    pub calls: u64,
    /// Calls whose price nobody knew: with any, `cost_usd` is a minimum.
    pub unpriced_calls: u64,
}

#[derive(Debug, Default)]
pub struct SpendMeter {
    limits: SpendLimits,
    spent: Mutex<Spent>,
    /// Cancelled when the work is over: no call goes out, the open ones end.
    closed: CancellationToken,
    open: tokio::sync::watch::Sender<usize>,
}

impl SpendMeter {
    /// `already` is what the work had spent before this process took it up: a
    /// resumed job goes on with its ceiling, not with a new one.
    pub fn new(limits: SpendLimits, already: Spent) -> Arc<Self> {
        Arc::new(Self { limits, spent: Mutex::new(already), ..Default::default() })
    }

    /// End the spending: whoever still holds a provider of this meter (a
    /// sub-agent nobody waited for) gets no more out of it. Returns once no
    /// call is open, so what [`Self::spent`] says afterwards is final.
    pub async fn close(&self) {
        self.closed.cancel();
        let _ = self.open.subscribe().wait_for(|open| *open == 0).await;
    }

    pub fn limits(&self) -> SpendLimits {
        self.limits
    }

    pub fn spent(&self) -> Spent {
        *self.lock()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Spent> {
        self.spent.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Why no further call may go out, once a limit is reached.
    pub fn reached(&self) -> Option<SpendStop> {
        self.reached_by(&self.lock())
    }

    fn reached_by(&self, spent: &Spent) -> Option<SpendStop> {
        if let Some(max) = self.limits.max_cost_usd.filter(|max| spent.cost_usd >= *max) {
            return Some(SpendStop::Cost { spent: spent.cost_usd, max });
        }
        self.limits
            .max_calls
            .filter(|max| spent.calls >= *max)
            .map(|max| SpendStop::Calls { max })
    }

    /// Take the right to make one call. The check and the count are one step,
    /// or two agents could both take the last one.
    fn start_call(&self) -> Result<(), SpendStop> {
        let mut spent = self.lock();
        match self.reached_by(&spent) {
            Some(stop) => Err(stop),
            None => {
                spent.calls += 1;
                Ok(())
            }
        }
    }

    fn book(&self, price: Price, usage: &TokenUsage) {
        let mut spent = self.lock();
        match price {
            Price::Known(cost) => spent.cost_usd += cost.estimate(usage).usd,
            Price::Free => {}
            Price::Unknown => spent.unpriced_calls += 1,
        }
    }

    /// `inner`, answering for `model` of `provider`, under this ceiling.
    pub fn wrap(
        self: &Arc<Self>,
        inner: Arc<dyn LlmProvider>,
        provider: &str,
        model: &str,
    ) -> Arc<dyn LlmProvider> {
        self.wrap_at(inner, price_of(provider, model), format!("{provider}/{model}"))
    }

    fn wrap_at(
        self: &Arc<Self>,
        inner: Arc<dyn LlmProvider>,
        price: Price,
        name: String,
    ) -> Arc<dyn LlmProvider> {
        Arc::new(MeteredProvider { inner, meter: Arc::clone(self), price, name })
    }
}

struct MeteredProvider {
    inner: Arc<dyn LlmProvider>,
    meter: Arc<SpendMeter>,
    price: Price,
    name: String,
}

/// Four characters a token: only for a call that was cut before the provider
/// said what it had counted.
fn rough_tokens(chars: usize) -> u64 {
    chars.div_ceil(4) as u64
}

fn rough_input(input: &ChatInput) -> u64 {
    let messages: usize = input.messages.iter().map(|message| message.content.len()).sum();
    let tools = input
        .tools
        .as_ref()
        .and_then(|tools| serde_json::to_string(tools).ok())
        .map_or(0, |text| text.len());
    rough_tokens(input.system.len() + messages + tools)
}

/// Books the call when it goes away without having been booked: cancelled, cut
/// or abandoned, the tokens were spent all the same.
struct OpenCall {
    meter: Arc<SpendMeter>,
    price: Price,
    input: u64,
    output_chars: usize,
    answered: bool,
    booked: bool,
}

impl Drop for OpenCall {
    fn drop(&mut self) {
        if self.answered && !self.booked {
            let output = rough_tokens(self.output_chars);
            self.meter.book(self.price, &TokenUsage { input: self.input, output, ..Default::default() });
        }
        self.meter.open.send_modify(|open| *open -= 1);
    }
}

impl LlmProvider for MeteredProvider {
    fn health(&self) -> Pin<Box<dyn Future<Output = anyhow::Result<LlmHealth>> + Send + '_>> {
        self.inner.health()
    }

    fn stream_limits(&self) -> Option<crate::stream_guard::StreamLimits> {
        self.inner.stream_limits()
    }

    fn variant_id(&self) -> Option<&str> {
        self.inner.variant_id()
    }

    fn stream_completion(
        &self,
        input: ChatInput,
        cancel: CancellationToken,
    ) -> mpsc::Receiver<StreamEvent> {
        let (tx, rx) = mpsc::channel(64);
        // Counted as open before looking whether the meter is closed: the other
        // way round, a call could slip in behind a `close` that saw none.
        self.meter.open.send_modify(|open| *open += 1);
        let refusal = if self.meter.closed.is_cancelled() {
            Some("this work is over: no more calls to a model".to_string())
        } else if self.meter.limits.max_cost_usd.is_some() && self.price == Price::Unknown {
            Some(format!("{} has no known price, so a spending limit cannot hold it", self.name))
        } else {
            self.meter.start_call().err().map(|stop| stop.to_string())
        };
        if let Some(message) = refusal {
            // The channel is empty and has room for it.
            let _ = tx.try_send(StreamEvent::Error { message });
            self.meter.open.send_modify(|open| *open -= 1);
            return rx;
        }
        let mut call = OpenCall {
            meter: Arc::clone(&self.meter),
            price: self.price,
            input: rough_input(&input),
            output_chars: 0,
            answered: false,
            booked: false,
        };
        let mut events = self.inner.stream_completion(input, cancel);
        tokio::spawn(async move {
            let (mut read, mut written) = (None, None);
            loop {
                let event = tokio::select! {
                    event = events.recv() => event,
                    // Nobody is listening: letting go of `events` is what
                    // stops the provider, exactly as without this wrapper.
                    _ = tx.closed() => None,
                    _ = call.meter.closed.cancelled() => None,
                };
                let Some(event) = event else { break };
                match &event {
                    StreamEvent::Token { content } => {
                        call.answered = true;
                        call.output_chars += content.len();
                    }
                    StreamEvent::ToolCallDelta { fragment, .. } => {
                        call.answered = true;
                        call.output_chars += fragment.len();
                    }
                    StreamEvent::CacheUsage { read: r, written: w } => (read, written) = (*r, *w),
                    StreamEvent::Done { tokens_predicted, tokens_evaluated, .. } => {
                        call.booked = true;
                        let usage = TokenUsage {
                            input: *tokens_evaluated as u64,
                            output: *tokens_predicted as u64,
                            cached_input: read,
                            cache_write_input: written,
                        };
                        call.meter.book(call.price, &usage);
                    }
                    _ => {}
                }
                if tx.send(event).await.is_err() {
                    break;
                }
            }
        });
        rx
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers with a script; `hold` keeps the stream open at the end.
    struct Scripted {
        events: Vec<StreamEvent>,
        hold: bool,
    }

    impl LlmProvider for Scripted {
        fn health(&self) -> Pin<Box<dyn Future<Output = anyhow::Result<LlmHealth>> + Send + '_>> {
            Box::pin(async { anyhow::bail!("not asked") })
        }

        fn stream_completion(&self, _: ChatInput, cancel: CancellationToken) -> mpsc::Receiver<StreamEvent> {
            let (tx, rx) = mpsc::channel(8);
            let (events, hold) = (self.events.clone(), self.hold);
            tokio::spawn(async move {
                for event in events {
                    let _ = tx.send(event).await;
                }
                if hold {
                    cancel.cancelled().await;
                }
            });
            rx
        }
    }

    const PRICE: Price = Price::Known(ModelCost {
        input: 1.0,
        output: 2.0,
        cache_read: Some(0.1),
        cache_write: None,
    });

    fn done(input: usize, output: usize) -> StreamEvent {
        StreamEvent::Done {
            tokens_predicted: output as _,
            tokens_evaluated: input as _,
            duration_ms: 1,
            finish_reason: None,
        }
    }

    fn meter(max_cost_usd: Option<f64>, max_calls: Option<u64>) -> Arc<SpendMeter> {
        SpendMeter::new(SpendLimits { max_cost_usd, max_calls }, Spent::default())
    }

    async fn call(provider: &Arc<dyn LlmProvider>) -> Vec<StreamEvent> {
        let mut rx = provider.stream_completion(ChatInput::default(), CancellationToken::new());
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push(event);
        }
        events
    }

    fn refused(events: &[StreamEvent]) -> bool {
        matches!(events, [StreamEvent::Error { .. }])
    }

    #[tokio::test]
    async fn two_providers_of_one_meter_share_the_ceiling() {
        let meter = meter(Some(1.5), None);
        let answer = || Arc::new(Scripted { events: vec![done(1_000_000, 0)], hold: false });
        let parent = meter.wrap_at(answer(), PRICE, "p/a".into());
        let child = meter.wrap_at(answer(), PRICE, "p/b".into());
        assert!(!refused(&call(&parent).await));
        assert_eq!(meter.reached(), None, "1 of 1.5");
        assert!(!refused(&call(&child).await), "the one that passes it was already allowed");
        assert_eq!(meter.reached(), Some(SpendStop::Cost { spent: 2.0, max: 1.5 }));
        assert!(refused(&call(&parent).await) && refused(&call(&child).await));
        assert_eq!(meter.spent().calls, 2, "a refused call is not a call");
    }

    #[tokio::test]
    async fn the_cache_is_priced_as_cache() {
        let meter = meter(None, None);
        let events = vec![
            StreamEvent::CacheUsage { read: Some(1_000_000), written: None },
            done(1_000_000, 500_000),
        ];
        call(&meter.wrap_at(Arc::new(Scripted { events, hold: false }), PRICE, "p/a".into())).await;
        assert!((meter.spent().cost_usd - 1.1).abs() < 1e-9, "{:?}", meter.spent());
    }

    #[tokio::test]
    async fn a_call_cut_half_way_is_paid_too() {
        let meter = meter(None, None);
        let events = vec![StreamEvent::Token { content: "x".repeat(4_000) }];
        let provider = meter.wrap_at(Arc::new(Scripted { events, hold: true }), PRICE, "p/a".into());
        let input = ChatInput { system: "s".repeat(4_000), ..Default::default() };
        let mut rx = provider.stream_completion(input, CancellationToken::new());
        assert!(matches!(rx.recv().await, Some(StreamEvent::Token { .. })));
        drop(rx);
        for _ in 0..100 {
            if meter.spent().cost_usd > 0.0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!((meter.spent().cost_usd - 0.003).abs() < 1e-9, "{:?}", meter.spent());
    }

    #[tokio::test]
    async fn calls_are_counted_one_by_one_even_at_once() {
        let meter = meter(None, Some(3));
        let provider = meter.wrap_at(
            Arc::new(Scripted { events: vec![done(1, 1)], hold: false }),
            Price::Free,
            "local/a".into(),
        );
        let all = futures::future::join_all((0..10).map(|_| call(&provider))).await;
        assert_eq!(all.iter().filter(|events| refused(events)).count(), 7);
        assert_eq!(meter.reached(), Some(SpendStop::Calls { max: 3 }));
    }

    #[tokio::test]
    async fn a_model_without_a_price_does_not_run_under_a_limit_in_money() {
        let answer = || Arc::new(Scripted { events: vec![done(1, 1)], hold: false });
        let capped = meter(Some(1.0), None);
        assert!(refused(&call(&capped.wrap_at(answer(), Price::Unknown, "x/y".into())).await));
        let open = meter(None, None);
        assert!(!refused(&call(&open.wrap_at(answer(), Price::Unknown, "x/y".into())).await));
        assert_eq!(open.spent().unpriced_calls, 1, "and it says the total is a minimum");
    }

    #[tokio::test]
    async fn closing_ends_the_open_calls_and_lets_no_other_out() {
        let meter = meter(None, None);
        let events = vec![StreamEvent::Token { content: "x".repeat(4_000) }];
        let provider = meter.wrap_at(Arc::new(Scripted { events, hold: true }), PRICE, "p/a".into());
        let mut rx = provider.stream_completion(ChatInput::default(), CancellationToken::new());
        assert!(rx.recv().await.is_some());
        tokio::time::timeout(std::time::Duration::from_secs(5), meter.close()).await.expect("it ends");
        let spent = meter.spent();
        assert!(spent.cost_usd > 0.0, "what was open is paid by then");
        assert!(rx.recv().await.is_none());
        assert!(refused(&call(&provider).await));
        assert_eq!(meter.spent(), spent);
    }

    #[test]
    fn a_resumed_job_keeps_what_it_had_spent() {
        let limits = SpendLimits { max_cost_usd: Some(1.0), max_calls: None };
        let meter = SpendMeter::new(limits, Spent { cost_usd: 1.0, calls: 9, unpriced_calls: 0 });
        assert!(meter.reached().is_some());
    }
}
