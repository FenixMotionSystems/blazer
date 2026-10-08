//! Prices a provider itself told us, kept on disk (`~/.blazer/prices.json`).
//!
//! models.dev knows most providers but not the specialised ones that appear
//! every week, and a catalogue price can be stale. `/probe` asks the provider
//! (a LiteLLM price table, say) and writes the answer here; `cost_for_model`
//! looks here **before** the catalogue, so what the ledger stamps on a call is
//! what the provider says it charges.
//!
//! Shape: `{ "<provider>": { "<model>": { input, output, cache_read, cache_write } } }`,
//! dollars per million tokens, like models.dev.

use crate::cost::ModelCost;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PriceBook {
    providers: BTreeMap<String, BTreeMap<String, ModelCost>>,
}

/// `vendor/Model-Name` → `model-name`: the same tolerance the catalogue lookup
/// applies, because providers disagree about prefixes and case.
fn bare(id: &str) -> String {
    id.trim().rsplit('/').next().unwrap_or(id).to_lowercase()
}

impl PriceBook {
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        // Write beside, then rename: a crash mid-write must not leave a torn
        // price file that silently zeroes every later lookup.
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(tmp, path)
    }

    pub fn set(&mut self, provider: &str, model: &str, cost: ModelCost) {
        self.providers
            .entry(provider.trim().to_lowercase())
            .or_default()
            .insert(model.trim().to_string(), cost);
    }

    pub fn get(&self, provider: &str, model: &str) -> Option<ModelCost> {
        let models = self.providers.get(&provider.trim().to_lowercase())?;
        if let Some(cost) = models.get(model.trim()) {
            return Some(*cost);
        }
        let wanted = bare(model);
        models
            .iter()
            .find_map(|(known, cost)| (bare(known) == wanted).then_some(*cost))
    }

    pub fn len(&self) -> usize {
        self.providers.values().map(BTreeMap::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Forget everything recorded for one provider (`/probe olvidar`).
    pub fn forget(&mut self, provider: &str) -> usize {
        self.providers
            .remove(&provider.trim().to_lowercase())
            .map_or(0, |models| models.len())
    }
}

/// `$BLAZER_PRICE_BOOK`, else `~/.blazer/prices.json`.
pub fn default_path() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("BLAZER_PRICE_BOOK") {
        if !path.trim().is_empty() {
            return Some(PathBuf::from(path));
        }
    }
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .ok()?;
    Some(PathBuf::from(home).join(".blazer").join("prices.json"))
}

/// The recorded price of `(provider, model)`, reading the default file.
pub fn lookup(provider: &str, model: &str) -> Option<ModelCost> {
    PriceBook::load(&default_path()?).get(provider, model)
}

#[cfg(test)]
mod tests {
    use super::*;

    const COST: ModelCost = ModelCost {
        input: 0.435,
        output: 0.87,
        cache_read: Some(0.0036),
        cache_write: None,
    };

    #[test]
    fn a_recorded_price_is_found_whatever_the_prefix_or_case() {
        let mut book = PriceBook::default();
        book.set("PrimaLabs", "MiMo-V2.6-Pro", COST);
        assert_eq!(book.get("primalabs", "MiMo-V2.6-Pro"), Some(COST));
        assert_eq!(
            book.get("primalabs", "primalabs-ai/mimo-v2.6-pro"),
            Some(COST)
        );
        assert_eq!(book.get("primalabs", "other"), None);
        assert_eq!(
            book.get("someone-else", "MiMo-V2.6-Pro"),
            None,
            "prices never leak across providers"
        );
    }

    #[test]
    fn it_survives_a_round_trip_through_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("prices.json");
        let mut book = PriceBook::default();
        book.set("prima", "m", COST);
        book.save(&path).unwrap();
        assert_eq!(PriceBook::load(&path), book);
        assert_eq!(PriceBook::load(&path).len(), 1);
    }

    #[test]
    fn a_missing_or_corrupt_file_is_an_empty_book() {
        let dir = tempfile::tempdir().unwrap();
        assert!(PriceBook::load(&dir.path().join("none.json")).is_empty());
        let bad = dir.path().join("bad.json");
        std::fs::write(&bad, "{ not json").unwrap();
        assert!(PriceBook::load(&bad).is_empty());
    }

    #[test]
    fn forgetting_a_provider_removes_only_its_prices() {
        let mut book = PriceBook::default();
        book.set("a", "m", COST);
        book.set("b", "m", COST);
        assert_eq!(book.forget("A"), 1);
        assert_eq!(book.get("a", "m"), None);
        assert_eq!(book.get("b", "m"), Some(COST));
    }
}
