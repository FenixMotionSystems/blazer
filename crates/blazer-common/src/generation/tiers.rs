use super::types::{GenerationKind, GenerationProvider};
use serde::{Deserialize, Serialize};

/// The three canonical tier slots per media axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GenerationTierId {
    #[serde(alias = "spark")]
    Cost,
    #[serde(alias = "flame")]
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

    pub fn default_nickname(&self) -> &'static str {
        match self {
            Self::Cost => "Spark",
            Self::Speed => "Flame",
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
    /// Model endpoint or identifier (e.g. "openai/gpt-image-2.5/flare/text-to-image" or "flare")
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
}

impl GenerationTierConfig {
    pub fn new(
        id: GenerationTierId,
        nickname: impl Into<String>,
        axis: impl Into<String>,
        provider: GenerationProvider,
        model: impl Into<String>,
        default_effort: Option<String>,
    ) -> Self {
        Self {
            id,
            nickname: nickname.into(),
            axis: axis.into(),
            provider,
            model: model.into(),
            default_effort,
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
    fn default() -> Self {
        Self {
            image: vec![
                GenerationTierConfig::new(
                    GenerationTierId::Cost,
                    "Spark",
                    "coste",
                    GenerationProvider::Fal,
                    "meta/muse-image/text-to-image",
                    None,
                ),
                GenerationTierConfig::new(
                    GenerationTierId::Speed,
                    "Flame",
                    "velocidad",
                    GenerationProvider::Fal,
                    "openai/gpt-image-2.5/flare/text-to-image",
                    Some("medium".to_string()),
                ),
                GenerationTierConfig::new(
                    GenerationTierId::Quality,
                    "Blaze",
                    "calidad",
                    GenerationProvider::Fal,
                    "openai/gpt-image-2.5/sunburst/text-to-image",
                    Some("medium".to_string()),
                ),
            ],
            video: vec![
                GenerationTierConfig::new(
                    GenerationTierId::Cost,
                    "Spark",
                    "coste",
                    GenerationProvider::Fal,
                    "alibaba/wan-3.0/reference-to-video",
                    Some("720p".to_string()),
                ),
                GenerationTierConfig::new(
                    GenerationTierId::Speed,
                    "Flame",
                    "velocidad",
                    GenerationProvider::Fal,
                    "bytedance/seedance-2.0/reference-to-video",
                    Some("720p".to_string()),
                ),
                GenerationTierConfig::new(
                    GenerationTierId::Quality,
                    "Blaze",
                    "calidad",
                    GenerationProvider::Fal,
                    "minimax/h3-max/image-to-video",
                    Some("768P".to_string()),
                ),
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

    pub fn find_by_nick_or_id(&self, kind: GenerationKind, query: &str) -> Option<&GenerationTierConfig> {
        let q = query.trim().to_lowercase();
        self.tiers_for_kind(kind).iter().find(|t| {
            t.id.id_str().eq_ignore_ascii_case(&q)
                || t.nickname.eq_ignore_ascii_case(&q)
                || t.default_nickname_match(&q)
        })
    }
}

impl GenerationTierConfig {
    fn default_nickname_match(&self, q: &str) -> bool {
        self.id.default_nickname().eq_ignore_ascii_case(q)
    }
}
