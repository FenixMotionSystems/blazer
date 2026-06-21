//! Per-provider reasoning/thinking translation. One abstract effort level
//! (`none|minimal|low|medium|high|max|xhigh`) is translated to each provider's
//! concrete wire parameter, mirroring opencode `transform.ts` (de-facto standard).

use serde_json::{json, Value};

/// Effort levels OpenAI exposes broadly. opencode `WIDELY_SUPPORTED_EFFORTS`.
pub const WIDELY_SUPPORTED_EFFORTS: &[&str] = &["low", "medium", "high"];
/// Full OpenAI vocabulary. opencode `OPENAI_EFFORTS`.
pub const OPENAI_EFFORTS: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasoningStyle {
    /// Local llama.cpp / open models: toggle via `chat_template_kwargs.enable_thinking`.
    Llamacpp,
    /// Anthropic Messages API (`thinking`). Full impl in Plan 2.
    Anthropic,
    /// OpenAI-compatible `reasoning_effort` string.
    OpenAi,
    /// Google Gemini `thinkingConfig`. Deferred.
    Gemini,
}

/// Reasoning capabilities discovered for an endpoint/model (via `/props` probe).
#[derive(Debug, Clone, Default)]
pub struct ReasoningCaps {
    /// The endpoint responded with a llama.cpp `/props` shape.
    pub is_llamacpp: bool,
    /// The model's chat template supports an `enable_thinking` toggle.
    pub supports_enable_thinking: bool,
}

/// True when `effort` means "disable reasoning".
fn is_disabled(effort: Option<&str>) -> bool {
    matches!(effort.map(str::trim), None | Some("") | Some("none"))
}

/// Translate `effort` into `body` for the given `style`, in place.
pub fn apply_reasoning(
    body: &mut Value,
    style: ReasoningStyle,
    effort: Option<&str>,
    caps: &ReasoningCaps,
    _max_tokens: u32,
) {
    match style {
        ReasoningStyle::Llamacpp => {
            // Only act if the model's template actually has the toggle.
            if !caps.supports_enable_thinking {
                return;
            }
            let enable = !is_disabled(effort);
            // Preserve sibling kwargs; create the object if missing.
            if !body["chat_template_kwargs"].is_object() {
                body["chat_template_kwargs"] = json!({});
            }
            body["chat_template_kwargs"]["enable_thinking"] = json!(enable);
        }
        ReasoningStyle::OpenAi => {
            if is_disabled(effort) {
                if let Some(obj) = body.as_object_mut() {
                    obj.remove("reasoning_effort");
                }
                return;
            }
            // OpenAI tops out at "high"; "max" maps down.
            let level = match effort.map(str::trim) {
                Some("max") => "high",
                Some(other) => other,
                None => return,
            };
            body["reasoning_effort"] = json!(level);
        }
        // Plan 2 completes these.
        ReasoningStyle::Anthropic | ReasoningStyle::Gemini => {}
    }
}

/// Parse a llama.cpp `/props` response into reasoning capabilities.
/// Non-llama.cpp / error / non-JSON bodies yield `is_llamacpp = false`.
pub fn parse_props_caps(props_json: &str) -> ReasoningCaps {
    let Ok(v): Result<Value, _> = serde_json::from_str(props_json) else {
        return ReasoningCaps::default();
    };
    // llama.cpp /props always carries these keys; their presence is our signal.
    let is_llamacpp = v.get("chat_template").is_some()
        || v.get("chat_template_caps").is_some()
        || v.get("default_generation_settings").is_some();
    if !is_llamacpp {
        return ReasoningCaps::default();
    }
    let template_has_thinking = v
        .get("chat_template")
        .and_then(Value::as_str)
        .map(|t| t.contains("enable_thinking"))
        .unwrap_or(false);
    let caps_preserve = v
        .get("chat_template_caps")
        .and_then(|c| c.get("supports_preserve_reasoning"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    ReasoningCaps {
        is_llamacpp: true,
        supports_enable_thinking: template_has_thinking || caps_preserve,
    }
}

/// Choose the reasoning style for an OpenAI-compatible client given probe caps.
/// llama.cpp endpoints use the enable_thinking toggle; everything else is the
/// OpenAI `reasoning_effort` string.
pub fn style_for_openai_compat(caps: &ReasoningCaps) -> ReasoningStyle {
    if caps.is_llamacpp {
        ReasoningStyle::Llamacpp
    } else {
        ReasoningStyle::OpenAi
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn caps_llamacpp() -> ReasoningCaps {
        ReasoningCaps { is_llamacpp: true, supports_enable_thinking: true }
    }

    #[test]
    fn llamacpp_none_disables_thinking() {
        let mut body = json!({"model": "qwen"});
        apply_reasoning(&mut body, ReasoningStyle::Llamacpp, Some("none"), &caps_llamacpp(), 4096);
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], json!(false));
    }

    #[test]
    fn llamacpp_high_enables_thinking() {
        let mut body = json!({"model": "qwen"});
        apply_reasoning(&mut body, ReasoningStyle::Llamacpp, Some("high"), &caps_llamacpp(), 4096);
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], json!(true));
    }

    #[test]
    fn llamacpp_none_effort_argument_disables() {
        // effort=None is treated the same as "none".
        let mut body = json!({"model": "qwen"});
        apply_reasoning(&mut body, ReasoningStyle::Llamacpp, None, &caps_llamacpp(), 4096);
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], json!(false));
    }

    #[test]
    fn llamacpp_preserves_existing_kwargs() {
        let mut body = json!({"chat_template_kwargs": {"foo": "bar"}});
        apply_reasoning(&mut body, ReasoningStyle::Llamacpp, Some("low"), &caps_llamacpp(), 4096);
        assert_eq!(body["chat_template_kwargs"]["foo"], json!("bar"));
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], json!(true));
    }

    #[test]
    fn llamacpp_noop_when_template_lacks_thinking() {
        // Model with no enable_thinking support: do nothing (no key added).
        let caps = ReasoningCaps { is_llamacpp: true, supports_enable_thinking: false };
        let mut body = json!({"model": "x"});
        apply_reasoning(&mut body, ReasoningStyle::Llamacpp, Some("high"), &caps, 4096);
        assert!(body.get("chat_template_kwargs").is_none());
    }

    #[test]
    fn openai_passes_effort_string() {
        let mut body = json!({"model": "gpt"});
        apply_reasoning(&mut body, ReasoningStyle::OpenAi, Some("medium"), &ReasoningCaps::default(), 4096);
        assert_eq!(body["reasoning_effort"], json!("medium"));
    }

    #[test]
    fn openai_max_maps_to_high() {
        // OpenAI has no "max"; opencode tops out at "high".
        let mut body = json!({"model": "gpt"});
        apply_reasoning(&mut body, ReasoningStyle::OpenAi, Some("max"), &ReasoningCaps::default(), 4096);
        assert_eq!(body["reasoning_effort"], json!("high"));
    }

    #[test]
    fn openai_none_omits_field() {
        let mut body = json!({"model": "gpt", "reasoning_effort": "high"});
        apply_reasoning(&mut body, ReasoningStyle::OpenAi, Some("none"), &ReasoningCaps::default(), 4096);
        assert!(body.get("reasoning_effort").is_none());
    }

    #[test]
    fn parse_props_detects_llamacpp_with_enable_thinking() {
        // Trimmed real qwen /props (chat_template contains enable_thinking;
        // chat_template_caps exposes supports_preserve_reasoning).
        let props = r#"{
            "model_alias": "qwen",
            "chat_template": "{%- if enable_thinking %}\n<think>{%- endif %}",
            "chat_template_caps": {"supports_preserve_reasoning": true, "supports_tools": true},
            "default_generation_settings": {"params": {"reasoning_format": "none"}}
        }"#;
        let caps = parse_props_caps(props);
        assert!(caps.is_llamacpp);
        assert!(caps.supports_enable_thinking);
    }

    #[test]
    fn parse_props_llamacpp_without_thinking_template() {
        let props = r#"{"model_alias":"granite","chat_template":"{{ messages }}","chat_template_caps":{"supports_tools":true}}"#;
        let caps = parse_props_caps(props);
        assert!(caps.is_llamacpp);
        assert!(!caps.supports_enable_thinking);
    }

    #[test]
    fn parse_props_non_llamacpp_is_not_local() {
        // An OpenAI/Anthropic 404 body or unrelated JSON: not llama.cpp.
        let caps = parse_props_caps(r#"{"error":{"message":"Not Found"}}"#);
        assert!(!caps.is_llamacpp);
        assert!(!caps.supports_enable_thinking);
    }

    #[test]
    fn parse_props_garbage_is_not_local() {
        let caps = parse_props_caps("<html>404</html>");
        assert!(!caps.is_llamacpp);
    }

    #[test]
    fn openai_compat_local_qwen_disables_via_enable_thinking() {
        let caps = ReasoningCaps { is_llamacpp: true, supports_enable_thinking: true };
        let style = style_for_openai_compat(&caps);
        let mut body = json!({"model": "qwen"});
        apply_reasoning(&mut body, style, Some("none"), &caps, 4096);
        // Local qwen: `none` must produce enable_thinking:false, NOT drop reasoning_effort.
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], json!(false));
        assert!(body.get("reasoning_effort").is_none());
    }

    #[test]
    fn openai_compat_cloud_uses_reasoning_effort() {
        let caps = ReasoningCaps::default(); // not llama.cpp
        let style = style_for_openai_compat(&caps);
        let mut body = json!({"model": "gpt"});
        apply_reasoning(&mut body, style, Some("high"), &caps, 4096);
        assert_eq!(body["reasoning_effort"], json!("high"));
    }
}
