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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GenerationTiersConfig {
    pub image: Vec<GenerationTierConfig>,
    pub video: Vec<GenerationTierConfig>,
}

impl Default for GenerationTiersConfig {
    /// Javiju's picks (2026-09-28): Muse for cost, Flare for speed, Sunburst
    /// for quality; video candidates Wan, Seedance and MiniMax H3.
    fn default() -> Self {
        use GenerationTierId::*;
        Self {
            image: vec![
                GenerationTierConfig::new(Cost, GenerationProvider::Fal, "muse", None),
                GenerationTierConfig::new(Speed, GenerationProvider::Fal, "flare", Some("medium")),
                GenerationTierConfig::new(Quality, GenerationProvider::Fal, "sunburst", Some("high")),
            ],
            video: vec![
                GenerationTierConfig::new(Cost, GenerationProvider::Fal, "wan", Some("720p")),
                GenerationTierConfig::new(Speed, GenerationProvider::Fal, "seedance", Some("720p")),
                GenerationTierConfig::new(Quality, GenerationProvider::Fal, "h3", Some("1080p")),
            ],
        }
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

    pub fn find_tier(&self, kind: GenerationKind, id: GenerationTierId) -> Option<&GenerationTierConfig> {
        self.tiers_for_kind(kind).iter().find(|t| t.id == id)
    }

    /// A tier by its id ("cost"), its nickname ("Ember", or whatever the
    /// person renamed it to) or its default nickname.
    pub fn find_by_nick_or_id(&self, kind: GenerationKind, query: &str) -> Option<&GenerationTierConfig> {
        let q = query.trim();
        self.tiers_for_kind(kind).iter().find(|t| {
            t.id.id_str().eq_ignore_ascii_case(q)
                || t.nickname.eq_ignore_ascii_case(q)
                || t.id.default_nickname().eq_ignore_ascii_case(q)
        })
    }
}
