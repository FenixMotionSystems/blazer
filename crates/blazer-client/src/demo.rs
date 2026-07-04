// Demo mode - simplified version that compiles cleanly

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyModifiers};
use ratatui::{
    backend::Backend,
    layout::{Constraint, Direction, Layout},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Paragraph, Wrap},
    Terminal,
};
use std::time::Duration;

use crate::tui::theme::Theme;

pub struct DemoApp {
    messages: Vec<String>,
    input: String,
    theme: Theme,
}

impl DemoApp {
    fn new() -> Self {
        Self {
            messages: vec![
                "Welcome to Blazer Demo! 🚀".to_string(),
                "".to_string(),
                "This is a UI mockup. Type anything to see it rendered.".to_string(),
                "".to_string(),
                "Commands:".to_string(),
                "- Type 'example' to see a mock conversation".to_string(),
                "- Type anything else to see it echoed".to_string(),
                "- Press Ctrl+C to quit".to_string(),
            ],
            input: String::new(),
            theme: Theme::default(),
        }
    }

    fn handle_input(&mut self, input: String) {
        if input.trim().is_empty() {
            return;
        }

        self.messages.push(format!("You: {}", input));

        if input.to_lowercase().contains("example") {
            self.messages.push("".to_string());
            self.messages
                .push("Assistant: I'll help you with that!".to_string());
            self.messages.push("".to_string());
            self.messages
                .push("[🔧 read_file] Reading src/main.rs... ✓ 450ms".to_string());
            self.messages.push("".to_string());
            self.messages
                .push("I can see your main function. Let me suggest improvements...".to_string());
        } else {
            self.messages.push("".to_string());
            self.messages
                .push(format!("Assistant: You said: \"{}\"", input));
            self.messages.push(
                "In the full version, I would analyze and respond intelligently.".to_string(),
            );
        }

        // Keep only last 20 messages
        if self.messages.len() > 20 {
            self.messages.drain(0..self.messages.len() - 20);
        }
    }
}

pub async fn run_demo<B: Backend>(terminal: &mut Terminal<B>) -> Result<()> {
    let mut app = DemoApp::new();

    loop {
        terminal.draw(|f| {
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(3), // Top bar
                    Constraint::Min(0),    // Chat area
                    Constraint::Length(5), // Input area
                    Constraint::Length(1), // Bottom status
                ])
                .split(f.area());

            // Top bar
            let top_text = "CODEX • Demo Mode • Press Ctrl+C to quit";
            let top_bar = Paragraph::new(top_text)
                .style(
                    Style::default()
                        .fg(app.theme.primary)
                        .add_modifier(Modifier::BOLD),
                )
                .block(
                    Block::default()
                        .borders(Borders::BOTTOM)
                        .border_style(Style::default().fg(app.theme.primary)),
                );
            f.render_widget(top_bar, chunks[0]);

            // Chat area
            let chat_text: Vec<Line> = app
                .messages
                .iter()
                .map(|msg| Line::from(msg.clone()))
                .collect();

            let chat = Paragraph::new(chat_text)
                .style(Style::default().fg(app.theme.fg))
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(app.theme.bg_alt)),
                )
                .wrap(Wrap { trim: false });
            f.render_widget(chat, chunks[1]);

            // Input area
            let input_block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(app.theme.primary))
                .title(Span::styled(
                    " Type your message ",
                    Style::default()
                        .fg(app.theme.primary)
                        .add_modifier(Modifier::BOLD),
                ));

            let input_area = input_block.inner(chunks[2]);
            f.render_widget(input_block, chunks[2]);

            let input_text = Paragraph::new(Line::from(vec![
                Span::styled(
                    "▸ ",
                    Style::default()
                        .fg(app.theme.primary)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(&app.input),
                Span::styled("│", Style::default().fg(app.theme.primary)),
            ]))
            .style(Style::default().fg(app.theme.fg))
            .wrap(Wrap { trim: false });
            f.render_widget(input_text, input_area);

            // Bottom status
            let status_text = "● Demo Mode • Type 'example' to see mock conversation";
            let status = Paragraph::new(status_text).style(Style::default().fg(app.theme.info));
            f.render_widget(status, chunks[3]);
        })?;

        // Handle input
        if event::poll(Duration::from_millis(100))? {
            if let Event::Key(key) = event::read()? {
                match (key.code, key.modifiers) {
                    (KeyCode::Char('c'), KeyModifiers::CONTROL) => {
                        return Ok(());
                    }
                    (KeyCode::Char(c), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
                        app.input.push(c);
                    }
                    (KeyCode::Backspace, _) => {
                        app.input.pop();
                    }
                    (KeyCode::Enter, _) => {
                        let input = app.input.clone();
                        app.input.clear();
                        app.handle_input(input);
                    }
                    _ => {}
                }
            }
        }
    }
}
