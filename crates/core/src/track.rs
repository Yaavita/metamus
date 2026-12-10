//! Трек и его идентификатор.
//!
//! На этапе 1 треки фейковые: поля заполняются в приложении. На этапе 2 их
//! будет заполнять `lofty` из реальных файлов, поэтому тип заранее похож на
//! то, что читается из тегов и из самого файла.

use metamus_i18n::t;
use std::fmt;

use crate::{AudioFormat, TagField};

/// Идентификатор трека внутри списка.
///
/// Стабилен, пока трек в списке: по нему запоминается выделение. Не путать с
/// номером строки — тот меняется при сортировке.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TrackId(u64);

impl TrackId {
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for TrackId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// То, что известно про сам файл, помимо тегов.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileInfo {
    pub path: String,
    /// Картинка, вынутая из тегов и положенная во временный файл.
    pub cover_path: Option<String>,
    /// Размер картинки в пикселях (если удалось прочитать заголовок).
    pub cover_width: Option<u32>,
    pub cover_height: Option<u32>,
    /// Размер картинки в байтах — для чипа на обложке, без чтения файла в UI.
    pub cover_bytes: Option<u64>,
    pub size_bytes: u64,
    pub bitrate_kbps: u32,
    pub sample_rate_hz: u32,
    pub channels: u8,
}

impl FileInfo {
    /// Имя файла без пути.
    pub fn file_name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    /// Размер для показа: `38,4 МБ`.
    pub fn size_label(&self) -> String {
        format_size(self.size_bytes)
    }

    /// Частота дискретизации: `44,1 кГц`; если неизвестна — `—`.
    pub fn sample_rate_label(&self) -> String {
        if self.sample_rate_hz == 0 {
            return "—".to_string();
        }
        let khz = self.sample_rate_hz as f64 / 1000.;
        format!("{khz:.1} {}", t("core.track.khz")).replace('.', metamus_i18n::decimal_separator())
    }

    /// Каналы словами — так понятнее, чем число.
    pub fn channels_label(&self) -> &'static str {
        match self.channels {
            1 => t("core.track.mono"),
            2 => t("core.track.stereo"),
            _ => t("core.track.multichannel"),
        }
    }
}

/// Длительность в виде `м:сс`.
pub fn format_duration(seconds: u32) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// Размер в мебибайтах с запятой: `38,4 МБ`.
pub fn format_size(bytes: u64) -> String {
    let mib = bytes as f64 / (1024. * 1024.);
    format!("{mib:.1} {}", t("common.mb")).replace('.', metamus_i18n::decimal_separator())
}

/// Трек: то, что показывает список и панели модулей.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    pub id: TrackId,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: Option<String>,
    pub grouping: Option<String>,
    pub year: Option<u16>,
    /// Номер трека в альбоме (не позиция в списке).
    pub track_number: Option<u16>,
    pub total_tracks: Option<u16>,
    pub disc_number: Option<u16>,
    pub total_discs: Option<u16>,
    pub compilation: Option<bool>,
    pub genre: Option<String>,
    pub composer: Option<String>,
    pub comment: Option<String>,
    pub bpm: Option<u16>,
    pub key: Option<String>,
    pub copyright: Option<String>,
    pub isrc: Option<String>,
    /// Текст песни из тега (USLT/LYRICS).
    pub lyrics: Option<String>,
    /// Остальные поля тегов, для которых нет отдельного поля: `(поле, значение)`.
    /// Пустые значения сюда не попадают.
    pub extra: Vec<(TagField, String)>,
    /// Длительность в секундах.
    pub duration_secs: u32,
    pub format: AudioFormat,
    pub file: Option<FileInfo>,
}

impl Track {
    /// Длительность в виде `м:сс` — так она стоит в строке списка.
    pub fn duration_label(&self) -> String {
        format_duration(self.duration_secs)
    }

    /// Значение любого поля: сначала типизированное, потом `extra`.
    ///
    /// Числовые и булевы типизированные поля сюда не попадают: их нельзя
    /// вернуть как `&str` без временной строки. Для них есть [`Track::tag_value`].
    pub fn extra_value(&self, field: TagField) -> Option<&str> {
        let typed = match field {
            TagField::Title => Some(self.title.as_str()),
            TagField::Artist => Some(self.artist.as_str()),
            TagField::Album => Some(self.album.as_str()),
            TagField::AlbumArtist => self.album_artist.as_deref(),
            TagField::Grouping => self.grouping.as_deref(),
            TagField::Genre => self.genre.as_deref(),
            TagField::Composer => self.composer.as_deref(),
            TagField::Comment => self.comment.as_deref(),
            TagField::Key => self.key.as_deref(),
            TagField::Copyright => self.copyright.as_deref(),
            TagField::Isrc => self.isrc.as_deref(),
            TagField::Lyrics => self.lyrics.as_deref(),
            _ => None,
        };
        typed.filter(|value| !value.is_empty()).or_else(|| {
            self.extra
                .iter()
                .find(|(other, _)| *other == field)
                .map(|(_, value)| value.as_str())
        })
    }

    /// Значение любого поля для панели; пустая строка, если значения нет.
    pub fn tag_value(&self, field: TagField) -> String {
        match field {
            TagField::Year => self.year.map(|value| value.to_string()).unwrap_or_default(),
            TagField::TrackNumber => self
                .track_number
                .map(|value| value.to_string())
                .unwrap_or_default(),
            TagField::TrackTotal => self
                .total_tracks
                .map(|value| value.to_string())
                .unwrap_or_default(),
            TagField::DiscNumber => self
                .disc_number
                .map(|value| value.to_string())
                .unwrap_or_default(),
            TagField::DiscTotal => self
                .total_discs
                .map(|value| value.to_string())
                .unwrap_or_default(),
            TagField::Compilation => match self.compilation {
                Some(true) => "1".to_string(),
                Some(false) => "0".to_string(),
                None => String::new(),
            },
            TagField::Bpm => self.bpm.map(|value| value.to_string()).unwrap_or_default(),
            _ => self.extra_value(field).unwrap_or_default().to_string(),
        }
    }

    /// `Исполнитель — название`: шапка панели и подписи.
    pub fn display_name(&self) -> String {
        match (self.artist.is_empty(), self.title.is_empty()) {
            (true, _) => self.title.clone(),
            (false, true) => self.artist.clone(),
            (false, false) => format!("{} — {}", self.artist, self.title),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Track {
        Track {
            id: TrackId::new(1),
            title: "Пыль".into(),
            artist: "Кино".into(),
            album: "Группа крови".into(),
            album_artist: Some("Кино".into()),
            grouping: None,
            year: Some(1988),
            track_number: Some(3),
            total_tracks: Some(11),
            disc_number: Some(1),
            total_discs: Some(1),
            compilation: None,
            genre: Some("Rock".into()),
            composer: None,
            comment: None,
            bpm: None,
            key: None,
            copyright: None,
            isrc: None,
            lyrics: None,
            extra: Vec::new(),
            duration_secs: 0,
            format: AudioFormat::Flac,
            file: None,
        }
    }

    fn track(duration_secs: u32) -> Track {
        Track {
            duration_secs,
            ..base()
        }
    }

    fn file(size_bytes: u64, sample_rate_hz: u32, channels: u8) -> FileInfo {
        FileInfo {
            path: "~/Music/a.flac".into(),
            cover_path: None,
            cover_width: None,
            cover_height: None,
            cover_bytes: None,
            size_bytes,
            bitrate_kbps: 1000,
            sample_rate_hz,
            channels,
        }
    }

    #[test]
    fn duration_is_minutes_and_padded_seconds() {
        assert_eq!(track(0).duration_label(), "0:00");
        assert_eq!(track(9).duration_label(), "0:09");
        assert_eq!(track(232).duration_label(), "3:52");
        assert_eq!(track(3600).duration_label(), "60:00");
    }

    #[test]
    fn display_name_joins_artist_and_title() {
        assert_eq!(track(1).display_name(), "Кино — Пыль");
    }

    #[test]
    fn display_name_without_title_is_artist() {
        let mut t = track(1);
        t.title.clear();
        assert_eq!(t.display_name(), "Кино");
    }

    #[test]
    fn display_name_without_artist_is_title() {
        let mut t = track(1);
        t.artist.clear();
        assert_eq!(t.display_name(), "Пыль");
    }

    #[test]
    fn file_size_uses_megabytes() {
        assert_eq!(file(40_265_000, 44_100, 2).size_label(), "38.4 MB");
    }

    #[test]
    fn sample_rate_uses_kilohertz() {
        assert_eq!(file(1, 44_100, 2).sample_rate_label(), "44.1 kHz");
        assert_eq!(file(1, 48_000, 2).sample_rate_label(), "48.0 kHz");
    }

    #[test]
    fn file_name_strips_directories() {
        assert_eq!(file(1, 44_100, 2).file_name(), "a.flac");
    }

    #[test]
    fn free_helpers_match_labels() {
        assert_eq!(format_duration(232), "3:52");
        assert_eq!(format_size(40_265_000), "38.4 MB");
    }

    #[test]
    fn channels_are_named() {
        assert_eq!(file(1, 44_100, 1).channels_label(), "mono");
        assert_eq!(file(1, 44_100, 2).channels_label(), "stereo");
        assert_eq!(file(1, 44_100, 6).channels_label(), "multichannel");
    }

    #[test]
    fn extra_value_reads_typed_and_extra_fields() {
        let mut t = track(1);
        assert_eq!(t.extra_value(TagField::Title), Some("Пыль"));
        assert_eq!(t.extra_value(TagField::AlbumArtist), Some("Кино"));

        t.extra.push((TagField::Mood, "Спокойное".into()));
        assert_eq!(t.extra_value(TagField::Mood), Some("Спокойное"));
        assert_eq!(t.extra_value(TagField::Conductor), None);

        // Типизированное поле важнее случайного дубля в extra.
        t.extra.push((TagField::Title, "чужое".into()));
        assert_eq!(t.extra_value(TagField::Title), Some("Пыль"));
    }

    #[test]
    fn tag_value_returns_empty_string_when_missing() {
        let mut t = track(1);
        assert_eq!(t.tag_value(TagField::Title), "Пыль");
        assert_eq!(t.tag_value(TagField::TrackNumber), "3");
        assert_eq!(t.tag_value(TagField::Year), "1988");
        assert_eq!(t.tag_value(TagField::Compilation), "");
        assert_eq!(t.tag_value(TagField::Lyrics), "");

        t.extra.push((TagField::Mood, "Спокойное".into()));
        assert_eq!(t.tag_value(TagField::Mood), "Спокойное");
        assert_eq!(t.tag_value(TagField::Conductor), "");
    }
}
