//! Атомарная запись тегов.
//!
//! Файл не правится на месте: копия рядом, правка копии, fsync и замена
//! переименованием. Если что-то пошло не так — оригинал не тронут.

use metamus_i18n::t;
use std::borrow::Cow;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use lofty::config::WriteOptions;
use lofty::file::TaggedFileExt;
use lofty::id3::v2::{Frame, Id3v2Tag};
use lofty::mp4::{Atom, AtomData, AtomIdent, Ilst};
use lofty::ogg::tag::VorbisComments;
use lofty::probe::Probe;
use lofty::tag::{ItemKey, Tag, TagExt, TagType};

/// Писать ID3v2.3 вместо 2.4 (совместимость со старыми плеерами).
static USE_ID3V23: AtomicBool = AtomicBool::new(false);
/// Удалять прочие теги (ID3v1/APE) при записи.
static REMOVE_OTHER_TAGS: AtomicBool = AtomicBool::new(false);

/// Выбрать формат записи ID3: `true` — 2.3, `false` — 2.4.
pub fn set_id3v23(enabled: bool) {
    USE_ID3V23.store(enabled, Ordering::Relaxed);
}

/// Удалять ли ID3v1/APE при записи основного тега.
pub fn set_remove_other_tags(enabled: bool) {
    REMOVE_OTHER_TAGS.store(enabled, Ordering::Relaxed);
}

fn write_options() -> WriteOptions {
    let mut options = WriteOptions::new();
    options.use_id3v23(USE_ID3V23.load(Ordering::Relaxed));
    options.remove_others(REMOVE_OTHER_TAGS.load(Ordering::Relaxed));
    options
}

/// Поля тегов, которые умеем писать.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagField {
    // Основные.
    Title,
    Artist,
    Album,
    AlbumArtist,
    Grouping,
    Year,
    TrackNumber,
    TrackTotal,
    DiscNumber,
    DiscTotal,
    Compilation,
    Genre,
    Composer,
    Comment,
    Bpm,
    Key,
    Copyright,
    Isrc,
    Label,
    Lyrics,
    // Названия и части произведения.
    Subtitle,
    SetSubtitle,
    Work,
    Movement,
    MovementNumber,
    MovementTotal,
    Mood,
    Language,
    // Люди.
    Conductor,
    Lyricist,
    Remixer,
    Performer,
    Producer,
    Arranger,
    Writer,
    Engineer,
    Publisher,
    // Издание.
    CatalogNumber,
    Barcode,
    ReleaseCountry,
    License,
    // Даты.
    OriginalReleaseDate,
    ReleaseDate,
    EncodingTime,
    TaggingTime,
    // Оригиналы.
    OriginalAlbum,
    OriginalArtist,
    OriginalLyricist,
    OriginalFileName,
    // Сортировка.
    SortAlbum,
    SortAlbumArtist,
    SortArtist,
    SortComposer,
    SortTitle,
    // Подкаст и радио.
    Podcast,
    PodcastDescription,
    PodcastId,
    PodcastUrl,
    PodcastKeywords,
    RadioName,
    RadioOwner,
    // Служебные.
    Encoder,
    EncodingInfo,
    EncodedBy,
    FileOwner,
    Rating,
    Explicit,
    // Без стандартного ItemKey: TXXX / freeform-атом / Vorbis-ключ.
    MediaType,
    Credits,
    ProducerNotice,
    InvolvedPeople,
    Website,
    FileType,
    PlaylistDelay,
}

impl TagField {
    /// Ключ с учётом формата тега: в ID3 текст песни — это USLT (UnsyncLyrics),
    /// в Vorbis/MP4 — LYRICS. Для полей без `ItemKey` — `None`.
    pub fn item_key_in(self, tag_type: TagType) -> Option<ItemKey> {
        if self == Self::Lyrics && tag_type == TagType::Id3v2 {
            return Some(ItemKey::UnsyncLyrics);
        }
        self.item_key()
    }

    pub fn item_key(self) -> Option<ItemKey> {
        Some(match self {
            Self::Title => ItemKey::TrackTitle,
            Self::Artist => ItemKey::TrackArtist,
            Self::Album => ItemKey::AlbumTitle,
            Self::AlbumArtist => ItemKey::AlbumArtist,
            Self::Grouping => ItemKey::ContentGroup,
            Self::Year => ItemKey::RecordingDate,
            Self::TrackNumber => ItemKey::TrackNumber,
            Self::TrackTotal => ItemKey::TrackTotal,
            Self::DiscNumber => ItemKey::DiscNumber,
            Self::DiscTotal => ItemKey::DiscTotal,
            Self::Compilation => ItemKey::FlagCompilation,
            Self::Genre => ItemKey::Genre,
            Self::Composer => ItemKey::Composer,
            Self::Comment => ItemKey::Comment,
            Self::Bpm => ItemKey::IntegerBpm,
            Self::Key => ItemKey::InitialKey,
            Self::Copyright => ItemKey::CopyrightMessage,
            Self::Isrc => ItemKey::Isrc,
            Self::Label => ItemKey::Label,
            Self::Lyrics => ItemKey::Lyrics,
            Self::Subtitle => ItemKey::TrackSubtitle,
            Self::SetSubtitle => ItemKey::SetSubtitle,
            Self::Work => ItemKey::Work,
            Self::Movement => ItemKey::Movement,
            Self::MovementNumber => ItemKey::MovementNumber,
            Self::MovementTotal => ItemKey::MovementTotal,
            Self::Mood => ItemKey::Mood,
            Self::Language => ItemKey::Language,
            Self::Conductor => ItemKey::Conductor,
            Self::Lyricist => ItemKey::Lyricist,
            Self::Remixer => ItemKey::Remixer,
            Self::Performer => ItemKey::Performer,
            Self::Producer => ItemKey::Producer,
            Self::Arranger => ItemKey::Arranger,
            Self::Writer => ItemKey::Writer,
            Self::Engineer => ItemKey::Engineer,
            Self::Publisher => ItemKey::Publisher,
            Self::CatalogNumber => ItemKey::CatalogNumber,
            Self::Barcode => ItemKey::Barcode,
            Self::ReleaseCountry => ItemKey::ReleaseCountry,
            Self::License => ItemKey::License,
            Self::OriginalReleaseDate => ItemKey::OriginalReleaseDate,
            Self::ReleaseDate => ItemKey::ReleaseDate,
            Self::EncodingTime => ItemKey::EncodingTime,
            Self::TaggingTime => ItemKey::TaggingTime,
            Self::OriginalAlbum => ItemKey::OriginalAlbumTitle,
            Self::OriginalArtist => ItemKey::OriginalArtist,
            Self::OriginalLyricist => ItemKey::OriginalLyricist,
            Self::OriginalFileName => ItemKey::OriginalFileName,
            Self::SortAlbum => ItemKey::AlbumTitleSortOrder,
            Self::SortAlbumArtist => ItemKey::AlbumArtistSortOrder,
            Self::SortArtist => ItemKey::TrackArtistSortOrder,
            Self::SortComposer => ItemKey::ComposerSortOrder,
            Self::SortTitle => ItemKey::TrackTitleSortOrder,
            Self::Podcast => ItemKey::FlagPodcast,
            Self::PodcastDescription => ItemKey::PodcastDescription,
            Self::PodcastId => ItemKey::PodcastGlobalUniqueId,
            Self::PodcastUrl => ItemKey::PodcastUrl,
            Self::PodcastKeywords => ItemKey::PodcastKeywords,
            Self::RadioName => ItemKey::InternetRadioStationName,
            Self::RadioOwner => ItemKey::InternetRadioStationOwner,
            Self::Encoder => ItemKey::EncoderSoftware,
            Self::EncodingInfo => ItemKey::EncoderSettings,
            Self::EncodedBy => ItemKey::EncodedBy,
            Self::FileOwner => ItemKey::FileOwner,
            Self::Rating => ItemKey::Popularimeter,
            Self::Explicit => ItemKey::ParentalAdvisory,
            Self::MediaType
            | Self::Credits
            | Self::ProducerNotice
            | Self::InvolvedPeople
            | Self::Website
            | Self::FileType
            | Self::PlaylistDelay => return None,
        })
    }

    /// Имя поля в контейнерах без `ItemKey`: описание TXXX, имя freeform-атома
    /// и ключ Vorbis comment. Для обычных полей — `None`.
    pub fn custom_name(self) -> Option<&'static str> {
        match self {
            Self::MediaType => Some("MEDIA"),
            Self::Credits => Some("CREDITS"),
            Self::ProducerNotice => Some("PRODUCER NOTICE"),
            Self::InvolvedPeople => Some("INVOLVED PEOPLE"),
            Self::Website => Some("WEBSITE"),
            Self::FileType => Some("FILE TYPE"),
            Self::PlaylistDelay => Some("PLAYLIST DELAY"),
            _ => None,
        }
    }

    pub fn is_custom(self) -> bool {
        self.custom_name().is_some()
    }

    /// Поле уже лежит в `Track` отдельным типизированным полем.
    pub(crate) fn is_typed(self) -> bool {
        matches!(
            self,
            Self::Title
                | Self::Artist
                | Self::Album
                | Self::AlbumArtist
                | Self::Grouping
                | Self::Year
                | Self::TrackNumber
                | Self::TrackTotal
                | Self::DiscNumber
                | Self::DiscTotal
                | Self::Compilation
                | Self::Genre
                | Self::Composer
                | Self::Comment
                | Self::Bpm
                | Self::Key
                | Self::Copyright
                | Self::Isrc
                | Self::Lyrics
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Title => t("common.title"),
            Self::Artist => t("common.artist"),
            Self::Album => t("common.album"),
            Self::AlbumArtist => t("common.album-artist"),
            Self::Grouping => t("core.write.grouping"),
            Self::Year => t("common.year"),
            Self::TrackNumber => t("common.track-2"),
            Self::TrackTotal => t("common.track-count"),
            Self::DiscNumber => t("common.disc"),
            Self::DiscTotal => t("core.write.disc-count"),
            Self::Compilation => t("common.compilation"),
            Self::Genre => t("common.genre"),
            Self::Composer => t("common.composer"),
            Self::Comment => t("common.comment"),
            Self::Bpm => "BPM",
            Self::Key => t("common.key"),
            Self::Copyright => "Copyright",
            Self::Isrc => "ISRC",
            Self::Label => t("core.write.label"),
            Self::Lyrics => t("common.lyrics"),
            Self::Subtitle => t("core.write.subtitle"),
            Self::SetSubtitle => t("core.write.set-subtitle"),
            Self::Work => t("core.write.work"),
            Self::Movement => t("core.write.movement"),
            Self::MovementNumber => t("core.write.movement-number"),
            Self::MovementTotal => t("core.write.movement-count"),
            Self::Mood => t("core.write.mood"),
            Self::Language => t("common.language"),
            Self::Conductor => t("core.write.conductor"),
            Self::Lyricist => t("core.write.lyricist"),
            Self::Remixer => t("core.write.remixer"),
            Self::Performer => t("core.write.performer"),
            Self::Producer => t("core.write.producer"),
            Self::Arranger => t("core.write.arranger"),
            Self::Writer => t("core.write.songwriter"),
            Self::Engineer => t("core.write.engineer"),
            Self::Publisher => t("core.write.publisher"),
            Self::CatalogNumber => t("common.catalog-number"),
            Self::Barcode => t("core.write.barcode"),
            Self::ReleaseCountry => t("core.write.release-country"),
            Self::License => t("core.write.license"),
            Self::OriginalReleaseDate => t("core.write.original-release-date"),
            Self::ReleaseDate => t("core.write.release-date"),
            Self::EncodingTime => t("core.write.encoding-time"),
            Self::TaggingTime => t("core.write.tagging-time"),
            Self::OriginalAlbum => t("core.write.original-album"),
            Self::OriginalArtist => t("core.write.original-artist"),
            Self::OriginalLyricist => t("core.write.original-lyricist"),
            Self::OriginalFileName => t("core.write.source-file-name"),
            Self::SortAlbum => t("core.write.sort-album"),
            Self::SortAlbumArtist => t("core.write.sort-album-artist"),
            Self::SortArtist => t("core.write.sort-artist"),
            Self::SortComposer => t("core.write.sort-composer"),
            Self::SortTitle => t("core.write.sort-title"),
            Self::Podcast => t("core.write.podcast"),
            Self::PodcastDescription => t("common.podcast-description"),
            Self::PodcastId => t("core.write.podcast-id"),
            Self::PodcastUrl => t("core.write.podcast-url"),
            Self::PodcastKeywords => t("core.write.podcast-keywords"),
            Self::RadioName => t("core.write.radio-station"),
            Self::RadioOwner => t("core.write.radio-station-owner"),
            Self::Encoder => t("core.write.encoder"),
            Self::EncodingInfo => t("core.write.encoding-settings"),
            Self::EncodedBy => t("common.encoded-by"),
            Self::FileOwner => t("core.write.file-owner"),
            Self::Rating => t("core.write.rating"),
            Self::Explicit => t("core.write.content-rating"),
            Self::MediaType => t("common.media-type"),
            Self::Credits => t("core.write.thanks"),
            Self::ProducerNotice => t("core.write.producer-note"),
            Self::InvolvedPeople => t("common.performers"),
            Self::Website => t("core.write.website"),
            Self::FileType => t("core.write.file-type"),
            Self::PlaylistDelay => t("common.playlist-delay"),
        }
    }

    /// Поля панели «Мета» в порядке показа: основные, номера, люди, издание,
    /// даты, оригиналы, сортировка, подкаст/радио, служебные.
    ///
    /// Служебные поля, которые не показываются строкой (всего треков/дисков,
    /// лейбл, текст), тут не перечислены — их правят парные поля и другие панели.
    /// Это же множество — битовая маска видимых полей в настройках, поэтому
    /// длина не должна превышать 64. Поля без `ItemKey` — в [`TagField::CUSTOM`].
    pub const ALL: [Self; 63] = [
        // Основные.
        Self::Title,
        Self::Artist,
        Self::Album,
        Self::AlbumArtist,
        Self::Subtitle,
        Self::SetSubtitle,
        Self::Grouping,
        Self::Genre,
        Self::Mood,
        Self::Language,
        Self::Comment,
        // Произведение и части.
        Self::Work,
        Self::Movement,
        Self::MovementNumber,
        Self::MovementTotal,
        // Номера.
        Self::TrackNumber,
        Self::DiscNumber,
        Self::Bpm,
        Self::Key,
        Self::Compilation,
        // Люди.
        Self::Composer,
        Self::Lyricist,
        Self::Conductor,
        Self::Performer,
        Self::Remixer,
        Self::Producer,
        Self::Arranger,
        Self::Writer,
        Self::Engineer,
        Self::Publisher,
        // Издание.
        Self::Copyright,
        Self::Isrc,
        Self::CatalogNumber,
        Self::Barcode,
        Self::ReleaseCountry,
        Self::License,
        // Даты.
        Self::Year,
        Self::ReleaseDate,
        Self::OriginalReleaseDate,
        Self::EncodingTime,
        Self::TaggingTime,
        // Оригиналы.
        Self::OriginalAlbum,
        Self::OriginalArtist,
        Self::OriginalLyricist,
        Self::OriginalFileName,
        // Сортировка.
        Self::SortAlbum,
        Self::SortAlbumArtist,
        Self::SortArtist,
        Self::SortComposer,
        Self::SortTitle,
        // Подкаст и радио.
        Self::Podcast,
        Self::PodcastDescription,
        Self::PodcastId,
        Self::PodcastUrl,
        Self::PodcastKeywords,
        Self::RadioName,
        Self::RadioOwner,
        // Служебные.
        Self::Rating,
        Self::Explicit,
        Self::Encoder,
        Self::EncodingInfo,
        Self::EncodedBy,
        Self::FileOwner,
    ];

    /// Поля без стандартного `ItemKey`; в маску настроек не входят, но читаются
    /// в `Track::extra` и пишутся теми же `read_field`/`write_field`.
    pub const CUSTOM: [Self; 7] = [
        Self::MediaType,
        Self::Credits,
        Self::ProducerNotice,
        Self::InvolvedPeople,
        Self::Website,
        Self::FileType,
        Self::PlaylistDelay,
    ];

    /// Все поля, которые читает скан: панель плюс кастомные.
    pub fn scanned() -> impl Iterator<Item = Self> {
        Self::ALL.into_iter().chain(Self::CUSTOM)
    }

    /// Стабильный ключ для конфига; не переводить.
    pub fn key(self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::Artist => "artist",
            Self::Album => "album",
            Self::AlbumArtist => "album_artist",
            Self::Grouping => "grouping",
            Self::Year => "year",
            Self::TrackNumber => "track_number",
            Self::TrackTotal => "track_total",
            Self::DiscNumber => "disc_number",
            Self::DiscTotal => "disc_total",
            Self::Compilation => "compilation",
            Self::Genre => "genre",
            Self::Composer => "composer",
            Self::Bpm => "bpm",
            Self::Key => "key",
            Self::Copyright => "copyright",
            Self::Isrc => "isrc",
            Self::Comment => "comment",
            Self::Label => "label",
            Self::Lyrics => "lyrics",
            Self::Subtitle => "subtitle",
            Self::SetSubtitle => "set_subtitle",
            Self::Work => "work",
            Self::Movement => "movement",
            Self::MovementNumber => "movement_number",
            Self::MovementTotal => "movement_total",
            Self::Mood => "mood",
            Self::Language => "language",
            Self::Conductor => "conductor",
            Self::Lyricist => "lyricist",
            Self::Remixer => "remixer",
            Self::Performer => "performer",
            Self::Producer => "producer",
            Self::Arranger => "arranger",
            Self::Writer => "writer",
            Self::Engineer => "engineer",
            Self::Publisher => "publisher",
            Self::CatalogNumber => "catalog_number",
            Self::Barcode => "barcode",
            Self::ReleaseCountry => "release_country",
            Self::License => "license",
            Self::OriginalReleaseDate => "original_release_date",
            Self::ReleaseDate => "release_date",
            Self::EncodingTime => "encoding_time",
            Self::TaggingTime => "tagging_time",
            Self::OriginalAlbum => "original_album",
            Self::OriginalArtist => "original_artist",
            Self::OriginalLyricist => "original_lyricist",
            Self::OriginalFileName => "original_file_name",
            Self::SortAlbum => "sort_album",
            Self::SortAlbumArtist => "sort_album_artist",
            Self::SortArtist => "sort_artist",
            Self::SortComposer => "sort_composer",
            Self::SortTitle => "sort_title",
            Self::Podcast => "podcast",
            Self::PodcastDescription => "podcast_description",
            Self::PodcastId => "podcast_id",
            Self::PodcastUrl => "podcast_url",
            Self::PodcastKeywords => "podcast_keywords",
            Self::RadioName => "radio_name",
            Self::RadioOwner => "radio_owner",
            Self::Encoder => "encoder",
            Self::EncodingInfo => "encoding_info",
            Self::EncodedBy => "encoded_by",
            Self::FileOwner => "file_owner",
            Self::Rating => "rating",
            Self::Explicit => "explicit",
            Self::MediaType => "media_type",
            Self::Credits => "credits",
            Self::ProducerNotice => "producer_notice",
            Self::InvolvedPeople => "involved_people",
            Self::Website => "website",
            Self::FileType => "file_type",
            Self::PlaylistDelay => "playlist_delay",
        }
    }

    pub fn from_key(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .chain(Self::CUSTOM)
            .find(|field| field.key() == value.trim())
    }

    /// Удалить поле из файла атомарно.
    pub fn clear(self, path: &Path) -> Result<(), String> {
        write_field(path, self, None)
    }
}

/// Номера трека и диска вместе с их максимумами.
///
/// В m4a/MP4 это один атом (`trkn`/`disk`), а в Vorbis/ID3 — отдельные поля,
/// поэтому читаем и «1/12», и отдельные total-теги.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TrackNumbers {
    pub track: Option<u16>,
    pub total_tracks: Option<u16>,
    pub disc: Option<u16>,
    pub total_discs: Option<u16>,
}

/// Прочитать номера трека и диска из тегов файла.
pub fn read_numbers(path: &Path) -> Option<TrackNumbers> {
    let tagged = Probe::open(path).ok()?.read().ok()?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;

    // «1/12» — номер и максимум в одном значении; отдельные total-поля
    // (TRACKTOTAL/DISCTOTAL) важнее вложенных.
    let split = |key: ItemKey| -> (Option<u16>, Option<u16>) {
        let Some(value) = tag.get_string(key) else {
            return (None, None);
        };
        let mut parts = value.split('/');
        let number = parts.next().and_then(|part| part.trim().parse().ok());
        let total = parts.next().and_then(|part| part.trim().parse().ok());
        (number, total)
    };
    let (track, embedded_tracks) = split(ItemKey::TrackNumber);
    let (disc, embedded_discs) = split(ItemKey::DiscNumber);
    let total = |key: ItemKey| {
        tag.get_string(key)
            .and_then(|value| value.trim().parse().ok())
    };

    Some(TrackNumbers {
        track,
        total_tracks: total(ItemKey::TrackTotal).or(embedded_tracks),
        disc,
        total_discs: total(ItemKey::DiscTotal).or(embedded_discs),
    })
}

/// Прочитать текущее значение поля (для журнала «было/стало»).
///
/// Сначала ключ с учётом формата: в ID3 текст песни лежит в USLT
/// (`UnsyncLyrics`), а не в `Lyrics`. Без этого отмена записи текста видела
/// `None` и затирала текст в файле. Поля без `ItemKey` читаются из своего
/// контейнера: TXXX, freeform-атом или Vorbis-ключ.
pub fn read_field(path: &Path, field: TagField) -> Option<String> {
    let tagged = Probe::open(path).ok()?.read().ok()?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
    if field.is_custom() {
        return CustomTag::from_tag(tag).get(field);
    }
    let key = field.item_key_in(tag.tag_type())?;
    tag.get_string(key)
        .or_else(|| field.item_key().and_then(|key| tag.get_string(key)))
        .or_else(|| {
            // «Текст» — одно логическое поле с двумя ключами: metamus пишет
            // LYRICS, а Picard/Mp3tag для FLAC — UNSYNCEDLYRICS. `read_track`
            // читает оба, поэтому и `read_field` обязан видеть оба: иначе
            // пустая правка выглядит как «нет изменений» и не очищает тег.
            (field == TagField::Lyrics)
                .then(|| tag.get_string(ItemKey::UnsyncLyrics))
                .flatten()
        })
        .or_else(|| {
            // В ID3 лейбл пишется в TPUB, а читается lofty как Publisher.
            (field == TagField::Label)
                .then(|| tag.get_string(ItemKey::Publisher))
                .flatten()
        })
        .map(|value| value.to_string())
}

/// Записать одно поле атомарно. `None` или пустая строка — удалить поле.
pub fn write_field(path: &Path, field: TagField, value: Option<&str>) -> Result<(), String> {
    if field.is_custom() {
        return write_custom_field(path, field, value);
    }
    edit_tag(path, |tag| {
        let key = field.item_key_in(tag.tag_type()).ok_or_else(|| {
            metamus_i18n::fill(
                t("core.write.field-has-no-tag-key"),
                &[("0", &(field.label()))],
            )
        })?;
        match value.map(str::trim).filter(|value| !value.is_empty()) {
            Some(value) => {
                // «Текст» живёт в двух ключах (LYRICS и UNSYNCEDLYRICS/USLT);
                // в файле должна остаться одна версия.
                if field == TagField::Lyrics {
                    tag.remove_key(ItemKey::UnsyncLyrics);
                }
                tag.insert_text(key, value.to_string());
            }
            None => {
                tag.remove_key(key);
                if let Some(key) = field.item_key() {
                    tag.remove_key(key);
                }
                if field == TagField::Lyrics {
                    tag.remove_key(ItemKey::UnsyncLyrics);
                }
            }
        }
        Ok(())
    })
}

/// Записать поле без `ItemKey` конкретному контейнеру.
fn write_custom_field(path: &Path, field: TagField, value: Option<&str>) -> Result<(), String> {
    let value = value.map(str::trim).filter(|value| !value.is_empty());
    with_tag_temp(path, |temp| {
        let tagged = Probe::open(temp)
            .map_err(|error| error.to_string())?
            .read()
            .map_err(|error| error.to_string())?;
        let tag_type = tagged.primary_tag_type();
        let tag = tagged
            .primary_tag()
            .cloned()
            .unwrap_or_else(|| Tag::new(tag_type));
        write_custom_tag(tag, field, value, temp)
    })
}

/// `Tag` → конкретный тег контейнера → запись. Конверсия сохраняет чужие
/// format-specific элементы через companion-tag lofty, поэтому TXXX/freeform
/// других приложений не теряются.
fn write_custom_tag(
    tag: Tag,
    field: TagField,
    value: Option<&str>,
    path: &Path,
) -> Result<(), String> {
    let name = field.custom_name().ok_or_else(|| {
        metamus_i18n::fill(
            t("core.write.field-is-not-custom"),
            &[("0", &(field.label()))],
        )
    })?;
    let tag_type = tag.tag_type();
    match tag_type {
        TagType::Id3v2 => {
            let mut tag: Id3v2Tag = tag.into();
            match value {
                Some(value) => {
                    let _ = tag.insert_user_text(name.to_string(), value.to_string());
                }
                None => {
                    let _ = tag.remove_user_text(name);
                }
            }
            tag.save_to_path(path, write_options())
                .map_err(|error| error.to_string())
        }
        TagType::Mp4Ilst => {
            let mut tag: Ilst = tag.into();
            let ident = AtomIdent::Freeform {
                mean: Cow::Borrowed(MP4_MEAN),
                name: Cow::Borrowed(name),
            };
            match value {
                Some(value) => {
                    tag.replace_atom(Atom::new(ident, AtomData::UTF8(value.to_string())))
                }
                None => {
                    let _ = tag.remove(&ident).count();
                }
            }
            tag.save_to_path(path, write_options())
                .map_err(|error| error.to_string())
        }
        TagType::VorbisComments => {
            let mut tag: VorbisComments = tag.into();
            match value {
                Some(value) => tag.insert(name.to_string(), value.to_string()),
                None => {
                    let _ = tag.remove(name).count();
                }
            }
            tag.save_to_path(path, write_options())
                .map_err(|error| error.to_string())
        }
        other => Err(metamus_i18n::fill(
            t("core.write.format-other-does-not-support-field"),
            &[("other", &(format!("{other:?}"))), ("0", &(field.label()))],
        )),
    }
}

const MP4_MEAN: &str = "com.apple.iTunes";

/// Прочитанное представление кастомных полей контейнера.
pub(crate) enum CustomTag {
    Id3v2(Id3v2Tag),
    Mp4(Ilst),
    Vorbis(VorbisComments),
    Unsupported,
}

impl CustomTag {
    pub(crate) fn from_tag(tag: &Tag) -> Self {
        match tag.tag_type() {
            TagType::Id3v2 => Self::Id3v2(tag.clone().into()),
            TagType::Mp4Ilst => Self::Mp4(tag.clone().into()),
            TagType::VorbisComments => Self::Vorbis(tag.clone().into()),
            _ => Self::Unsupported,
        }
    }

    pub(crate) fn get(&self, field: TagField) -> Option<String> {
        let name = field.custom_name()?;
        match self {
            Self::Id3v2(tag) => tag.iter().find_map(|frame| match frame {
                Frame::UserText(frame) if frame.description.eq_ignore_ascii_case(name) => {
                    Some(frame.content.to_string())
                }
                _ => None,
            }),
            Self::Mp4(tag) => {
                let ident = AtomIdent::Freeform {
                    mean: Cow::Borrowed(MP4_MEAN),
                    name: Cow::Borrowed(name),
                };
                tag.get(&ident)?.data().find_map(|data| match data {
                    AtomData::UTF8(value) | AtomData::UTF16(value) => Some(value.clone()),
                    _ => None,
                })
            }
            Self::Vorbis(tag) => tag.get(name).map(str::to_string),
            Self::Unsupported => None,
        }
    }
}

/// Правит тег на копии файла и атомарно заменяет оригинал.
///
/// Копия получает права оригинала, сбрасывается на диск и только потом
/// переименовывается. Если что-то пошло не так — оригинал не тронут.
pub(crate) fn edit_tag<F>(path: &Path, edit: F) -> Result<(), String>
where
    F: FnOnce(&mut Tag) -> Result<(), String>,
{
    with_tag_temp(path, |temp| {
        let mut tagged = Probe::open(temp)
            .map_err(|error| error.to_string())?
            .read()
            .map_err(|error| error.to_string())?;

        if tagged.primary_tag_mut().is_none() {
            let tag_type = tagged.primary_tag_type();
            tagged.insert_tag(Tag::new(tag_type));
        }
        let tag = tagged
            .primary_tag_mut()
            .ok_or_else(|| t("core.write.could-not-create-tag").to_string())?;

        edit(tag)?;

        save_tag(tag, temp)
    })
}

/// Сохранить `Tag` через конкретный тег контейнера.
///
/// `Tag::save_to_path` для FLAC собирает Vorbis comments из одних `TagItem`
/// и теряет чужие ключи из companion-тега (в том числе наши кастомные поля).
/// Конверсия `Tag → VorbisComments` companion сохраняет, поэтому пишем так.
fn save_tag(tag: &Tag, path: &Path) -> Result<(), String> {
    let options = write_options();
    match tag.tag_type() {
        TagType::Id3v2 => Id3v2Tag::from(tag.clone())
            .save_to_path(path, options)
            .map_err(|error| error.to_string()),
        TagType::Mp4Ilst => Ilst::from(tag.clone())
            .save_to_path(path, options)
            .map_err(|error| error.to_string()),
        TagType::VorbisComments => VorbisComments::from(tag.clone())
            .save_to_path(path, options)
            .map_err(|error| error.to_string()),
        _ => tag
            .save_to_path(path, options)
            .map_err(|error| error.to_string()),
    }
}

/// Скопировать файл во временный, дать его `edit`, затем fsync и замена.
fn with_tag_temp<F>(path: &Path, edit: F) -> Result<(), String>
where
    F: FnOnce(&Path) -> Result<(), String>,
{
    let metadata = fs::metadata(path).map_err(|error| error.to_string())?;
    let directory = path
        .parent()
        .ok_or_else(|| t("common.the-file-has-no-parent-folder").to_string())?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| t("core.write.odd-file-name").to_string())?;
    // Временный файл с тем же расширением: lofty определяет формат по нему.
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default();
    let temp = directory.join(format!(
        ".{name}.metamus-{}.{extension}",
        std::process::id()
    ));

    let result = (|| -> Result<(), String> {
        fs::copy(path, &temp).map_err(|error| error.to_string())?;

        edit(&temp)?;

        // Права как у оригинала, иначе после замены файл может стать «чужим».
        fs::set_permissions(&temp, metadata.permissions()).map_err(|error| error.to_string())?;

        let handle = fs::File::open(&temp).map_err(|error| error.to_string())?;
        handle.sync_all().map_err(|error| error.to_string())?;
        drop(handle);

        fs::rename(&temp, path).map_err(|error| error.to_string())?;
        Ok(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn every_field_has_a_unique_tag_key_label_and_config_key() {
        // ALL — поля панели; четыре служебных поля живут вне маски, но ключ,
        // подпись и ключ конфига у них тоже должны быть.
        let mut fields = TagField::ALL.to_vec();
        fields.extend([
            TagField::TrackTotal,
            TagField::DiscTotal,
            TagField::Label,
            TagField::Lyrics,
        ]);
        fields.extend(TagField::CUSTOM);

        let mut item_keys = std::collections::HashSet::new();
        let mut custom_names = std::collections::HashSet::new();
        let mut labels = std::collections::HashSet::new();
        let mut config_keys = std::collections::HashSet::new();
        for field in fields {
            assert!(!field.label().is_empty(), "{field:?}");
            assert!(!field.key().is_empty(), "{field:?}");
            match field.item_key() {
                Some(key) => assert!(item_keys.insert(key), "общий ключ: {field:?}"),
                None => {
                    let name = field
                        .custom_name()
                        .expect("у поля нет ни ItemKey, ни имени");
                    assert!(custom_names.insert(name), "общее имя поля: {field:?}");
                }
            }
            assert!(labels.insert(field.label()), "общая подпись: {field:?}");
            assert!(
                config_keys.insert(field.key()),
                "общий ключ конфига: {field:?}"
            );
        }
        // Все поля находятся по ключу конфига.
        for field in TagField::ALL.into_iter().chain(TagField::CUSTOM) {
            assert!(TagField::from_key(field.key()) == Some(field), "{field:?}");
        }
    }

    #[test]
    fn all_fields_fit_the_settings_bit_mask() {
        // Маска видимых полей в настройках — 64 бита; шестидесяти пяти полям
        // в ней уже не хватит места.
        assert!(
            TagField::ALL.len() <= 64,
            "TagField::ALL = {} полей, маска 64 бита",
            TagField::ALL.len()
        );
    }

    #[test]
    fn lyrics_key_depends_on_tag_format() {
        assert_eq!(
            TagField::Lyrics.item_key_in(TagType::Id3v2),
            Some(ItemKey::UnsyncLyrics)
        );
        assert_eq!(
            TagField::Lyrics.item_key_in(TagType::VorbisComments),
            Some(ItemKey::Lyrics)
        );
        assert_eq!(
            TagField::Title.item_key_in(TagType::Id3v2),
            Some(ItemKey::TrackTitle)
        );
        assert_eq!(TagField::MediaType.item_key(), None);
    }

    #[test]
    fn missing_file_is_an_error_not_a_panic() {
        let missing = PathBuf::from("/tmp/metamus-does-not-exist.flac");
        assert!(write_field(&missing, TagField::Title, Some("x")).is_err());
        assert!(read_field(&missing, TagField::Title).is_none());
    }

    #[test]
    fn removing_total_keeps_track_number_when_fixture_available() {
        let directory =
            std::env::temp_dir().join(format!("metamus-total-rm-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();
        let mut checked = 0;
        for source in ["/tmp/edit-test/edit.flac", "/tmp/edit-test/edit.mp3"] {
            let source = PathBuf::from(source);
            if !source.exists() {
                continue;
            }
            let target = directory.join(source.file_name().unwrap());
            fs::copy(&source, &target).unwrap();
            write_field(&target, TagField::TrackNumber, Some("3")).unwrap();
            write_field(&target, TagField::TrackTotal, Some("12")).unwrap();
            write_field(&target, TagField::TrackTotal, None).unwrap();
            let track = crate::read_track(&target, 1).unwrap();
            assert_eq!(track.track_number, Some(3), "{target:?}");
            assert_eq!(track.total_tracks, None, "{target:?}");
            checked += 1;
        }
        let _ = fs::remove_dir_all(&directory);
        if checked > 0 {
            eprintln!("удаление total проверено на файлах: {checked}");
        }
    }

    #[test]
    fn track_number_with_total_round_trips_when_fixture_available() {
        let directory =
            std::env::temp_dir().join(format!("metamus-track-total-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();
        let mut checked = 0;
        for source in ["/tmp/edit-test/edit.flac", "/tmp/edit-test/edit.mp3"] {
            let source = PathBuf::from(source);
            if !source.exists() {
                continue;
            }
            let target = directory.join(source.file_name().unwrap());
            fs::copy(&source, &target).unwrap();
            let previous = read_field(&target, TagField::TrackNumber);
            write_field(&target, TagField::TrackNumber, Some("3")).unwrap();
            write_field(&target, TagField::TrackTotal, Some("12")).unwrap();
            let track = crate::read_track(&target, 1).unwrap();
            assert_eq!(track.track_number, Some(3), "{target:?}");
            assert_eq!(track.total_tracks, Some(12), "{target:?}");
            // Как в Discogs: номер уже совпадает, пишем только всего треков.
            write_field(&target, TagField::TrackTotal, Some("13")).unwrap();
            let track = crate::read_track(&target, 1).unwrap();
            assert_eq!(track.track_number, Some(3), "{target:?}");
            assert_eq!(track.total_tracks, Some(13), "{target:?}");
            write_field(&target, TagField::TrackNumber, previous.as_deref()).unwrap();
            checked += 1;
        }
        let _ = fs::remove_dir_all(&directory);
        if checked > 0 {
            eprintln!("трек/всего проверены на файлах: {checked}");
        }
    }

    /// Очистка поля на реальных контейнерах, если в окружении есть копии
    /// `/tmp/edit-test/edit.flac` и `edit.mp3`. Без них тест пропускается.
    #[test]
    fn clears_field_on_real_files_when_available() {
        let directory = std::env::temp_dir().join(format!("metamus-clear-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();

        let mut checked = 0;
        for source in ["/tmp/edit-test/edit.flac", "/tmp/edit-test/edit.mp3"] {
            let source = PathBuf::from(source);
            if !source.exists() {
                continue;
            }
            let target = directory.join(source.file_name().unwrap());
            fs::copy(&source, &target).unwrap();

            let previous = read_field(&target, TagField::Title);
            write_field(&target, TagField::Title, Some("metamus проверка")).unwrap();
            assert_eq!(
                read_field(&target, TagField::Title).as_deref(),
                Some("metamus проверка")
            );

            TagField::Title.clear(&target).unwrap();
            assert!(
                read_field(&target, TagField::Title).is_none(),
                "после очистки поля быть не должно"
            );

            // Отмена записи возвращает прежнее значение.
            write_field(&target, TagField::Title, previous.as_deref()).unwrap();
            assert_eq!(read_field(&target, TagField::Title), previous);
            checked += 1;
        }

        let _ = fs::remove_dir_all(&directory);
        if checked > 0 {
            eprintln!("очистка проверена на файлах: {checked}");
        }
    }

    /// Три маленьких контейнера во временной папке. Если ffmpeg нет, тесты с
    /// фикстурами сами себя пропускают: зависимости от ffmpeg у крейта нет.
    fn generated_fixtures(name: &str) -> (PathBuf, Vec<PathBuf>) {
        let directory = std::env::temp_dir().join(format!("metamus-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();

        let ffmpeg = [
            "ffmpeg",
            "/opt/homebrew/bin/ffmpeg",
            "/usr/local/bin/ffmpeg",
        ]
        .into_iter()
        .find(|candidate| {
            std::process::Command::new(candidate)
                .arg("-version")
                .output()
                .map(|output| output.status.success())
                .unwrap_or(false)
        });
        let Some(ffmpeg) = ffmpeg else {
            return (directory, Vec::new());
        };

        let mut targets = Vec::new();
        for (file, codec) in [
            ("test.m4a", "aac"),
            ("test.flac", "flac"),
            ("test.mp3", "libmp3lame"),
        ] {
            let target = directory.join(file);
            let status = std::process::Command::new(ffmpeg)
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "anullsrc=channel_layout=stereo:sample_rate=44100",
                    "-t",
                    "0.3",
                    "-c:a",
                    codec,
                    "-y",
                ])
                .arg(&target)
                .status();
            if status.map(|status| status.success()).unwrap_or(false) {
                targets.push(target);
            }
        }
        (directory, targets)
    }

    const CUSTOM_VALUES: [(TagField, &str); 7] = [
        (TagField::MediaType, "CD"),
        (TagField::Credits, "Спасибо Ивану"),
        (TagField::ProducerNotice, "Записано в 1988"),
        (TagField::InvolvedPeople, "Пётр — гитара"),
        (TagField::Website, "https://example.com"),
        (TagField::FileType, "FLAC"),
        (TagField::PlaylistDelay, "150"),
    ];

    #[test]
    fn custom_fields_round_trip_and_clear_on_all_containers() {
        let (directory, targets) = generated_fixtures("custom-roundtrip");
        if targets.is_empty() {
            eprintln!("нет ffmpeg — round-trip кастомных полей пропущен");
            let _ = fs::remove_dir_all(&directory);
            return;
        }
        let mut checked = 0;
        for target in &targets {
            for &(field, value) in &CUSTOM_VALUES {
                let previous = read_field(target, field);
                write_field(target, field, Some(value))
                    .unwrap_or_else(|error| panic!("{field:?} {target:?}: {error}"));
                assert_eq!(
                    read_field(target, field).as_deref(),
                    Some(value),
                    "{field:?} не читается назад: {target:?}"
                );
                let track = crate::read_track(target, 1).unwrap();
                assert_eq!(
                    track.extra_value(field),
                    Some(value),
                    "{field:?} не попал в extra: {target:?}"
                );

                // Пустая строка удаляет ключ, а не пишет пустое значение.
                write_field(target, field, Some("   ")).unwrap();
                assert_eq!(
                    read_field(target, field),
                    None,
                    "{field:?} не удалился пустым значением: {target:?}"
                );
                let track = crate::read_track(target, 1).unwrap();
                assert_eq!(track.extra_value(field), None, "{field:?}: {target:?}");

                // Отмена записи возвращает прежнее значение.
                write_field(target, field, previous.as_deref()).unwrap();
                assert_eq!(read_field(target, field), previous, "{field:?}: {target:?}");
            }
            checked += 1;
        }

        let _ = fs::remove_dir_all(&directory);
        assert_eq!(checked, targets.len());
    }

    #[test]
    fn custom_writes_keep_standard_and_other_custom_fields() {
        let (directory, targets) = generated_fixtures("custom-preserve");
        if targets.is_empty() {
            eprintln!("нет ffmpeg — проверка сохранности полей пропущена");
            let _ = fs::remove_dir_all(&directory);
            return;
        }
        let mut checked = 0;
        for target in &targets {
            write_field(target, TagField::Title, Some("Название")).unwrap();
            write_field(target, TagField::Mood, Some("Спокойное")).unwrap();
            for &(field, value) in &CUSTOM_VALUES {
                write_field(target, field, Some(value)).unwrap();
            }

            assert_eq!(
                read_field(target, TagField::Title).as_deref(),
                Some("Название"),
                "{target:?}"
            );
            assert_eq!(
                read_field(target, TagField::Mood).as_deref(),
                Some("Спокойное"),
                "{target:?}"
            );

            // Удаление одного кастомного поля не трогает остальные.
            write_field(target, TagField::Website, None).unwrap();
            assert_eq!(read_field(target, TagField::Website), None, "{target:?}");
            for &(field, value) in &CUSTOM_VALUES {
                if field != TagField::Website {
                    assert_eq!(
                        read_field(target, field).as_deref(),
                        Some(value),
                        "{field:?} пропало после удаления Website: {target:?}"
                    );
                }
            }

            // Запись обычного поля после кастомных не должна их стирать.
            write_field(target, TagField::Comment, Some("Комментарий")).unwrap();
            for &(field, value) in &CUSTOM_VALUES {
                if field != TagField::Website {
                    assert_eq!(
                        read_field(target, field).as_deref(),
                        Some(value),
                        "{field:?} пропало после записи Comment: {target:?}"
                    );
                }
            }
            checked += 1;
        }

        let _ = fs::remove_dir_all(&directory);
        assert_eq!(checked, targets.len());
    }

    #[test]
    fn covers_survive_standard_and_custom_writes() {
        let (directory, targets) = generated_fixtures("covers-preserved");
        if targets.is_empty() {
            eprintln!("нет ffmpeg — проверка обложек пропущена");
            let _ = fs::remove_dir_all(&directory);
            return;
        }

        // 1×1 PNG, чтобы не тащить бинарную фикстуру в репозиторий.
        let mut png = Vec::new();
        let pixel = image::RgbaImage::from_pixel(1, 1, image::Rgba([220, 40, 40, 255]));
        image::DynamicImage::ImageRgba8(pixel)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let cover = crate::cover_from_bytes(png).unwrap();

        for target in &targets {
            crate::write_cover(target, Some(&cover)).unwrap();
            assert!(
                crate::read_cover(target).unwrap().is_some(),
                "обложка не записалась: {target:?}"
            );

            write_field(target, TagField::MediaType, Some("CD")).unwrap();
            assert!(
                crate::read_cover(target).unwrap().is_some(),
                "кастомная запись стёрла обложку: {target:?}"
            );

            write_field(target, TagField::Title, Some("Название")).unwrap();
            assert!(
                crate::read_cover(target).unwrap().is_some(),
                "обычная запись стёрла обложку: {target:?}"
            );
        }

        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn standard_panel_fields_are_still_intact() {
        assert_eq!(TagField::ALL.len(), 63);
        for field in TagField::scanned() {
            assert_eq!(field.item_key().is_some(), !field.is_custom(), "{field:?}");
        }

        let (directory, targets) = generated_fixtures("standard-fields");
        if targets.is_empty() {
            eprintln!("нет ffmpeg — проверка стандартных полей пропущена");
            let _ = fs::remove_dir_all(&directory);
            return;
        }
        let mut checked = 0;
        for target in &targets {
            for (field, value) in [
                (TagField::Title, "Название"),
                (TagField::Artist, "Исполнитель"),
                (TagField::AlbumArtist, "Артист альбома"),
                (TagField::Mood, "Спокойное"),
                (TagField::Conductor, "Дирижёр"),
                (TagField::CatalogNumber, "CAT-1"),
                (TagField::TrackNumber, "7"),
                (TagField::Year, "1988"),
            ] {
                let previous = read_field(target, field);
                write_field(target, field, Some(value))
                    .unwrap_or_else(|error| panic!("{field:?} {target:?}: {error}"));
                assert_eq!(
                    read_field(target, field).as_deref(),
                    Some(value),
                    "{field:?}: {target:?}"
                );
                write_field(target, field, previous.as_deref()).unwrap();
            }
            checked += 1;
        }

        let _ = fs::remove_dir_all(&directory);
        assert_eq!(checked, targets.len());
    }

    #[test]
    fn lyrics_read_field_works_for_mp4_flac_and_id3() {
        // ID3 хранит текст в USLT: старый read_field искал LYRICS и возвращал
        // None, из-за чего отмена записи стирала текст.
        let (directory, targets) = generated_fixtures("lyrics-read");
        if targets.is_empty() {
            eprintln!("нет ffmpeg — проверка текста пропущена");
            let _ = fs::remove_dir_all(&directory);
            return;
        }

        let mut checked = 0;
        for target in targets {
            let previous = read_field(&target, TagField::Lyrics);
            let lyrics = "Первая строка\nВторая строка";
            write_field(&target, TagField::Lyrics, Some(lyrics)).unwrap();
            assert_eq!(
                read_field(&target, TagField::Lyrics).as_deref(),
                Some(lyrics),
                "текст не читается назад: {target:?}"
            );

            // Отмена записи: прежнее значение (в том числе пустое) не теряется.
            write_field(&target, TagField::Lyrics, previous.as_deref()).unwrap();
            assert_eq!(
                read_field(&target, TagField::Lyrics),
                previous,
                "отмена стёрла текст: {target:?}"
            );
            checked += 1;
        }

        let _ = fs::remove_dir_all(&directory);
        assert!(checked > 0);
    }

    #[test]
    fn lyrics_stored_in_unsynced_key_are_read_and_cleared() {
        // Picard/Mp3tag пишут текст FLAC в UNSYNCEDLYRICS, а metamus — в
        // LYRICS. read_track читает оба ключа, а read_field читал только один:
        // пустая правка выглядела как «нет изменений» и пропускалась, поэтому
        // старый текст возвращался.
        let (directory, targets) = generated_fixtures("lyrics-unsynced");
        if targets.is_empty() {
            eprintln!("нет ffmpeg — проверка UNSYNCEDLYRICS пропущена");
            let _ = fs::remove_dir_all(&directory);
            return;
        }
        let old = "Старый текст\nВторая строка";
        for target in &targets {
            let mut tagged = Probe::open(target).unwrap().read().unwrap();
            let tag = tagged.primary_tag_mut().unwrap();
            tag.insert_text(ItemKey::UnsyncLyrics, old.to_string());
            tag.save_to_path(target, write_options()).unwrap();

            assert_eq!(
                read_field(target, TagField::Lyrics).as_deref(),
                Some(old),
                "UNSYNCEDLYRICS не читается как поле «Текст»: {target:?}"
            );
            let track = crate::scan::read_track(target, 1).unwrap();
            assert_eq!(track.lyrics.as_deref(), Some(old), "{target:?}");

            write_field(target, TagField::Lyrics, None).unwrap();
            assert_eq!(
                read_field(target, TagField::Lyrics),
                None,
                "очистка не убрала UNSYNCEDLYRICS: {target:?}"
            );
            let track = crate::scan::read_track(target, 1).unwrap();
            assert!(
                track.lyrics.is_none(),
                "после очистки текст вернулся: {target:?}"
            );
        }
        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn new_fields_round_trip_on_real_files() {
        let (directory, targets) = generated_fixtures("new-fields");
        if targets.is_empty() {
            eprintln!("нет ffmpeg — новые поля пропущены");
            let _ = fs::remove_dir_all(&directory);
            return;
        }
        let values = [
            (TagField::Mood, "Спокойное"),
            (TagField::Conductor, "Иван Петров"),
            (TagField::CatalogNumber, "CAT-42"),
        ];

        let mut checked = 0;
        for target in &targets {
            for (field, value) in values {
                let previous = read_field(target, field);
                write_field(target, field, Some(value)).unwrap();
                assert_eq!(
                    read_field(target, field).as_deref(),
                    Some(value),
                    "{field:?} не пережил запись: {target:?}"
                );
                write_field(target, field, previous.as_deref()).unwrap();
                assert_eq!(read_field(target, field), previous, "{field:?}: {target:?}");
            }
            checked += 1;
        }

        let _ = fs::remove_dir_all(&directory);
        assert_eq!(checked, targets.len());
    }
}
