use super::types::{GenerationKind, GenerationProvider};
use serde::{Deserialize, Serialize};

/// The three canonical tier slots per media axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GenerationTierId {
    // The first nicknames (Spark, Flame) are still read from old configs.
    #[serde(alias = "ember", alias = "spark")]
    Cost,
    #[serde(alias = "bolt", alias = "flame")]
    Speed,
    #[serde(alias = "blaze")]
    Quality,
}

impl GenerationTierId {
    pub fn id_str(&self) -> &'static str {
        match self {
            Self::Cost => "cost",
            Self::Speed => "speed",
            Self::Quality => "quality",
        }
    }

    /// Spark clashed with Meta's Muse Spark and Flare with GPT Image 2.5
    /// Flare, so the defaults are Ember, Bolt and Blaze (decided 2026-09-28).
    /// The video names are not decided yet; they share these until they are.
    pub fn default_nickname(&self) -> &'static str {
        match self {
            Self::Cost => "Ember",
            Self::Speed => "Bolt",
            Self::Quality => "Blaze",
        }
    }

    pub fn default_axis(&self) -> &'static str {
        match self {
            Self::Cost => "coste",
            Self::Speed => "velocidad",
            Self::Quality => "calidad",
        }
    }

    pub fn all() -> &'static [Self] {
        &[Self::Cost, Self::Speed, Self::Quality]
    }
}

/// Configuration for a specific tier slot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GenerationTierConfig {
    pub id: GenerationTierId,
    pub nickname: String,
    pub axis: String,
    pub provider: GenerationProvider,
    /// What `GenerationCatalog::resolve` takes: a family ("muse"), a fal
    /// endpoint id, or `openrouter:<model>`. A family lets one tier serve
    /// every operation the family can do.
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
}

impl GenerationTierConfig {
    pub fn new(
        id: GenerationTierId,
        provider: GenerationProvider,
        model: impl Into<String>,
        default_effort: Option<&str>,
    ) -> Self {
        Self {
            id,
            nickname: id.default_nickname().into(),
            axis: id.default_axis().into(),
            provider,
            model: model.into(),
            default_effort: default_effort.map(str::to_string),
        }
    }

    pub fn display_label(&self) -> String {
        format!("{} · {}", self.nickname, self.axis)
    }
}

/// Configuration holding the three slots for Image and the three slots for Video.
///
/// Each list falls back to its default on its own, so a file that only
/// changes the image tiers still loads (it used to fall back entirely, and
/// silently).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GenerationTiersConfig {
    #[serde(default = "default_image_tiers")]
    pub image: Vec<GenerationTierConfig>,
    #[serde(default = "default_video_tiers")]
    pub video: Vec<GenerationTierConfig>,
}

/// Javiju's picks (2026-09-28): Muse for cost, Flare for speed, Sunburst for
/// quality. Muse has no effort setting; Flare and Sunburst take `quality`.
fn default_image_tiers() -> Vec<GenerationTierConfig> {
    use GenerationTierId::*;
    vec![
        GenerationTierConfig::new(Cost, GenerationProvider::Fal, "muse", None),
        GenerationTierConfig::new(Speed, GenerationProvider::Fal, "flare", Some("medium")),
        GenerationTierConfig::new(Quality, GenerationProvider::Fal, "sunburst", Some("high")),
    ]
}

/// Video candidates Javiju named: Wan, Seedance and MiniMax H3. For video the
/// effort is the resolution.
fn default_video_tiers() -> Vec<GenerationTierConfig> {
    use GenerationTierId::*;
    vec![
        GenerationTierConfig::new(Cost, GenerationProvider::Fal, "wan", Some("720p")),
        GenerationTierConfig::new(Speed, GenerationProvider::Fal, "seedance", Some("720p")),
        GenerationTierConfig::new(Quality, GenerationProvider::Fal, "h3", Some("1080p")),
    ]
}

impl Default for GenerationTiersConfig {
    fn default() -> Self {
        Self {
            image: default_image_tiers(),
            video: default_video_tiers(),
        }
    }
}

impl GenerationTiersConfig {
    /// `~/.blazer/generation.json`: the TUI's own tiers (the server keeps its
    /// own; they are never synced).
    pub fn home_path() -> Option<std::path::PathBuf> {
        // An explicit file wins (tests, and anyone who keeps it elsewhere).
        if let Some(path) = std::env::var_os("BLAZER_GENERATION_FILE").filter(|p| !p.is_empty()) {
            return Some(std::path::PathBuf::from(path));
        }
        std::env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .map(|home| {
                std::path::PathBuf::from(home)
                    .join(".blazer")
                    .join("generation.json")
            })
    }

    /// The tiers in `path`, or the defaults when there is no file or it does
    /// not parse. Accepts the tiers at the top level or under `"tiers"`.
    pub fn load_from(path: &std::path::Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .and_then(|value| {
                serde_json::from_value(value.get("tiers").cloned().unwrap_or(value)).ok()
            })
            .unwrap_or_default()
    }

    pub fn load() -> Self {
        Self::home_path()
            .map(|p| Self::load_from(&p))
            .unwrap_or_default()
    }

    pub fn save_to(&self, path: &std::path::Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        let partial = path.with_extension("json.part");
        std::fs::write(&partial, text)?;
        std::fs::rename(&partial, path)
    }
}

impl GenerationTiersConfig {
    pub fn tiers_for_kind(&self, kind: GenerationKind) -> &[GenerationTierConfig] {
        match kind {
            GenerationKind::Image => &self.image,
            GenerationKind::Video => &self.video,
        }
    }

    pub fn tiers_for_kind_mut(&mut self, kind: GenerationKind) -> &mut Vec<GenerationTierConfig> {
        match kind {
            GenerationKind::Image => &mut self.image,
            GenerationKind::Video => &mut self.video,
        }
    }

    pub fn find_tier(
        &self,
        kind: GenerationKind,
        id: GenerationTierId,
    ) -> Option<&GenerationTierConfig> {
        self.tiers_for_kind(kind).iter().find(|t| t.id == id)
    }

    /// A tier by its id ("cost"), its nickname ("Ember", or whatever the
    /// person renamed it to) or its default nickname.
    pub fn find_by_nick_or_id(
        &self,
        kind: GenerationKind,
        query: &str,
    ) -> Option<&GenerationTierConfig> {
        let q = query.trim();
        self.tiers_for_kind(kind).iter().find(|t| {
            t.id.id_str().eq_ignore_ascii_case(q)
                || t.nickname.eq_ignore_ascii_case(q)
                || t.id.default_nickname().eq_ignore_ascii_case(q)
        })
    }
}
