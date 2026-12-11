//! What is left in an account, for the providers that say.
//!
//! Most providers publish no balance; the ones that do are asked here, once,
//! when a person opens the screen that shows it — never in the background. A
//! provider that does not publish one is shown as such, not as zero.
//!
//! [`for_provider`] is the one routine every surface asks through: it takes a
//! provider as that surface has it configured (id, address, keys) and answers
//! one [`AccountState`]. The TUI asks its own providers with it in direct mode,
//! `blazer-server` asks its own and publishes the answer, and a TUI in server
//! mode reads the published one. The rules — what to ask, with which key, and
//! what «it does not say» means — live here once.
//!
//! * OpenRouter: `GET /api/v1/credits` → `{"data":{"total_credits","total_usage"}}`,
//!   plus `GET /api/v1/key` for the cap the key itself carries, if any.
//! * DeepSeek: `GET /user/balance` → `{"balance_infos":[{"currency","total_balance",…}]}`.
//! * LiteLLM proxies (PrimaLabs): `GET /user/info` → `user_info.{max_budget,spend}`;
//!   the balance is the budget minus the spend (checked 2026-10-03).
//! * fal: `GET /v1/account/billing?expand=credits` with an ADMIN key →
//!   `credits.current_balance` (the ordinary key cannot read it).
//!
//! Everything else says nothing: Mistral publishes no balance endpoint, and
//! neither do OpenAI, Anthropic or a local llama-server. That is
//! [`AccountState::NotPublished`] — «no lo dice» — and it is not an error and
//! not a zero, so nobody is sent looking for a figure that never existed.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BalanceKind {
    OpenRouter,
    DeepSeek,
    /// A LiteLLM proxy such as PrimaLabs.
    LiteLlm,
    /// fal's account, which needs an admin key.
    Fal,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Balance {
    /// What is left, in dollars, when the account is in dollars.
    pub remaining_usd: Option<f64>,
    /// What the account has spent in total, when it says.
    pub used_usd: Option<f64>,
    /// How the provider put it, for anything that is not plain dollars.
    pub note: String,
}

/// What is known about one provider's account.
///
/// This is the whole answer [`for_provider`] gives, and it is also the wire
/// format of the server's `GET /api/accounts`: one `state` tag, and the
/// provider's own figures beside it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AccountState {
    /// The provider publishes no way to ask: «no lo dice». Nobody calls it.
    NotPublished,
    /// It has an endpoint, and this side holds no key to ask with.
    NoKey,
    /// fal publishes its balance only to an admin key, which is not the key
    /// that pays for the generations.
    NeedsAdminKey,
    /// The ask is on its way. Local to the screen that asked it: it is never
    /// written to the wire, and a surface that reads one says so.
    Loading,
    /// It said what is left.
    Left {
        #[serde(flatten)]
        balance: Balance,
    },
    /// It was asked and could not answer. The reason never carries the key.
    Failed {
        /// Why, in the provider's own words where it gave any.
        why: String,
    },
}

/// One provider's row: who it is, and what is known about its account.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AccountRow {
    pub provider: String,
    #[serde(flatten)]
    pub state: AccountState,
}

/// The server's answer to `GET /api/accounts`: every provider it holds a key
/// for, and what each one says. Keys are not in it, and never are.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AccountsAnswer {
    pub accounts: Vec<AccountRow>,
}

/// A provider as the surface asking has it configured: what it takes to ask,
/// and nothing that may travel.
///
/// The keys stay on the side that resolved them. `Debug` is written by hand so
/// that the day one of these ends up in a log line, what lands there is the
/// provider and its address, never the key.
#[derive(Clone, PartialEq)]
pub struct ProviderAccount {
    pub id: String,
    pub base_url: String,
    /// The key that pays for this provider's calls.
    pub key: Option<String>,
    /// fal's billing key, which is not the one that generates.
    pub admin_key: Option<String>,
}

impl std::fmt::Debug for ProviderAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderAccount")
            .field("id", &self.id)
            .field("base_url", &self.base_url)
            .field("key", &self.key.as_ref().map(|_| "<redacted>"))
            .field("admin_key", &self.admin_key.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// Which balance endpoint a provider has, judged by its id and address.
pub fn kind_for(provider_id: &str, base_url: &str) -> Option<BalanceKind> {
    let id = provider_id.to_lowercase();
    let url = base_url.to_lowercase();
    if id == "openrouter" || url.contains("openrouter.ai") {
        Some(BalanceKind::OpenRouter)
    } else if id == "deepseek" || url.contains("api.deepseek.com") {
        Some(BalanceKind::DeepSeek)
    } else if id == "primalabs" || url.contains("primalabs.ai") {
        Some(BalanceKind::LiteLlm)
    } else if id == "fal" {
        Some(BalanceKind::Fal)
    } else {
        None
    }
}

fn number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|s| s.trim().parse().ok()))
}

pub fn parse_openrouter(json: &Value) -> Result<Balance, String> {
    let data = json
        .get("data")
        .ok_or("OpenRouter answered without a «data» field")?;
    let total = data
        .get("total_credits")
        .and_then(number)
        .ok_or("no «total_credits» in the answer")?;
    let used = data.get("total_usage").and_then(number).unwrap_or(0.0);
    Ok(Balance {
        remaining_usd: Some((total - used).max(0.0)),
        used_usd: Some(used),
        note: format!("{total:.2} credited in total"),
    })
}

pub fn parse_deepseek(json: &Value) -> Result<Balance, String> {
    let infos = json
        .get("balance_infos")
        .and_then(|v| v.as_array())
        .ok_or("DeepSeek answered without «balance_infos»")?;
    if infos.is_empty() {
        return Err("DeepSeek reports no balance for this key".to_string());
    }
    let mut usd = None;
    let mut others = Vec::new();
    for info in infos {
        let currency = info.get("currency").and_then(|v| v.as_str()).unwrap_or("?");
        let total = info.get("total_balance").and_then(number);
        match (currency, total) {
            ("USD", Some(amount)) => usd = Some(amount),
            (code, Some(amount)) => others.push(format!("{amount:.2} {code}")),
            _ => {}
        }
    }
    let available = json.get("is_available").and_then(|v| v.as_bool());
    let mut note = others.join(" · ");
    if available == Some(false) {
        if !note.is_empty() {
            note.push_str(" · ");
        }
        note.push_str("the account cannot be used (balance exhausted)");
    }
    Ok(Balance {
        remaining_usd: usd,
        used_usd: None,
        note,
    })
}

/// `{"user_info":{"max_budget":20.0,"spend":0.15,…}}`. Without a budget there is
/// nothing to subtract from, so only the spend is reported.
pub fn parse_litellm_user(json: &Value) -> Result<Balance, String> {
    let info = json
        .get("user_info")
        .ok_or("the proxy answered without «user_info»")?;
    let spend = info
        .get("spend")
        .and_then(number)
        .ok_or("no «spend» in the answer")?;
    let budget = info.get("max_budget").and_then(number);
    Ok(Balance {
        remaining_usd: budget.map(|b| (b - spend).max(0.0)),
        used_usd: Some(spend),
        note: match budget {
            Some(b) => format!("{b:.2} budget in total"),
            None => "no budget set on this key".to_string(),
        },
    })
}

/// `{"username":"…","credits":{"current_balance":9.98,"currency":"USD"}}`.
pub fn parse_fal_billing(json: &Value) -> Result<Balance, String> {
    let credits = json
        .get("credits")
        .ok_or("fal answered without «credits» (it needs an admin key and expand=credits)")?;
    let left = credits
        .get("current_balance")
        .and_then(number)
        .ok_or("no «current_balance» in the answer")?;
    let currency = credits
        .get("currency")
        .and_then(|v| v.as_str())
        .unwrap_or("USD");
    if !currency.eq_ignore_ascii_case("USD") {
        return Ok(Balance {
            remaining_usd: None,
            used_usd: None,
            note: format!("{left:.2} {currency}"),
        });
    }
    Ok(Balance {
        remaining_usd: Some(left),
        used_usd: None,
        note: String::new(),
    })
}

/// Ask the provider. `base` replaces the real address (tests, mirrors); a
/// LiteLLM proxy has no default and needs it (its address without `/v1`).
pub async fn fetch(kind: BalanceKind, key: &str, base: Option<&str>) -> Result<Balance, String> {
    let auth_scheme = if kind == BalanceKind::Fal {
        "Key"
    } else {
        "Bearer"
    };
    let (url, parse): (String, fn(&Value) -> Result<Balance, String>) = match kind {
        BalanceKind::LiteLlm => (
            format!(
                "{}/user/info",
                base.ok_or("the proxy's address is unknown")?
                    .trim_end_matches('/')
            ),
            parse_litellm_user,
        ),
        BalanceKind::Fal => (
            format!(
                "{}/v1/account/billing?expand=credits",
                base.unwrap_or("https://api.fal.ai").trim_end_matches('/')
            ),
            parse_fal_billing,
        ),
        BalanceKind::OpenRouter => (
            format!(
                "{}/api/v1/credits",
                base.unwrap_or("https://openrouter.ai")
                    .trim_end_matches('/')
            ),
            parse_openrouter,
        ),
        BalanceKind::DeepSeek => (
            format!(
                "{}/user/balance",
                base.unwrap_or("https://api.deepseek.com")
                    .trim_end_matches('/')
            ),
            parse_deepseek,
        ),
    };
    let client = crate::llm::provider_client_builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;
    let response = client
        .get(&url)
        .header("Authorization", format!("{auth_scheme} {key}"))
        .send()
        .await
        .map_err(|e| format!("could not reach the provider: {e}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("the provider answered {status}"));
    }
    let json: Value = response
        .json()
        .await
        .map_err(|e| format!("unreadable answer: {e}"))?;
    let mut balance = parse(&json)?;
    if kind == BalanceKind::OpenRouter {
        // The credits are the account's; a key may also carry a cap of its own,
        // and that is the figure that stops a person first. Best effort: a key
        // endpoint that does not answer leaves the credits as they were.
        let url = format!(
            "{}/api/v1/key",
            base.unwrap_or("https://openrouter.ai").trim_end_matches('/')
        );
        if let Ok(Some(cap)) = openrouter_key_cap(&client, &url, key).await {
            if !balance.note.is_empty() {
                balance.note.push_str(" · ");
            }
            balance.note.push_str(&cap);
        }
    }
    Ok(balance)
}

/// `{"data":{"label":"…","limit":10.0,"usage":2.5,"limit_remaining":7.5}}`:
/// what this key may still spend, of its own cap. `None` when the key has no
/// cap — a plain pay-as-you-go key answers `null`, and an invented zero would
/// read as money that is not there.
pub fn parse_openrouter_key_cap(json: &Value) -> Result<Option<(f64, f64)>, String> {
    let data = json
        .get("data")
        .ok_or("OpenRouter's key answered without a «data» field")?;
    let limit = data.get("limit").and_then(number);
    let Some(limit) = limit else {
        return Ok(None);
    };
    let already = data.get("usage").and_then(number).unwrap_or(0.0);
    let left = data
        .get("limit_remaining")
        .and_then(number)
        .unwrap_or((limit - already).max(0.0));
    Ok(Some((left, limit)))
}

/// One `GET /api/v1/key`, turned into the sentence the row shows. Errors are
/// the caller's to ignore: the cap is the extra, not the balance.
async fn openrouter_key_cap(
    client: &reqwest::Client,
    url: &str,
    key: &str,
) -> Result<Option<String>, String> {
    let response = client
        .get(url)
        .header("Authorization", format!("Bearer {key}"))
        .send()
        .await
        .map_err(|e| format!("could not reach the provider: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("the provider answered {}", response.status()));
    }
    let json: Value = response
        .json()
        .await
        .map_err(|e| format!("unreadable answer: {e}"))?;
    Ok(parse_openrouter_key_cap(&json)?.map(|(left, limit)| {
        format!("this key's cap: {left:.2} of {limit:.2} left")
    }))
}

/// fal's billing key, for reading the account: `FAL_ADMIN_KEY`, or a
/// «fal-admin» credential in the caller's namespaces. Never shown.
pub fn fal_admin_key(namespaces: &[String]) -> Option<String> {
    if let Ok(value) = std::env::var("FAL_ADMIN_KEY") {
        let value = value.trim();
        if !value.is_empty() {
            return Some(value.to_string());
        }
    }
    crate::auth::resolve_provider_api_key(namespaces, "fal-admin")
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

/// Where to ask this provider: its configured address, brought back to the root
/// its balance lives at.
///
/// A provider is configured with the address of its *chat* API, which carries
/// the OpenAI-style `/v1` (`https://api.deepseek.com/v1`,
/// `https://openrouter.ai/api/v1`) while the balance endpoint sits at the root
/// beside it (`/user/balance`, `/api/v1/credits`). Appending to the configured
/// address unchanged would ask `/v1/user/balance` and get a 404. An empty
/// address is none, and each kind has its own default.
fn ask_base(kind: BalanceKind, base_url: &str) -> Option<String> {
    let url = base_url.trim().trim_end_matches('/');
    if url.is_empty() {
        return None;
    }
    let root = match kind {
        // OpenRouter's balance lives under `/api/v1` itself, so that whole
        // suffix comes off before it is added back below.
        BalanceKind::OpenRouter => url.trim_end_matches("/api/v1").trim_end_matches("/v1"),
        _ => url.trim_end_matches("/v1"),
    };
    Some(root.to_string())
}

/// Ask one provider as the calling surface has it configured.
///
/// A provider with no balance endpoint is [`AccountState::NotPublished`] and is
/// not called at all; one whose key is missing says which key, and is not
/// called either. Anything else is one request to the address it is configured
/// with — never to a hard-coded one a mirror would not answer.
pub async fn for_provider(account: &ProviderAccount) -> AccountState {
    let Some(kind) = kind_for(&account.id, &account.base_url) else {
        return AccountState::NotPublished;
    };
    let key = match kind {
        BalanceKind::Fal => match non_empty(account.admin_key.as_deref()) {
            Some(key) => key,
            None => return AccountState::NeedsAdminKey,
        },
        _ => match non_empty(account.key.as_deref()) {
            Some(key) => key,
            None => return AccountState::NoKey,
        },
    };
    let base = ask_base(kind, &account.base_url);
    match fetch(kind, key, base.as_deref()).await {
        Ok(balance) => AccountState::Left { balance },
        Err(why) => AccountState::Failed { why },
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn openrouter_credits_become_what_is_left() {
        let balance =
            parse_openrouter(&json!({"data": {"total_credits": 25.0, "total_usage": 10.25}}))
                .unwrap();
        assert_eq!(balance.remaining_usd, Some(14.75));
        assert_eq!(balance.used_usd, Some(10.25));
    }

    #[test]
    fn deepseek_dollars_are_read_from_a_string_amount() {
        let balance = parse_deepseek(&json!({
            "is_available": true,
            "balance_infos": [{"currency": "USD", "total_balance": "8.40", "granted_balance": "0", "topped_up_balance": "8.40"}]
        }))
        .unwrap();
        assert_eq!(balance.remaining_usd, Some(8.40));
    }

    #[test]
    fn a_balance_in_another_currency_is_not_passed_off_as_dollars() {
        let balance = parse_deepseek(&json!({
            "is_available": true,
            "balance_infos": [{"currency": "CNY", "total_balance": "50.00"}]
        }))
        .unwrap();
        assert_eq!(balance.remaining_usd, None);
        assert!(balance.note.contains("50.00 CNY"), "{}", balance.note);
    }

    #[test]
    fn an_answer_without_the_expected_fields_is_an_error_not_a_zero() {
        assert!(parse_openrouter(&json!({"error": "nope"})).is_err());
        assert!(parse_deepseek(&json!({"balance_infos": []})).is_err());
    }

    #[test]
    fn a_litellm_budget_minus_its_spend_is_what_is_left() {
        let json = json!({"user_info": {"max_budget": 20.0, "spend": 0.1524}});
        let balance = parse_litellm_user(&json).unwrap();
        assert!((balance.remaining_usd.unwrap() - 19.8476).abs() < 1e-9);
        assert_eq!(balance.used_usd, Some(0.1524));
        let open =
            parse_litellm_user(&json!({"user_info": {"max_budget": null, "spend": 3.0}})).unwrap();
        assert_eq!(open.remaining_usd, None, "no budget, no balance to invent");
        assert!(parse_litellm_user(&json!({"error": "x"})).is_err());
    }

    #[test]
    fn fals_credits_are_the_balance_and_their_absence_says_why() {
        let balance = parse_fal_billing(
            &json!({"username": "x", "credits": {"current_balance": 9.98, "currency": "USD"}}),
        )
        .unwrap();
        assert_eq!(balance.remaining_usd, Some(9.98));
        let err = parse_fal_billing(&json!({"username": "x"})).unwrap_err();
        assert!(err.contains("admin"), "{err}");
    }

    #[test]
    fn providers_are_recognised_by_id_or_address() {
        assert_eq!(kind_for("openrouter", ""), Some(BalanceKind::OpenRouter));
        assert_eq!(
            kind_for("mine", "https://api.deepseek.com/v1"),
            Some(BalanceKind::DeepSeek)
        );
        assert_eq!(
            kind_for("primalabs", "https://api.primalabs.ai/v1"),
            Some(BalanceKind::LiteLlm)
        );
        assert_eq!(kind_for("fal", ""), Some(BalanceKind::Fal));
        assert_eq!(kind_for("someone", "https://example.com/v1"), None);
    }
}
