//! Аудиоформат трека — то, что показывается бейджем в списке.

/// Формат файла. На этапе 2 определяется по расширению; глубже смотрит `lofty`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AudioFormat {
    Flac,
    Mp3,
    Alac,
    M4a,
    Aac,
    Wav,
    Aiff,
    Ogg,
    Other,
}

impl AudioFormat {
    /// Формат по расширению файла (без точки, в любом регистре).
    pub fn from_extension(extension: &str) -> Self {
        match extension.to_ascii_lowercase().as_str() {
            "flac" => Self::Flac,
            "mp3" => Self::Mp3,
            "m4a" | "mp4" => Self::M4a,
            "alac" => Self::Alac,
            "aac" => Self::Aac,
            "wav" => Self::Wav,
            "aiff" | "aif" => Self::Aiff,
            "ogg" | "opus" => Self::Ogg,
            _ => Self::Other,
        }
    }

    /// Короткая подпись для бейджа в списке.
    pub fn label(self) -> &'static str {
        match self {
            Self::Flac => "FLAC",
            Self::Mp3 => "MP3",
            Self::Alac => "ALAC",
            Self::M4a => "M4A",
            Self::Aac => "AAC",
            Self::Wav => "WAV",
            Self::Aiff => "AIFF",
            Self::Ogg => "OGG",
            Self::Other => "AUDIO",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_uppercase_and_stable() {
        assert_eq!(AudioFormat::Flac.label(), "FLAC");
        assert_eq!(AudioFormat::Mp3.label(), "MP3");
        assert_eq!(AudioFormat::Alac.label(), "ALAC");
        assert_eq!(AudioFormat::Other.label(), "AUDIO");
    }

    #[test]
    fn format_comes_from_extension() {
        assert_eq!(AudioFormat::from_extension("FLAC"), AudioFormat::Flac);
        assert_eq!(AudioFormat::from_extension("m4a"), AudioFormat::M4a);
        assert_eq!(AudioFormat::from_extension("opus"), AudioFormat::Ogg);
        assert_eq!(AudioFormat::from_extension("xyz"), AudioFormat::Other);
    }
}
