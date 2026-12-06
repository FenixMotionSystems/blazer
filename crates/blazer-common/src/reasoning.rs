//! Per-provider reasoning/thinking translation. One abstract effort level
//! (`none|minimal|low|medium|high|max|xhigh`) is translated to each provider's
//! concrete wire parameter, mirroring opencode `transform.ts` (de-facto standard).

use serde_json::{json, Value};

/// Effort levels OpenAI exposes broadly. opencode `WIDELY_SUPPORTED_EFFORTS`.
pub const WIDELY_SUPPORTED_EFFORTS: &[&str] = &["low", "medium", "high"];
/// Full OpenAI vocabulary across model generations. Individual models expose
/// a capability-filtered subset; GPT-5.6 adds the literal `max` rung.
pub const OPENAI_EFFORTS: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// Claude family version from a model id: `claude-opus-4-8` → (4, 8),
/// `claude-opus-5` → (5, 0), `claude-4.7-opus` → (4, 7). Minors are capped at
/// two digits so a release date (`claude-opus-4-20250514`) isn't read as one.
fn claude_version(model: &str) -> Option<(u32, u32)> {
    let id = model.to_ascii_lowercase();
    let rest = id.split_once("claude-")?.1;
    // Family-first ids carry the tier before the version ("opus-4-8"); the
    // version-first shape ("4.7-opus") has no such segment to skip.
    let after_family = match rest.split_once('-') {
        Some((word, tail)) if !word.is_empty() && word.chars().all(|c| c.is_ascii_alphabetic()) => {
            tail
        }
        _ => rest,
    };
    let major_digits: String = after_family
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    let major: u32 = major_digits.parse().ok()?;
    let tail = &after_family[major_digits.len()..];
    let minor = tail
        .strip_prefix('.')
        .or_else(|| tail.strip_prefix('-'))
        .map(|t| {
            t.chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
        })
        .filter(|digits| !digits.is_empty() && digits.len() <= 2)
        .and_then(|digits| digits.parse().ok())
        .unwrap_or(0);
    Some((major, minor))
}

/// Map an abstract effort onto Anthropic's ladder (`low|medium|high|xhigh|max`).
/// `None` for levels that aren't a request to think harder.
fn anthropic_effort_level(effort: Option<&str>) -> Option<&'static str> {
    match effort.map(str::trim) {
        // Anthropic has no "minimal"; the nearest real rung is "low".
        Some("minimal") | Some("low") => Some("low"),
        Some("medium") => Some("medium"),
        Some("high") => Some("high"),
        Some("xhigh") => Some("xhigh"),
        Some("max") => Some("max"),
        _ => None,
    }
}

/// Whether `model` takes the modern `thinking: {type: "adaptive"}` shape.
///
/// `budget_tokens` is deprecated from Claude 4.6 and **rejected with a 400**
/// from 4.7 on — which is every current model — so sending the legacy shape
/// doesn't degrade, it fails the request outright.
pub fn anthropic_uses_adaptive_thinking(model: &str) -> bool {
    match claude_version(model) {
        Some((major, minor)) => major > 4 || (major == 4 && minor >= 6),
        // A Claude id we can't version is far likelier to be newer than older.
        // Matched without the hyphen so a bare "claude" counts: requiring
        // "claude-" meant the most generic id of all fell through to the legacy
        // token-budget shape, which is the one modern models reject with a 400.
        None => model.to_ascii_lowercase().contains("claude"),
    }
}

/// Mark the stable prefix of an Anthropic request as cacheable.
///
/// Anthropic caches by exact prefix in render order — tools, then system, then
/// messages — and a breakpoint caches everything *before* it. Tools and the
/// system prompt are what stay identical across a session's turns, so one
/// breakpoint at the end of each covers the whole stable head while leaving the
/// conversation itself free to grow.
///
/// Only two of the four allowed breakpoints are used, deliberately: the
/// remaining two stay available for callers that want to cache further into the
/// message history. A cache read costs about a tenth of a fresh read, so on a
/// long session this is most of the input bill.
///
/// Blocks that already carry `cache_control` are left alone, and the request is
/// unchanged when there is nothing stable to cache.
pub fn apply_anthropic_cache_control(body: &mut Value) {
    let ephemeral = json!({"type": "ephemeral"});

    // Tools render first, so the breakpoint goes on the last one.
    if let Some(tools) = body.get_mut("tools").and_then(Value::as_array_mut) {
        if let Some(last) = tools.last_mut() {
            if last.get("cache_control").is_none() {
                last["cache_control"] = ephemeral.clone();
            }
        }
    }

    // `system` accepts a bare string, which has nowhere to hang a breakpoint —
    // promote it to the block form that does.
    match body.get("system") {
        Some(Value::String(text)) if !text.trim().is_empty() => {
            body["system"] = json!([{
                "type": "text",
                "text": text,
                "cache_control": ephemeral,
            }]);
        }
        Some(Value::Array(_)) => {
            if let Some(blocks) = body.get_mut("system").and_then(Value::as_array_mut) {
                if let Some(last) = blocks.last_mut() {
                    if last.get("cache_control").is_none() {
                        last["cache_control"] = ephemeral;
                    }
                }
            }
        }
        _ => {}
    }
}

/// The llama.cpp `/props` URL for an OpenAI-compatible base.
///
/// `/props` is served from the server root, but providers are configured with
/// the `/v1` base — appending naively probed `/v1/props`, which 404s forever and
/// leaves the caps empty. Shared so the two callers (the streaming client and
/// the valid-efforts endpoint) can't drift back apart.
pub fn props_url_for_base(base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    let root = base.strip_suffix("/v1").unwrap_or(base);
    format!("{}/props", root.trim_end_matches('/'))
}

/// How many requests a llama.cpp serves at once, from a `/props` body.
///
/// `total_slots` is the number the server announces for itself (its
/// `--parallel`), and the only one worth believing: a body without it is not a
/// slot count, and reading `n_ctx` instead would invent a number the server
/// never gave.
pub fn props_total_slots(props_json: &str) -> Option<usize> {
    let value: Value = serde_json::from_str(props_json).ok()?;
    value
        .get("total_slots")
        .and_then(Value::as_u64)
        .filter(|slots| *slots > 0)
        .map(|slots| slots as usize)
}

/// Minor version of a GPT-5 family id: `gpt-5.6` → 6, `openai/gpt-5.2-codex` → 2.
/// `None` for unversioned ids (`gpt-5`, `gpt-5-codex`) and non-members. Anchored to
/// the last path segment so `gpt-50` and `gpt-5o` don't false-match. Mirrors
/// opencode `GPT5_VERSION_RE`.
pub fn gpt5_version(model: &str) -> Option<u32> {
    let id = model.to_ascii_lowercase();
    let seg = id.rsplit('/').next()?;
    let rest = seg.strip_prefix("gpt-5")?;
    let rest = rest.strip_prefix('.').or_else(|| rest.strip_prefix('-'))?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let after = &rest[digits.len()..];
    if after.is_empty() || after.starts_with(['.', '-']) {
        digits.parse().ok()
    } else {
        None
    }
}

/// True when `model` belongs to the GPT-5 family at all, versioned or not.
pub fn is_gpt5_family(model: &str) -> bool {
    let id = model.to_ascii_lowercase();
    let Some(seg) = id.rsplit('/').next() else {
        return false;
    };
    let Some(rest) = seg.strip_prefix("gpt-5") else {
        return false;
    };
    rest.is_empty() || rest.starts_with(['.', '-'])
}

/// The generation of an OpenAI reasoning model id, GPT-5 and GPT-6 alike, on
/// the scale [`openai_top_effort`] reads: `gpt-5.6-sol` → 6, `gpt-6.2-sol` → 6,
/// `gpt-6` → 6, `gpt-5-codex` → `None`.
///
/// GPT-6 arrived after the models.dev snapshot this build carries: on
/// 2026-12-03 `gpt-6.2-sol` was in nobody's catalogue, so every lookup by
/// catalogue entry missed it and the effort picker offered the generic ladder
/// with no `max` to a model that takes it. The id is the only thing left to
/// read, and the family is legible in it.
pub fn openai_family_version(model: &str) -> Option<u32> {
    if let Some(version) = gpt5_version(model) {
        return Some(version);
    }
    let id = model.to_ascii_lowercase();
    let seg = id.rsplit('/').next()?;
    let rest = seg.strip_prefix("gpt-6")?;
    // 6.0, 6.1, 6.2 … all take the 5.6+ ladder, `max` included.
    (rest.is_empty() || rest.starts_with(['.', '-'])).then_some(6)
}

/// True when `model` is a GPT-5 or a GPT-6 id, versioned or not: the models
/// whose reasoning effort is a rung of OpenAI's ladder rather than a
/// vendor's own word.
pub fn is_openai_reasoning_family(model: &str) -> bool {
    if is_gpt5_family(model) {
        return true;
    }
    let id = model.to_ascii_lowercase();
    let Some(seg) = id.rsplit('/').next() else {
        return false;
    };
    seg.strip_prefix("gpt-6")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '-']))
}

/// The effort each ChatGPT subscription model reasons at when nobody chose one.
///
/// Transcribed from Codex's own model catalogue
/// (`codex-rs/models-manager/models.json`, `default_reasoning_level`), which is
/// the only first-party statement about how hard these models are meant to
/// think. Codex applies it per model (`core/src/client.rs:1240-1242`,
/// `effort.or_else(|| model_info.default_reasoning_level)`).
///
/// Blazer had one effort per CONNECTION, so a level written next to another
/// provider's model (`high`, next to `deepseek-v4.1-flash`) ran every ChatGPT
/// turn at `high`: slower, and the five-hour window went several times faster
/// for work that comes out the same (audit finding 5, 2026-12-03).
///
/// The table lives here, and only here, so the answer cannot drift between the
/// request builder and the screens. A model it does not know gets NO default:
/// inventing one would hand it another provider's effort, which is the bug.
pub const CHATGPT_DEFAULT_EFFORTS: &[(&str, &str)] = &[
    // Codex's `list` visibility.
    ("gpt-6.2-sol", "low"),
    ("gpt-6.2-astra", "low"),
    ("gpt-6-astra", "low"),
    ("gpt-6.1-sol", "low"),
    ("gpt-6.1-terra", "low"),
    ("gpt-6-sol", "medium"),
    ("gpt-6-luna", "medium"),
    ("gpt-5.6-sol", "low"),
    ("gpt-5.6-terra", "medium"),
    ("gpt-5.6-luna", "medium"),
    ("gpt-5.5", "medium"),
    // The `hide` entries are served by the same account, and a request that
    // names one deserves the level Codex gives it rather than none.
    ("gpt-daybreak-blue-latest", "low"),
    ("gpt-daybreak-red-latest", "medium"),
    ("codex-auto-review", "medium"),
];

/// Codex's default effort for a ChatGPT subscription model, if it has one.
///
/// Exact match on the id, trimmed and case-insensitive: a model the table does
/// not know answers `None`, and `None` means "send no level", never "send some
/// other model's".
pub fn chatgpt_default_effort(model: &str) -> Option<&'static str> {
    let id = model.trim().to_ascii_lowercase();
    // A route may be provider-qualified (`chatgpt/gpt-6.2-sol`); the model is
    // the last segment, as everywhere else in this file.
    let seg = id.rsplit('/').next().unwrap_or(&id);
    CHATGPT_DEFAULT_EFFORTS
        .iter()
        .find(|(known, _)| *known == seg)
        .map(|(_, effort)| *effort)
}

/// The strongest reasoning tier an OpenAI model actually accepts. GPT-5.2 added
/// `xhigh`; GPT-5.6 added a literal `max`; older/unknown models top out at
/// `high`. Used to land Blazer's abstract `max` on the model's real ceiling.
///
/// Canonical capability source:
/// https://developers.openai.com/api/docs/guides/latest-model
pub fn openai_top_effort(model: &str) -> &'static str {
    match openai_family_version(model) {
        Some(v) if v >= 6 => "max",
        Some(v) if v >= 2 => "xhigh",
        _ => "high",
    }
}

/// What a model's own card says about its reasoning, for the models Blazer has
/// been told about.
///
/// The endpoint is still asked first (`/props`) and the catalogue is still
/// consulted; this is the layer under both, and the only one that survives a
/// probe that never answered. It exists because a family that ships a
/// four-rung ladder of its own — Qwen4's `off|low|high|xhigh` — does not
/// degrade gracefully on a level it does not know: its template RAISES, so the
/// generic five-tier list is a wrong request, not a setting it ignores.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReasoningCard {
    /// The rungs, in the model's own words, cheapest first, WITHOUT its word
    /// for «off» — that one is [`Self::off_tier`], and it is not a rung of the
    /// "think harder" scale.
    pub tiers: &'static [&'static str],
    /// The model's own word for «stop thinking», when switching off is a rung of
    /// the ladder itself rather than an `enable_thinking` toggle. Qwen4 calls it
    /// `off`, and its template accepts it where it accepts `high`.
    pub off_tier: Option<&'static str>,
    /// The model wants its own prior-turn reasoning sent back (`reasoning_content`
    /// on the assistant messages of the history) instead of dropped. Qwen4's
    /// card says so; Inkling's does not, and it keeps whatever `/props` said.
    pub preserve_thinking: bool,
    /// What this model may spend THINKING, in tokens, kept apart from what it
    /// may spend answering ([`Self::answer_tokens`]). llama.cpp takes it as
    /// `reasoning_budget_tokens`, which ends the thinking phase on its own
    /// counter — the answer cap does not have to pay for it.
    pub reasoning_tokens: Option<u32>,
    /// The answer budget the card recommends. Used only when neither the
    /// request nor the provider declared one: a title or a summary keeps its
    /// own small cap.
    pub answer_tokens: Option<u32>,
    /// How the card says to sample while the model is thinking.
    pub thinking: ModeSampling,
    /// How it says to sample when it is not. The two differ, and that is the
    /// point: Qwen4 wants 1.0/0.95/20 while thinking and 0.7/0.8/20 with a
    /// presence penalty of 1.5 once it answers without thinking.
    pub plain: ModeSampling,
}

/// Sampling for one mode of one model. Every field is optional so a card can
/// state only what differs from the provider's own numbers.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ModeSampling {
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub top_k: Option<u32>,
    pub min_p: Option<f32>,
    pub presence_penalty: Option<f32>,
}

impl ModeSampling {
    /// True when the card says nothing about this mode, so a caller can skip it
    /// without thinking about which fields it left empty.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// The one place Blazer departs from Qwen's card (which says `min_p` 0.0):
/// a 5 % floor in both modes. On 06-12, in a 131k-token session on the
/// 4-bit local quant, temperature 1.0 with no floor let rare tail tokens
/// through: a Chinese token mid-word («分隔ores» for «separadores»), doubled
/// letters («repasso»), a stray English word. DFlash2 was ruled out (exact
/// verification). A floor of 5 % of the top token's probability drops that
/// tail and leaves ordinary choices alone; it costs no speed. A request-level
/// or profile `min_p` still wins over this.
const QWEN4_MIN_P: f32 = 0.05;

/// Qwen4's four rungs: `off`, `low`, `high`, `xhigh`. There is no `medium`.
const QWEN4_TIERS: &[&str] = &["low", "high", "xhigh"];
const QWEN4_CARD: ReasoningCard = ReasoningCard {
    tiers: QWEN4_TIERS,
    off_tier: Some("off"),
    preserve_thinking: true,
    // The card's own recommendation, and the reason it thinks for a long time
    // (205k output tokens per task on the index, 160k of them reasoning): the
    // two budgets are separate, and neither is the other's leftover.
    reasoning_tokens: Some(262_144),
    answer_tokens: Some(131_072),
    // Its own numbers, not Inkling's: thinking 1.0/0.95/20, answering without
    // thinking 0.7/0.8/20 with presence 1.5. The local server was started with
    // one temperature for the model it used to serve.
    thinking: ModeSampling {
        temperature: Some(1.0),
        top_p: Some(0.95),
        top_k: Some(20),
        min_p: Some(QWEN4_MIN_P),
        presence_penalty: Some(0.0),
    },
    plain: ModeSampling {
        temperature: Some(0.7),
        top_p: Some(0.8),
        top_k: Some(20),
        min_p: Some(QWEN4_MIN_P),
        presence_penalty: Some(1.5),
    },
};

/// True when `model` is a Qwen4 id — `qwen4-35b-a3b`, `Qwen/Qwen4-27B`, `qwen4`
/// — the family whose template carries its own four-rung effort ladder.
///
/// Read from the id, the way the GPT-5/GPT-6 generation is
/// ([`openai_family_version`]): on 04-12 the model that replaces Inkling on the
/// MI50 was published and nobody's catalogue had it yet, so a lookup by
/// catalogue entry would have missed it and painted it the generic ladder.
pub fn is_qwen4_family(model: &str) -> bool {
    let id = model.trim().to_ascii_lowercase();
    let Some(seg) = id.rsplit('/').next() else {
        return false;
    };
    let Some(rest) = seg.strip_prefix("qwen4") else {
        return false;
    };
    // `qwen40` and `qwen4.1`-style neighbours: a version is a new family, and a
    // digit is not a separator.
    rest.is_empty() || rest.starts_with(['.', '-', '_'])
}

/// The card of the model with this id, if its family is one we were told about.
/// `None` means «nobody described this model», never «it has no rungs»: the
/// caller falls through to the endpoint, the catalogue and the table.
pub fn reasoning_card_for(model: &str) -> Option<ReasoningCard> {
    if is_qwen4_family(model) {
        return Some(QWEN4_CARD);
    }
    None
}

/// opencode legacy Anthropic budget anchors.
pub const ANTHROPIC_BUDGET_HIGH: u32 = 16_000;
pub const ANTHROPIC_BUDGET_MAX: u32 = 31_999;
/// Anthropic Messages API minimum `budget_tokens`.
pub const ANTHROPIC_BUDGET_MIN: u32 = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasoningStyle {
    /// Local llama.cpp / open models: toggle via `chat_template_kwargs.enable_thinking`.
    Llamacpp,
    /// Anthropic Messages API (`thinking`). Full impl in Plan 2.
    Anthropic,
    /// OpenAI-compatible `reasoning_effort` string.
    OpenAi,
    /// Google Gemini `thinkingConfig`.
    Gemini,
}

/// Reasoning capabilities discovered for an endpoint/model (via `/props` probe).
#[derive(Debug, Clone, Default)]
pub struct ReasoningCaps {
    /// The endpoint responded with a llama.cpp `/props` shape.
    pub is_llamacpp: bool,
    /// The model's chat template supports an `enable_thinking` toggle.
    pub supports_enable_thinking: bool,
    /// The tiers this template accepts, cheapest first, in the model's own
    /// words. Read from the template, never assumed: Qwen3.8 lists
    /// `xhigh, medium, low` and *raises* on anything else, so a tier we invent
    /// is not politely ignored — it fails the whole request. Empty means "no
    /// named tiers", which we treat as on/off only.
    pub effort_ladder: Vec<String>,
    /// The model's chat template advertises `supports_preserve_reasoning`:
    /// sending `reasoning_content` back on prior assistant messages is
    /// meaningful, not just ignored. Asked of the endpoint, never guessed.
    pub supports_preserve_reasoning: bool,
}

/// Where a level sits on the scale shared across providers, so one meant for
/// another model can land on the nearest rung this one actually has.
fn effort_rank(level: &str) -> u8 {
    match level {
        "minimal" => 1,
        "low" => 2,
        "medium" => 3,
        "high" => 4,
        "xhigh" => 5,
        "max" => 6,
        _ => 3,
    }
}

impl ReasoningCaps {
    pub fn supports_reasoning_effort(&self) -> bool {
        !self.effort_ladder.is_empty()
    }

    /// The closest tier this model has to the one asked for. A session carries
    /// its effort across a provider switch, so `high` reaches a model whose
    /// ladder is low/medium/xhigh — and passing it through is a template error,
    /// not a no-op.
    pub fn nearest_tier(&self, wanted: &str) -> Option<&str> {
        nearest_tier_in(self.effort_ladder.iter().map(String::as_str), wanted)
    }
}

/// [`ReasoningCaps::nearest_tier`] over any ladder, so a card's rungs (the
/// model's own words, kept as `&'static str`) are matched by the same rule.
fn nearest_tier_in<'a>(tiers: impl Iterator<Item = &'a str>, wanted: &str) -> Option<&'a str> {
    let want = effort_rank(wanted);
    // On a tie the cheaper rung wins, deliberately: `high` sits exactly
    // between `medium` and `xhigh`, and rounding up would silently buy the
    // most expensive thinking the model has for someone who asked for less.
    tiers.min_by_key(|tier| {
        let rank = effort_rank(tier);
        (rank.abs_diff(want), rank)
    })
}

/// Pull the accepted tiers out of the template's own validation.
///
/// Qwen3.8 writes the list twice: once as the guard
/// `reasoning_effort not in ('xhigh', 'medium', 'low')`, once as the prose of
/// the error it raises. We read the guard — it is the rule the model enforces,
/// while the sentence beside it is documentation and can drift from it.
///
/// A template that takes an effort without validating it leaves nothing to
/// read, and we return empty: better to offer on/off only than to guess names
/// and have the request fail on a model that does check.
/// The tiers llama.cpp itself announces in `/props`
/// (`chat_template_caps.reasoning_effort_levels`, minus the ones it lists as
/// rejected), cheapest first and without "none", which is the off switch and
/// not a rung. `None` when the server announces nothing, so the template is
/// read instead.
fn announced_effort_ladder(props: &Value) -> Option<Vec<String>> {
    let caps = props.get("chat_template_caps")?;
    let names = |key: &str| -> Vec<String> {
        caps.get(key)
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    };
    let rejected = names("reasoning_effort_rejected");
    let mut tiers: Vec<String> = names("reasoning_effort_levels")
        .into_iter()
        .filter(|tier| tier != "none" && !rejected.contains(tier))
        .collect();
    if tiers.is_empty() {
        return None;
    }
    tiers.sort_by_key(|tier| effort_rank(tier));
    Some(tiers)
}

fn parse_effort_ladder(template: &str) -> Vec<String> {
    let Some(rest) = template.split("reasoning_effort not in").nth(1) else {
        return Vec::new();
    };
    let Some(open) = rest.find(['(', '[']) else {
        return Vec::new();
    };
    let Some(close) = rest[open..].find([')', ']']) else {
        return Vec::new();
    };
    let mut tiers: Vec<String> = rest[open + 1..open + close]
        .split(',')
        .map(|tier| tier.trim().trim_matches(['\'', '"']).to_string())
        .filter(|tier| !tier.is_empty())
        .collect();
    tiers.sort_by_key(|tier| effort_rank(tier));
    tiers
}

/// Whether a prior turn's plain reasoning may be sent back as
/// `reasoning_content` on this request.
///
/// `preserve_reasoning` is the cost toggle: off means nothing travels.
///
/// What the replay costs, and where compaction bounds it: every trace sent back
/// is prompt again on every turn (the MI50 re-reads the whole prompt), and it
/// also breaks no cache — it is the same prefix it was. A compaction replaces
/// every summarised turn with one system message
/// (`blazer_core::agent::compacted_history`), so the traces of those turns stop
/// travelling and only the handful of recent turns that survive keep theirs.
/// Nothing prunes them by hand: the summary is prose and carries no trace, and
/// the model's declared reasoning cap bounds what one turn can spend.
///
/// On
/// OpenAI-compatible servers the field is safe unconditionally — servers that
/// do not know it ignore it. A llama.cpp endpoint is different: its template
/// only consumes the field when it advertises `supports_preserve_reasoning`
/// in `/props`, and sending it anyway just pays the tokens again for nothing
/// (the MI50 reuses no KV cache, so every token is re-processed on every
/// turn). The capability is ASKED, not guessed.
pub fn plain_replay_allowed(
    preserve_reasoning: bool,
    style: ReasoningStyle,
    caps: &ReasoningCaps,
    model: &str,
) -> bool {
    if !preserve_reasoning {
        return false;
    }
    if style == ReasoningStyle::Llamacpp
        && !caps.supports_preserve_reasoning
        && !reasoning_card_for(model).is_some_and(|card| card.preserve_thinking)
    {
        return false;
    }
    true
}

/// How this model's card says to sample in this mode, or `None` when it says
/// nothing (every model whose card we do not have, and both modes of a card
/// that only speaks of one).
///
/// The mode is the turn's, not the provider's: a member of the family that
/// thinks differently when asked not to think needs the two sets kept apart.
/// The caller applies a request-level value first and this next — a
/// provider-wide temperature written for another model (the MI50 ran
/// everything at 0.2 for Inkling) is exactly what this exists to beat.
pub fn sampling_for_mode(model: &str, thinking: bool) -> Option<ModeSampling> {
    let card = reasoning_card_for(model)?;
    let sampling = if thinking { card.thinking } else { card.plain };
    (!sampling.is_empty()).then_some(sampling)
}

/// Keep thinking and answering inside two separate budgets, for a model whose
/// card declares them.
///
/// llama.cpp's `reasoning_budget_tokens` ends the thinking phase on its own
/// counter (the endpoint reads `thinking_budget_tokens` as an alias); the answer
/// keeps `max_tokens`, which is the field every other provider already
/// understands. Sending one budget for both is how a model that thinks for
/// 160k tokens ends up cutting its answer, or a short answer truncates its
/// thinking.
///
/// Only the answer cap is left alone when somebody already declared one — a
/// title, a summary and a compaction all say how much they want back, and the
/// card has no business overriding that. The reasoning budget is filled in
/// when the turn is thinking and nothing named it yet.
pub fn apply_reasoning_budget(
    body: &mut Value,
    style: ReasoningStyle,
    model: &str,
    effort: Option<&str>,
    answer_declared: bool,
) {
    // llama.cpp is the only endpoint that takes either field; a hosted model
    // would refuse `reasoning_budget_tokens` outright.
    if style != ReasoningStyle::Llamacpp {
        return;
    }
    let Some(card) = reasoning_card_for(model) else {
        return;
    };
    if let Some(tokens) = card.answer_tokens {
        if !answer_declared {
            body["max_tokens"] = json!(tokens);
        }
    }
    let thinking = !matches!(effort.map(str::trim), Some("none") | Some("off"));
    if thinking && body.get("reasoning_budget_tokens").is_none() {
        if let Some(tokens) = card.reasoning_tokens {
            body["reasoning_budget_tokens"] = json!(tokens);
        }
    }
}

/// Tell a llama.cpp endpoint that this model keeps its own prior reasoning, in
/// the two names that reach a template.
///
/// `preserve_reasoning` is llama.cpp's own switch: it sets `preserve_thinking`
/// to true and `clear_thinking` / `truncate_history_thinking` /
/// `drop_thinking` to false in the template's context
/// (`common/jinja/caps.cpp`). `preserve_thinking` travels too because it is the
/// name the model's card documents, and a template that reads it directly
/// would otherwise get nothing.
///
/// Only for a model whose card asks for it, and only when the round-trip is
/// actually happening: without `reasoning_content` in the history there is
/// nothing to preserve, and the flag would only promise the template something
/// the request does not carry.
pub fn apply_preserve_thinking(body: &mut Value, style: ReasoningStyle, model: &str, replay: bool) {
    if !replay || style != ReasoningStyle::Llamacpp {
        return;
    }
    if !reasoning_card_for(model).is_some_and(|card| card.preserve_thinking) {
        return;
    }
    if !body["chat_template_kwargs"].is_object() {
        body["chat_template_kwargs"] = json!({});
    }
    body["chat_template_kwargs"]["preserve_thinking"] = json!(true);
    body["chat_template_kwargs"]["preserve_reasoning"] = json!(true);
}

fn gpt5_accepts_none(model: &str) -> bool {
    // GPT-5.1 replaced `minimal` with `none`, and every GPT-6 id we have seen
    // takes it too; the versioned ids before 5.1 never did.
    is_openai_reasoning_family(model) && openai_family_version(model).is_some()
}

/// Do we know how to turn reasoning off on this model over the OpenAI wire,
/// whatever the catalogue says? The same rule as OpenCode: without a known way,
/// "off" is not offered, because the option would do nothing.
pub fn openai_off_is_known(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    model.contains("deepseek") || gpt5_accepts_none(&model)
}

/// The catalogue lists `none` for this model, so the provider takes the word.
/// Apart from `apply_reasoning` because it is known per request, from outside
/// the endpoint. DeepSeek keeps its own spelling: it answers the word with a 400.
pub fn say_none_if_catalogue_vouches(body: &mut Value, style: ReasoningStyle, vouched: bool) {
    let deepseek = body
        .get("model")
        .and_then(Value::as_str)
        .is_some_and(|model| model.to_ascii_lowercase().contains("deepseek"));
    if vouched && !deepseek && matches!(style, ReasoningStyle::OpenAi) {
        body["reasoning_effort"] = json!("none");
    }
}

/// Forward the abstract effort to a `blazer-server` relay, untranslated.
///
/// The relay — not this client — is the one that can ask the real endpoint what
/// it understands, because it is the one holding its config: it reads
/// `reasoning_effort` off the request and hands it to the provider client,
/// which translates it against `/props` (llama.cpp's
/// `enable_thinking=false`, DeepSeek's `thinking`, GPT-5's own `none`…).
///
/// Translating here instead was the 21-11 bug: the TUI in server mode had no
/// `/props` to read, so its style was the OpenAI one, which turns `none` into
/// «send nothing» — and the server never heard the word at all. The person
/// asked for «Desactivado», the model thought for 28 657 characters, and the
/// answer stopped on `finish_reason: length`.
///
/// `none` travels like any other level; leaving it out is what does not.
pub fn forward_effort_to_relay(body: &mut Value, effort: Option<&str>) {
    let level = match effort.map(str::trim) {
        // "Unset" and "let it decide" are not instructions: the relay's own
        // default (the provider config) applies.
        None | Some("") | Some("auto") | Some("default") => return,
        Some(level) => level,
    };
    body["reasoning_effort"] = json!(level);
}

/// Whether this endpoint answers a field it does not know with a 422.
///
/// Mistral does (`extra_forbidden`), and its own trace travels back inside
/// `message.content` as ThinkChunks, not as Chat Completions'
/// `reasoning_content`. A host like this must not be handed fields it never
/// declared, however harmless they are to the permissive ones.
pub fn endpoint_rejects_unknown_fields(base_url: &str) -> bool {
    base_url.to_ascii_lowercase().contains("api.mistral.ai")
}

/// Some hosts validate the body strictly and answer an unknown field with a 422.
/// Mistral is one: it serves DeepSeek models but refuses DeepSeek's own
/// `thinking` switch, which `apply_reasoning` adds by model name. Called after
/// it, with the endpoint the request goes to.
pub fn drop_fields_the_endpoint_rejects(body: &mut Value, base_url: &str) {
    if endpoint_rejects_unknown_fields(base_url) {
        if let Some(obj) = body.as_object_mut() {
            obj.remove("thinking");
        }
    }
}

/// True when `effort` means "disable reasoning".
fn is_disabled(effort: Option<&str>) -> bool {
    matches!(effort.map(str::trim), None | Some("") | Some("none"))
}

/// Translate `effort` into `body` for the given `style`, in place.
/// `max_tokens` is the declared output cap, if any — only the Anthropic arm
/// uses it, to keep `budget_tokens` below it.
pub fn apply_reasoning(
    body: &mut Value,
    style: ReasoningStyle,
    effort: Option<&str>,
    caps: &ReasoningCaps,
    max_tokens: Option<u32>,
) {
    match style {
        ReasoningStyle::Llamacpp => {
            // Act if the template has the toggle, or if the model's own card
            // says where a level goes — the same answer for a family we were
            // told about, and the only one there when `/props` stayed silent.
            let model = body
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let card = reasoning_card_for(model);
            let has_toggle = caps.supports_enable_thinking;
            // Three ways to have something to say: the on/off toggle, a ladder
            // the endpoint announced (`reasoning_effort_levels` — the guard that
            // validates the tier is the template's own statement that it reads
            // the field), or a card. Requiring the toggle sent nothing to a
            // template that takes rungs but has no `enable_thinking`, so the
            // picker offered levels the request then dropped.
            if !has_toggle && !caps.supports_reasoning_effort() && card.is_none() {
                return;
            }
            // Distinguish "unset" (leave the server/template default — so a
            // container configured thinking-on stays on) from an explicit "none"
            // (actively disable). Any real level enables thinking.
            let enable = match effort.map(str::trim) {
                None | Some("") | Some("auto") | Some("default") => return,
                Some("none") => false,
                Some(_) => true,
            };
            // Preserve sibling kwargs; create the object if missing.
            if !body["chat_template_kwargs"].is_object() {
                body["chat_template_kwargs"] = json!({});
            }
            if has_toggle {
                body["chat_template_kwargs"]["enable_thinking"] = json!(enable);
            }
            // A template with a real ladder gets the tier as well. Without this
            // every level above "off" collapsed to the model's own default,
            // which on Qwen3.8 is `xhigh` — the most expensive one, reached by
            // choosing anything at all.
            //
            // A card's rungs are the model's own words and they beat whatever
            // the endpoint announced: an image serving the compatibility
            // template, or a `/props` that reports the old five, must not hand
            // Qwen4 a `medium` its template raises on.
            let tier = if enable {
                effort
                    .map(str::trim)
                    .filter(|level| !matches!(*level, "" | "auto" | "default" | "none" | "on"))
                    .and_then(|level| match card.filter(|card| !card.tiers.is_empty()) {
                        Some(card) => nearest_tier_in(card.tiers.iter().copied(), level),
                        None => caps.nearest_tier(level),
                    })
            } else {
                // «Desactivado» is a rung of its own where the family says so;
                // the toggle alone would leave the level at the server's.
                card.and_then(|card| card.off_tier)
            };
            if let Some(tier) = tier {
                body["chat_template_kwargs"]["reasoning_effort"] = json!(tier);
            }
        }
        ReasoningStyle::OpenAi => {
            // Resolve the ceiling before mutating `body`: `max` is abstract for
            // older OpenAI-compatible models, but a literal supported tier on
            // GPT-5.6. GPT-5.2–5.5 top out at `xhigh`.
            let top = body
                .get("model")
                .and_then(Value::as_str)
                .map(openai_top_effort)
                .unwrap_or("high");
            let level = match effort.map(str::trim) {
                // Omitting the field is not turning it off: the model then runs
                // at its own default, usually thinking. Each way of saying "off"
                // is one somebody documented; see `openai_off_is_known`.
                Some("none") => {
                    let model = body
                        .get("model")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_ascii_lowercase();
                    if let Some(obj) = body.as_object_mut() {
                        obj.remove("reasoning_effort");
                    }
                    if model.contains("deepseek") {
                        // DeepSeek-v4 answers a literal "none" with a 400.
                        body["thinking"] = json!({"type": "disabled"});
                    } else if gpt5_accepts_none(&model) {
                        body["reasoning_effort"] = json!("none");
                    }
                    return;
                }
                Some("auto") | Some("default") | None | Some("") => {
                    if let Some(obj) = body.as_object_mut() {
                        obj.remove("reasoning_effort");
                    }
                    return;
                }
                Some("max") => top,
                Some(other) => other,
            };
            body["reasoning_effort"] = json!(level);
        }
        ReasoningStyle::Anthropic => {
            let model = body
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if is_disabled(effort) {
                if let Some(obj) = body.as_object_mut() {
                    obj.remove("thinking");
                    // An effort level left behind would contradict the request.
                    if let Some(cfg) = obj.get_mut("output_config").and_then(Value::as_object_mut) {
                        cfg.remove("effort");
                    }
                }
                // On adaptive models omitting `thinking` does NOT disable it —
                // it runs adaptive, the on-by-default. Turning it off has to be
                // explicit. Fable 5 is the exception: it always thinks and 400s
                // on the explicit form, so there the omission IS the answer.
                if anthropic_uses_adaptive_thinking(&model) && !model.contains("fable") {
                    // Sent without an effort level on purpose: `disabled` is only
                    // accepted at "high" or lower, so pairing it with xhigh/max
                    // would 400.
                    body["thinking"] = json!({"type": "disabled"});
                }
                return;
            }
            if anthropic_uses_adaptive_thinking(&model) {
                // `display` is opt-in and defaults to omitted on the 5 family, so
                // without it the thinking text arrives EMPTY — which reads as a
                // bug on our side. The raw chain is never returned regardless;
                // "summarized" is the most we can get.
                body["thinking"] = json!({"type": "adaptive", "display": "summarized"});
                // Adaptive decides *whether* to think; the level is a separate
                // knob, and dropping it made every level behave identically.
                // On the Messages API it rides in `output_config`, not top-level.
                if let Some(level) = anthropic_effort_level(effort) {
                    if !body["output_config"].is_object() {
                        body["output_config"] = json!({});
                    }
                    body["output_config"]["effort"] = json!(level);
                }
                return;
            }
            let level = effort.map(str::trim).unwrap_or("");
            match anthropic_budget_tokens(level, max_tokens) {
                Some(budget) => {
                    body["thinking"] = json!({"type": "enabled", "budget_tokens": budget});
                }
                None => {
                    if let Some(obj) = body.as_object_mut() {
                        obj.remove("thinking");
                    }
                }
            }
        }
        ReasoningStyle::Gemini => {
            let model = body
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let config = body
                .get_mut("generationConfig")
                .filter(|value| value.is_object());
            let config = match config {
                Some(config) => config,
                None => {
                    body["generationConfig"] = json!({});
                    &mut body["generationConfig"]
                }
            };
            if is_disabled(effort) {
                if let Some(obj) = config.as_object_mut() {
                    obj.remove("thinkingConfig");
                }
                return;
            }
            let Some(level) = effort.map(str::trim).filter(|level| !level.is_empty()) else {
                return;
            };
            // `includeThoughts` is the same trap as Anthropic's `display` and
            // OpenAI's `summary`: without it the thinking is billed and never
            // returned. Google only ever sends summaries either way.
            let mut thinking = json!({"includeThoughts": true});
            if gemini_uses_thinking_level(&model) {
                thinking["thinkingLevel"] = json!(gemini_thinking_level(&model, level));
            } else {
                thinking["thinkingBudget"] = json!(gemini_thinking_budget(&model, level));
            }
            config["thinkingConfig"] = thinking;
        }
    }
}

/// Gemini 3 replaced the token budget with named levels. Older generations
/// still take `thinkingBudget`, so the two cannot be sent interchangeably.
fn gemini_uses_thinking_level(model: &str) -> bool {
    model.to_ascii_lowercase().contains("gemini-3")
}

/// Levels a Gemini 3 variant accepts, weakest first. The variants differ:
/// flash goes down to `minimal`, pro starts at `low`, and the image models are
/// narrower still.
pub fn gemini_thinking_levels(model: &str) -> &'static [&'static str] {
    let id = model.to_ascii_lowercase();
    if !id.contains("gemini-3") {
        return &["low", "high"];
    }
    if id.contains("flash-image") {
        return &["minimal", "high"];
    }
    if id.contains("pro-image") {
        return &["high"];
    }
    if id.contains("flash") {
        return &["minimal", "low", "medium", "high"];
    }
    &["low", "medium", "high"]
}

/// Land an abstract effort on a level the variant actually accepts, clamping
/// rather than sending one it would reject.
fn gemini_thinking_level(model: &str, effort: &str) -> &'static str {
    let levels = gemini_thinking_levels(model);
    let wanted = match effort {
        "minimal" => "minimal",
        "low" => "low",
        "medium" => "medium",
        // Gemini has no rung above `high`.
        "high" | "xhigh" | "max" => "high",
        _ => "medium",
    };
    if let Some(exact) = levels.iter().find(|level| **level == wanted) {
        return exact;
    }
    // Not offered by this variant: fall back to its strongest rung, since the
    // caller asked to think more rather than less.
    levels.last().copied().unwrap_or("high")
}

/// Token budget for pre-Gemini-3 models. 2.5-pro allows a larger ceiling than
/// the rest, and exceeding a model's maximum is rejected.
fn gemini_thinking_budget(model: &str, effort: &str) -> u32 {
    let id = model.to_ascii_lowercase();
    let max = if id.contains("2.5") && id.contains("pro") && !id.contains("flash") {
        32_768
    } else {
        24_576
    };
    match effort {
        "minimal" => max / 8,
        "low" => max / 4,
        "medium" => max / 2,
        _ => max,
    }
}

/// Clamped Anthropic `budget_tokens` for `effort`, or `None` when thinking
/// cannot be enabled (a declared `max_tokens` leaves < 1024 room).
/// `max`/`xhigh` use the 31999 anchor; everything else uses the 16000 anchor.
/// When no output cap is declared (`max_tokens` = None) there is nothing to
/// clamp against — the anchor is used as-is; this is the thinking budget, not
/// the output cap, so no floor is invented here either.
pub fn anthropic_budget_tokens(effort: &str, max_tokens: Option<u32>) -> Option<u32> {
    let target = match effort.trim() {
        "max" | "xhigh" => ANTHROPIC_BUDGET_MAX,
        _ => ANTHROPIC_BUDGET_HIGH,
    };
    let Some(max_tokens) = max_tokens else {
        return Some(target);
    };
    let cap = max_tokens.saturating_sub(1);
    if cap < ANTHROPIC_BUDGET_MIN {
        return None;
    }
    Some(target.min(cap))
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
    // A template that references `reasoning_content` consumes it, whether or
    // not the server bothers to advertise the capability. Qwen3.8-27B's
    // built-in template does exactly that: it handles reasoning_content,
    // enable_thinking and reasoning_effort, and `/props` reports no caps object
    // at all — so asking only the advertisement refused a round-trip that would
    // have worked. Reading the template is still ASKING rather than guessing;
    // it arrives in the same response, and `supports_enable_thinking` right
    // above has always been derived this way.
    let effort_ladder = announced_effort_ladder(&v).unwrap_or_else(|| {
        v.get("chat_template")
            .and_then(Value::as_str)
            .map(parse_effort_ladder)
            .unwrap_or_default()
    });
    let template_uses_reasoning_content = v
        .get("chat_template")
        .and_then(Value::as_str)
        .map(|t| t.contains("reasoning_content"))
        .unwrap_or(false);
    ReasoningCaps {
        is_llamacpp: true,
        supports_enable_thinking: template_has_thinking || caps_preserve,
        supports_preserve_reasoning: caps_preserve || template_uses_reasoning_content,
        effort_ladder,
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

    /// 2026-12-03: `gpt-6.2-sol` on the ChatGPT subscription got the generic
    /// ladder — no `max`, `minimal` offered — because the version parser only
    /// knew `gpt-5`. GPT-6 is on the same scale.
    #[test]
    fn a_gpt6_id_reads_as_the_generation_it_is() {
        assert_eq!(openai_family_version("gpt-6.2-sol"), Some(6));
        assert_eq!(openai_family_version("gpt-6"), Some(6));
        assert_eq!(openai_family_version("openai/gpt-6.1-terra"), Some(6));
        assert_eq!(openai_family_version("gpt-5.2"), Some(2));
        assert_eq!(openai_family_version("gpt-5-codex"), None);
        assert_eq!(openai_family_version("gpt-60"), None);
        assert_eq!(openai_top_effort("gpt-6.2-sol"), "max");
        assert!(is_openai_reasoning_family("gpt-6.2-sol"));
        assert!(!is_openai_reasoning_family("gpt-4o"));
        assert!(openai_off_is_known("gpt-6.2-sol"));
    }

    /// The subscription's per-model defaults are a transcription, so they are
    /// pinned by value: `low` for the sol/terra/astra line, `medium` for the
    /// luna one — Codex's `default_reasoning_level` (`models-manager/models.json`).
    #[test]
    fn the_subscriptions_models_carry_codex_own_default_level() {
        for model in [
            "gpt-6.2-sol",
            "gpt-6.2-astra",
            "gpt-6-astra",
            "gpt-6.1-sol",
            "gpt-6.1-terra",
            "gpt-5.6-sol",
        ] {
            assert_eq!(chatgpt_default_effort(model), Some("low"), "{model}");
        }
        for model in ["gpt-6-sol", "gpt-6-luna", "gpt-5.6-terra", "gpt-5.6-luna"] {
            assert_eq!(chatgpt_default_effort(model), Some("medium"), "{model}");
        }

        // The id as it arrives: padded, in another case, or provider-qualified.
        assert_eq!(chatgpt_default_effort("  GPT-6.2-SOL "), Some("low"));
        assert_eq!(chatgpt_default_effort("chatgpt/gpt-6-luna"), Some("medium"));

        // Nobody described these, and `None` must stay `None`: a guessed level
        // is another provider's effort, which is the bug this table fixes.
        assert_eq!(chatgpt_default_effort("gpt-7-sol"), None);
        assert_eq!(chatgpt_default_effort("gpt-6.2"), None);
        assert_eq!(chatgpt_default_effort("gpt-5.6"), None);
        assert_eq!(chatgpt_default_effort(""), None);
    }

    /// The table is the one place these live: two rows for the same id would
    /// make the answer depend on the order they happen to be written in.
    #[test]
    fn no_model_is_listed_twice() {
        let mut seen: Vec<&str> = CHATGPT_DEFAULT_EFFORTS
            .iter()
            .map(|(model, _)| *model)
            .collect();
        let total = seen.len();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), total, "{:?}", CHATGPT_DEFAULT_EFFORTS);
        // And every level is a rung this ladder really has.
        for (model, effort) in CHATGPT_DEFAULT_EFFORTS {
            assert!(
                OPENAI_EFFORTS.contains(effort),
                "{model} runs at an unknown level {effort}"
            );
        }
    }

    /// The host turns a local provider's slots into its agent ceiling (lote 30),
    /// so the number has to come from `total_slots` and from nowhere else.
    #[test]
    fn the_slots_of_a_props_body_are_the_ones_it_announces() {
        assert_eq!(props_total_slots(r#"{"total_slots": 4}"#), Some(4));
        assert_eq!(props_total_slots(r#"{"total_slots": 1}"#), Some(1));
        // llama.cpp's own body carries more than the field.
        assert_eq!(
            props_total_slots(
                r#"{"chat_template":"{{ enable_thinking }}","default_generation_settings":{"n_ctx":8192},"total_slots":3}"#
            ),
            Some(3)
        );
        // A body without it is not a slot count: `n_ctx` is one slot's context,
        // not how many requests the server takes.
        assert_eq!(
            props_total_slots(r#"{"default_generation_settings":{"n_ctx":8192}}"#),
            None
        );
        assert_eq!(props_total_slots(r#"{"total_slots": 0}"#), None);
        assert_eq!(props_total_slots(r#"{"total_slots": "cuatro"}"#), None);
        assert_eq!(props_total_slots("no es json"), None);
        assert_eq!(props_total_slots(""), None);
    }

    fn caps_llamacpp() -> ReasoningCaps {
        ReasoningCaps {
            is_llamacpp: true,
            supports_enable_thinking: true,
            supports_preserve_reasoning: true,
            effort_ladder: Vec::new(),
        }
    }

    #[test]
    fn llamacpp_none_disables_thinking() {
        let mut body = json!({"model": "qwen"});
        apply_reasoning(
            &mut body,
            ReasoningStyle::Llamacpp,
            Some("none"),
            &caps_llamacpp(),
            Some(4096),
        );
        assert_eq!(
            body["chat_template_kwargs"]["enable_thinking"],
            json!(false)
        );
    }

    #[test]
    fn llamacpp_high_enables_thinking() {
        let mut body = json!({"model": "qwen"});
        apply_reasoning(
            &mut body,
            ReasoningStyle::Llamacpp,
            Some("high"),
            &caps_llamacpp(),
            Some(4096),
        );
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], json!(true));
    }

    #[test]
    fn llamacpp_unset_leaves_server_default() {
        // effort=None (unset) must NOT touch the body — leave the server/template
        // default untouched, so a container configured thinking-on stays on.
        let mut body = json!({"model": "qwen"});
        apply_reasoning(
            &mut body,
            ReasoningStyle::Llamacpp,
            None,
            &caps_llamacpp(),
            Some(4096),
        );
        assert!(body.get("chat_template_kwargs").is_none());
    }

    #[test]
    fn llamacpp_auto_leaves_server_default() {
        // "auto"/"default" are "let the server decide" — also no-touch.
        let mut body = json!({"model": "qwen"});
        apply_reasoning(
            &mut body,
            ReasoningStyle::Llamacpp,
            Some("auto"),
            &caps_llamacpp(),
            Some(4096),
        );
        assert!(body.get("chat_template_kwargs").is_none());
    }

    #[test]
    fn llamacpp_preserves_existing_kwargs() {
        let mut body = json!({"chat_template_kwargs": {"foo": "bar"}});
        apply_reasoning(
            &mut body,
            ReasoningStyle::Llamacpp,
            Some("low"),
            &caps_llamacpp(),
            Some(4096),
        );
        assert_eq!(body["chat_template_kwargs"]["foo"], json!("bar"));
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], json!(true));
    }

    /// Qwen4's card names four rungs — `off`, `low`, `high`, `xhigh` — and none
    /// of them is `medium`. They travel in `chat_template_kwargs.reasoning_effort`,
    /// which is the field its template reads: the generic on/off switch alone
    /// would collapse every level into the model's own default. Sent even when
    /// `/props` did not answer — a probe that fails must not take the ladder
    /// away, or every level above «Desactivado» becomes the same request.
    #[test]
    fn a_qwen4_model_takes_its_effort_in_chat_template_kwargs() {
        let mut body = json!({"model": "qwen4-35b-a3b"});
        apply_reasoning(
            &mut body,
            ReasoningStyle::Llamacpp,
            Some("high"),
            &ReasoningCaps::default(),
            Some(131_072),
        );
        assert_eq!(
            body["chat_template_kwargs"]["reasoning_effort"],
            json!("high")
        );
    }

    /// «Desactivado» is a rung of its own on this family and the template's word
    /// for it is `off`. Staying silent with the toggle off would leave the level
    /// at whatever the server was started with.
    #[test]
    fn a_qwen4_model_says_off_with_the_word_its_template_takes() {
        let mut body = json!({"model": "Qwen/Qwen4-27B"});
        apply_reasoning(
            &mut body,
            ReasoningStyle::Llamacpp,
            Some("none"),
            &ReasoningCaps::default(),
            None,
        );
        assert_eq!(
            body["chat_template_kwargs"]["reasoning_effort"],
            json!("off")
        );
    }

    /// A level left over from another model has to land on a rung this one
    /// really has: on Qwen4 a tier its template does not know is a failed
    /// request, not a level it ignores. On a tie the cheaper rung wins, as
    /// everywhere else in this file.
    #[test]
    fn a_leftover_level_lands_on_a_rung_qwen4_has() {
        let landed = |wanted: &str| {
            let mut body = json!({"model": "qwen4-35b-a3b"});
            apply_reasoning(
                &mut body,
                ReasoningStyle::Llamacpp,
                Some(wanted),
                &ReasoningCaps::default(),
                None,
            );
            body["chat_template_kwargs"]["reasoning_effort"].clone()
        };
        assert_eq!(landed("medium"), json!("low"), "no medium: the cheaper tie");
        assert_eq!(landed("minimal"), json!("low"));
        assert_eq!(
            landed("max"),
            json!("xhigh"),
            "its ceiling, not a word it rejects"
        );
        assert_eq!(landed("xhigh"), json!("xhigh"));
    }

    /// The family is read from the id and from nowhere else: another case, a
    /// provider prefix, and the bare family name are the same model; a
    /// neighbouring generation (`qwen3.8`, `qwen40`) is not.
    #[test]
    fn the_qwen4_family_is_read_from_the_id() {
        for model in ["qwen4-35b-a3b", "Qwen4-27B", "local/Qwen4-35B-A3B", "qwen4"] {
            assert!(is_qwen4_family(model), "{model} belongs to the family");
        }
        for model in [
            "qwen3.8-27b",
            "qwen40",
            "ornith-1.0-35b",
            "inkling-2-mini",
            "",
        ] {
            assert!(!is_qwen4_family(model), "{model} does not");
        }
    }

    /// The two budgets are separate fields, and only the thinking one belongs
    /// to the thinking phase. `reasoning_budget_tokens` is llama.cpp's own
    /// counter; the answer keeps `max_tokens`, which everything understands.
    #[test]
    fn a_qwen4_request_keeps_the_two_budgets_apart() {
        let mut body = json!({"model": "qwen4-35b-a3b"});
        apply_reasoning_budget(
            &mut body,
            ReasoningStyle::Llamacpp,
            "qwen4-35b-a3b",
            Some("high"),
            false,
        );
        assert_eq!(body["reasoning_budget_tokens"], json!(262_144));
        assert_eq!(body["max_tokens"], json!(131_072));

        // A caller that named its answer cap keeps it: titles and summaries
        // asked for a few hundred tokens.
        let mut named = json!({"model": "qwen4-35b-a3b", "max_tokens": 512});
        apply_reasoning_budget(
            &mut named,
            ReasoningStyle::Llamacpp,
            "qwen4-35b-a3b",
            Some("low"),
            true,
        );
        assert_eq!(named["max_tokens"], json!(512));
        assert_eq!(named["reasoning_budget_tokens"], json!(262_144));

        // Nothing to cap when it does not think.
        let mut off = json!({"model": "qwen4-35b-a3b"});
        apply_reasoning_budget(
            &mut off,
            ReasoningStyle::Llamacpp,
            "qwen4-35b-a3b",
            Some("none"),
            false,
        );
        assert!(off.get("reasoning_budget_tokens").is_none());
        assert_eq!(off["max_tokens"], json!(131_072));

        // And nobody else grows these keys.
        for model in ["inkling-2-mini", ""] {
            let mut other = json!({"model": model});
            apply_reasoning_budget(
                &mut other,
                ReasoningStyle::Llamacpp,
                model,
                Some("high"),
                false,
            );
            assert!(other.get("reasoning_budget_tokens").is_none(), "{model}");
            assert!(other.get("max_tokens").is_none(), "{model}");
        }

        // A hosted endpoint would refuse the field outright: never sent.
        let mut hosted = json!({"model": "qwen4-35b-a3b"});
        apply_reasoning_budget(
            &mut hosted,
            ReasoningStyle::OpenAi,
            "qwen4-35b-a3b",
            Some("high"),
            false,
        );
        assert!(hosted.get("reasoning_budget_tokens").is_none());
        assert!(hosted.get("max_tokens").is_none());
    }

    /// One family, two modes: Qwen4 samples at 1.0/0.95/20 while it thinks and
    /// at 0.7/0.8/20 with presence 1.5 once it answers without thinking. A model
    /// nobody described answers `None` and keeps the provider's numbers.
    #[test]
    fn the_card_samples_differently_in_each_mode() {
        let thinking = sampling_for_mode("qwen4-35b-a3b", true).expect("the card speaks");
        assert_eq!(thinking.temperature, Some(1.0));
        assert_eq!(thinking.top_p, Some(0.95));
        assert_eq!(thinking.top_k, Some(20));
        // Not the card's 0.0: a 5 % floor (06-12), see `QWEN4_MIN_P`.
        assert_eq!(thinking.min_p, Some(0.05));
        assert_eq!(thinking.presence_penalty, Some(0.0));

        let plain = sampling_for_mode("qwen4-35b-a3b", false).expect("the card speaks");
        assert_eq!(plain.temperature, Some(0.7));
        assert_eq!(plain.top_p, Some(0.8));
        assert_eq!(plain.top_k, Some(20));
        assert_eq!(plain.min_p, Some(0.05));
        assert_eq!(plain.presence_penalty, Some(1.5));

        // The two are not the same answer, which is the whole point.
        assert_ne!(thinking.temperature, plain.temperature);
        assert_ne!(thinking.presence_penalty, plain.presence_penalty);

        assert_eq!(sampling_for_mode("inkling-2-mini", true), None);
        assert_eq!(sampling_for_mode("inkling-2-mini", false), None);
        assert_eq!(sampling_for_mode("", false), None);
    }

    /// A model the table does not know keeps exactly the switch it had: one
    /// `enable_thinking` and no invented tier.
    #[test]
    fn a_model_the_table_does_not_know_keeps_its_toggle() {
        let mut body = json!({"model": "inkling-2-mini"});
        apply_reasoning(
            &mut body,
            ReasoningStyle::Llamacpp,
            Some("high"),
            &caps_llamacpp(),
            None,
        );
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], json!(true));
        assert!(body["chat_template_kwargs"]
            .get("reasoning_effort")
            .is_none());
    }

    fn caps_preserve(yes: bool) -> ReasoningCaps {
        ReasoningCaps {
            is_llamacpp: true,
            supports_enable_thinking: true,
            supports_preserve_reasoning: yes,
            effort_ladder: Vec::new(),
        }
    }

    #[test]
    fn plain_replay_off_never_travels() {
        // The toggle governs cost: off means no reasoning_content on ANY
        // format, local or remote.
        assert!(!plain_replay_allowed(
            false,
            ReasoningStyle::OpenAi,
            &ReasoningCaps::default(),
            ""
        ));
        assert!(!plain_replay_allowed(
            false,
            ReasoningStyle::Llamacpp,
            &caps_preserve(true),
            ""
        ));
    }

    #[test]
    fn plain_replay_on_openai_is_unconditional() {
        // OpenAI-compatible servers that do not know `reasoning_content`
        // ignore it — nothing to ask, nothing to gate.
        assert!(plain_replay_allowed(
            true,
            ReasoningStyle::OpenAi,
            &ReasoningCaps::default(),
            ""
        ));
    }

    #[test]
    fn plain_replay_on_llamacpp_asks_the_endpoint() {
        // The froggeric template advertises `supports_preserve_reasoning` in
        // /props; a template that does not ignores the field, so sending it
        // just re-pays the tokens (with zero KV-cache reuse, every token is
        // reprocessed on every turn). Asked, not guessed.
        assert!(plain_replay_allowed(
            true,
            ReasoningStyle::Llamacpp,
            &caps_preserve(true),
            ""
        ));
        assert!(!plain_replay_allowed(
            true,
            ReasoningStyle::Llamacpp,
            &caps_preserve(false),
            "inkling-2-mini"
        ));
        // ... and a model whose card says it keeps its thinking needs no
        // advertisement: the same silent `/props` no longer costs it the
        // round-trip, which is what `preserve_thinking` means.
        assert!(plain_replay_allowed(
            true,
            ReasoningStyle::Llamacpp,
            &caps_preserve(false),
            "qwen4-35b-a3b"
        ));
    }

    #[test]
    fn props_probe_reads_the_preserve_capability_separately() {
        // `supports_enable_thinking` is about the toggle; the preserve
        // round-trip is a separate capability the template must advertise.
        let caps = parse_props_caps(
            r#"{"chat_template_caps": {"supports_preserve_reasoning": true, "supports_tools": true}}"#,
        );
        assert!(caps.is_llamacpp);
        assert!(caps.supports_preserve_reasoning);

        let without = parse_props_caps(r#"{"chat_template_caps": {"supports_tools": true}}"#);
        assert!(without.is_llamacpp);
        assert!(!without.supports_preserve_reasoning);
    }

    #[test]
    fn llamacpp_noop_when_template_lacks_thinking() {
        // Model with no enable_thinking support: do nothing (no key added).
        let caps = ReasoningCaps {
            is_llamacpp: true,
            supports_enable_thinking: false,
            supports_preserve_reasoning: false,
            effort_ladder: Vec::new(),
        };
        let mut body = json!({"model": "x"});
        apply_reasoning(
            &mut body,
            ReasoningStyle::Llamacpp,
            Some("high"),
            &caps,
            Some(4096),
        );
        assert!(body.get("chat_template_kwargs").is_none());
    }

    #[test]
    fn openai_passes_effort_string() {
        let mut body = json!({"model": "gpt"});
        apply_reasoning(
            &mut body,
            ReasoningStyle::OpenAi,
            Some("medium"),
            &ReasoningCaps::default(),
            Some(4096),
        );
        assert_eq!(body["reasoning_effort"], json!("medium"));
    }

    #[test]
    fn unknown_openai_model_maps_abstract_max_to_high() {
        // Preserve the conservative ceiling for an unknown/legacy model.
        // GPT-5.6's literal `max` support is covered separately below.
        let mut body = json!({"model": "gpt"});
        apply_reasoning(
            &mut body,
            ReasoningStyle::OpenAi,
            Some("max"),
            &ReasoningCaps::default(),
            Some(4096),
        );
        assert_eq!(body["reasoning_effort"], json!("high"));
    }

    #[test]
    fn gpt_5_6_preserves_literal_max_effort() {
        for model in [
            "gpt-5.6",
            "gpt-5.6-sol",
            "gpt-5.6-terra",
            "gpt-5.6-luna",
            "openai/gpt-5.6-sol",
        ] {
            let mut body = json!({"model": model});
            apply_reasoning(
                &mut body,
                ReasoningStyle::OpenAi,
                Some("max"),
                &ReasoningCaps::default(),
                Some(4096),
            );
            assert_eq!(
                body["reasoning_effort"],
                json!("max"),
                "{model} must keep the GPT-5.6 max tier on the wire"
            );
        }
    }

    #[test]
    fn pre_5_6_openai_models_keep_their_existing_max_ceiling() {
        let mut gpt_52 = json!({"model": "gpt-5.2"});
        apply_reasoning(
            &mut gpt_52,
            ReasoningStyle::OpenAi,
            Some("max"),
            &ReasoningCaps::default(),
            Some(4096),
        );
        assert_eq!(gpt_52["reasoning_effort"], json!("xhigh"));

        let mut legacy = json!({"model": "gpt"});
        apply_reasoning(
            &mut legacy,
            ReasoningStyle::OpenAi,
            Some("max"),
            &ReasoningCaps::default(),
            Some(4096),
        );
        assert_eq!(legacy["reasoning_effort"], json!("high"));
    }

    fn turned_off(model: &str, caps: &ReasoningCaps) -> Value {
        let mut body = json!({"model": model, "reasoning_effort": "high"});
        apply_reasoning(
            &mut body,
            ReasoningStyle::OpenAi,
            Some("none"),
            caps,
            Some(4096),
        );
        body
    }

    /// Nobody has said this model takes the word: a stored "none" must not turn
    /// into a 400. A literal "none" got a real one from DeepSeek-v4.
    #[test]
    fn openai_none_sends_no_word_nobody_vouched_for() {
        let body = turned_off("some-model", &ReasoningCaps::default());
        assert!(body.get("reasoning_effort").is_none());
        assert!(body.get("thinking").is_none());
    }

    /// Mistral serves DeepSeek too, but its API refuses any field it does not
    /// know with a 422 (`extra_forbidden` on `body.thinking`). The DeepSeek way
    /// of saying "off" is DeepSeek's API's, not every host's.
    #[test]
    fn mistral_hosting_deepseek_gets_no_thinking_field() {
        let mut body = turned_off("deepseek-v4-1-flash-1017", &ReasoningCaps::default());
        assert!(
            body.get("thinking").is_some(),
            "precondition: the DeepSeek rule fired"
        );
        drop_fields_the_endpoint_rejects(&mut body, "https://api.mistral.ai/v1");
        assert!(body.get("thinking").is_none());

        let mut native = turned_off("deepseek-v4-pro", &ReasoningCaps::default());
        drop_fields_the_endpoint_rejects(&mut native, "https://api.deepseek.com/v1");
        assert_eq!(native["thinking"], json!({"type": "disabled"}));
    }

    /// The trace a Mistral reasoning model gives us rides back inside
    /// `message.content` as ThinkChunks, not as `reasoning_content`: that word
    /// is not in its schema, and this API refuses what it does not know. The
    /// request builder asks this before replaying a Plain trace.
    #[test]
    fn only_the_strict_hosts_refuse_the_plain_replay_field() {
        assert!(endpoint_rejects_unknown_fields("https://api.mistral.ai/v1"));
        assert!(!endpoint_rejects_unknown_fields(
            "https://api.deepseek.com/v1"
        ));
        assert!(!endpoint_rejects_unknown_fields("http://127.0.0.1:8080/v1"));
    }

    #[test]
    fn deepseek_is_turned_off_its_own_way() {
        let body = turned_off("deepseek-v4-pro", &ReasoningCaps::default());
        assert!(body.get("reasoning_effort").is_none());
        assert_eq!(body["thinking"], json!({"type": "disabled"}));
    }

    /// From 5.2 on, leaving the field out means the model's default, which
    /// thinks. Picking "off" and getting that was the bug.
    #[test]
    fn gpt5_says_none_out_loud() {
        let body = turned_off("gpt-5.6", &ReasoningCaps::default());
        assert_eq!(body["reasoning_effort"], json!("none"));
        let plain = turned_off("gpt-5", &ReasoningCaps::default());
        assert!(plain.get("reasoning_effort").is_none());
    }

    #[test]
    fn a_model_the_catalogue_vouches_for_gets_the_word() {
        let mut body = turned_off("some-model", &ReasoningCaps::default());
        say_none_if_catalogue_vouches(&mut body, ReasoningStyle::OpenAi, true);
        assert_eq!(body["reasoning_effort"], json!("none"));

        let mut unvouched = turned_off("some-model", &ReasoningCaps::default());
        say_none_if_catalogue_vouches(&mut unvouched, ReasoningStyle::OpenAi, false);
        assert!(unvouched.get("reasoning_effort").is_none());

        let mut deepseek = turned_off("deepseek-v4", &ReasoningCaps::default());
        say_none_if_catalogue_vouches(&mut deepseek, ReasoningStyle::OpenAi, true);
        assert!(deepseek.get("reasoning_effort").is_none());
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
        let caps = ReasoningCaps {
            is_llamacpp: true,
            supports_enable_thinking: true,
            supports_preserve_reasoning: true,
            effort_ladder: Vec::new(),
        };
        let style = style_for_openai_compat(&caps);
        let mut body = json!({"model": "qwen"});
        apply_reasoning(&mut body, style, Some("none"), &caps, Some(4096));
        // Local qwen: `none` must produce enable_thinking:false, NOT drop reasoning_effort.
        assert_eq!(
            body["chat_template_kwargs"]["enable_thinking"],
            json!(false)
        );
        assert!(body.get("reasoning_effort").is_none());
    }

    #[test]
    fn openai_compat_cloud_uses_reasoning_effort() {
        let caps = ReasoningCaps::default(); // not llama.cpp
        let style = style_for_openai_compat(&caps);
        let mut body = json!({"model": "gpt"});
        apply_reasoning(&mut body, style, Some("high"), &caps, Some(4096));
        assert_eq!(body["reasoning_effort"], json!("high"));
    }

    #[test]
    fn gemini_3_uses_named_levels_and_older_models_a_token_budget() {
        // Gemini 3 replaced the budget with levels; sending the wrong one for
        // the generation is rejected, so they are not interchangeable.
        let mut g3 = json!({"model": "gemini-3-pro"});
        apply_reasoning(
            &mut g3,
            ReasoningStyle::Gemini,
            Some("high"),
            &ReasoningCaps::default(),
            None,
        );
        let thinking = &g3["generationConfig"]["thinkingConfig"];
        assert_eq!(thinking["thinkingLevel"], json!("high"));
        assert!(thinking.get("thinkingBudget").is_none());
        // Same trap as Anthropic's `display`: without this the thinking is
        // billed and never returned.
        assert_eq!(thinking["includeThoughts"], json!(true));

        let mut g25 = json!({"model": "gemini-2.5-pro"});
        apply_reasoning(
            &mut g25,
            ReasoningStyle::Gemini,
            Some("max"),
            &ReasoningCaps::default(),
            None,
        );
        let older = &g25["generationConfig"]["thinkingConfig"];
        // 2.5-pro allows a higher ceiling than the rest; exceeding a model's
        // maximum is rejected.
        assert_eq!(older["thinkingBudget"], json!(32_768));
        assert!(older.get("thinkingLevel").is_none());
    }

    #[test]
    fn gemini_levels_clamp_to_what_the_variant_accepts() {
        // pro-image only accepts "high", so a request for "minimal" must land on
        // something valid rather than being sent as-is and rejected.
        assert_eq!(gemini_thinking_levels("gemini-3-pro-image"), &["high"]);
        let mut image = json!({"model": "gemini-3-pro-image"});
        apply_reasoning(
            &mut image,
            ReasoningStyle::Gemini,
            Some("minimal"),
            &ReasoningCaps::default(),
            None,
        );
        assert_eq!(
            image["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            json!("high")
        );

        // flash is the only variant with a "minimal" rung.
        assert!(gemini_thinking_levels("gemini-3-flash").contains(&"minimal"));
        assert!(!gemini_thinking_levels("gemini-3-pro").contains(&"minimal"));

        // Gemini has no rung above "high": xhigh and max land there.
        let mut pro = json!({"model": "gemini-3-pro"});
        apply_reasoning(
            &mut pro,
            ReasoningStyle::Gemini,
            Some("xhigh"),
            &ReasoningCaps::default(),
            None,
        );
        assert_eq!(
            pro["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            json!("high")
        );
    }

    #[test]
    fn gemini_none_removes_thinking_and_keeps_other_generation_config() {
        let mut body = json!({
            "model": "gemini-3-pro",
            "generationConfig": {"temperature": 0.4, "thinkingConfig": {"thinkingLevel": "high"}},
        });
        apply_reasoning(
            &mut body,
            ReasoningStyle::Gemini,
            Some("none"),
            &ReasoningCaps::default(),
            None,
        );
        assert!(body["generationConfig"].get("thinkingConfig").is_none());
        // Disabling thinking must not take the rest of the config with it.
        assert_eq!(body["generationConfig"]["temperature"], json!(0.4));
    }

    #[test]
    fn cache_control_marks_the_stable_prefix_only() {
        // Anthropic caches by exact prefix in render order (tools, system,
        // messages), so a breakpoint at the end of tools and of system covers
        // everything that stays identical between turns.
        let mut body = json!({
            "model": "claude-opus-5",
            "system": "you are terse",
            "tools": [{"name": "a"}, {"name": "b"}],
            "messages": [{"role": "user", "content": "hi"}],
        });
        apply_anthropic_cache_control(&mut body);

        // Only the LAST tool carries it: a breakpoint caches everything before it.
        assert!(body["tools"][0].get("cache_control").is_none());
        assert_eq!(body["tools"][1]["cache_control"]["type"], "ephemeral");

        // A bare string has nowhere to hang a breakpoint, so it is promoted.
        assert_eq!(body["system"][0]["type"], "text");
        assert_eq!(body["system"][0]["text"], "you are terse");
        assert_eq!(body["system"][0]["cache_control"]["type"], "ephemeral");

        // The conversation must stay uncached — it changes every turn, and a
        // breakpoint there would pay the write cost for nothing.
        assert!(body["messages"][0].get("cache_control").is_none());
    }

    #[test]
    fn cache_control_leaves_existing_breakpoints_and_empty_requests_alone() {
        // A caller that placed its own breakpoint keeps it: silently moving it
        // would change what gets cached without saying so.
        let mut explicit = json!({
            "system": [{"type": "text", "text": "a", "cache_control": {"type": "ephemeral"}}],
            "tools": [{"name": "t", "cache_control": {"type": "ephemeral"}}],
        });
        let before = explicit.clone();
        apply_anthropic_cache_control(&mut explicit);
        assert_eq!(explicit, before);

        // Nothing stable to cache: the request must come out untouched rather
        // than gaining an empty system block.
        let mut bare = json!({"model": "claude-opus-5", "messages": []});
        let untouched = bare.clone();
        apply_anthropic_cache_control(&mut bare);
        assert_eq!(bare, untouched);
    }

    #[test]
    fn claude_version_ignores_release_dates_and_reads_both_id_shapes() {
        assert_eq!(claude_version("claude-opus-5"), Some((5, 0)));
        assert_eq!(claude_version("claude-opus-4-8"), Some((4, 8)));
        assert_eq!(claude_version("claude-sonnet-4-6"), Some((4, 6)));
        assert_eq!(claude_version("claude-haiku-4-5"), Some((4, 5)));
        // Version-first ids.
        assert_eq!(claude_version("claude-4.7-opus"), Some((4, 7)));
        // A release date is not a minor version.
        assert_eq!(claude_version("claude-opus-4-20250514"), Some((4, 0)));
        assert_eq!(claude_version("gpt-5.6"), None);
    }

    #[test]
    fn modern_claude_gets_adaptive_thinking_not_a_token_budget() {
        // budget_tokens is rejected with a 400 from 4.7 on, so the legacy shape
        // doesn't degrade — it fails the whole request.
        for model in [
            "claude-opus-5",
            "claude-fable-5",
            "claude-opus-4-8",
            "claude-sonnet-4-6",
        ] {
            let mut body = json!({"model": model, "max_tokens": 64000});
            apply_reasoning(
                &mut body,
                ReasoningStyle::Anthropic,
                Some("high"),
                &ReasoningCaps::default(),
                Some(64000),
            );
            assert_eq!(body["thinking"]["type"], json!("adaptive"), "{model}");
            // Without display the thinking text comes back empty on the 5 family.
            assert_eq!(body["thinking"]["display"], json!("summarized"), "{model}");
            assert!(
                body["thinking"].get("budget_tokens").is_none(),
                "{model} must not carry budget_tokens"
            );
        }

        // Pre-4.6 keeps the budget shape it accepts.
        let mut older = json!({"model": "claude-haiku-4-5", "max_tokens": 64000});
        apply_reasoning(
            &mut older,
            ReasoningStyle::Anthropic,
            Some("high"),
            &ReasoningCaps::default(),
            Some(64000),
        );
        assert_eq!(older["thinking"]["type"], json!("enabled"));
        assert_eq!(older["thinking"]["budget_tokens"], json!(16000));
    }

    #[test]
    fn anthropic_disable_is_explicit_on_adaptive_models() {
        // Omitting `thinking` on an adaptive model does NOT disable it — that is
        // the on-by-default. Turning it off has to be said out loud, and without
        // an effort level, since `disabled` only holds at "high" or lower.
        let mut opus = json!({
            "model": "claude-opus-5",
            "thinking": {"type": "adaptive"},
            "output_config": {"effort": "max"},
        });
        apply_reasoning(
            &mut opus,
            ReasoningStyle::Anthropic,
            Some("none"),
            &ReasoningCaps::default(),
            Some(64000),
        );
        assert_eq!(opus["thinking"], json!({"type": "disabled"}));
        assert!(
            opus["output_config"].get("effort").is_none(),
            "a stale max effort would contradict disabled and 400"
        );

        // Fable 5 always thinks and rejects the explicit form, so there the
        // omission is the whole answer.
        let mut fable = json!({"model": "claude-fable-5", "thinking": {"type": "adaptive"}});
        apply_reasoning(
            &mut fable,
            ReasoningStyle::Anthropic,
            Some("none"),
            &ReasoningCaps::default(),
            Some(64000),
        );
        assert!(fable.get("thinking").is_none());

        // Pre-adaptive models keep the old meaning: absence is off.
        let mut older = json!({"model": "claude-sonnet-4", "thinking": {"type": "enabled"}});
        apply_reasoning(
            &mut older,
            ReasoningStyle::Anthropic,
            Some("none"),
            &ReasoningCaps::default(),
            Some(64000),
        );
        assert!(older.get("thinking").is_none());
    }

    #[test]
    fn anthropic_adaptive_carries_the_effort_level() {
        // Adaptive decides *whether* to think; the level says how hard. Dropping
        // it made "low" and "max" behave identically.
        let mut body = json!({"model": "claude-opus-5", "max_tokens": 64000});
        apply_reasoning(
            &mut body,
            ReasoningStyle::Anthropic,
            Some("max"),
            &ReasoningCaps::default(),
            Some(64000),
        );
        assert_eq!(body["thinking"]["type"], json!("adaptive"));
        assert_eq!(body["output_config"]["effort"], json!("max"));

        // Anthropic has no "minimal" rung; it lands on the nearest real one.
        let mut minimal = json!({"model": "claude-opus-5"});
        apply_reasoning(
            &mut minimal,
            ReasoningStyle::Anthropic,
            Some("minimal"),
            &ReasoningCaps::default(),
            Some(64000),
        );
        assert_eq!(minimal["output_config"]["effort"], json!("low"));
    }

    #[test]
    fn anthropic_high_uses_16000_budget() {
        let mut body = json!({"model": "claude-sonnet-4", "max_tokens": 64000});
        apply_reasoning(
            &mut body,
            ReasoningStyle::Anthropic,
            Some("high"),
            &ReasoningCaps::default(),
            Some(64000),
        );
        assert_eq!(body["thinking"]["type"], json!("enabled"));
        assert_eq!(body["thinking"]["budget_tokens"], json!(16000));
    }

    #[test]
    fn anthropic_max_uses_31999_budget() {
        let mut body = json!({"model": "claude-opus-4", "max_tokens": 64000});
        apply_reasoning(
            &mut body,
            ReasoningStyle::Anthropic,
            Some("max"),
            &ReasoningCaps::default(),
            Some(64000),
        );
        assert_eq!(body["thinking"]["budget_tokens"], json!(31999));
    }

    #[test]
    fn anthropic_low_and_medium_map_to_high_anchor() {
        for level in ["minimal", "low", "medium", "high"] {
            let mut body = json!({"model": "claude-sonnet-4"});
            apply_reasoning(
                &mut body,
                ReasoningStyle::Anthropic,
                Some(level),
                &ReasoningCaps::default(),
                Some(64000),
            );
            assert_eq!(
                body["thinking"]["budget_tokens"],
                json!(16000),
                "level {level}"
            );
        }
    }

    #[test]
    fn anthropic_none_removes_thinking() {
        let mut body = json!({"model": "claude-sonnet-4", "thinking": {"type": "enabled", "budget_tokens": 16000}});
        apply_reasoning(
            &mut body,
            ReasoningStyle::Anthropic,
            Some("none"),
            &ReasoningCaps::default(),
            Some(64000),
        );
        assert!(body.get("thinking").is_none());
    }

    #[test]
    fn anthropic_budget_clamped_below_max_tokens() {
        // max_tokens 8000 → budget must be < 8000, so 31999 clamps to 7999.
        let mut body = json!({"model": "claude-opus-4"});
        apply_reasoning(
            &mut body,
            ReasoningStyle::Anthropic,
            Some("max"),
            &ReasoningCaps::default(),
            Some(8000),
        );
        assert_eq!(body["thinking"]["budget_tokens"], json!(7999));
    }

    #[test]
    fn anthropic_disabled_when_max_tokens_too_small() {
        // max_tokens 1024 → max_tokens-1 = 1023 < 1024 minimum → cannot enable.
        let mut body = json!({"model": "claude-sonnet-4"});
        apply_reasoning(
            &mut body,
            ReasoningStyle::Anthropic,
            Some("high"),
            &ReasoningCaps::default(),
            Some(1024),
        );
        assert!(body.get("thinking").is_none());
    }

    #[test]
    fn anthropic_budget_helper_values() {
        assert_eq!(anthropic_budget_tokens("high", Some(64000)), Some(16000));
        assert_eq!(anthropic_budget_tokens("max", Some(64000)), Some(31999));
        assert_eq!(anthropic_budget_tokens("max", Some(8000)), Some(7999));
        assert_eq!(anthropic_budget_tokens("high", Some(1024)), None);
        // No declared output cap → anchor as-is, nothing to clamp against.
        assert_eq!(anthropic_budget_tokens("high", None), Some(16000));
        assert_eq!(anthropic_budget_tokens("max", None), Some(31999));
    }

    #[test]
    fn anthropic_request_value_gets_thinking_injected() {
        // Simulates the client: serialize a request-like value, then translate.
        let mut body = json!({
            "model": "claude-opus-4",
            "max_tokens": 32000,
            "messages": [],
            "temperature": 0.7,
            "stream": true
        });
        apply_reasoning(
            &mut body,
            ReasoningStyle::Anthropic,
            Some("high"),
            &ReasoningCaps::default(),
            Some(32000),
        );
        // Original fields preserved + thinking added.
        assert_eq!(body["model"], json!("claude-opus-4"));
        assert_eq!(body["stream"], json!(true));
        assert_eq!(body["thinking"]["budget_tokens"], json!(16000));
    }

    #[test]
    fn a_template_with_a_real_ladder_gets_the_tier_sent() {
        // Qwen3.8-27B: its template takes `reasoning_effort`, so every level
        // above "off" used to collapse into the model's own default — which is
        // `xhigh`, the most expensive one. Choosing "medium" quietly bought the
        // most thinking available.
        let caps = ReasoningCaps {
            is_llamacpp: true,
            supports_enable_thinking: true,
            supports_preserve_reasoning: true,
            effort_ladder: vec!["low".into(), "medium".into(), "xhigh".into()],
        };
        let mut body = serde_json::json!({});
        apply_reasoning(
            &mut body,
            ReasoningStyle::Llamacpp,
            Some("medium"),
            &caps,
            None,
        );
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], true);
        assert_eq!(body["chat_template_kwargs"]["reasoning_effort"], "medium");
    }

    #[test]
    fn a_template_with_only_a_toggle_gets_no_tier() {
        // The regression guard: older local models have on/off and nothing
        // else, and sending a tier they cannot read is noise.
        let caps = ReasoningCaps {
            is_llamacpp: true,
            supports_enable_thinking: true,
            supports_preserve_reasoning: false,
            effort_ladder: Vec::new(),
        };
        let mut body = serde_json::json!({});
        apply_reasoning(
            &mut body,
            ReasoningStyle::Llamacpp,
            Some("medium"),
            &caps,
            None,
        );
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], true);
        assert!(body["chat_template_kwargs"]
            .get("reasoning_effort")
            .is_none());
    }

    #[test]
    fn turning_thinking_off_never_carries_a_tier() {
        let caps = ReasoningCaps {
            is_llamacpp: true,
            supports_enable_thinking: true,
            supports_preserve_reasoning: true,
            effort_ladder: vec!["low".into(), "medium".into(), "xhigh".into()],
        };
        let mut body = serde_json::json!({});
        apply_reasoning(
            &mut body,
            ReasoningStyle::Llamacpp,
            Some("none"),
            &caps,
            None,
        );
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false);
        assert!(body["chat_template_kwargs"]
            .get("reasoning_effort")
            .is_none());
    }

    #[test]
    fn a_template_that_uses_reasoning_content_counts_even_unadvertised() {
        // Qwen3.8-27B, live on the MI50 on 2026-08-18: `/props` carries no caps
        // object whatsoever, yet its built-in template handles
        // reasoning_content, enable_thinking and reasoning_effort. Asking only
        // the advertisement turned the round-trip off for a model that supports
        // every part of it.
        let props = r#"{"chat_template": "{%- if message.reasoning_content %}<think>{{ message.reasoning_content }}</think>{%- endif %}"}"#;
        let caps = parse_props_caps(props);
        assert!(caps.is_llamacpp);
        assert!(
            caps.supports_preserve_reasoning,
            "the template consumes the field, so sending it is not wasted"
        );
        assert!(plain_replay_allowed(
            true,
            ReasoningStyle::Llamacpp,
            &caps,
            ""
        ));
    }

    #[test]
    fn a_template_with_no_mention_of_reasoning_still_blocks_the_replay() {
        // The guard that matters: on a template that ignores the field, sending
        // it pays the tokens again for nothing — and the MI50 re-processes the
        // whole prompt every turn, so those tokens are not free.
        let props = r#"{"chat_template": "{{ message.content }}"}"#;
        let caps = parse_props_caps(props);
        assert!(caps.is_llamacpp);
        assert!(!caps.supports_preserve_reasoning);
        assert!(!plain_replay_allowed(
            true,
            ReasoningStyle::Llamacpp,
            &caps,
            ""
        ));
    }

    #[test]
    fn the_ladder_is_read_from_the_templates_own_guard() {
        // The real shape, taken from Qwen3.8-27B on the MI50: the template
        // validates the tier and raises on anything outside its list, so this
        // is not decoration — it is the set we are allowed to send.
        let props = r#"{"chat_template": "{%- if reasoning_effort not in ('xhigh', 'medium', 'low') %}{{ raise_exception('bad ' ~ reasoning_effort ~ '. Supported types are xhigh (default), medium, and low.') }}{%- endif %}"}"#;
        let caps = parse_props_caps(props);
        assert_eq!(
            caps.effort_ladder,
            vec!["low", "medium", "xhigh"],
            "cheapest first, whatever order the template wrote them in"
        );
        assert!(caps.supports_reasoning_effort());
    }

    /// Inkling 2 Mini on the MI50 (29-11): its template checks the tier against
    /// a dict (`key not in effort_map`), so there is no list to read in it, but
    /// llama.cpp itself announces the levels in `chat_template_caps`. That
    /// announcement is the server answering, so it wins over reading the
    /// template, and a level it rejects is left out.
    #[test]
    fn the_ladder_the_server_announces_beats_the_template() {
        let props = r#"{"chat_template": "{%- if key not in effort_map -%}{{ raise_exception('x') }}{%- endif -%}",
            "chat_template_caps": {"supports_reasoning_effort": true,
                "reasoning_effort_levels": ["none", "minimal", "low", "medium", "high", "max"],
                "reasoning_effort_rejected": ["minimal"]}}"#;
        let caps = parse_props_caps(props);
        // "none" is the off switch, not a rung: callers add it in front.
        assert_eq!(caps.effort_ladder, vec!["low", "medium", "high", "max"]);
        assert!(caps.supports_reasoning_effort());
    }

    #[test]
    fn a_template_that_takes_an_effort_without_listing_one_offers_no_tiers() {
        // We can see it reads the field but not which words it accepts. Naming
        // one ourselves is how a request comes back a template error, so the
        // honest answer is on/off.
        let props = r#"{"chat_template": "{{ reasoning_effort }}{{ enable_thinking }}"}"#;
        let caps = parse_props_caps(props);
        assert!(caps.supports_enable_thinking);
        assert!(!caps.supports_reasoning_effort());
    }

    #[test]
    fn a_tier_this_model_lacks_lands_on_its_nearest_rung() {
        // A session keeps its effort across a provider switch, so "high" — real
        // on OpenAI, absent from this ladder — arrives here. Sent verbatim it
        // fails the request outright, so it lands on the neighbour instead.
        let caps = ReasoningCaps {
            is_llamacpp: true,
            supports_enable_thinking: true,
            supports_preserve_reasoning: true,
            effort_ladder: vec!["low".into(), "medium".into(), "xhigh".into()],
        };
        let mut body = serde_json::json!({});
        apply_reasoning(
            &mut body,
            ReasoningStyle::Llamacpp,
            Some("high"),
            &caps,
            None,
        );
        assert_eq!(
            body["chat_template_kwargs"]["reasoning_effort"], "medium",
            "`high` ties between medium and xhigh; the tie goes to the cheaper one"
        );

        let mut body = serde_json::json!({});
        apply_reasoning(
            &mut body,
            ReasoningStyle::Llamacpp,
            Some("minimal"),
            &caps,
            None,
        );
        assert_eq!(body["chat_template_kwargs"]["reasoning_effort"], "low");
    }

    #[test]
    fn on_turns_thinking_on_without_naming_a_tier() {
        // The gap this closes: "auto" sends nothing, so on a container started
        // with thinking off there was no way to ask for it back — only to
        // confirm it off. "on" is that missing answer, and it is not a tier.
        let caps = ReasoningCaps {
            is_llamacpp: true,
            supports_enable_thinking: true,
            supports_preserve_reasoning: false,
            effort_ladder: Vec::new(),
        };
        let mut body = serde_json::json!({});
        apply_reasoning(&mut body, ReasoningStyle::Llamacpp, Some("on"), &caps, None);
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], true);
        assert!(body["chat_template_kwargs"]
            .get("reasoning_effort")
            .is_none());
    }
}
