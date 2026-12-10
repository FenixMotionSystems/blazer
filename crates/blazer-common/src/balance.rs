//! What is left in an account, for the providers that say.
//!
//! Most providers publish no balance; the ones that do are asked here, once,
//! when a person opens the cost screen — never in the background. A provider
//! that does not publish one is shown as such, not as zero.
//!
//! * OpenRouter: `GET /api/v1/credits` → `{"data":{"total_credits","total_usage"}}`.
//! * DeepSeek: `GET /user/balance` → `{"balance_infos":[{"currency","total_balance",…}]}`.
//! * LiteLLM proxies (PrimaLabs): `GET /user/info` → `user_info.{max_budget,spend}`;
//!   the balance is the budget minus the spend (checked 2026-10-03).
//! * fal: `GET /v1/account/billing?expand=credits` with an ADMIN key →
//!   `credits.current_balance` (the ordinary key cannot read it).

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

#[derive(Clone, Debug, PartialEq)]
pub struct Balance {
    /// What is left, in dollars, when the account is in dollars.
    pub remaining_usd: Option<f64>,
    /// What the account has spent in total, when it says.
    pub used_usd: Option<f64>,
    /// How the provider put it, for anything that is not plain dollars.
    pub note: String,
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
    parse(&json)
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
