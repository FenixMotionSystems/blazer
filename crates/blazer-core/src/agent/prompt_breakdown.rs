//! What a system prompt weighs, piece by piece.
//!
//! A "hola" in a fresh conversation sent ~29.4k tokens of prompt on 2026-11-30
//! (`blazer-common/src/context_tokens.rs:5-7`), up from ~16k, and nobody could
//! say which piece had grown: `/status` publishes one row called "system", and
//! the prompt is one string built by concatenation. This module cuts the prompt
//! the agent is really about to send — [`Agent::combined_system_prompt`], not a
//! reconstruction of it — at the headings that mark each section, names every
//! piece with the file it is born in, and reports every heading nobody claimed,
//! so a new block cannot arrive unnoticed.
//!
//! Tokens are the estimate `/status` falls back to ([`estimate_tokens`]), never
//! an invented "real" figure. When a llama.cpp server is reachable,
//! [`PromptBreakdown::measure_with_tokenizer`] counts each piece with the
//! provider's own tokenizer — the `context_tokens` endpoints `/status` uses —
//! and the table carries both columns.

use super::*;
use std::fmt::Write as _;

/// One piece of the prompt: a section, a tool's line, or a whole file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptPiece {
    /// What a person reads in the table ("## Delegation", "herramienta bash").
    pub name: String,
    /// Where the text is born. A path; the section is named too when the file
    /// holds more than one piece.
    pub source: String,
    pub bytes: usize,
    pub tokens: usize,
    /// The provider's own count for this piece, when a tokenizer answered.
    pub measured_tokens: Option<u64>,
    /// The piece's own bytes, so it can be handed to a tokenizer alone.
    text: String,
}

/// The prompt, cut into pieces, largest first.
#[derive(Clone, Debug, Default)]
pub struct PromptBreakdown {
    pub pieces: Vec<PromptPiece>,
    /// The whole prompt, so the sum can be checked against it.
    pub total_bytes: usize,
    pub total_tokens: usize,
    /// `#`/`##` headings the prompt carries that no named piece introduces.
    /// Empty is the normal state; a line here means somebody added a block to
    /// the prompt without telling this file about it.
    pub unnamed_sections: Vec<String>,
    /// The whole prompt as the provider counted it, when a tokenizer answered.
    pub total_measured_tokens: Option<u64>,
    prompt: String,
}

impl PromptBreakdown {
    /// The table a person reads: biggest first, bytes and tokens, and where the
    /// text comes from.
    pub fn rendered_table(&self) -> String {
        let mut out = String::new();
        let measured = self.total_measured_tokens.is_some();
        if measured {
            let _ = writeln!(
                out,
                "{:>10} {:>7} {:>7}  {:<44} {}",
                "medidos", "estim.", "bytes", "pieza", "dónde"
            );
        } else {
            let _ = writeln!(
                out,
                "{:>7} {:>7}  {:<44} {}",
                "tokens", "bytes", "pieza", "dónde"
            );
        }
        for piece in &self.pieces {
            let numbers = match piece.measured_tokens {
                Some(count) => format!("{count:>10} {:>7} {:>7}", piece.tokens, piece.bytes),
                None => format!("{:>7} {:>7}", piece.tokens, piece.bytes),
            };
            let _ = writeln!(
                out,
                "{numbers}  {:<44} {}",
                truncate_for_table(&piece.name, 44),
                piece.source
            );
        }
        let total = match self.total_measured_tokens {
            Some(count) => format!(
                "{count:>10} {:>7} {:>7}",
                self.total_tokens, self.total_bytes
            ),
            None => format!("{:>7} {:>7}", self.total_tokens, self.total_bytes),
        };
        let _ = writeln!(
            out,
            "{total}  (total del prompt, {} bytes)",
            self.total_bytes
        );
        if !self.unnamed_sections.is_empty() {
            let _ = writeln!(
                out,
                "\nSecciones sin nombre en esta tabla ({}):",
                self.unnamed_sections.len()
            );
            for heading in &self.unnamed_sections {
                let _ = writeln!(out, "  - {heading}");
            }
        }
        out
    }

    /// Count every piece with the provider's own tokenizer, when it has one.
    ///
    /// Returns what failed, if anything, so a caller can say why the measured
    /// column is missing instead of pretending the estimate is a real count.
    /// `/tokenize` is per text and adds no chat template, which is exactly what
    /// a piece is: what it costs inside the rendered prompt.
    pub async fn measure_with_tokenizer(&mut self, base_url: &str) -> Result<(), String> {
        // Collected first: the loop awaits, and a piece must not be borrowed
        // across it.
        let texts: Vec<String> = self.pieces.iter().map(|piece| piece.text.clone()).collect();
        let mut measured = Vec::with_capacity(texts.len());
        for text in &texts {
            measured.push(tokenize_with_provider(base_url, text).await?);
        }
        for (piece, count) in self.pieces.iter_mut().zip(measured) {
            piece.measured_tokens = Some(count);
        }
        self.total_measured_tokens =
            Some(blazer_common::context_tokens::count_prompt_tokens(base_url, &self.prompt).await?);
        Ok(())
    }
}

fn truncate_for_table(value: &str, width: usize) -> String {
    if value.chars().count() <= width {
        return value.to_string();
    }
    let cut: String = value.chars().take(width - 1).collect();
    format!("{cut}…")
}

async fn tokenize_with_provider(base_url: &str, text: &str) -> Result<u64, String> {
    let url = blazer_common::context_tokens::tokenize_endpoint(base_url)
        .ok_or_else(|| format!("{base_url}: no tokenize endpoint"))?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .map_err(|error| format!("client: {error}"))?;
    let response = client
        .post(&url)
        .json(&blazer_common::context_tokens::tokenize_body(text))
        .send()
        .await
        .map_err(|error| format!("tokenize: {error}"))?;
    if !response.status().is_success() {
        return Err(format!("tokenize: HTTP {}", response.status()));
    }
    let body = response
        .text()
        .await
        .map_err(|error| format!("tokenize body: {error}"))?;
    blazer_common::context_tokens::token_count_from_body(&body)
        .ok_or_else(|| "tokenize: unexpected body".to_string())
}

/// A piece's place in the prompt: from where it starts to where the next one
/// does.
struct Span {
    start: usize,
    end: usize,
    name: String,
    source: String,
}

/// A place in the prompt where a named piece begins.
struct Marker {
    at: usize,
    name: String,
    source: String,
}

fn mark(markers: &mut Vec<Marker>, prompt: &str, needle: &str, name: &str, source: &str) {
    if needle.trim().is_empty() {
        return;
    }
    if let Some(at) = prompt.find(needle) {
        if !markers.iter().any(|marker| marker.at == at) {
            markers.push(Marker {
                at,
                name: name.to_string(),
                source: source.to_string(),
            });
        }
    }
}

/// The profile files, each one section that starts with its own heading.
const PROFILE_SECTIONS: &[(&str, &str)] = &[
    ("## Working on code", "prompts/profiles/workloads/coding.md"),
    ("## Working in a chat", "prompts/profiles/workloads/chat.md"),
    (
        "## Working unattended",
        "prompts/profiles/workloads/autonomous.md",
    ),
    ("## Surface: terminal", "prompts/profiles/surfaces/tui.md"),
    ("## Surface: web", "prompts/profiles/surfaces/web.md"),
    (
        "## Surface: desktop app",
        "prompts/profiles/surfaces/tauri.md",
    ),
    (
        "## Surface: FenixPad",
        "prompts/profiles/surfaces/fenixpad.md",
    ),
    (
        "## Surface: remote coding worker",
        "prompts/profiles/surfaces/blazer_remote.md",
    ),
    (
        "## Where this runs: direct",
        "prompts/profiles/execution/direct.md",
    ),
    (
        "## Where this runs: Blazer server",
        "prompts/profiles/execution/server.md",
    ),
    // Lote 156: the block a person wrote for themselves. It is not a file in
    // `prompts/`: it is built from their config, and naming its source there
    // is the honest answer to «where does this weight come from».
    (
        "## The person's instructions",
        "la persona (blazer-common/src/personalization.rs)",
    ),
];

/// `base.md` part by part: its own headings, which are the sections a person
/// reads when they wonder where the 1.8k of the base goes.
const BASE_SECTIONS: &[&str] = &[
    "## How this host works",
    "## Honesty about what happened",
    "## Look before you assert",
    "## Acting with care",
    "## Prove what you build",
    "## Talking to the person",
    "## Keys, tokens and passwords",
];

/// The blocks `build_tool_definitions_for_mode_on` writes, in one file.
const TOOL_BLOCK_SECTIONS: &[&str] = &[
    "## Runtime Context",
    "## Environment",
    "## Host Runtime Hints",
    "## Tools",
    "## Using tools",
    "## Canvas (live preview panel)",
    "## Specialized Tool Guides",
    "## Plan files",
    "## Todo lists",
    "## Delegation",
    "## Modes & escalation",
    "## Installing software",
    "## Server workspace and published files",
    "## MCP server instructions",
];

const TOOL_BLOCK_SOURCE: &str = "crates/blazer-core/src/tools/system_prompt.rs";

/// The guides `## Specialized Tool Guides` joins, each with the file it is.
const GUIDE_SECTIONS: &[(&str, &str)] = &[
    (
        "# Acting on the person's behalf",
        "crates/blazer-core/src/tools/prompts/acting-for-the-person.md",
    ),
    (
        "# Computer Use Skill",
        "crates/blazer-core/src/tools/prompts/computer-use.md",
    ),
    (
        "# Browser Use Skill",
        "crates/blazer-core/src/tools/prompts/browser-use.md",
    ),
    (
        "# Sharing links",
        "crates/blazer-core/src/tools/prompts/web-links.md",
    ),
    (
        "# Using YouTube for technical reviews and references",
        "crates/blazer-extras/src/youtube/guide.md",
    ),
    (
        "## Storage / NAS Connector",
        "crates/blazer-extras/src/storage/guide.md",
    ),
    (
        "### Contacts Connector",
        "crates/blazer-extras/src/contacts/guide.md",
    ),
    (
        "### GitHub Connector",
        "crates/blazer-extras/src/github/guide.md",
    ),
    (
        "### Figma Connector",
        "crates/blazer-extras/src/figma/guide.md",
    ),
    (
        "### Mail Connector",
        "crates/blazer-extras/src/mail/guide.md",
    ),
];

impl Agent {
    /// The system prompt this agent would send, cut into the pieces it is made
    /// of.
    pub fn system_prompt_breakdown(&self) -> PromptBreakdown {
        let prompt = self.combined_system_prompt();
        let spans = self.prompt_spans(&prompt);
        let mut pieces: Vec<PromptPiece> = spans
            .iter()
            .map(|span| PromptPiece {
                name: span.name.clone(),
                source: span.source.clone(),
                bytes: span.end - span.start,
                tokens: estimate_tokens(&prompt[span.start..span.end]),
                measured_tokens: None,
                text: prompt[span.start..span.end].to_string(),
            })
            .collect();
        // Biggest first: the table exists to say where the weight is.
        pieces.sort_by(|left, right| right.tokens.cmp(&left.tokens));

        PromptBreakdown {
            pieces,
            total_bytes: prompt.len(),
            total_tokens: estimate_tokens(&prompt),
            unnamed_sections: unnamed_headings(&prompt, &spans),
            total_measured_tokens: None,
            prompt,
        }
    }

    /// The prompt in pieces: every place a named piece starts, in prompt order,
    /// with the prompt's own first byte always claimed by the base.
    fn prompt_spans(&self, prompt: &str) -> Vec<Span> {
        let mut markers = vec![Marker {
            at: 0,
            name: "base: identidad y cómo trabajar".to_string(),
            source: "prompts/profiles/base.md".to_string(),
        }];

        // The profile: one file per section, in the order `prompting.rs` joins
        // them. Only the ones this profile uses are in the string, and base.md
        // is named part by part because that is where the weight is.
        for (heading, source) in PROFILE_SECTIONS {
            mark(&mut markers, prompt, heading, heading, source);
        }
        for heading in BASE_SECTIONS {
            mark(
                &mut markers,
                prompt,
                heading,
                heading,
                "prompts/profiles/base.md",
            );
        }

        // Project memory: one heading per instruction file, as `agentsmd.rs`
        // renders it.
        mark(
            &mut markers,
            prompt,
            "Instructions from ",
            "memoria del proyecto (AGENTS.md/CLAUDE.md)",
            "crates/blazer-common/src/agentsmd.rs",
        );

        // The permission mode's own paragraph.
        let mode_block = Agent::permission_mode_system_prompt(&self.permission_mode);
        if let Some(heading) = mode_block.lines().next() {
            let name = heading.trim_start_matches('#').trim().to_string();
            mark(
                &mut markers,
                prompt,
                heading,
                &name,
                "crates/blazer-core/src/agent/mod.rs · permission_mode_system_prompt",
            );
        }

        // Skills, and the two listings a coordinator gets.
        mark(
            &mut markers,
            prompt,
            "# Available skills",
            "# Available skills",
            "crates/blazer-core/src/tools/skills.rs",
        );
        mark(
            &mut markers,
            prompt,
            "Available agent profiles",
            "listado de perfiles de agente",
            "crates/blazer-core/src/agent/helpers.rs",
        );
        mark(
            &mut markers,
            prompt,
            "Where a worker can run",
            "listado de proveedores para subagentes",
            "crates/blazer-core/src/agent/helpers.rs",
        );

        // The tool block, section by section.
        for heading in TOOL_BLOCK_SECTIONS {
            mark(&mut markers, prompt, heading, heading, TOOL_BLOCK_SOURCE);
        }

        // Each specialized guide is a file of its own, and which ones are in
        // depends on which tools the manifest offered: named one by one so the
        // table answers "how much does the browser guide cost me".
        for (heading, source) in GUIDE_SECTIONS {
            mark(&mut markers, prompt, heading, heading, source);
        }
        mark(
            &mut markers,
            prompt,
            "## Generating images and video",
            "## Generating images and video",
            "crates/blazer-common/src/generation/describe.rs",
        );

        // And inside it, one line per tool: the list a text-protocol model
        // reads before it knows what it can do. Native mode sends the schemas
        // through the API instead and has no such lines.
        //
        // Searched from the `## Tools` heading, not from the top of the prompt:
        // one tool's line can repeat a phrase of an earlier section, and a line
        // claimed where it is not would cut the piece above it in two.
        if let Some(tools_at) = prompt.find("## Tools") {
            for tool in &self.prompt_tools {
                let description = tool.prompt_description();
                if let Some(at) = prompt[tools_at..]
                    .find(&description)
                    .map(|offset| tools_at + offset)
                {
                    if !markers.iter().any(|marker| marker.at == at) {
                        markers.push(Marker {
                            at,
                            name: format!("herramienta {}", tool.name()),
                            source: "crates/blazer-common/src/tools.rs · prompt_description"
                                .to_string(),
                        });
                    }
                }
            }
        }

        // The MCP summary rides after the tool block with no heading of its own.
        if let Some(hint) = self.mcp_summary_hint.as_deref() {
            mark(
                &mut markers,
                prompt,
                hint.lines().next().unwrap_or(hint),
                "resumen de servidores MCP",
                "crates/blazer-core/src/agent/mod.rs · combined_system_prompt",
            );
        }

        // The TUI appends the slash-command list to the base prompt it hands
        // the builder (`tui/mod.rs`), so it is outside what this crate builds:
        // named here anyway, because it is part of the prompt the model reads.
        for intro in [
            "Commands the person can type in the TUI.",
            "Órdenes que la persona puede escribir en la TUI.",
        ] {
            mark(
                &mut markers,
                prompt,
                intro,
                "órdenes de barra de la TUI",
                "crates/blazer-client/src/tui/utils.rs · commands_prompt_section",
            );
        }

        markers.sort_by_key(|marker| marker.at);
        markers
            .iter()
            .enumerate()
            .map(|(index, marker)| Span {
                start: marker.at,
                end: markers
                    .get(index + 1)
                    .map(|next| next.at)
                    .unwrap_or(prompt.len()),
                name: marker.name.clone(),
                source: marker.source.clone(),
            })
            .collect()
    }
}

/// Every `#`/`##` line in `prompt` that no span carries.
///
/// The memory block is skipped on purpose: its headings are the person's, out
/// of `AGENTS.md` or `CLAUDE.md`, and this table does not answer for their
/// number. Everything else is ours, and a heading here is a block somebody
/// added without naming it in this file.
fn unnamed_headings(prompt: &str, spans: &[Span]) -> Vec<String> {
    // Text a person wrote: its headings are not blocks this table invented.
    let foreign = |offset: usize| {
        spans.iter().any(|span| {
            span.name.starts_with("memoria del proyecto")
                && offset >= span.start
                && offset < span.end
        })
    };
    let mut unnamed = Vec::new();
    let mut offset = 0;
    for line in prompt.split_inclusive('\n') {
        let trimmed = line.trim_end();
        let is_heading = trimmed.starts_with("## ") || trimmed.starts_with("# ");
        let named = spans.iter().any(|span| span.start == offset);
        if is_heading && !named && !foreign(offset) {
            unnamed.push(trimmed.to_string());
        }
        offset += line.len();
    }
    unnamed
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The prompt the guard measures: the TUI's own, over a workspace with an
    /// `AGENTS.md`, so the memory block is in it and the figure is the one a
    /// real session pays.
    fn tui_breakdown() -> PromptBreakdown {
        let _home = crate::test_support::home_guard();
        let project = tempfile::TempDir::new().expect("project dir");
        std::fs::write(
            project.path().join("AGENTS.md"),
            "# Rules\n\nKeep the suite green.\n",
        )
        .expect("write AGENTS.md");
        super::super::prompt_inventory::tui_agent(project.path(), true).system_prompt_breakdown()
    }

    /// The sum of the pieces is the prompt. If this fails, the cutting is wrong
    /// and every other row of the table is suspect.
    #[test]
    fn the_pieces_add_up_to_the_whole_prompt() {
        let breakdown = tui_breakdown();
        let summed: usize = breakdown.pieces.iter().map(|piece| piece.bytes).sum();
        assert_eq!(
            summed,
            breakdown.total_bytes,
            "the pieces leave {} bytes unaccounted",
            breakdown.total_bytes - summed
        );
    }

    /// A heading in the prompt that no named piece introduces is a block
    /// somebody added without telling this table: the weights would drift from
    /// the pieces the report names.
    #[test]
    fn every_heading_of_the_prompt_belongs_to_a_named_piece() {
        let breakdown = tui_breakdown();
        assert!(
            breakdown.unnamed_sections.is_empty(),
            "headings no piece claims: {:?}",
            breakdown.unnamed_sections
        );
    }

    /// The tool lines are the biggest single block of a text-protocol prompt,
    /// and each one is a piece of its own so a fat description is visible.
    #[test]
    fn every_tool_the_prompt_lists_is_a_piece() {
        let breakdown = tui_breakdown();
        let tools = breakdown
            .pieces
            .iter()
            .filter(|piece| piece.name.starts_with("herramienta "))
            .count();
        assert!(
            tools >= 30,
            "the tool list is missing from the breakdown: {tools} tools"
        );
    }

    /// The guard the lot asks for: a ceiling per piece, so the prompt cannot
    /// grow again without somebody noticing. Raise a number on purpose, with
    /// the reason in the same commit — that is the point of the test.
    #[test]
    fn no_piece_of_the_tui_prompt_grows_past_its_ceiling() {
        let breakdown = tui_breakdown();
        let mut over = Vec::new();
        for (name, ceiling) in PIECE_CEILINGS_TOKENS {
            // Same prompt, longer environment: `ShellKind::usage_hint` for
            // PowerShell is a paragraph of its own (Get-Content, Select-String,
            // what does not exist here), and the paths carry a drive. The
            // ceiling follows the platform, with the reason, which is what this
            // table asks for (lote 130).
            let ceiling = if *name == "## Environment" && cfg!(windows) {
                ceiling + 60
            } else {
                *ceiling
            };
            let tokens: usize = breakdown
                .pieces
                .iter()
                .filter(|piece| piece.name == *name)
                .map(|piece| piece.tokens)
                .sum();
            if tokens > ceiling {
                over.push(format!("{name}: {tokens} tokens, tope {ceiling}"));
            }
        }
        for (prefix, ceiling) in GROUP_CEILINGS_TOKENS {
            let tokens: usize = breakdown
                .pieces
                .iter()
                .filter(|piece| piece.name.starts_with(*prefix))
                .map(|piece| piece.tokens)
                .sum();
            if tokens > *ceiling {
                over.push(format!("{prefix}*: {tokens} tokens, tope {ceiling}"));
            }
        }
        assert!(
            over.is_empty(),
            "the prompt grew past its ceilings (sube el tope a propósito, con el motivo):\n  {}",
            over.join("\n  ")
        );
        assert!(
            breakdown.total_tokens <= TOTAL_CEILING_TOKENS,
            "the whole prompt is {} tokens, tope {}",
            breakdown.total_tokens,
            TOTAL_CEILING_TOKENS
        );
    }

    /// Where the ceilings come from: the table `prompt_weight_report` printed on
    /// 2026-12-05 over this same fixture, plus ~5 % for the date and the
    /// machine's environment line. They are estimates (`estimate_tokens`), so
    /// they move with the text and with nothing else.
    ///
    /// Lowered on 2026-12-06 by lote 115, after P1, P2, P4 and P6 took the
    /// prompt from 9.466 to 6.931 tokens: the point of a ceiling is that it sits
    /// just above what the prompt weighs today, so the next block that grows
    /// fails here instead of shipping.
    const PIECE_CEILINGS_TOKENS: &[(&str, usize)] = &[
        ("## How this host works", 810),
        // Lote 148: the stand-in that must not be tuned until its numbers look
        // good is one bullet, and it lives here, with the fakes the prompt
        // already tells the model to build.
        ("## Prove what you build", 420),
        ("## Honesty about what happened", 215),
        ("## Acting with care", 195),
        // Lote 148 raised this one to name the parts that came out in the wrong
        // language; 07-12 took that paragraph back out (the language of an
        // answer is the prompt's business, not a check in the loop), so the
        // ceiling follows the sober line again.
        ("## Talking to the person", 155),
        // Lote 148: keys are their own block because a key in a reply cannot be
        // taken back, and because the report of 06-12 found the rule scattered.
        ("## Keys, tokens and passwords", 230),
        ("## Look before you assert", 140),
        ("base: identidad y cómo trabajar", 95),
        // Lote 228 raised this one from 640 to 700: the files paragraph names
        // the notebook rule (`.ipynb` reads by cells and is edited only with
        // `notebook_edit`), which the tool description says too and a model
        // that never read it still has to be told before it reaches for
        // `edit_file` on a notebook. Today's weight is 684.
        ("## Using tools", 700),
        ("## Working on code", 650),
        ("## Surface: terminal", 500),
        ("## Delegation", 300),
        // Lote 245: the section teaches `continue_from` (continue a clip from
        // its last frame) and the Muse Video tier lists the new operation.
        // Lote 246: it also points at `find_generation_models` for what the
        // tiers do not cover, with the propose-2-3-with-prices rule. Today's
        // weight is 521.
        ("## Generating images and video", 560),
        ("## Todo lists", 440),
        ("## Modes & escalation", 260),
        // Carried only where there is no `tool_search` to fetch it, so it is
        // zero in the fixture and the ceiling is for the other surfaces.
        ("# Sharing links", 230),
        ("## Tools", 200),
        ("Permissions: default", 90),
        ("## Installing software", 70),
        ("## Environment", 70),
        ("## Plan files", 60),
        ("## Host Runtime Hints", 60),
        ("herramienta sub_agent", 220),
    ];

    /// Pieces that come in droves: one line is cheap, forty lines are not. 37
    /// lines weigh 1.518 tokens on the fixture; the rest of the tools travel
    /// behind `tool_search` now.
    ///
    /// Raised to 1.850 by lote 225: `ask_user` now writes the parameters of the
    /// multi-question form — the questions, each with its header, its options
    /// with description and preview, and `multiple` — because the shape is
    /// useless unless the model can see what fits in it (decision 10.3). The
    /// old single question is still named beside it. Today's weight is 1.787.
    const GROUP_CEILINGS_TOKENS: &[(&str, usize)] = &[("herramienta ", 1_850)];

    /// 6.931 tokens on 2026-12-06 over the fixture, with room for the date.
    ///
    /// 7.600 since lote 228: a daily tool is spelled out in the catalogue, and
    /// `notebook_edit` arrives with its parameters and its sentence — the same
    /// cost every daily tool pays — plus the one line the files paragraph
    /// needed so a model does not reach for `edit_file` on a `.ipynb`. Today's
    /// weight is 7.488.
    ///
    /// 7.700 since lote 225: `ask_user` carries the parameters of the
    /// multi-question form, and the sentence that says which preview shapes
    /// this screen can paint — a text-protocol model has no schema to read it
    /// from (decision 10.3). Today's weight is 7.590.
    ///
    /// 7.800 since lote 261: the descriptions of `run_script`, `edit_file` and
    /// `write_file` carry the sentence that sends several edits to the same
    /// file through one `run_script` call — the encargo's fix for the model
    /// firing a batch of parallel edits at one path. Today's weight is 7.725.
    const TOTAL_CEILING_TOKENS: usize = 7_800;

    /// The native `tools` array a TUI turn sends, weighed like the pieces
    /// above. The prompt ceilings do not see it: in text mode the schemas
    /// ride inside the prompt, and in native mode they travel in the request
    /// body, next to it.
    ///
    /// Lowered by lote 262: the deferred tools (rare in the local sessions,
    /// heavy in definition) travel with a one-line description and an open
    /// schema, their full definition one `tool_search select:<name>` away.
    /// On this fixture (63 tools offered) the array went from 11.092 tokens
    /// to 5.365; the ceiling sits just above, with room for the date, the
    /// same margin the prompt ceilings keep.
    const NATIVE_ARRAY_CEILING_TOKENS: usize = 5_600;

    /// The array cannot grow back without somebody noticing, the same rule
    /// the prompt pieces live by.
    #[test]
    fn the_native_tools_array_stays_under_its_ceiling() {
        let _home = crate::test_support::home_guard();
        let project = tempfile::TempDir::new().expect("project dir");
        let agent = super::super::prompt_inventory::tui_agent(project.path(), true);
        // Each definition weighed like a prompt piece, the same estimate the
        // ceilings above use.
        let tokens: usize = agent
            .prompt_tools
            .iter()
            .map(|tool| {
                let wire = serde_json::to_string(
                    &blazer_common::llm::NativeToolDef::for_surface(tool, &[]),
                )
                .unwrap_or_default();
                estimate_tokens(&wire)
            })
            .sum();
        assert!(
            tokens <= NATIVE_ARRAY_CEILING_TOKENS,
            "the native tools array is {tokens} tokens ({} tools), tope {}",
            agent.prompt_tools.len(),
            NATIVE_ARRAY_CEILING_TOKENS
        );
    }

    /// The provider's own tokenizer counts every piece and the whole, so a
    /// machine with a llama.cpp server can publish real figures instead of the
    /// estimate. A canned `/tokenize` answer is enough: what is under test is
    /// that the column is filled from the provider, not computed here.
    #[tokio::test]
    async fn a_provider_tokenizer_fills_the_measured_column() {
        let fake = blazer_common::fake_llama::FakeLlama::start_with(
            blazer_common::fake_llama::Answer::Tokens,
            vec![(
                "/tokenize".to_string(),
                serde_json::json!({ "tokens": [1, 2, 3, 4, 5, 6, 7] }).to_string(),
            )],
        )
        .await;
        let mut breakdown = tui_breakdown();
        breakdown
            .measure_with_tokenizer(&fake.base_url())
            .await
            .expect("the fake tokenizes");

        assert_eq!(breakdown.total_measured_tokens, Some(7));
        assert_eq!(
            breakdown
                .pieces
                .iter()
                .filter(|piece| piece.measured_tokens == Some(7))
                .count(),
            breakdown.pieces.len(),
            "every piece is asked for its own count"
        );
        assert!(breakdown.rendered_table().contains("medidos"));
    }

    /// A provider with no tokenizer leaves the measured column empty — the
    /// estimate is what it was, never an invented "real" figure.
    #[tokio::test]
    async fn a_provider_without_a_tokenizer_leaves_the_estimate_alone() {
        let mut breakdown = tui_breakdown();
        let error = breakdown
            .measure_with_tokenizer("http://127.0.0.1:9")
            .await
            .expect_err("nothing answers there");
        assert!(error.contains("tokenize"), "{error}");
        assert_eq!(breakdown.total_measured_tokens, None);
        assert!(breakdown
            .pieces
            .iter()
            .all(|piece| piece.measured_tokens.is_none()));
        assert!(!breakdown.rendered_table().contains("medidos"));
    }

    /// The report a person runs on purpose, the way `prompt_inventory` is run:
    /// the table, then the cost of each permission mode over the same prompt.
    ///
    /// ```text
    /// cargo test -p blazer-core --lib prompt_weight_report -- --ignored --nocapture
    /// BLAZER_MEASURE_ENDPOINT=http://127.0.0.1:8081/v1 ...   # real tokenizer
    /// ```
    #[tokio::test]
    #[ignore = "writes a report for a person; run on purpose"]
    async fn prompt_weight_report() {
        let _home = crate::test_support::home_guard();
        let project = tempfile::TempDir::new().expect("project dir");
        std::fs::write(
            project.path().join("AGENTS.md"),
            "# Rules\n\nKeep the suite green.\n",
        )
        .expect("write AGENTS.md");

        let mut breakdown = super::super::prompt_inventory::tui_agent(project.path(), true)
            .system_prompt_breakdown();
        if let Ok(endpoint) = std::env::var("BLAZER_MEASURE_ENDPOINT") {
            match breakdown.measure_with_tokenizer(&endpoint).await {
                Ok(()) => println!("medido con el tokenizador del proveedor en {endpoint}"),
                Err(error) => println!("sin tokenizador ({error}): la columna es la estimación"),
            }
        }
        println!("\n# Peso del prompt de una conversación nueva (TUI)\n");
        println!("{}", breakdown.rendered_table());

        // The same prompt over this very project: its `AGENTS.md` is what a
        // session started here pays for, and it is usually the biggest single
        // piece after the tool block.
        let mut here = super::super::prompt_inventory::tui_agent(
            &std::env::current_dir().expect("the crate dir"),
            true,
        )
        .system_prompt_breakdown();
        if let Ok(endpoint) = std::env::var("BLAZER_MEASURE_ENDPOINT") {
            let _ = here.measure_with_tokenizer(&endpoint).await;
        }
        println!(
            "\n# El mismo prompt en este proyecto (su AGENTS.md dentro)\n\n{} tokens, {} bytes.\
             \nLa memoria del proyecto: {} tokens.\n",
            here.total_tokens,
            here.total_bytes,
            here.pieces
                .iter()
                .find(|piece| piece.name.starts_with("memoria del proyecto"))
                .map(|piece| piece.tokens)
                .unwrap_or(0)
        );

        println!("\n# Lo que añade cada modo, sobre el mismo prompt\n");
        for mode in [
            PermissionMode::Default,
            PermissionMode::Ask,
            PermissionMode::AcceptEdits,
            PermissionMode::Plan,
            PermissionMode::BypassPermissions,
            PermissionMode::Swarm,
        ] {
            let prompt = super::super::prompt_inventory::assembled_for_mode(
                Some(project.path()),
                mode.clone(),
            );
            println!(
                "{:<22} {:>6} tokens ({:>6} bytes)",
                format!("{mode:?}"),
                estimate_tokens(&prompt),
                prompt.len()
            );
        }
    }
}
