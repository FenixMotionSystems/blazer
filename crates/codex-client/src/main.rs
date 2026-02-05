use anyhow::Result;
use crossterm::{
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
    event::{DisableMouseCapture, EnableMouseCapture},
};
use ratatui::{
    backend::CrosstermBackend,
    Terminal,
};
use std::io;

mod tui;
pub mod llm;
mod session;
mod workspace;

#[cfg(feature = "demo")]
mod demo;

#[tokio::main]
async fn main() -> Result<()> {
    // Parse args
    let args: Vec<String> = std::env::args().collect();
    let demo_mode = args.contains(&"--demo".to_string());
    
    // Setup terminal
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    // Run app
    let res = if demo_mode {
        #[cfg(feature = "demo")]
        {
            demo::run_demo(&mut terminal).await
        }
        #[cfg(not(feature = "demo"))]
        {
            eprintln!("Demo mode not available. Rebuild with --features demo");
            Ok(())
        }
    } else {
        tui::run_app(&mut terminal).await
    };

    // Restore terminal
    disable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableMouseCapture
    )?;
    terminal.show_cursor()?;

    if let Err(err) = res {
        eprintln!("Error: {:?}", err);
    }

    Ok(())
}

