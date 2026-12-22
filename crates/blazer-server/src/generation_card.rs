//! `POST /api/generation/card`: what the web chat shows before it pays.
//!
//! Generating an image or a video costs money, so it asks ALWAYS — every
//! surface, every mode (`auto` and YOLO included). The TUI renders that
//! question from `blazer-common` in-process (`app_generation_approval.rs`);
//! the web has no such link, so this route is the missing half: the same
//! proposal, the same catalog and the same price, said in JSON.
//!
//! The card sends back the *edit*, and the server answers with `payload` — the
//! exact call the tool will run. One implementation of «what the edited call
//! is» (`GenerationProposal::to_args`), used to price it and to build it, so
//! the two can never disagree.
//!
//! Nothing here spends anything: pricing reads fal's published rate. The call
//! only runs after the person answers the approval.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::{extract::State, http::StatusCode, response::IntoResponse, Json};
use blazer_common::generation::{
    keys::{provider_key_on, KeySurface},
    pricing::{self, cached_fal_price},
    proposal::{slot_arg_name, GenerationProposal, ResolvedChoice},
    GenerationCatalog, GenerationKind, GenerationOperation, GenerationProvider,
    GenerationTiersConfig,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::AppState;

/// The web chat's card cannot ask for more than the TUI's, and the number is
/// the TUI's too (`cycle_count` clamps 1..4): one place decides it.
const COUNT_MAX: u32 = 4;

/// How long a card waits for fal before answering «still fetching». The fields
/// are what the person is looking at, so a slow price must not hold them back;
/// the answer lands in `pricing`'s cache either way and the card asks again.
const PRICE_WAIT: Duration = Duration::from_millis(2500);

/// A failed price ask is remembered this long, so a card that redraws on every
/// keystroke does not hammer fal with a request that cannot work.
const FAILURE_TTL: Duration = Duration::from_secs(60);

/// And an answered one this long. Same six hours as `pricing`'s own cache: a
/// rate that comes back empty is as reusable as one that comes back with a
/// figure, and asking again per keystroke would be the same waste.
const RATE_TTL: Duration = Duration::from_secs(6 * 3600);

#[derive(Debug, Deserialize)]
pub(crate) struct CardRequest {
    tool: String,
    args: Value,
}

fn kind_of(tool: &str) -> Option<GenerationKind> {
    match tool {
        "generate_image" => Some(GenerationKind::Image),
        "generate_video" => Some(GenerationKind::Video),
        _ => None,
    }
}

fn effort_key(kind: GenerationKind) -> &'static str {
    match kind {
        GenerationKind::Image => "quality",
        GenerationKind::Video => "resolution",
    }
}

/// The call as a person sees it, plus the model resolved the way the tool will
/// resolve it.
fn prepare(
    tool: &str,
    args: &Value,
    tiers: &GenerationTiersConfig,
    catalog: &GenerationCatalog,
) -> Result<(GenerationProposal, ResolvedChoice), String> {
    let kind = kind_of(tool).ok_or_else(|| format!("{tool} is not a generation tool"))?;
    let mut proposal = GenerationProposal::from_args(kind, args)?;
    let resolved = proposal.resolve(tiers, catalog)?;
    // A switch the chosen model does not declare would ride in the call and be
    // refused by it. The TUI drops them when the model changes; here the model
    // may have changed in the browser, so the same rule runs on every card.
    proposal.keep_only_options(&proposal.extra_options(&resolved));
    Ok((proposal, resolved))
}

/// The card, in JSON, with whatever the price cache can answer right now.
pub(crate) fn card_view(
    tool: &str,
    proposal: &GenerationProposal,
    resolved: &ResolvedChoice,
    tiers: &GenerationTiersConfig,
    catalog: &GenerationCatalog,
) -> Value {
    let values = proposal.option_values(resolved);
    let models: Vec<Value> = proposal
        .model_choices(tiers, catalog)
        .into_iter()
        .map(|choice| {
            json!({
                "value": choice.value,
                "label": choice.label,
                "enabled": choice.enabled,
            })
        })
        .collect();
    // What the chosen endpoint has no field for: the card warns before the
    // person approves, because it would be dropped and paid for all the same.
    let dropped: Vec<Value> =
        blazer_common::generation::fal_input::dropped_slots(&resolved.endpoint, &proposal.inputs)
            .into_iter()
            .map(|(slot, count)| {
                json!({
                    "slot": slot_arg_name(slot),
                    "count": count,
                })
            })
            .collect();
    json!({
        "kind": proposal.kind.as_str(),
        "tool": tool,
        // The operation that will really run: the inferred one, or the one it
        // moved to so no input is dropped.
        "operation": resolved.operation.id_str(),
        "description": proposal
            .extras
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default(),
        "prompt": proposal.prompt,
        "output_path": proposal.output_path,
        "model": proposal.model,
        "effort_key": effort_key(proposal.kind),
        "effort": proposal.effort,
        "aspect_ratio": proposal.aspect_ratio,
        "duration": proposal.duration_secs,
        "count": proposal.count,
        "count_max": COUNT_MAX,
        "models": models,
        "efforts": values.efforts,
        "aspects": values.aspect_ratios,
        "durations": values.durations,
        "resolved": {
            "display_name": resolved.display_name,
            "provider": resolved.provider.as_str(),
            "endpoint": resolved.endpoint,
            "tier_label": resolved.tier_label,
            "default_effort": resolved.default_effort,
        },
        // Whether stopping the turn would stop this generation. The card says
        // so before the money is spent: a provider that cannot cancel keeps
        // working and bills in full.
        "can_cancel": resolved.provider.can_cancel(),
        "warnings": proposal.warnings(resolved),
        "dropped": dropped,
        // What the tool runs if the person says yes. The card echoes this back
        // untouched: it is not a suggestion, it is the call.
        "payload": proposal.to_args(),
    })
}

/// The figure the card can show from what is already known. `None` means the
/// rate is not here yet (or the provider does not publish one): the caller
/// asks fal and fills the answer in.
fn known_price(proposal: &GenerationProposal, resolved: &ResolvedChoice) -> Option<Value> {
    if resolved.provider != GenerationProvider::Fal {
        return Some(json!({ "state": "not_published" }));
    }
    if let Some(cost) = proposal.estimate(resolved) {
        return Some(json!({
            "state": "estimated",
            "cost": serde_json::to_value(&cost).unwrap_or(Value::Null),
        }));
    }
    // The family's own page says what it knows: a table without a figure for
    // this quality is not the same as «no price at all». The closest published
    // figure at or below the asked quality travels as a floor the card can
    // show as «from» — never as the price.
    if let Some(page) = proposal.price_page_estimate(resolved) {
        if page.usd_per_image.is_none() {
            return Some(json!({
                "state": "unknown_quality",
                "detail": serde_json::to_value(&page).unwrap_or(Value::Null),
                "floor_usd": proposal.known_floor(resolved),
            }));
        }
    }
    None
}

/// Endpoints this operation could be priced at, as the TUI warms them when the
/// card opens: every family that can do the operation, plus the one resolved.
fn endpoints_to_price(
    kind: GenerationKind,
    operation: GenerationOperation,
    resolved: &ResolvedChoice,
    catalog: &GenerationCatalog,
) -> Vec<String> {
    let mut endpoints: Vec<String> = catalog
        .families_for(kind)
        .filter(|family| family.provider == GenerationProvider::Fal)
        .filter_map(|family| family.endpoints.get(&operation).cloned())
        .collect();
    if resolved.provider == GenerationProvider::Fal && !endpoints.contains(&resolved.endpoint) {
        endpoints.push(resolved.endpoint.clone());
    }
    endpoints
}

/// When each endpoint's rate was asked for in this process, and what fal
/// answered when it failed. One server process serves many cards; fal
/// publishes a rate once every six hours, so asking again is waste — and so is
/// asking again for an endpoint fal had no figure for.
static ASKED: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);
static FAILED: Mutex<Option<HashMap<String, (Instant, String)>>> = Mutex::new(None);

fn with<T, R>(lock: &Mutex<Option<T>>, f: impl FnOnce(&mut T) -> R) -> R
where
    T: Default,
{
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let value = guard.get_or_insert_with(T::default);
    f(value)
}

fn remember_failure(endpoint: &str, why: &str) {
    with(&FAILED, |failed| {
        failed.insert(endpoint.to_string(), (Instant::now(), why.to_string()));
    });
}

fn recent_failure(endpoint: &str) -> Option<String> {
    with(&FAILED, |failed| {
        failed
            .get(endpoint)
            .filter(|(at, _)| at.elapsed() < FAILURE_TTL)
            .map(|(_, why)| why.clone())
    })
}

fn remember_asked(endpoint: &str) {
    with(&ASKED, |asked| {
        asked.insert(endpoint.to_string(), Instant::now());
    });
}

fn asked_recently(endpoint: &str) -> bool {
    with(&ASKED, |asked| {
        asked
            .get(endpoint)
            .is_some_and(|at| at.elapsed() < RATE_TTL)
    })
}

/// Price a call: the cached rate first, then one ask per endpoint per process.
/// Returns the JSON the card reads under `price`.
async fn priced(
    proposal: &GenerationProposal,
    resolved: &ResolvedChoice,
    catalog: &GenerationCatalog,
) -> Value {
    if let Some(known) = known_price(proposal, resolved) {
        return known;
    }
    if resolved.provider != GenerationProvider::Fal {
        return json!({ "state": "not_published" });
    }
    let Ok(key) = provider_key_on(&GenerationProvider::Fal, KeySurface::Server) else {
        // The tool cannot run either (its preflight refuses before the card
        // would be shown), so say what is missing instead of a price.
        return json!({ "state": "no_key" });
    };
    let mut missing: Vec<String> = Vec::new();
    for endpoint in endpoints_to_price(proposal.kind, resolved.operation, resolved, catalog) {
        if cached_fal_price(&endpoint).is_some() {
            continue;
        }
        if let Some(why) = recent_failure(&endpoint) {
            return json!({ "state": "failed", "why": why });
        }
        // Asked and answered without a figure for this model: fal publishes
        // none, and asking again would only say the same.
        if asked_recently(&endpoint) {
            return json!({ "state": "no_rate" });
        }
        missing.push(endpoint);
    }
    if missing.is_empty() {
        // Every rate is here and none of them says what this call will cost.
        return json!({ "state": "no_rate" });
    }
    match pricing::fetch_fal_prices(&key, &missing, fal_base().as_deref()).await {
        Ok(_) => {
            for endpoint in &missing {
                remember_asked(endpoint);
            }
        }
        Err(why) => {
            for endpoint in &missing {
                remember_failure(endpoint, &why);
            }
            return json!({ "state": "failed", "why": why });
        }
    }
    known_price(proposal, resolved)
        .or_else(|| {
            proposal.price_page_estimate(resolved).map(|page| {
                json!({
                    "state": "unknown_quality",
                    "detail": serde_json::to_value(&page).unwrap_or(Value::Null),
                    "floor_usd": proposal.known_floor(resolved),
                })
            })
        })
        .unwrap_or_else(|| json!({ "state": "no_rate" }))
}

fn fal_base() -> Option<String> {
    std::env::var("BLAZER_FAL_PRICING_URL").ok()
}

/// `POST /api/generation/card`: the fields, the models, the price and the call
/// the tool will run, for a `generate_image` / `generate_video` the agent
/// proposed (or the person has since edited).
pub(crate) async fn generation_card_handler(
    State(_state): State<std::sync::Arc<AppState>>,
    Json(request): Json<CardRequest>,
) -> impl IntoResponse {
    let tiers = GenerationTiersConfig::load();
    let catalog = GenerationCatalog::load();
    let prepared = prepare(&request.tool, &request.args, &tiers, &catalog);
    let (proposal, resolved) = match prepared {
        Ok(prepared) => prepared,
        Err(reason) => return (StatusCode::BAD_REQUEST, Json(json!({ "error": reason }))),
    };
    let price = match tokio::time::timeout(PRICE_WAIT, priced(&proposal, &resolved, &catalog)).await
    {
        Ok(price) => price,
        Err(_) => json!({ "state": "fetching" }),
    };
    let mut view = card_view(&request.tool, &proposal, &resolved, &tiers, &catalog);
    view["price"] = price;
    (StatusCode::OK, Json(view))
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::generation::pricing::{
        forget_fal_prices, parse_fal_pricing, seed_fal_prices_for_tests, TEST_LOCK,
    };

    fn catalog() -> GenerationCatalog {
        GenerationCatalog::baked()
    }

    fn prepare_call(tool: &str, args: &Value) -> (GenerationProposal, ResolvedChoice) {
        prepare(tool, args, &GenerationTiersConfig::default(), &catalog()).expect("a card")
    }

    fn image_call() -> Value {
        json!({
            "prompt": "an aurora over a lake",
            "output_path": "scratch/aurora.png",
            "model": "ember",
            "aspect_ratio": "16:9",
            "negative_prompt": "text, watermark",
            "seed": 7,
            "description": "Una aurora para la portada."
        })
    }

    /// The whole point of the card: what the person left is what runs, and what
    /// they did not touch survives. The browser sends its edits as the call's
    /// arguments, so that is how this is driven.
    #[test]
    fn the_card_hands_back_the_edited_call_and_nothing_else() {
        let proposal = prepare_call("generate_image", &image_call()).0;
        assert_eq!(proposal.to_args()["prompt"], json!("an aurora over a lake"));

        // The person changes the prompt, the model, the quality and the count.
        let mut edited = image_call();
        edited["prompt"] = json!("a calmer aurora");
        edited["model"] = json!("sunburst");
        edited["quality"] = json!("high");
        edited["count"] = json!(2);
        let (proposal, resolved) = prepare_call("generate_image", &edited);
        let view = card_view(
            "generate_image",
            &proposal,
            &resolved,
            &GenerationTiersConfig::default(),
            &catalog(),
        );
        let payload = &view["payload"];
        assert_eq!(payload["prompt"], json!("a calmer aurora"));
        assert_eq!(payload["model"], json!("sunburst"));
        assert_eq!(payload["quality"], json!("high"));
        assert_eq!(payload["count"], json!(2));
        assert_eq!(
            payload["negative_prompt"],
            json!("text, watermark"),
            "an untouched argument still rides along: {payload}"
        );
        assert_eq!(payload["seed"], json!(7));
        assert_eq!(
            payload["description"],
            json!("Una aurora para la portada."),
            "the reason it gave travels with the call"
        );
        // And the card shows what it is about to do.
        assert_eq!(view["effort_key"], json!("quality"));
        assert_eq!(
            view["efforts"],
            json!(["auto", "low", "medium", "high", "xhigh", "max"]),
            "GPT Image's own qualities, as the model declares them"
        );
        assert!(view["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["value"] == json!("sunburst")));
    }

    /// A video names its effort `resolution`, and only a video has a duration.
    #[test]
    fn a_video_card_offers_resolution_and_duration() {
        let call = json!({
            "prompt": "a boat at dusk",
            "output_path": "scratch/boat.mp4",
            "model": "seedance",
        });
        let (proposal, resolved) = prepare_call("generate_video", &call);
        let view = card_view(
            "generate_video",
            &proposal,
            &resolved,
            &GenerationTiersConfig::default(),
            &catalog(),
        );
        assert_eq!(view["kind"], json!("video"));
        assert_eq!(view["effort_key"], json!("resolution"));
        assert_eq!(
            view["efforts"],
            json!(["480p", "720p", "1080p", "4k"]),
            "the resolution is the effort of a video"
        );
        assert!(
            view["durations"].as_array().unwrap().contains(&json!("5")),
            "a video lets the person pick how long: {}",
            view["durations"]
        );
        assert_eq!(view["count_max"], json!(COUNT_MAX));
    }

    /// A call that continues a clip resolves to the continue endpoint, and the
    /// clip travels in the payload the card hands back.
    #[test]
    fn a_call_to_continue_a_video_resolves_to_the_continue_endpoint() {
        let call = json!({
            "prompt": "the red panda climbs down the branch",
            "output_path": "scratch/panda-2.mp4",
            "model": "muse",
            "continue_from": "scratch/panda.mp4",
        });
        let (proposal, resolved) = prepare_call("generate_video", &call);
        assert_eq!(proposal.operation.id_str(), "continue");
        assert_eq!(resolved.endpoint, "meta/muse-video-2/continue-video");
        let view = card_view(
            "generate_video",
            &proposal,
            &resolved,
            &GenerationTiersConfig::default(),
            &catalog(),
        );
        assert_eq!(view["operation"], json!("continue"));
        assert_eq!(
            view["payload"]["continue_from"],
            json!("scratch/panda.mp4"),
            "the clip rides in the call the tool will run: {view}"
        );
    }

    /// A switch the chosen model declares travels in the call, and the one it
    /// does not declare never reaches the provider.
    #[test]
    fn a_switch_the_model_takes_stays_and_a_stale_one_is_dropped() {
        let call = json!({
            "prompt": "a boat at dusk",
            "output_path": "scratch/boat.mp4",
            "model": "wan",
            "model_options": { "enable_thinking": true, "generate_audio": true },
        });
        let (proposal, resolved) = prepare_call("generate_video", &call);
        let view = card_view(
            "generate_video",
            &proposal,
            &resolved,
            &GenerationTiersConfig::default(),
            &catalog(),
        );
        assert_eq!(
            view["payload"]["model_options"]["enable_thinking"],
            json!(true),
            "a switch Wan takes stays in the call: {}",
            view["payload"]
        );
        assert_eq!(
            view["payload"]["model_options"]["generate_audio"],
            Value::Null,
            "Wan has no `generate_audio` (Seedance does), so the call must not carry it: {}",
            view["payload"]
        );
    }

    /// The price, from fal's published rate — no rate, no number.
    #[test]
    fn the_card_says_what_one_image_will_cost_and_says_nothing_without_a_rate() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        forget_fal_prices();
        let (proposal, resolved) = prepare_call("generate_image", &image_call());
        assert_eq!(
            known_price(&proposal, &resolved),
            None,
            "nothing fetched yet: the card must not invent a figure"
        );
        let rate = parse_fal_pricing(&json!({"prices": [
            {"endpoint_id": "meta/muse-image-2", "unit_price": 0.011, "unit": "image"}
        ]}));
        seed_fal_prices_for_tests(&rate);
        let price = known_price(&proposal, &resolved).expect("a figure now");
        assert_eq!(price["state"], json!("estimated"));
        assert!((price["cost"]["usd"].as_f64().unwrap() - 0.011).abs() < 1e-9);
        assert_eq!(price["cost"]["basis"], json!("estimated"));
        forget_fal_prices();
    }

    /// A call that is not a generation, and one with nothing to draw, are the
    /// person's to see — not a silent empty card.
    #[test]
    fn a_call_that_cannot_be_priced_says_why() {
        assert_eq!(
            prepare(
                "bash",
                &json!({}),
                &GenerationTiersConfig::default(),
                &catalog()
            )
            .unwrap_err(),
            "bash is not a generation tool"
        );
        assert_eq!(
            prepare(
                "generate_image",
                &json!({ "output_path": "a.png" }),
                &GenerationTiersConfig::default(),
                &catalog()
            )
            .unwrap_err(),
            "missing prompt"
        );
    }

    /// What the browser is offered to pick from is what this model takes: the
    /// endpoint never sends a quality the model would refuse.
    #[test]
    fn the_card_only_offers_what_the_chosen_model_takes() {
        let call = json!({"prompt": "p", "output_path": "o.png", "model": "muse"});
        let (proposal, resolved) = prepare_call("generate_image", &call);
        let view = card_view(
            "generate_image",
            &proposal,
            &resolved,
            &GenerationTiersConfig::default(),
            &catalog(),
        );
        assert_eq!(
            view["efforts"],
            json!([]),
            "Muse has no quality setting: {}",
            view["efforts"]
        );
        let call = json!({"prompt": "p", "output_path": "o.png", "model": "sunburst"});
        let (proposal, resolved) = prepare_call("generate_image", &call);
        let view = card_view(
            "generate_image",
            &proposal,
            &resolved,
            &GenerationTiersConfig::default(),
            &catalog(),
        );
        assert!(!view["efforts"].as_array().unwrap().is_empty());
        assert_eq!(view["resolved"]["provider"], json!("fal"));
        assert!(view["resolved"]["endpoint"]
            .as_str()
            .unwrap()
            .contains("gpt-image"));
    }

    /// The web card warns before the money is spent when a stop would not stop
    /// the generation: fal's queue takes a cancellation, OpenRouter's
    /// generation endpoints do not.
    #[test]
    fn the_card_says_whether_a_stop_would_really_stop_this_generation() {
        let (proposal, resolved) = prepare_call("generate_image", &image_call());
        let view = card_view(
            "generate_image",
            &proposal,
            &resolved,
            &GenerationTiersConfig::default(),
            &catalog(),
        );
        assert_eq!(view["can_cancel"], json!(true), "fal takes a cancellation");

        let call = json!({
            "prompt": "a boat at dusk",
            "output_path": "scratch/boat.mp4",
            "model": "openrouter:google/veo-3.1"
        });
        let (proposal, resolved) = prepare_call("generate_video", &call);
        let view = card_view(
            "generate_video",
            &proposal,
            &resolved,
            &GenerationTiersConfig::default(),
            &catalog(),
        );
        assert_eq!(view["resolved"]["provider"], json!("openrouter"));
        assert_eq!(
            view["can_cancel"],
            json!(false),
            "OpenRouter bills a generation it cannot cancel"
        );
    }

    /// Encargo 274: references with no image used to be priced and sent to the
    /// create endpoint, which admits no image — paid for and dropped. The card
    /// now names the operation that really runs.
    #[test]
    fn references_without_an_image_card_the_endpoint_that_takes_them() {
        let call = json!({
            "prompt": "in the style of the reference",
            "output_path": "scratch/out.png",
            "model": "muse",
            "references": ["scratch/ref.png"],
        });
        let (proposal, resolved) = prepare_call("generate_image", &call);
        assert_eq!(resolved.operation, GenerationOperation::EditImage);
        assert_eq!(resolved.endpoint, "meta/muse-image-2/edit");
        let view = card_view(
            "generate_image",
            &proposal,
            &resolved,
            &GenerationTiersConfig::default(),
            &catalog(),
        );
        assert_eq!(view["operation"], json!("edit"));
        assert_eq!(
            view["dropped"],
            json!([]),
            "the edit endpoint takes the references: {view}"
        );
        assert_eq!(
            view["payload"]["references"],
            json!(["scratch/ref.png"]),
            "the references still ride in the call: {view}"
        );
    }

    /// An input the chosen endpoint cannot take is on the card before the
    /// person approves: a raw create endpoint id has no operation to move to.
    #[test]
    fn an_input_the_endpoint_cannot_take_is_on_the_card_before_approving() {
        let call = json!({
            "prompt": "p",
            "output_path": "scratch/out.png",
            "model": "meta/muse-image-2",
            "references": ["scratch/ref.png"],
        });
        let (proposal, resolved) = prepare_call("generate_image", &call);
        assert_eq!(resolved.operation, GenerationOperation::CreateImage);
        let view = card_view(
            "generate_image",
            &proposal,
            &resolved,
            &GenerationTiersConfig::default(),
            &catalog(),
        );
        assert_eq!(
            view["dropped"],
            json!([{"slot": "references", "count": 1}]),
            "the card names what would be dropped: {view}"
        );
    }

    /// Encargo 274: the card said ≈$0.053 (high, 1024×1024) for a call that
    /// ran at 16:9 and max quality and cost $0.114. A figure that does not
    /// cover what was asked is a floor, said as «from»; a quality with no
    /// published figure shows the closest known one below it as the floor.
    #[test]
    fn a_figure_that_does_not_cover_the_ask_is_a_floor_on_the_card() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        forget_fal_prices();
        let rate = parse_fal_pricing(&json!({"prices": [
            {"endpoint_id": "openai/gpt-image-2.6/sunburst/text-to-image", "unit_price": 1.0, "unit": "units"}
        ]}));
        seed_fal_prices_for_tests(&rate);

        let call = json!({"prompt": "p", "output_path": "o.png", "model": "sunburst", "quality": "high", "aspect_ratio": "16:9"});
        let (proposal, resolved) = prepare_call("generate_image", &call);
        let price = known_price(&proposal, &resolved).expect("a figure");
        assert_eq!(price["state"], json!("estimated"));
        assert_eq!(
            price["cost"]["floor"],
            json!(true),
            "16:9 is not the 1024×1024 the table prices: {price}"
        );

        let call = json!({"prompt": "p", "output_path": "o.png", "model": "sunburst", "quality": "max"});
        let (proposal, resolved) = prepare_call("generate_image", &call);
        let price = known_price(&proposal, &resolved).expect("a floor");
        assert_eq!(price["state"], json!("unknown_quality"));
        assert_eq!(
            price["floor_usd"],
            json!(0.053),
            "the closest published figure below max: {price}"
        );
        forget_fal_prices();
    }
}
