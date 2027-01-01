use crate::lang::pick;
use serde::{Deserialize, Serialize};

/// Kind of media to generate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GenerationKind {
    Image,
    Video,
}

impl GenerationKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Image => pick("Image", "Imagen"),
            Self::Video => pick("Video", "Vídeo"),
        }
    }

    pub fn default_extension(&self) -> &'static str {
        match self {
            Self::Image => ".png",
            Self::Video => ".mp4",
        }
    }

    pub fn format_label(&self) -> &'static str {
        match self {
            Self::Image => pick("Format", "Formato"),
            Self::Video => pick("Duration", "Duración"),
        }
    }
}

/// Operation to perform within a media kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GenerationOperation {
    // Image operations
    #[serde(alias = "t2i", alias = "create", alias = "text_to_image")]
    CreateImage,
    #[serde(alias = "edit", alias = "edit_image")]
    EditImage,

    // Video operations
    #[serde(alias = "t2v", alias = "text_to_video")]
    TextToVideo,
    #[serde(alias = "i2v", alias = "image_to_video")]
    ImageToVideo,
    #[serde(alias = "ref", alias = "reference_to_video", alias = "reference")]
    ReferenceToVideo,
    #[serde(alias = "v2v", alias = "edit_video", alias = "video_to_video")]
    EditVideo,
    #[serde(alias = "continue", alias = "cont")]
    ContinueVideo,
}

impl GenerationOperation {
    pub fn kind(&self) -> GenerationKind {
        match self {
            Self::CreateImage | Self::EditImage => GenerationKind::Image,
            Self::TextToVideo
            | Self::ImageToVideo
            | Self::ReferenceToVideo
            | Self::EditVideo
            | Self::ContinueVideo => GenerationKind::Video,
        }
    }

    pub fn id_str(&self) -> &'static str {
        match self {
            Self::CreateImage => "t2i",
            Self::EditImage => "edit",
            Self::TextToVideo => "t2v",
            Self::ImageToVideo => "i2v",
            Self::ReferenceToVideo => "ref",
            Self::EditVideo => "v2v",
            Self::ContinueVideo => "continue",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::CreateImage => pick("Create", "Crear"),
            Self::EditImage => pick("Edit image", "Editar imagen"),
            Self::TextToVideo => pick("Text to video", "Texto a vídeo"),
            Self::ImageToVideo => pick("Image to video", "Imagen a vídeo"),
            Self::ReferenceToVideo => pick("With references", "Con referencias"),
            Self::EditVideo => pick("Edit video", "Editar vídeo"),
            Self::ContinueVideo => pick("Continue video", "Continuar vídeo"),
        }
    }

    pub fn all_for_kind(kind: GenerationKind) -> &'static [Self] {
        match kind {
            GenerationKind::Image => &[Self::CreateImage, Self::EditImage],
            GenerationKind::Video => &[
                Self::TextToVideo,
                Self::ImageToVideo,
                Self::ReferenceToVideo,
                Self::EditVideo,
                Self::ContinueVideo,
            ],
        }
    }
}

/// The common input slots across media generation models.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GenerationSlot {
    #[serde(alias = "start", alias = "first_frame", alias = "first_frame_url")]
    Start,
    #[serde(alias = "end", alias = "last_frame", alias = "last_frame_url")]
    End,
    #[serde(alias = "src", alias = "image_to_edit", alias = "source_image")]
    Src,
    #[serde(alias = "refimg", alias = "ref_images", alias = "reference_images")]
    RefImg,
    #[serde(alias = "refvid", alias = "ref_videos", alias = "reference_videos")]
    RefVid,
    #[serde(alias = "refaud", alias = "ref_audios", alias = "reference_audios")]
    RefAud,
    #[serde(alias = "lipsync", alias = "lip_sync", alias = "target_audio")]
    Lipsync,
    #[serde(alias = "elements", alias = "characters")]
    Elements,
    #[serde(alias = "continue_from", alias = "continue_video")]
    Continue,
    #[serde(alias = "video", alias = "video_to_edit", alias = "source_video")]
    Video,
}

impl GenerationSlot {
    pub fn id_str(&self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::End => "end",
            Self::Src => "src",
            Self::RefImg => "refimg",
            Self::RefVid => "refvid",
            Self::RefAud => "refaud",
            Self::Lipsync => "lipsync",
            Self::Elements => "elements",
            Self::Continue => "continue",
            Self::Video => "video",
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Start => pick("First frame", "Primer fotograma"),
            Self::End => pick("Last frame", "Último fotograma"),
            Self::Src => pick("Image to edit", "Imagen a editar"),
            Self::RefImg => pick("References", "Referencias"),
            Self::RefVid => pick("Reference videos", "Vídeos de referencia"),
            Self::RefAud => pick("Reference audio", "Audio de referencia"),
            Self::Lipsync => pick("Audio to lip-sync", "Audio para los labios"),
            Self::Elements => pick("Elements (@Element1…)", "Elementos (@Element1…)"),
            Self::Continue => pick("Video to continue", "Vídeo a continuar"),
            Self::Video => pick("Video to edit", "Vídeo a editar"),
        }
    }

    pub fn what(&self) -> &'static str {
        match self {
            Self::Start => pick("image", "imagen"),
            Self::End => pick("image, optional", "imagen, opcional"),
            Self::Src => pick("image", "imagen"),
            Self::RefImg => pick("images", "imágenes"),
            Self::RefVid => pick("video", "vídeo"),
            Self::RefAud => pick("audio", "audio"),
            Self::Lipsync => pick("audio, optional", "audio, opcional"),
            Self::Elements => pick("character or object", "personaje u objeto"),
            Self::Continue => pick("video", "vídeo"),
            Self::Video => pick("video", "vídeo"),
        }
    }

    pub fn is_multiple(&self) -> bool {
        matches!(
            self,
            Self::RefImg | Self::RefVid | Self::RefAud | Self::Elements
        )
    }

    pub fn all() -> &'static [Self] {
        &[
            Self::Start,
            Self::End,
            Self::Src,
            Self::RefImg,
            Self::RefVid,
            Self::RefAud,
            Self::Lipsync,
            Self::Elements,
            Self::Continue,
            Self::Video,
        ]
    }
}

/// The common options across media generation models.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GenerationOptionKey {
    #[serde(alias = "duration")]
    Duration,
    #[serde(alias = "resolution")]
    Resolution,
    #[serde(alias = "format", alias = "aspect_ratio", alias = "image_size")]
    Format,
    #[serde(alias = "native_audio", alias = "audio", alias = "generate_audio")]
    NativeAudio,
    #[serde(alias = "negative_prompt")]
    NegativePrompt,
    #[serde(alias = "seed")]
    Seed,
    #[serde(alias = "effort", alias = "quality", alias = "num_inference_steps")]
    Effort,
}

impl GenerationOptionKey {
    pub fn id_str(&self) -> &'static str {
        match self {
            Self::Duration => "duration",
            Self::Resolution => "resolution",
            Self::Format => "format",
            Self::NativeAudio => "native_audio",
            Self::NegativePrompt => "negative_prompt",
            Self::Seed => "seed",
            Self::Effort => "effort",
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Duration => pick("Duration", "Duración"),
            Self::Resolution => pick("Resolution", "Resolución"),
            Self::Format => pick("Format", "Formato"),
            Self::NativeAudio => pick("Native audio", "Audio nativo"),
            Self::NegativePrompt => pick("Negative prompt", "Prompt negativo"),
            Self::Seed => pick("Seed", "Semilla"),
            Self::Effort => pick("Effort", "Esfuerzo"),
        }
    }

    pub fn all() -> &'static [Self] {
        &[
            Self::Duration,
            Self::Resolution,
            Self::Format,
            Self::NativeAudio,
            Self::NegativePrompt,
            Self::Seed,
            Self::Effort,
        ]
    }
}

/// Provider of media generation services. Open to fal, local models, or custom providers.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GenerationProvider {
    Fal,
    #[serde(rename = "openrouter")]
    OpenRouter,
    Local,
    #[serde(untagged)]
    Custom(String),
}

impl GenerationProvider {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Fal => "fal",
            Self::OpenRouter => "openrouter",
            Self::Local => "local",
            Self::Custom(s) => s.as_str(),
        }
    }

    pub fn is_local(&self) -> bool {
        matches!(self, Self::Local)
    }

    /// Whether this provider takes a cancellation for a generation that is
    /// still running, so a stopped turn really stops it.
    ///
    /// fal's queue hands a `cancel_url` with every job, and a job still in the
    /// queue is "removed immediately and never processed" (its docs); one
    /// already running gets a cancellation signal, which may or may not stop
    /// the app. OpenRouter only cancels streaming chat requests, and only with
    /// some providers: "for non-streaming requests … the model will continue
    /// processing and you will be billed for the complete response", which is
    /// what its image and video endpoints are. Everything else has no client at
    /// all, so nothing there can be cancelled either.
    pub fn can_cancel(&self) -> bool {
        matches!(self, Self::Fal)
    }
}

impl std::fmt::Display for GenerationProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether stopping the turn really stops the generation, per provider,
    /// and as its own documentation says:
    ///
    /// - fal's queue answers a `cancel_url` on submit; a job still in the queue
    ///   is "removed immediately and never processed" (docs, "Cancel a
    ///   Request").
    /// - OpenRouter cancels only streaming chat requests, and only with some
    ///   providers: "for non-streaming requests … the model will continue
    ///   processing and you will be billed for the complete response". Its
    ///   generation endpoints are not streaming.
    ///
    /// What cannot be stopped is said in the approval card, never pretended.
    #[test]
    fn a_stopped_generation_only_stops_where_the_provider_takes_a_cancellation() {
        assert!(GenerationProvider::Fal.can_cancel());
        assert!(!GenerationProvider::OpenRouter.can_cancel());
        assert!(!GenerationProvider::Local.can_cancel());
        assert!(!GenerationProvider::Custom("acme".into()).can_cancel());
    }

    #[test]
    fn the_labels_are_said_in_the_persons_language() {
        assert_eq!(GenerationKind::Video.label(), "Vídeo");
        assert_eq!(GenerationSlot::End.name(), "Último fotograma");
        let english = crate::lang::with_spanish(false, || {
            (
                GenerationKind::Video.label(),
                GenerationKind::Video.format_label(),
                GenerationOperation::EditImage.label(),
                GenerationSlot::End.name(),
                GenerationOptionKey::Duration.name(),
            )
        });
        assert_eq!(
            english,
            ("Video", "Duration", "Edit image", "Last frame", "Duration")
        );
    }
}
