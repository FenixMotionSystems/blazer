use crate::tr;
use crate::tui::theme::Theme;
use crate::tui::utils::{BLAZER_LOGO, RAIN_CHARS};
use crate::tui::App;
use ratatui::{
    layout::{Alignment, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
    Frame,
};

pub fn render_startup(f: &mut Frame, app: &App, theme: &Theme) {
    let area = f.area();
    let bg = theme.bg;

    // Matrix rain background
    f.render_widget(
        Paragraph::new(matrix_rain_lines(area, app.anim_frame(), bg)),
        area,
    );

    // Centered logo
    let logo_width = 60;
    let logo_height = 15;
    let logo_area = Rect::new(
        (area.width.saturating_sub(logo_width)) / 2,
        (area.height.saturating_sub(logo_height)) / 2,
        logo_width.min(area.width),
        logo_height.min(area.height),
    );

    let logo_lines: Vec<Line> = BLAZER_LOGO
        .iter()
        .map(|&l| {
            Line::from(Span::styled(
                l,
                Style::default()
                    .fg(theme.primary)
                    .add_modifier(Modifier::BOLD),
            ))
        })
        .collect();

    f.render_widget(
        Paragraph::new(logo_lines)
            .alignment(Alignment::Center)
            .block(Block::default().borders(Borders::NONE)),
        logo_area,
    );

    // Startup progress
    let progress_area = Rect::new(
        (area.width.saturating_sub(40)) / 2,
        logo_area.y + logo_area.height + 2,
        40.min(area.width),
        1,
    );

    let dots = ".".repeat((app.anim_frame() as usize / 5) % 4);
    f.render_widget(
        Paragraph::new(format!("{}{}", tr!(app, "startup-message"), dots))
            .alignment(Alignment::Center)
            .style(Style::default().fg(theme.fg_dim)),
        progress_area,
    );
}

fn splash_hash(x: u16, y: u16, frame: u64) -> u64 {
    let mut v = (x as u64).wrapping_mul(6364136223846793005)
        ^ (y as u64).wrapping_mul(1442695040888963407)
        ^ frame.wrapping_mul(2654435761);
    v ^= v >> 30;
    v = v.wrapping_mul(0xbf58476d1ce4e5b9);
    v ^= v >> 27;
    v = v.wrapping_mul(0x94d049bb133111eb);
    v ^= v >> 31;
    v
}

fn splash_rain_char(x: u16, y: u16, frame: u64) -> char {
    RAIN_CHARS[(splash_hash(x, y, frame) as usize) % RAIN_CHARS.len()]
}

fn splash_rain_brightness(x: u16, y: u16, frame: u64, height: u16) -> u8 {
    let col_seed = splash_hash(x, 0xffff, 0);
    let speed = ((col_seed % 3) + 2) as u64; // 2-4
    let phase = (col_seed >> 8) % (height as u64 + 20);
    let cycle = height as u64 + 14;
    let head = (frame * speed / 4 + phase) % cycle;
    let y64 = y as u64;

    if head >= height as u64 {
        return 0;
    }
    if y64 == head {
        255
    } else if y64 < head {
        let dist = head - y64;
        if dist <= 8 {
            ((8 - dist) * 28 + 20).min(255) as u8
        } else {
            0
        }
    } else {
        0
    }
}

fn splash_rain_color(b: u8, bg: Color) -> Color {
    if b >= 220 {
        Color::White
    } else if b >= 140 {
        Color::Rgb(b / 5, b, b / 4)
    } else if b > 0 {
        Color::Rgb(0, b.max(35), 20)
    } else {
        bg
    }
}

/// Full-screen Matrix rain lines for a given frame. Shared by the startup
/// splash and the `/matrix` easter egg.
fn matrix_rain_lines(area: Rect, frame: u64, bg: Color) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for y in 0..area.height {
        let mut spans = Vec::new();
        for x in 0..area.width {
            let b = splash_rain_brightness(x, y, frame, area.height);
            let c = splash_rain_char(x, y, frame);
            spans.push(Span::styled(
                c.to_string(),
                Style::default().fg(splash_rain_color(b, bg)),
            ));
        }
        lines.push(Line::from(spans));
    }
    lines
}

/// `/matrix` easter egg: the splash rain on its own (no logo, no progress),
/// driven by wall-clock time so it looks identical regardless of tick rate.
pub fn render_matrix_rain(f: &mut Frame, app: &App, theme: &Theme) {
    let area = f.area();
    let frame = app
        .matrix_started
        .map(|t| (t.elapsed().as_millis() / 100) as u64)
        .unwrap_or(0);
    f.render_widget(
        Paragraph::new(matrix_rain_lines(area, frame, theme.bg)),
        area,
    );
}
