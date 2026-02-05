use ratatui::style::Color;

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct Theme {
    // Base colors
    pub bg: Color,
    pub bg_alt: Color,
    pub bg_darker: Color,
    pub fg: Color,
    pub fg_dim: Color,
    
    // Accents
    pub primary: Color,
    pub secondary: Color,
    pub accent: Color,
    
    // Semantic
    pub success: Color,
    pub warning: Color,
    pub error: Color,
    pub info: Color,
    
    // Message bubbles
    pub user_bubble_bg: Color,
    pub user_bubble_border: Color,
    pub assistant_bubble_bg: Color,
    pub assistant_bubble_border: Color,
    pub tool_bubble_bg: Color,
    pub tool_bubble_border: Color,
    
    // Thinking
    pub thinking_bg: Color,
    pub thinking_border: Color,
    pub thinking_text: Color,
    
    // Diff colors
    pub diff_added: Color,
    pub diff_removed: Color,
    pub diff_modified: Color,
}

impl Default for Theme {
    fn default() -> Self {
        Self::catppuccin_mocha()
    }
}

impl Theme {
    pub fn catppuccin_mocha() -> Self {
        Self {
            // Base (Catppuccin Mocha)
            bg: Color::Rgb(30, 30, 46),           // #1e1e2e
            bg_alt: Color::Rgb(49, 50, 68),       // #313244
            bg_darker: Color::Rgb(17, 17, 27),    // #11111b
            fg: Color::Rgb(205, 214, 244),        // #cdd6f4
            fg_dim: Color::Rgb(127, 132, 156),    // #7f849c
            
            // Accents with BLUE predominant
            primary: Color::Rgb(137, 180, 250),   // #89b4fa (blue)
            secondary: Color::Rgb(180, 190, 254), // #b4befe (lavender)
            accent: Color::Rgb(116, 199, 236),    // #74c7ec (sky)
            
            // Semantic
            success: Color::Rgb(166, 227, 161),   // #a6e3a1 (green)
            warning: Color::Rgb(249, 226, 175),   // #f9e2af (yellow)
            error: Color::Rgb(243, 139, 168),     // #f38ba8 (red)
            info: Color::Rgb(148, 226, 213),      // #94e2d5 (teal)
            
            // Message bubbles (WhatsApp style)
            user_bubble_bg: Color::Rgb(137, 180, 250),      // Blue for user
            user_bubble_border: Color::Rgb(116, 199, 236),
            assistant_bubble_bg: Color::Rgb(49, 50, 68),    // Gray for assistant
            assistant_bubble_border: Color::Rgb(88, 91, 112),
            tool_bubble_bg: Color::Rgb(17, 17, 27),         // Darker for tools
            tool_bubble_border: Color::Rgb(137, 180, 250),  // Blue border
            
            // Thinking blocks
            thinking_bg: Color::Rgb(30, 30, 46),
            thinking_border: Color::Rgb(88, 91, 112),
            thinking_text: Color::Rgb(127, 132, 156),
            
            // Diff colors
            diff_added: Color::Rgb(166, 227, 161),    // Green
            diff_removed: Color::Rgb(243, 139, 168),  // Red
            diff_modified: Color::Rgb(249, 226, 175), // Yellow
        }
    }
    
    #[allow(dead_code)]
    pub fn load_from_toml(path: &std::path::Path) -> anyhow::Result<Self> {
        let _content = std::fs::read_to_string(path)?;
        // TODO: Parse TOML and convert to Theme
        // For now, return default
        Ok(Self::default())
    }
}
