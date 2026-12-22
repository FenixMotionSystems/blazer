use std::time::Instant;

use ratatui::{
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use super::{animation, App, AppStatus};
use crate::tr;
use crate::tui::i18n;
use crate::tui::messages::display_width;
use crate::tui::theme::{lerp_rgb, Theme};

/// The meter drawn at eighth-of-a-cell precision: `cells` cells where the last
/// filled one may be partly filled with `▏▎▍▌▋▊▉`. Returns the filled part
/// (full blocks plus the partial one) and the empty rest, which are painted in
/// different colours. Ten cells give 80 steps instead of ten, in the same
/// space — and any use above zero shows at least a sliver, so a 16k
/// conversation in a 1M window does not read as an empty meter.
fn meter_glyphs(pct: usize, cells: usize) -> (String, String) {
    const PARTIAL: [&str; 7] = ["▏", "▎", "▍", "▌", "▋", "▊", "▉"];
    let pct = pct.min(100);
    let mut eighths = (pct * cells * 8 + 50) / 100;
    if pct > 0 {
        eighths = eighths.max(1);
    }
    let eighths = eighths.min(cells * 8);
    let full = eighths / 8;
    let rest = eighths % 8;
    let mut filled = "█".repeat(full);
    let mut used = full;
    if rest > 0 {
        filled.push_str(PARTIAL[rest - 1]);
        used += 1;
    }
    (filled, "░".repeat(cells - used))
}

/// Fill color for the context meter: theme green → yellow (~50%) → red (100%+),
/// interpolated in truecolor. Pure — unit-tested.
fn meter_fill_color(pct: usize, theme: &Theme) -> Color {
    let pct = pct.min(100) as f32;
    if pct <= 50.0 {
        lerp_rgb(theme.success, theme.warning, pct / 50.0)
    } else {
        lerp_rgb(theme.warning, theme.error, (pct - 50.0) / 50.0)
    }
}

/// Fit a filesystem path into `max` display columns by trimming from the
/// **head** (so the meaningful leaf directory stays visible), prefixing an
/// ellipsis when truncated. Returns empty when there is no room.
fn fit_path_tail(path: &str, max: usize) -> String {
    if max == 0 || path.is_empty() {
        return String::new();
    }
    if display_width(path) <= max {
        return path.to_string();
    }
    if max <= 1 {
        return "…".to_string();
    }
    let budget = max - 1; // reserve one column for the ellipsis
    let mut acc: Vec<char> = Vec::new();
    let mut width = 0usize;
    for ch in path.chars().rev() {
        let cw = display_width(&ch.to_string());
        if width + cw > budget {
            break;
        }
        acc.push(ch);
        width += cw;
    }
    acc.reverse();
    let tail: String = acc.into_iter().collect();
    format!("…{tail}")
}

/// What the bar says about money, or `None` when it says nothing.
///
/// A subscription is not a meter: the turn costs nothing extra, so `$0.00+`
/// was the truth and also a lie — the person is spending a share of a window,
/// and the windows are what the bar shows beside this (decided 03-12). When the
/// provider announces none, the bar says what the plan is instead of a price.
fn spend_text_for_the_bar(app: &App) -> Option<String> {
    // `[ui.bar] spend = false`: nothing about money on the bar. This is the one
    // question `right_needed` asks too, so the columns the figure was holding go
    // back to the title and the folder instead of being kept for something
    // nobody paints (the same bug the 03-12 subscription fix closed).
    if !app.bar.prefs.spend {
        return None;
    }
    let (provider, _model) = app.active_provider_and_model();
    if blazer_common::usage::is_subscription_provider(&provider) {
        return if app.usage_windows_of_this_pair().is_empty() {
            Some(crate::tr!(app, "bar-subscription").to_string())
        } else {
            None
        };
    }
    app.session_spend().header_text()
}

/// The session's mode as the screen names it and the colour it gets. One
/// mapping, because two places paint it: the top bar, and the short line under
/// the composer that says how to change it (07-12). Written twice, they drift —
/// the picker lists five modes plus `chat`, and the day a sixth arrives only one
/// of the two would learn its colour.
pub(super) fn mode_label_and_color(
    app: &App,
    theme: &Theme,
) -> (std::borrow::Cow<'static, str>, ratatui::style::Color) {
    let mode = app
        .active_session()
        .map_or("chat".to_string(), |s| s.mode.clone());
    let label = match mode.as_str() {
        "ask" => tr!(app, "mode-ask"),
        "edit" => tr!(app, "mode-edit"),
        "auto" => tr!(app, "mode-auto"),
        "yolo" => tr!(app, "mode-yolo"),
        "plan" => tr!(app, "mode-plan"),
        "chat" | "question" => tr!(app, "mode-chat"),
        _ => std::borrow::Cow::Owned(mode.clone()),
    };
    let color = match mode.as_str() {
        "ask" => theme.warning,
        "edit" => theme.primary,
        "auto" => theme.success,
        // Nobody is reviewing calls: make that impossible to miss.
        "yolo" => theme.error,
        "plan" => theme.accent,
        _ => theme.warning,
    };
    (label, color)
}

pub(super) fn render_top_bar(f: &mut ratatui::Frame, area: Rect, app: &mut App, theme: &Theme) {
    let session_name: String = app
        .visible_session_title()
        .unwrap_or_else(|| tr!(app, "no-session").to_string());
    let time_str = chrono::Local::now().format("%H:%M").to_string();

    let (mode_label, mode_color) = mode_label_and_color(app, theme);

    // Wide enough to name the model next to the figures? (How much of the name
    // survives is decided against the real room left, below.)
    let show_model = area.width >= 110;
    // The right-hand side (what this conversation has cost, the allowance
    // windows, the context meter and its figures) is worth more than the title
    // and the folder on the left: give it the room it needs first and let the
    // left shrink. A fixed 55/45 split used to drop the spend on a narrow
    // terminal while the title kept its fifty characters.
    let right_needed = {
        // Measured with what the bar PAINTS, not with what the ledger says: on
        // a plan the price is not painted at all, so reserving room for it took
        // those columns from the title and the folder and cut them for a figure
        // nobody was going to see (03-12).
        let spend = spend_text_for_the_bar(app).map_or(0, |text| display_width(&text) + 3);
        let windows: usize =
            blazer_common::usage::windows_for_status_bar(app.usage_windows_of_this_pair())
            .iter()
            .map(|w| display_width(&format!("{} {:.0}%", w.label, w.remaining_percent())) + 3)
            .sum();
        let context = display_width(&app.header_context_text(60, show_model));
        // meter (10 cells + a space) + the figures + one column of margin
        11 + spend + windows + context + 1
    };
    let min_right = (area.width as usize * 30 / 100).max(1);
    let max_right = (area.width as usize * 70 / 100).max(min_right);
    let right_len = right_needed.clamp(min_right, max_right) as u16;
    let sections = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(8), Constraint::Length(right_len)])
        .split(area);

    let title_block = format!(" {} ", tr!(app, "app-title"));
    // Brand badge: per-character blue→lavender background gradient (truecolor).
    // Easter egg: after a long response completes, a one-shot brightness
    // window sweeps left→right across the badge (~900 ms, then it's gone).
    let sweep_pos = app.badge_sweep_started.and_then(|t| {
        crate::tui::animation::single_sweep_pos(
            title_block.chars().count(),
            crate::tui::animation::SHIMMER_WINDOW,
            t.elapsed(),
            crate::tui::animation::BADGE_SWEEP_DUR,
        )
    });
    // P8 — "party mode": while a recent badge click is still in its
    // 1.5s window, rotate the gradient endpoints through a sequence
    // of theme accents (primary → secondary → accent → success →
    // warning → error → primary) so the badge visibly cycles colors.
    let party_phase = app.badge_party_started.and_then(|t| {
        if t.elapsed() < crate::tui::animation::BADGE_PARTY_DUR {
            Some(t.elapsed().as_secs_f32() / crate::tui::animation::BADGE_PARTY_DUR.as_secs_f32())
        } else {
            None
        }
    });
    let title_chars: Vec<char> = title_block.chars().collect();
    let title_last = title_chars.len().saturating_sub(1).max(1) as f32;
    let mut spans: Vec<Span> = title_chars
        .iter()
        .enumerate()
        .map(|(i, ch)| {
            let base = match party_phase {
                Some(phase) => {
                    // Cycle the gradient endpoints through 6 accent
                    // stops so the badge visibly rotates colors.
                    let stops: [Color; 6] = [
                        theme.primary,
                        theme.secondary,
                        theme.accent,
                        theme.success,
                        theme.warning,
                        theme.error,
                    ];
                    let n = stops.len();
                    let pos = (phase * n as f32) % n as f32;
                    let lo = pos.floor() as usize;
                    let hi = (lo + 1) % n;
                    let t = pos - lo as f32;
                    lerp_rgb(stops[lo], stops[hi], t)
                }
                None => lerp_rgb(theme.primary, theme.secondary, i as f32 / title_last),
            };
            let bg = match sweep_pos {
                Some(pos) => {
                    let h = crate::tui::animation::sweep_highlight(
                        i,
                        pos,
                        crate::tui::animation::SHIMMER_WINDOW,
                    );
                    lerp_rgb(base, Color::White, h * 0.5)
                }
                None => base,
            };
            Span::styled(
                ch.to_string(),
                Style::default()
                    .fg(theme.bg)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            )
        })
        .collect();
    spans.extend([
        Span::raw("  "),
        Span::styled(session_name.clone(), Style::default().fg(theme.fg)),
        Span::raw("  "),
        Span::styled(mode_label.clone(), Style::default().fg(mode_color)),
        Span::raw("  "),
        Span::styled(time_str.clone(), Style::default().fg(theme.fg_dim)),
    ]);

    // Repo path next to the clock, so the user can tell which project this
    // agent is operating on. Trimmed to the space left in the left section.
    // The branch of that folder is not painted here: lote 135g moved it, with
    // its commits up and down, to the status bar at the bottom, where there is
    // room for it (06-12).
    if !app.project_label.is_empty() {
        let sep = " · ";
        let used = display_width(&title_block)
            + 2
            + display_width(&session_name)
            + 2
            + display_width(&mode_label)
            + 2
            + display_width(&time_str)
            + display_width(sep);
        let avail = (sections[0].width as usize)
            .saturating_sub(used)
            .saturating_sub(1);
        let path = fit_path_tail(&app.project_label, avail);
        if !path.is_empty() {
            spans.push(Span::styled(sep, Style::default().fg(theme.fg_dim)));
            spans.push(Span::styled(path, Style::default().fg(theme.fg_dim)));
        }
    }

    let title = Line::from(spans);

    // P8 — record the badge rect so the clickable region can be
    // re-registered at the end of the frame, after render_chat_area
    // has rebuilt app.clickable_regions.
    let badge_width = title_block.chars().count() as u16;
    app.brand_badge_rect = Some(Rect::new(area.x, area.y, badge_width.min(area.width), 1));

    // Bottom rule: horizontal blue→lavender gradient, one interpolated cell per column.
    let rule_y = area.y + area.height.saturating_sub(1);
    let rule_last = area.width.saturating_sub(1).max(1) as f32;
    let buf = f.buffer_mut();
    for x in 0..area.width {
        let cell = &mut buf[(area.x + x, rule_y)];
        cell.set_symbol("─");
        cell.set_fg(lerp_rgb(
            theme.primary,
            theme.secondary,
            x as f32 / rule_last,
        ));
    }

    // Graphical context meter before the textual detail. The bar costs
    // METER_CELLS + 1 columns; it drops out gracefully when the text (which
    // already carries the "NN%") would no longer fit next to it.
    const METER_CELLS: usize = 10;
    const METER_MIN_TEXT: usize = 12; // e.g. "45k/200k · 22%"
    let right_width = sections[1].width.saturating_sub(1) as usize;
    let pct = app.context_usage_pct();
    let mut right_spans: Vec<Span> = Vec::new();
    let text_budget = if right_width >= METER_CELLS + 1 + METER_MIN_TEXT {
        let (filled, empty) = meter_glyphs(pct, METER_CELLS);
        right_spans.push(Span::styled(
            filled,
            Style::default().fg(meter_fill_color(pct, theme)),
        ));
        right_spans.push(Span::styled(empty, Style::default().fg(theme.fg_dim)));
        right_spans.push(Span::raw(" "));
        right_width - METER_CELLS - 1
    } else {
        right_width
    };
    // Subscription windows go LEFT of the context meter, and they are what
    // gets coloured: the context refills every conversation, the allowance
    // does not. Shows what is LEFT, because that is the question being asked.
    let windows = blazer_common::usage::windows_for_status_bar(app.usage_windows_of_this_pair());
    let mut usage_spans: Vec<Span> = Vec::new();
    for window in &windows {
        let color = match blazer_common::usage::pressure_of(window.used_percent) {
            blazer_common::usage::UsagePressure::Critical => theme.error,
            blazer_common::usage::UsagePressure::Warn => theme.warning,
            blazer_common::usage::UsagePressure::Calm => theme.fg_dim,
        };
        usage_spans.push(Span::styled(
            format!("{} {:.0}%", window.label, window.remaining_percent()),
            Style::default().fg(color),
        ));
        usage_spans.push(Span::styled(" · ", Style::default().fg(theme.fg_dim)));
    }
    let spend_spans: Vec<Span> = spend_text_for_the_bar(app)
        .map(|spent| {
            vec![
                Span::styled(
                    spent,
                    Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
                ),
                Span::styled(" · ", Style::default().fg(theme.fg_dim)),
            ]
        })
        .unwrap_or_default();
    let width_of =
        |spans: &[Span]| -> usize { spans.iter().map(|span| span.content.chars().count()).sum() };
    // What this conversation has cost (language calls, images and video
    // together) leads the group and is what stays on show: only some people have
    // a subscription window, everyone spends money. Each piece goes in only when
    // it fits beside the meter; a truncated figure reads as a different figure.
    let mut shown: Vec<Span> = Vec::new();
    let mut room = text_budget;
    for group in [spend_spans, usage_spans] {
        let width = width_of(&group);
        if width > 0 && room >= width + METER_MIN_TEXT {
            room -= width;
            shown.extend(group);
        }
    }
    let text_budget = room;
    right_spans.splice(0..0, shown);
    right_spans.push(Span::styled(
        app.header_context_text(text_budget, show_model),
        Style::default().fg(theme.fg_dim),
    ));

    f.render_widget(Paragraph::new(title), sections[0]);
    f.render_widget(
        Paragraph::new(Line::from(right_spans)).alignment(Alignment::Right),
        sections[1],
    );
}

pub(super) fn render_status_bar(f: &mut ratatui::Frame, area: Rect, app: &mut App, theme: &Theme) {
    if app.exit_prompt_until.map_or(false, |t| Instant::now() < t) {
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    format!(" {} ", tr!(app, "exit-prompt")),
                    Style::default()
                        .fg(theme.bg)
                        .bg(theme.error)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("  {}", tr!(app, "cancel-hint")),
                    Style::default().fg(theme.fg_dim),
                ),
            ])),
            area,
        );
        return;
    }

    let (icon, text, color) = status_summary(app, theme);
    let queue_hint = if !app.command_queue().is_empty() {
        format!(
            " · {}",
            i18n::t(
                &app.lang,
                "queue-count",
                &[("count", &app.command_queue().len())]
            )
        )
    } else {
        String::new()
    };
    let shortcuts = shortcut_text(app, area.width);
    // P5b — used to drive the status icon pulse: any time the agent
    // is actively running (streaming or a tool is in flight) the
    // heartbeat reads as "alive" even if no specific streaming
    // signal is set.
    let is_running = app.active_session().is_some_and(|s| s.is_agent_running);

    // The mode is not painted on this row: it lives on the line under the
    // composer, next to the key that changes it, and painting it here too put
    // it twice in a row at the bottom of the screen (encargo 265). The top bar
    // still names it, so no view loses it.
    let mut status_spans: Vec<Span<'static>> = vec![
        // P5b — status icon pulses while the agent is running (the
        // icon already changes glyph by state; we add a slow
        // brightness pulse to read "alive" at a glance, reusing the
        // same TOOL_PULSE_PERIOD_SECS as the tool pulse for a
        // consistent heartbeat).
        Span::styled(
            format!(" {} {} ", icon, text),
            if is_running {
                let t = Instant::now()
                    .saturating_duration_since(app.anim_epoch)
                    .as_secs_f32();
                let s = animation::pulse(t, animation::TOOL_PULSE_PERIOD_SECS);
                Style::default().fg(lerp_rgb(color, theme.bg, s * 0.35))
            } else {
                Style::default().fg(color)
            },
        ),
    ];
    // Remote control: the person needs one look to know whether what is on
    // this screen can also be followed from the phone, and whether the link
    // is up right now.
    if let Some(key) = app.active_session_id.clone() {
        if app.remote.is_offered(&key) {
            let (label, color) = if app.remote.live(&key) {
                (tr!(app, "remote-status-live").to_string(), theme.success)
            } else {
                (tr!(app, "remote-status-offline").to_string(), theme.warning)
            };
            status_spans.push(Span::styled(
                format!(" · {} ", label),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ));
        }
    }
    // The dictation says what it is doing and, when it stops, why: the two
    // things the design asks of a footer. It goes before the branch and the
    // queue because the key it names is the one that works right now.
    if let Some((line, tone)) = app.dictation_footer() {
        let colour = match tone {
            crate::tui::app_dictation::Tone::Busy => theme.accent,
            crate::tui::app_dictation::Tone::Warning => theme.warning,
            crate::tui::app_dictation::Tone::Quiet => theme.fg_dim,
        };
        status_spans.push(Span::styled(
            format!(" · {line} "),
            Style::default().fg(colour).add_modifier(Modifier::BOLD),
        ));
    }
    // A file a Ctrl+click could not open says so here, next to the keys that do
    // work: a click that opens nothing is otherwise indistinguishable from one
    // that opened a window somewhere else (lote 152).
    if let Some((line, tone)) = app.open_failed_footer() {
        let colour = match tone {
            crate::tui::app_dictation::Tone::Busy => theme.accent,
            crate::tui::app_dictation::Tone::Warning => theme.warning,
            crate::tui::app_dictation::Tone::Quiet => theme.fg_dim,
        };
        status_spans.push(Span::styled(
            format!(" · {line} "),
            Style::default().fg(colour).add_modifier(Modifier::BOLD),
        ));
    }
    // A second Esc cleans the message and the first one did nothing visible:
    // say so while the window lasts, or the double press is a secret.
    if app.esc_clear_is_armed() {
        status_spans.push(Span::styled(
            format!(" · {} ", tr!(app, "esc-again-to-clear")),
            Style::default().fg(theme.warning),
        ));
    }
    // The branch left this bar when it moved under the composer (13-12,
    // «rama abajo»): the mode line has the room and this row never did. The
    // legend gets every column that is left, and still gives way whole.
    let used: usize = status_spans
        .iter()
        .map(|span| display_width(span.content.as_ref()))
        .sum();
    // P5b — right-side shortcuts as chips (bg = theme.bg_alt,
    // fg = theme.bg) so the eye reads them as actionable tags
    // instead of dim prose. Split on whitespace: each non-empty
    // token becomes a chip; tokens that start with '/' stay
    // fg_dim as before (they're commands, not keybinds).
    let queue_width = if queue_hint.is_empty() {
        0
    } else {
        display_width(&queue_hint) + 2
    };
    let reserved = used + queue_width;
    let shortcuts = fit_shortcuts(&shortcuts, (area.width as usize).saturating_sub(reserved));
    status_spans.extend(chip_spans(shortcuts.as_str(), theme));
    if !queue_hint.is_empty() {
        status_spans.push(Span::styled(
            format!(" │{}", queue_hint),
            Style::default().fg(theme.warning),
        ));
    }
    let status = Line::from(status_spans);

    f.render_widget(Paragraph::new(status), area);

    // P8 — re-register the brand badge region LAST so render_chat_area
    // doesn't wipe it. Stored in app.brand_badge_rect by render_top_bar.
    if let Some(rect) = app.brand_badge_rect {
        if rect.width > 0 && rect.height > 0 {
            app.clickable_regions
                .push(crate::tui::models::ClickableRegion {
                    rect,
                    action: crate::tui::models::ClickAction::BrandBadge,
                });
        }
    }
}

/// The key legend cut to `room` columns, whole groups only: `Esc cancelar ·
/// ⇧Tab subagentes · /help` loses `/help` first, then the rest, and never half a
/// word — a truncated key teaches the wrong key.
fn fit_shortcuts(text: &str, room: usize) -> String {
    let mut taken: Vec<&str> = Vec::new();
    let mut width = 0usize;
    for group in text
        .split('·')
        .map(str::trim)
        .filter(|group| !group.is_empty())
    {
        // `chip_spans` puts " · " between groups.
        let extra = legend_width(group) + if taken.is_empty() { 0 } else { 3 };
        if width + extra > room {
            break;
        }
        width += extra;
        taken.push(group);
    }
    taken.join(" · ")
}

/// How wide `chip_spans` paints one legend group: its tokens one space apart,
/// which is exactly what that renderer does with them.
fn legend_width(group: &str) -> usize {
    let mut width = 0usize;
    for (index, token) in group.split_whitespace().enumerate() {
        if index > 0 {
            width += 1;
        }
        width += display_width(token);
    }
    width
}

/// P5b — render the right-side shortcut list as chips. Each token
/// separated by whitespace becomes a chip with `bg=theme.bg_alt` and
/// `fg=theme.bg` so it reads as an actionable tag (think button), with
/// a single-space gutter between chips. Tokens that already start with
/// '/' (slash commands) are left un-chipped and rendered dim.
/// The shortcut legend in the status bar: key bright, label quiet, no card.
///
/// It used to draw every token as a filled chip with `fg = theme.bg` — the
/// BACKGROUND colour as the text colour, on a `bg_alt` card only a shade
/// lighter. Dark on dark: the legend was there the whole time and could not be
/// read, which is why nobody noticed the approval hints were untranslated
/// either.
///
/// Same language as a modal's bottom border (`modals::hints::hint_line`): the
/// key in the accent colour so the eye finds it, the words after it dim. One
/// legend style in the whole interface instead of two.
fn chip_spans(text: &str, theme: &Theme) -> Vec<Span<'static>> {
    let mut out: Vec<Span<'static>> = Vec::new();
    // Groups are "Enter confirmar", "Esc cancelar" — the first word is the key
    // and whatever follows describes it.
    for (group_index, group) in text.split('·').enumerate() {
        let group = group.trim();
        if group.is_empty() {
            continue;
        }
        if group_index > 0 {
            out.push(Span::styled(
                " · ",
                Style::default()
                    .fg(theme.fg_dim)
                    .add_modifier(Modifier::DIM),
            ));
        }
        for (token_index, token) in group.split_whitespace().enumerate() {
            if token_index > 0 {
                out.push(Span::raw(" "));
            }
            let style = if token.starts_with('/') {
                Style::default().fg(theme.fg_dim)
            } else if token_index == 0 {
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.fg_dim)
            };
            out.push(Span::styled(token.to_string(), style));
        }
    }
    out
}

fn status_summary(app: &App, theme: &Theme) -> (&'static str, String, ratatui::style::Color) {
    let (icon, text, colour) = status_summary_of(app, theme);
    // Server mode, and the server is not answering: the bar keeps whatever the
    // turn is doing and adds how long until the next try. A turn that hangs on
    // a socket the deploy left behind reads as "Generando…" for an hour
    // otherwise, with no hint that the server is what is missing.
    match app.server_restart_wait() {
        Some(retry_in) => {
            let secs = retry_in.as_secs().max(1);
            let wait = tr!(app, "server-restarting-bar", secs = secs);
            ("⚠", format!("{text} · {wait}"), theme.warning)
        }
        None => (icon, text, colour),
    }
}

fn status_summary_of(app: &App, theme: &Theme) -> (&'static str, String, ratatui::style::Color) {
    // Point 7 of the compaction redesign (2026-09-28): pure rendering, never
    // blocking. `compacting_since` is set/cleared by the `Compacting`/
    // `Compacted` events that already flow through the normal AgentMessage
    // channel (session_handler.rs), off the main event loop — this only
    // reads a timestamp already sitting on the session.
    if let Some(since) = app.active_session().and_then(|s| s.compacting_since) {
        let elapsed = since.elapsed().as_secs();
        let tick = app.anim_frame();
        let label = tr!(app, "compacting-label").to_string();
        return (
            "",
            crate::tui::render::activity::activity_line(&label, tick, elapsed),
            theme.accent,
        );
    }

    // "esperando al proveedor: N s": a retry after a 429 with `Retry-After`
    // used to say nothing on screen. The deadline expires on its own, so this
    // only reads what the session already holds.
    if let Some(until) = app
        .active_session()
        .and_then(|s| s.provider_wait_until)
        .filter(|until| *until > std::time::Instant::now())
    {
        let secs = until
            .saturating_duration_since(std::time::Instant::now())
            .as_secs()
            .max(1);
        return (
            "",
            tr!(app, "provider-wait", secs = secs).to_string(),
            theme.warning,
        );
    }

    // Another window runs this session. Its status belongs to that window, so
    // this one says so instead of showing "Listo" for a session it cannot run.
    if app.active_session_is_read_only() {
        // A copy brought from another computer says which one: "another
        // window" would be a lie about where the work is.
        if let Some(machine) = app
            .active_session()
            .and_then(|session| session.remote_machine.clone())
        {
            return (
                "⧉",
                tr!(
                    app,
                    "status-session-on-machine",
                    machine = machine
                )
                .to_string(),
                theme.warning,
            );
        }
        return (
            "⧉",
            tr!(app, "status-session-elsewhere").to_string(),
            theme.warning,
        );
    }

    if app
        .active_session()
        .map_or(false, |s| !s.pending_approvals.is_empty())
    {
        return ("⚠", tr!(app, "pending").to_string(), theme.warning);
    }

    // Looking at ONE member — its own window, or the highlighted panel of the
    // overview: report that member, not the app. `app.status` is a single
    // value for the whole TUI, so a finished sub-agent kept saying
    // "Generando…" for as long as any sibling was still working — there was no
    // way to tell from its own tab whether it had finished (reported live
    // 2026-09-12). The grid's mini-topbar already derives this per session;
    // this is the same reading, for the footer.
    let inspected_member = match &app.sub_agent_view {
        crate::tui::SubAgentView::SubAgentFull(sid) => Some(sid.clone()),
        crate::tui::SubAgentView::SubAgents => app.sub_agent_focus.clone(),
        crate::tui::SubAgentView::Coordinator => None,
    };
    if let Some(sid) = inspected_member {
        if let Some(member) = app.sessions.get(&sid) {
            if member.agent_errored {
                return (
                    "✗",
                    tr!(app, "status-subagent-failed").to_string(),
                    theme.error,
                );
            }
            if !member.pending_approvals.is_empty() {
                return ("⚠", tr!(app, "pending").to_string(), theme.warning);
            }
            if !member.is_agent_running && member.streaming_response.is_none() {
                return (
                    "✓",
                    tr!(app, "status-subagent-done").to_string(),
                    theme.success,
                );
            }
        }
    }

    match &app.status {
        AppStatus::Starting => ("◐", tr!(app, "status-starting").to_string(), theme.warning),
        AppStatus::Ready => ("◉", tr!(app, "status-ready").to_string(), theme.success),
        AppStatus::Connecting => (
            "◌",
            tr!(app, "status-connecting").to_string(),
            theme.warning,
        ),
        AppStatus::Connected => ("◎", tr!(app, "status-connected").to_string(), theme.primary),
        AppStatus::Generating => {
            let ctx = if let Some(ref stream) = app
                .active_session()
                .and_then(|s| s.streaming_response.as_ref())
            {
                // P11 — partial_tool outranks the rest: when we
                // already know which tool the model is typing,
                // the user sees "Preparando swarm_spawn…" long
                // before the matching ToolRequest arrives (the
                // block can take seconds to stream in full).
                // Waiting for one of the local model's slots is NOT working:
                // the turn is queued behind the conversations that hold them,
                // whose KV caches are worth more than the minute it waits
                // (2026-11-27).
                if app.active_session_is_queued_for_local_model() {
                    tr!(app, "status-queued-local").to_string()
                } else if let Some(tool_name) = stream.partial_tool.as_deref() {
                    let name: &dyn std::fmt::Display = &tool_name;
                    i18n::t(&app.lang, "tool-preparing", &[("tool", name)]).into_owned()
                } else if let Some(last_tool) = stream.tool_results.last() {
                    tool_status_label(&last_tool.tool_name, app)
                } else if !stream.thinking.is_empty() {
                    tr!(app, "status-reasoning").to_string()
                } else {
                    tr!(app, "status-generating").to_string()
                }
            } else {
                tr!(app, "status-generating").to_string()
            };
            ("◐", ctx, theme.primary)
        }
        AppStatus::WaitingApproval => ("⚠", tr!(app, "pending").to_string(), theme.warning),
        AppStatus::WaitingUserInput => (
            "✋",
            tr!(app, "status-waiting-user").to_string(),
            theme.warning,
        ),
        AppStatus::Error(m) => ("✗", m.clone(), theme.error),
    }
}

/// Maps a tool name to a short, human-readable status shown in the footer
/// while it runs. Filtering by tool name lets the user see roughly what the
/// agent is doing at each step. Falls back to a generic label for unknown tools.
fn tool_status_label(tool_name: &str, app: &App) -> String {
    let key = match tool_name {
        // Filesystem
        "read_file" => "tool-reading",
        "write_file" => "tool-writing",
        "edit_file" | "notebook_edit" => "tool-editing",
        "list_dir" => "tool-listing",
        "copy_file" | "move_file" => "tool-moving",
        // Search
        "grep" | "glob" | "search" | "tool_search" => "tool-searching",
        // Shell / exec
        "bash" | "workspace_exec" => "tool-running",
        "super_shell_spawn" => "tool-spawning",
        "super_shell_write"
        | "super_shell_read"
        | "super_shell_list_executions"
        | "super_shell_kill" => "tool-terminal",
        "git" => "tool-git",
        // Memory
        "memory_save" => "tool-memory-save",
        "memory_read" | "memory_index" => "tool-memory-read",
        // Skills
        "skill_write" => "tool-skill-write",
        "skill_refine" => "tool-skill-refine",
        "skill_read" | "skill_index" => "tool-skill-read",
        // Web & Native Connectors
        "web_search" | "youtube_search" | "contacts_read" => "tool-web-search",
        "web_fetch" | "fetch" | "youtube_inspect" | "storage_read" | "github_read"
        | "figma_inspect" | "mail_read" => "tool-web-fetch",
        "youtube_frames" | "figma_export" => "tool-vision",
        "storage_write" | "contacts_write" | "github_write" | "mail_write" => "tool-write-file",
        // Browser
        "browser_open" | "browser_navigate" => "tool-browser-nav",
        "browser_screenshot" | "screenshot" => "tool-browser-screenshot",
        "browser_type" | "type_text" | "key_press" => "tool-browser-type",
        "browser_click" | "mouse_click" | "mouse_move" | "desktop_ui" => "tool-browser-click",
        "browser_content" | "browser_console" | "browser_evaluate" => "tool-browser-inspect",
        "browser_resize" | "browser_close" => "tool-browser-control",
        // Vision
        "image_analysis" | "vision" => "tool-vision",
        // Oracle / escalation
        "oracle_call" => "tool-oracle",
        // Planning / todos
        "plan_write" | "plan_read" | "plan_list" => "tool-plan",
        "todo" | "todo_create" | "todo_edit" | "todo_complete" | "todo_delete" | "todo_read"
        | "todo_reorder" => "tool-todos",
        // Canvas / artifacts
        "canvas" | "canvas_edit" => "tool-canvas",
        "artifact_publish" | "artifact_read" | "artifact_list" => "tool-artifact",
        // Sub-agents / swarm
        "sub_agent" | "sub_agent_inject" | "swarm_spawn" | "swarm_add" | "swarm_message" => {
            "tool-coordinating"
        }
        // Misc
        "ask_user" => "tool-ask-user",
        "mcp_call" => "tool-mcp",
        "switch_mode" => "tool-switch-mode",
        "host_capabilities" => "tool-host-capabilities",
        _ => "tool-processing",
    };
    i18n::t_simple(&app.lang, key).to_string()
}

/// The right-hand hint as the bar would paint it, for the tests that ask what
/// the person is being told.
#[cfg(test)]
pub(super) fn shortcut_text_for_tests(app: &App) -> String {
    shortcut_text(app, 80)
}

fn shortcut_text(app: &App, _width: u16) -> String {
    // A dictation in flight names the two keys that work on it, and nothing
    // else: `/help` can wait while the microphone is open.
    if app.dictation.is_on() {
        let key = app.dictation.chord().label();
        let stop = i18n::t(&app.lang, "dictation-key-stop", &[("key", &key)]).to_string();
        let undo = i18n::t_simple(&app.lang, "dictation-esc-hint").to_string();
        return format!("{stop} · {undo}");
    }
    if matches!(app.status, AppStatus::WaitingApproval)
        || app
            .active_session()
            .map_or(false, |s| !s.pending_approvals.is_empty())
    {
        tr!(app, "approval-hint").to_string()
    } else if matches!(app.status, AppStatus::WaitingUserInput) {
        tr!(app, "user-input-hint").to_string()
    } else if !app.command_queue().is_empty() {
        // A held order is not a broken queue: the bar says what it is waiting
        // for, or «N en cola» over a modal reads as if nothing would ever leave.
        // The count itself is painted by the status bar at the end of the row;
        // saying it here too put «N en cola» twice on the same bar.
        if app.queue_waits_for_the_modal() {
            tr!(app, "queue-modal-hint").to_string()
        } else {
            tr!(app, "queue-edit-hint").to_string()
        }
    } else {
        // The keys that work in the state you are in, most useful first: the
        // footer used to say `/help` whatever was happening, which teaches
        // nobody that Esc stops a turn or that Shift+Tab walks the sub-agents
        // here instead of changing the permission mode (03-12).
        let mut keys: Vec<String> = Vec::new();
        if matches!(app.status, AppStatus::Generating) {
            keys.push(tr!(app, "footer-keys-cancel").to_string());
        }
        if app.has_subagents() {
            keys.push(tr!(app, "footer-keys-subagents").to_string());
        }
        keys.push("/help".to_string());
        keys.join(" · ")
    }
}

#[cfg(test)]
mod meter_tests {
    use super::{meter_fill_color, meter_glyphs};
    use crate::tui::theme::Theme;

    #[test]
    fn the_meter_fills_in_eighths_of_a_cell() {
        let width =
            |(filled, empty): (String, String)| filled.chars().count() + empty.chars().count();
        assert_eq!(
            meter_glyphs(0, 10),
            (String::new(), "░".repeat(10)),
            "no use, no fill"
        );
        assert_eq!(meter_glyphs(100, 10), ("█".repeat(10), String::new()));
        // 50% of 10 cells = 5 whole cells; 55% = 5 cells and a half.
        assert_eq!(meter_glyphs(50, 10), ("█████".to_string(), "░".repeat(5)));
        assert_eq!(meter_glyphs(55, 10), ("█████▌".to_string(), "░".repeat(4)));
        // 2% is 1.6 eighths: a sliver, where the old meter showed nothing.
        assert_eq!(meter_glyphs(2, 10), ("▎".to_string(), "░".repeat(9)));
        // Any use at all shows at least the thinnest sliver.
        assert_eq!(meter_glyphs(1, 10).0, "▏");
        for pct in 0..=250 {
            assert_eq!(
                width(meter_glyphs(pct, 10)),
                10,
                "{pct}% keeps the meter ten cells wide"
            );
        }
    }

    #[test]
    fn fill_color_hits_theme_anchor_colors() {
        let theme = Theme::default();
        assert_eq!(meter_fill_color(0, &theme), theme.success);
        assert_eq!(meter_fill_color(50, &theme), theme.warning);
        assert_eq!(meter_fill_color(100, &theme), theme.error);
        assert_eq!(meter_fill_color(999, &theme), theme.error);
    }
}

#[cfg(test)]
mod path_fit_tests {
    use super::fit_path_tail;

    #[test]
    fn keeps_full_path_when_it_fits() {
        assert_eq!(
            fit_path_tail("~/proyectos/blazer", 40),
            "~/proyectos/blazer"
        );
    }

    #[test]
    fn trims_head_and_keeps_leaf_when_too_long() {
        // 6 columns: one for the ellipsis + the 5-char tail "lazer"
        assert_eq!(fit_path_tail("~/proyectos/blazer", 6), "…lazer");
    }

    #[test]
    fn empty_when_no_room() {
        assert_eq!(fit_path_tail("~/proyectos/blazer", 0), "");
        assert_eq!(fit_path_tail("", 10), "");
    }
}

#[cfg(test)]
mod status_chip_tests {
    use super::*;
    use crate::tui::theme::Theme;

    #[test]
    fn the_key_is_bright_and_what_it_does_is_quiet() {
        let theme = Theme::default();
        let spans = chip_spans("Enter confirmar", &theme);

        assert_eq!(spans[0].content, "Enter");
        assert_eq!(spans[0].style.fg, Some(theme.accent));
        assert_eq!(spans[2].content, "confirmar");
        assert_eq!(spans[2].style.fg, Some(theme.fg_dim));
    }

    #[test]
    fn nothing_is_painted_in_the_background_colour() {
        // The defect, pinned. Every token used to be drawn `fg = theme.bg` on a
        // `bg_alt` card — dark on dark, unreadable, and invisible to any test
        // that only counted spans.
        let theme = Theme::default();

        let spans = chip_spans("↑↓ navegar · Enter confirmar · Esc cancelar", &theme);

        for span in &spans {
            assert_ne!(
                span.style.fg,
                Some(theme.bg),
                "text painted in the background colour: {span:?}"
            );
            assert_eq!(span.style.bg, None, "no card behind the legend: {span:?}");
        }
    }

    #[test]
    fn separators_survive_and_slash_commands_stay_dim() {
        let theme = Theme::default();

        let rendered: String = chip_spans("↑↓ navegar · Esc cancelar", &theme)
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert_eq!(rendered, "↑↓ navegar · Esc cancelar");

        let help = chip_spans("/help", &theme);
        assert_eq!(help[0].content, "/help");
        assert_eq!(help[0].style.fg, Some(theme.fg_dim));
    }
}

#[cfg(test)]
mod compacting_status_tests {
    use super::{status_summary, App};
    use crate::tui::theme::Theme;

    // Point 7 of the compaction redesign: the status bar must show the
    // "compactando…" activity line for as long as `compacting_since` is
    // set — this is what makes `activity_line` (previously built but never
    // called from real rendering) actually reach the screen.
    #[test]
    fn compacting_since_drives_the_status_bar_activity_line() {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        if let Some(s) = app.active_session_mut() {
            s.compacting_since =
                Some(std::time::Instant::now() - std::time::Duration::from_secs(2));
        }
        let theme = Theme::default();
        let (_, text, _) = status_summary(&app, &theme);
        assert!(
            text.contains("compactando"),
            "status text must show the compacting label: {text:?}"
        );
        assert!(
            text.contains("2s") || text.contains("3s"),
            "status text must show elapsed seconds: {text:?}"
        );
    }

    /// Tras un 429 con `Retry-After` la barra dice cuánto queda de espera, y
    /// deja de decirlo sola cuando el plazo pasa.
    #[test]
    fn a_provider_wait_drives_the_status_bar_until_its_deadline() {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        let theme = Theme::default();
        if let Some(s) = app.active_session_mut() {
            s.provider_wait_until =
                Some(std::time::Instant::now() + std::time::Duration::from_secs(12));
        }
        let (_, text, _) = status_summary(&app, &theme);
        assert!(
            text.starts_with("esperando al proveedor:"),
            "the bar must say what it is waiting for: {text:?}"
        );
        assert!(text.ends_with("s"), "{text:?}");

        // English reads the same fact in English.
        app.lang = crate::tui::i18n::lang_en();
        let (_, english, _) = status_summary(&app, &theme);
        assert!(
            english.starts_with("waiting for the provider:"),
            "{english:?}"
        );

        // Expired: nothing to say.
        app.lang = crate::tui::i18n::lang_es();
        if let Some(s) = app.active_session_mut() {
            s.provider_wait_until =
                Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
        }
        let (_, after, _) = status_summary(&app, &theme);
        assert!(!after.contains("esperando al proveedor"), "{after:?}");
    }

    #[test]
    fn no_compaction_in_flight_does_not_show_the_activity_line() {
        let app = App::default();
        let theme = Theme::default();
        let (_, text, _) = status_summary(&app, &theme);
        assert!(
            !text.contains("compactando"),
            "must not show the compacting line when nothing is compacting: {text:?}"
        );
    }
}

#[cfg(test)]
mod narrow_header_tests {
    use super::*;
    use crate::tui::app_bar::BranchDeltas;
    use crate::tui::app_session_spend::SessionSpend;
    use ratatui::{backend::TestBackend, Terminal};

    fn header(width: u16) -> String {
        let mut app = App::default();
        app.set_session_spend_for_tests(SessionSpend {
            usd: 0.0086,
            calls: 2,
            ..Default::default()
        });
        // A long folder name is what competes with the money for the room.
        app.project_label =
            "~/proyectos/a-rather-long-folder-name/with/more/levels/blazer".to_string();
        let theme = Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(width, 2)).unwrap();
        terminal
            .draw(|f| render_top_bar(f, f.area(), &mut app, &theme))
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect()
    }

    /// The same header, painted from an app the test built: the width decides
    /// the room and `[ui.bar]` decides what asks for it.
    fn screen(app: &mut App, width: u16) -> String {
        let theme = Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(width, 2)).unwrap();
        terminal
            .draw(|f| render_top_bar(f, f.area(), app, &theme))
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect()
    }

    /// The bar at the bottom, painted from an app the test built: the branch
    /// lives here since lote 135g (06-12), not beside the folder at the top.
    fn status_bar(app: &mut App, width: u16) -> String {
        let theme = Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(width, 1)).unwrap();
        terminal
            .draw(|f| render_status_bar(f, f.area(), app, &theme))
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect()
    }

    /// The branch left the status bar when it moved under the composer (13-12,
    /// «rama abajo»): neither bar paints it, however much it was asked for and
    /// however much has been read. The mode line is the one place now, and it
    /// has its own tests (`render::mode_line_branch_tests`).
    #[test]
    fn the_bars_paint_no_branch_even_when_asked_for() {
        let mut app = App::default();
        app.project_label = "~/proyectos/blazer".to_string();
        app.bar.prefs.branch = true;
        app.bar.branch = Some("fix/lote135g".to_string());
        app.bar.deltas = BranchDeltas {
            ahead: 2,
            behind: 1,
        };

        let bottom = status_bar(&mut app, 120);
        assert!(!bottom.contains('⎇'), "the status bar still paints it: {bottom}");
        let top = screen(&mut app, 120);
        assert!(!top.contains('⎇'), "the top bar still paints it: {top}");
        assert!(!top.contains("fix/lote135g"), "{top}");
    }

    /// Lote 135g — the status bar is short and the legend on the right gives
    /// way whole: a key that no longer fits is not painted half a word.
    /// Encargo 265 took the mode span out of this bar, so the legend fits at
    /// 20 columns now; 16 is where the room runs out.
    #[test]
    fn the_shortcuts_go_whole_when_the_room_runs_out() {
        let mut app = App::default();
        app.project_label = "~/proyectos/blazer".to_string();

        let wide = status_bar(&mut app, 120);
        assert!(wide.contains("/help"), "there is room for the legend: {wide}");

        let narrow = status_bar(&mut app, 16);
        assert!(!narrow.contains("/help"), "the legend gave way: {narrow}");
    }

    /// Lote 135e — `[ui.bar] spend = false` takes the money out of the bar, and
    /// the columns it was reserving go back to the left side: `right_needed`
    /// asks `spend_text_for_the_bar`, so a figure nobody paints cannot keep
    /// squeezing the title and the folder (the same bug the 03-12 subscription
    /// fix closed, one switch further out).
    #[test]
    fn the_money_leaves_the_bar_when_the_file_says_so() {
        let folder = "~/proyectos/blazer/intern/relevos/lote-135e";
        let mut app = App::default();
        app.set_session_spend_for_tests(SessionSpend {
            usd: 0.0086,
            calls: 2,
            ..Default::default()
        });
        app.project_label = folder.to_string();

        // The folder is what comes after the clock and before the gap the
        // right-aligned figures leave. How much of it survives is the measure of
        // the room the money is holding.
        let tail = |screen: &str| -> String {
            screen
                .split(" · ")
                .nth(1)
                .unwrap_or_default()
                .split("  ")
                .next()
                .unwrap_or_default()
                .trim()
                .to_string()
        };

        let with_money = screen(&mut app, 100);
        assert!(with_money.contains("$0.0086"), "{with_money}");
        assert!(
            !with_money.contains(folder),
            "the folder gives way to the price: {with_money}"
        );
        let squeezed = tail(&with_money);

        app.bar.prefs.spend = false;
        let without = screen(&mut app, 100);
        assert!(!without.contains('$'), "no price at all: {without}");
        let roomier = tail(&without);
        assert!(
            roomier.chars().count() > squeezed.chars().count(),
            "the room the price held is the folder's again: {squeezed:?} -> {roomier:?}"
        );
    }

    // The screenshot case: a narrow terminal. The money used to be the first
    // thing dropped; now the left side (title, folder) gives way.
    #[test]
    fn a_narrow_header_keeps_the_spend_and_shortens_the_left_side() {
        for width in [60u16, 77, 90] {
            let screen = header(width);
            assert!(screen.contains("$0.0086"), "{width} columns: {screen}");
            assert!(screen.contains("BLAZER"), "{width} columns: {screen}");
        }
    }

    // Decision of 03-12: `$0.00+` on a plan is a price that does not exist.
    // The bar shows the plan's own windows when the provider announces them,
    // and the word when it does not.
    #[test]
    fn a_subscription_shows_its_use_and_never_a_price() {
        let mut app = App::default();
        app.connection_snapshot.provider = Some("chatgpt".to_string());
        app.set_session_spend_for_tests(SessionSpend {
            usd: 0.0,
            calls: 3,
            unpriced: 3,
            ..Default::default()
        });
        app.project_label = "~/proyectos/blazer".to_string();
        let theme = Theme::default();

        let mut terminal = Terminal::new(TestBackend::new(120, 2)).unwrap();
        terminal
            .draw(|f| render_top_bar(f, f.area(), &mut app, &theme))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(!screen.contains("$0.00"), "no price on a plan: {screen}");
        assert!(screen.contains("suscripción"), "{screen}");

        // With the windows the provider sends, those are the figure: the word
        // steps aside.
        app.usage_windows = vec![blazer_common::usage::UsageWindow {
            label: "5h".to_string(),
            used_percent: 12.0,
            window_minutes: 300,
            resets_at_unix: None,
        }];
        let mut terminal = Terminal::new(TestBackend::new(120, 2)).unwrap();
        terminal
            .draw(|f| render_top_bar(f, f.area(), &mut app, &theme))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(!screen.contains("$0.00"), "{screen}");
        assert!(screen.contains("5h 88%"), "{screen}");
        assert!(!screen.contains("suscripción"), "{screen}");
    }

    /// 03-12, en modo servidor: la sesión estaba en «ChatGPT (suscripción)» y
    /// la barra seguía enseñando `$0.00+`. El proveedor que la barra miraba era
    /// el **del servidor** (local), no el de la sesión, así que la suscripción
    /// nunca llegaba a la rama que pinta ventanas.
    #[test]
    fn a_session_on_a_subscription_never_shows_the_servers_price() {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.connection_snapshot.mode = Some("server".into());
        app.connection_snapshot.server_url = Some("http://127.0.0.1:1".into());
        // El servidor, por su cuenta, está en un modelo local.
        app.server_backend_state = Some(
            serde_json::from_value(serde_json::json!({
                "activeProviderId": "local",
                "activeProviderLabel": "Local",
                "activeModel": "inkling-2-mini",
                "providers": [
                    {
                        "id": "local",
                        "label": "Local",
                        "provider": "openai",
                        "baseUrl": "http://local",
                        "activeModel": "inkling-2-mini",
                        "models": ["inkling-2-mini"],
                        "contextSize": 350000
                    },
                    {
                        "id": "chatgpt",
                        "label": "ChatGPT (suscripción)",
                        "provider": "openai",
                        "baseUrl": "https://chatgpt.com/backend-api/codex",
                        "activeModel": "gpt-6.2-sol",
                        "models": ["gpt-6.2-sol"],
                        "contextSize": 400000
                    }
                ]
            }))
            .unwrap(),
        );
        // Y esta sesión va por la suscripción, que es lo que la barra tiene que
        // contar: sus ventanas.
        app.set_focused_session_pair(Some("chatgpt".into()), Some("gpt-6.2-sol".into()))
            .expect("the session takes the pair");
        app.set_session_spend_for_tests(SessionSpend {
            usd: 0.0,
            calls: 3,
            unpriced: 3,
            ..Default::default()
        });
        app.project_label = "~/proyectos/blazer".to_string();

        let mut terminal = Terminal::new(TestBackend::new(120, 2)).unwrap();
        terminal
            .draw(|f| render_top_bar(f, f.area(), &mut app, &Theme::default()))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(!screen.contains("$0.00"), "no price on a plan: {screen}");
        assert!(screen.contains("suscripción"), "{screen}");

        // Y un 429 con la ventana llena la pinta: la cuenta la dice el servidor
        // en la misma respuesta que la rechaza.
        app.usage_windows = vec![blazer_common::usage::UsageWindow {
            label: "5h".to_string(),
            used_percent: 100.0,
            window_minutes: 300,
            resets_at_unix: None,
        }];
        let mut terminal = Terminal::new(TestBackend::new(120, 2)).unwrap();
        terminal
            .draw(|f| render_top_bar(f, f.area(), &mut app, &Theme::default()))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(!screen.contains("$0.00"), "{screen}");
        assert!(screen.contains("5h 0%"), "a hundred spent, nothing left: {screen}");
    }

    /// A subscription paints no price, so it may not reserve one either.
    ///
    /// The bar measured its right-hand side with `session_spend().header_text()`
    /// — `$9999.99` for a plan whose turns are all unpriced — and handed those
    /// columns to a figure that is never drawn, which cut the title and the
    /// folder (03-12). What it reserves now is what it paints, so the number in
    /// the ledger cannot change a screen that does not show it.
    #[test]
    fn a_subscription_reserves_the_room_it_paints_and_no_more() {
        let header_with_price = |usd: f64| {
            let mut app = App::default();
            app.lang = crate::tui::i18n::lang_es();
            app.connection_snapshot.provider = Some("chatgpt".to_string());
            app.set_session_spend_for_tests(SessionSpend {
                usd,
                calls: 3,
                unpriced: 0,
                ..Default::default()
            });
            app.project_label =
                "~/proyectos/a-rather-long-folder-name/with/more/levels/blazer".to_string();
            let mut terminal = Terminal::new(TestBackend::new(96, 2)).unwrap();
            terminal
                .draw(|f| render_top_bar(f, f.area(), &mut app, &Theme::default()))
                .unwrap();
            let screen: String = terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|c| c.symbol())
                .collect();
            assert!(!screen.contains("$"), "no price on a plan: {screen}");
            screen
        };

        assert_eq!(
            header_with_price(0.0),
            header_with_price(9_999.99),
            "a price the bar does not paint cannot take room from the title"
        );
    }

    /// The bar describes the session on screen, not the server: a ChatGPT
    /// session on a server that runs the local model is still a subscription,
    /// and `$0.00+` is a price that does not exist (03-12).
    #[test]
    fn a_subscription_session_shows_no_price_even_when_the_server_is_local() {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.connection_snapshot.mode = Some("server".into());
        app.connection_snapshot.server_url = Some("http://127.0.0.1:9".into());
        app.server_backend_state = Some(
            serde_json::from_value(serde_json::json!({
                "activeProviderId": "local",
                "activeProviderLabel": "Local",
                "activeModel": "inkling-2-mini",
                "providers": [{
                    "id": "local", "label": "Local", "provider": "openai",
                    "baseUrl": "http://server:8181", "activeModel": "inkling-2-mini",
                    "models": ["inkling-2-mini"]
                }]
            }))
            .unwrap(),
        );
        app.active_session_mut().unwrap().provider_id = Some("chatgpt".into());
        app.active_session_mut().unwrap().model = Some("gpt-6-astra".into());
        app.set_session_spend_for_tests(SessionSpend {
            usd: 0.0,
            calls: 3,
            unpriced: 3,
            ..Default::default()
        });

        let mut terminal = Terminal::new(TestBackend::new(140, 2)).unwrap();
        terminal
            .draw(|f| render_top_bar(f, f.area(), &mut app, &Theme::default()))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(!screen.contains("$0.00"), "no price on a plan: {screen}");
        assert!(screen.contains("suscripción"), "the plan, not a price: {screen}");
        assert!(screen.contains("gpt-6-astra"), "the session's model: {screen}");
        assert!(!screen.contains("inkling"), "not the server's: {screen}");
    }

    /// The windows belong to the account that announced them. Carried from a
    /// ChatGPT session to a metered one they read as that provider's allowance
    /// (03-12: `5h 100%` beside another provider's price).
    #[test]
    fn the_windows_of_one_provider_do_not_follow_the_person_to_another() {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.connection_snapshot.mode = Some("direct".into());
        app.active_session_mut().unwrap().provider_id = Some("chatgpt".into());
        app.active_session_mut().unwrap().model = Some("gpt-6-astra".into());
        let id = app.active_session_id.clone().unwrap();
        app.handle_session_agent_message(
            &id,
            blazer_core::AgentMessage::UsageWindows(vec![blazer_common::usage::UsageWindow {
                label: "5h".to_string(),
                used_percent: 100.0,
                window_minutes: 300,
                resets_at_unix: None,
            }]),
        );

        // The same window, on the provider that announced it: it is the
        // figure, and the plan has no price.
        app.set_session_spend_for_tests(SessionSpend {
            usd: 0.0,
            calls: 3,
            unpriced: 3,
            ..Default::default()
        });
        let mut terminal = Terminal::new(TestBackend::new(140, 2)).unwrap();
        terminal
            .draw(|f| render_top_bar(f, f.area(), &mut app, &Theme::default()))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(screen.contains("5h 0%"), "what is left, on its own provider: {screen}");

        // Now the session moves to a metered provider: its own price, and no
        // left-over window from the other account.
        app.active_session_mut().unwrap().provider_id = Some("mistral".into());
        app.active_session_mut().unwrap().model = Some("mistral-large".into());
        app.set_session_spend_for_tests(SessionSpend {
            usd: 0.0086,
            calls: 2,
            ..Default::default()
        });
        let mut terminal = Terminal::new(TestBackend::new(140, 2)).unwrap();
        terminal
            .draw(|f| render_top_bar(f, f.area(), &mut app, &Theme::default()))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(screen.contains("$0.0086"), "{screen}");
        assert!(!screen.contains("5h"), "another account's window: {screen}");
    }

    /// A child on another provider announces its own account's windows, and the
    /// bar used to paint them beside the pair on screen because the child's
    /// panel has no provider of its own: on 13-12 a ChatGPT sub-agent's
    /// `5h 67%` appeared next to a Muse Ember turn on OpenRouter (lote 226).
    /// The account a child spends is not the account of the pair on screen.
    #[test]
    fn a_subagents_windows_do_not_speak_for_the_pair_on_screen() {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.connection_snapshot.mode = Some("direct".into());
        app.active_session_mut().unwrap().provider_id = Some("openrouter".into());
        app.active_session_mut().unwrap().model = Some("muse-ember-1.1:free".into());
        let parent = app.active_session_id.clone().unwrap();
        let mut child = crate::tui::session_state::TuiSessionState::new("child-1".into());
        child.is_subagent = true;
        child.parent_session_id = Some(parent);
        app.sessions.insert("child-1".into(), child);
        app.set_session_spend_for_tests(SessionSpend {
            usd: 0.0,
            calls: 3,
            ..Default::default()
        });

        // The child answers for a ChatGPT account: its 5h window is not the
        // meter of an OpenRouter turn.
        app.handle_session_agent_message(
            "child-1",
            blazer_core::AgentMessage::UsageWindows(vec![blazer_common::usage::UsageWindow {
                label: "5h".to_string(),
                used_percent: 67.0,
                window_minutes: 300,
                resets_at_unix: None,
            }]),
        );
        let mut terminal = Terminal::new(TestBackend::new(140, 2)).unwrap();
        terminal
            .draw(|f| render_top_bar(f, f.area(), &mut app, &Theme::default()))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            !screen.contains("5h"),
            "a child's account is not the pair on screen: {screen}"
        );

        // The pair on screen announcing its own windows: those are the figure.
        let parent = app.active_session_id.clone().unwrap();
        app.handle_session_agent_message(
            &parent,
            blazer_core::AgentMessage::UsageWindows(vec![blazer_common::usage::UsageWindow {
                label: "5h".to_string(),
                used_percent: 67.0,
                window_minutes: 300,
                resets_at_unix: None,
            }]),
        );
        let mut terminal = Terminal::new(TestBackend::new(140, 2)).unwrap();
        terminal
            .draw(|f| render_top_bar(f, f.area(), &mut app, &Theme::default()))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            screen.contains("5h"),
            "the pair's own windows are still painted: {screen}"
        );
    }

    /// A metered provider keeps its price: two instruments, two currencies.
    #[test]
    fn a_metered_provider_still_shows_its_price() {
        let mut app = App::default();
        app.connection_snapshot.provider = Some("mistral".to_string());
        app.set_session_spend_for_tests(SessionSpend {
            usd: 0.0086,
            calls: 2,
            ..Default::default()
        });
        let mut terminal = Terminal::new(TestBackend::new(120, 2)).unwrap();
        terminal
            .draw(|f| render_top_bar(f, f.area(), &mut app, &Theme::default()))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(screen.contains("$0.0086"), "{screen}");
        assert!(!screen.contains("suscripción"), "{screen}");
    }

    #[test]
    fn a_wide_header_keeps_both() {
        let screen = header(140);
        assert!(
            screen.contains("$0.0086") && screen.contains("blazer"),
            "{screen}"
        );
    }

    /// The bar reads the pair the SESSION is on, not the server's default.
    ///
    /// Audited 03-12 against 223b1dff (22-09): there the windows were painted
    /// whenever the TUI knew them, whatever the provider was. Since 41e46a95
    /// the bar only shows them when the provider is a subscription, and the
    /// checker is fed `active_provider_and_model()`, which in server mode is
    /// the server's active pair. A session left on ChatGPT, with a server
    /// whose default is the local model, keeps reading `$0.00+` — the 03-12
    /// report — without one line of `/status` disagreeing with it, because
    /// `/status` does read the session's pair.
    #[test]
    fn a_subscription_session_never_shows_a_price_though_the_server_default_is_another_provider() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.connection_snapshot.mode = Some("server".into());
        app.connection_snapshot.server_url = Some("http://127.0.0.1:9".into());
        app.server_backend_state = Some(
            serde_json::from_value(serde_json::json!({
                "activeProviderId": "local",
                "activeProviderLabel": "Local",
                "activeModel": "inkling-2-mini",
                "providers": [{
                    "id": "local",
                    "label": "Local",
                    "provider": "openai",
                    "baseUrl": "http://local",
                    "activeModel": "inkling-2-mini",
                    "models": ["inkling-2-mini"]
                }]
            }))
            .unwrap(),
        );
        app.set_focused_session_pair(Some("chatgpt".into()), Some("gpt-6.2-sol".into()))
            .expect("the session keeps its own pair");
        app.set_session_spend_for_tests(SessionSpend {
            usd: 0.0,
            calls: 3,
            unpriced: 3,
            ..Default::default()
        });

        // With the windows the provider announced, those are the figures.
        app.usage_windows = vec![blazer_common::usage::UsageWindow {
            label: "5h".to_string(),
            used_percent: 12.0,
            window_minutes: 300,
            resets_at_unix: None,
        }];
        let screen = top_bar(&mut app);
        assert!(
            !screen.contains("$0.00"),
            "a subscription is not a price, whatever the server's default is: {screen}"
        );
        assert!(
            screen.contains("5h 88%"),
            "the windows the subscription announced must be the figure: {screen}"
        );

        // Without them, the word — not a figure the plan never charged.
        app.usage_windows.clear();
        let screen = top_bar(&mut app);
        assert!(
            !screen.contains("$0.00"),
            "no windows is still not a price: {screen}"
        );
        assert!(screen.contains("suscripción"), "{screen}");
    }

    fn top_bar(app: &mut App) -> String {
        let mut terminal = Terminal::new(TestBackend::new(120, 2)).unwrap();
        terminal
            .draw(|f| render_top_bar(f, f.area(), app, &Theme::default()))
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect()
    }

    /// Encargo 274: with a message in the queue the bottom bar said «1 en
    /// cola» twice — once inside the shortcuts and once at the end of the row.
    #[test]
    fn a_queued_message_is_counted_once_on_the_bar() {
        use blazer_core::command_queue::{CommandPriority, QueuedCommand};
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.command_queue().push(
            QueuedCommand::SlashCommand("/lang en".into()),
            CommandPriority::Normal,
        );
        let bar = status_bar(&mut app, 120);
        let count = bar.matches("en cola").count();
        assert_eq!(count, 1, "the queue is counted once, not twice: {bar:?}");
    }
}

#[cfg(test)]
mod context_keys_tests {
    use super::*;

    /// The bar used to say `/help` whatever was happening. Codex and Vibe paint
    /// the two or three keys that apply to the state you are in; a fixed
    /// `/help` teaches nobody that Esc stops a turn.
    fn bar(app: &App) -> String {
        shortcut_text_for_tests(app)
    }

    fn working() -> App {
        let mut app = App::default();
        app.status = AppStatus::Generating;
        app
    }

    fn with_a_subagent() -> App {
        let mut app = App::default();
        app.status = AppStatus::Ready;
        let parent = app.active_session_id.clone().expect("a session");
        let mut child = crate::tui::session_state::TuiSessionState::new("child-1".into());
        child.is_subagent = true;
        child.parent_session_id = Some(parent);
        app.sessions.insert("child-1".into(), child);
        app
    }

    #[test]
    fn an_idle_bar_still_offers_the_help() {
        let mut app = App::default();
        app.status = AppStatus::Ready;
        assert_eq!(bar(&app), "/help");
    }

    #[test]
    fn a_working_bar_says_esc_stops_it() {
        let app = working();
        let hint = bar(&app);
        assert!(hint.contains("Esc"), "{hint:?}");
        assert!(hint.to_lowercase().contains("cancel"), "{hint:?}");
    }

    /// The maintainer asked for this one by name (audit #28): the bar says how
    /// to reach the sub-agents when there are any. The chord moved from
    /// Shift+Tab to Ctrl+Tab on 07-12, when Shift+Tab became the mode's key;
    /// the bar has to say the one that works.
    #[test]
    fn a_bar_with_subagents_names_ctrl_tab() {
        let app = with_a_subagent();
        let hint = bar(&app);
        assert!(hint.contains("Ctrl+Tab"), "{hint:?}");
        assert!(
            !hint.contains("Shift+Tab"),
            "the bar still names the key that now changes the mode: {hint:?}"
        );
        assert!(hint.contains("sub"), "{hint:?}");
    }

    #[test]
    fn the_keys_of_the_state_speak_both_languages() {
        let mut english = working();
        english.lang = crate::tui::i18n::lang_en();
        let spanish = bar(&working());
        let hint = bar(&english);
        assert_ne!(spanish, hint, "the bar reads the same in both languages");
        assert!(hint.contains("Esc cancel"), "{hint:?}");
        assert!(!hint.contains("{missing"), "{hint:?}");

        let mut english = with_a_subagent();
        english.lang = crate::tui::i18n::lang_en();
        let hint = bar(&english);
        assert!(hint.contains("sub-agents"), "{hint:?}");
        assert!(!hint.contains("{missing"), "{hint:?}");
    }

    /// The state that already has a longer line keeps it: a question needs its
    /// keys more than the bar needs to advertise Esc.
    #[test]
    fn a_question_in_front_keeps_its_own_line() {
        let mut app = with_a_subagent();
        app.status = AppStatus::WaitingUserInput;
        assert_eq!(bar(&app), tr!(&app, "user-input-hint").to_string());
    }
}
