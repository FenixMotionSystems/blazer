//! What the model picker lists must be what the book charges.
//!
//! The picker shows `ledger::model_costs`, and that answer is remembered for
//! the life of the process. models.dev's cache is rewritten *under* a running
//! process — the picker's own refresh does it — so a price remembered from the
//! catalogue that was there before stayed a «—» in the selector while the book
//! priced every new call from the refreshed one (lote 184).
//!
//! An integration test because it is a whole process's worth of state: it pins
//! `BLAZER_HOME` at a folder of its own, and no other test in this binary reads
//! the catalogue underneath it.

use blazer_common::cost::TokenUsage;
use blazer_common::ledger::{self, CostSource};

/// A models.dev cache carrying one provider and one priced model. Written by
/// hand: the cache's own struct is private, the file is what the process reads.
fn catalogue(provider: &str, model: &str, input: f64, output: f64) -> String {
    format!(
        r#"{{"fetched_at": {}, "schema_version": 4294967295, "providers": [
            {{"id": "{provider}", "baseUrl": "https://example.invalid/v1",
              "models": ["{model}"],
              "modelCosts": {{"{model}": {{"input": {input}, "output": {output}}}}}}}]}}"#,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    )
}

#[test]
fn a_price_the_refreshed_catalogue_learns_stops_being_a_dash() {
    let home = tempfile::tempdir().unwrap();
    std::env::set_var("BLAZER_HOME", home.path());
    let cache = home.path().join("models.json");
    let model = "modelo-184".to_string();

    // Nothing in the catalogue knows this provider yet. «—» is the honest
    // answer, and it is the one the process remembers.
    assert!(
        ledger::model_costs("lote184", std::slice::from_ref(&model)).is_empty(),
        "an unpriced model must not be given a price"
    );

    // A refresh lands a catalogue that does carry its price.
    std::fs::write(&cache, catalogue("lote184", &model, 0.5, 1.5)).unwrap();

    // The selector, asked again and with nothing billed in between, must not
    // answer with a catalogue that is no longer there.
    let prices = ledger::model_costs("lote184", std::slice::from_ref(&model));
    let listed = prices.get(&model).copied();
    assert!(
        listed.is_some(),
        "the selector still says «—» for a model the refreshed catalogue prices: {prices:?}"
    );
    assert_eq!(listed.map(|cost| (cost.input, cost.output)), Some((0.5, 1.5)));

    // ...and the book agrees, which is the whole point: one answer for a call
    // and for the list that offered it.
    let usage = TokenUsage {
        input: 1_000,
        output: 1_000,
        ..Default::default()
    };
    let (usd, source) = ledger::price_call_in(Some(home.path()), "lote184", &model, &usage);
    assert_eq!(
        source,
        CostSource::Computed,
        "the book prices what the refreshed catalogue lists"
    );
    let expected = blazer_common::cost::ModelCost {
        input: 0.5,
        output: 1.5,
        cache_read: None,
        cache_write: None,
    }
    .estimate(&usage)
    .usd;
    assert!((usd.unwrap_or_default() - expected).abs() < 1e-9);
}
