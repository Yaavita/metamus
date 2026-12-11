//! Настройки Metamus: отдельное окно и значения, общие для панелей.
//!
//! Общие настройки живут в `~/.config/metamus/settings.conf`, формат тегов —
//! в `tags.conf` (его же читает панель «Мета», поэтому старое окно и новое
//! видят одно и то же). Значения сохраняются сразу. Окно одно: повторный
//! Cmd+, фокусирует его.

use metamus_i18n::t;
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock, RwLock};

use gpui::{
    div, prelude::*, px, size, AnyElement, AnyWindowHandle, App, Bounds, Context, ElementId,
    Entity, FocusHandle, FontWeight, IntoElement, Pixels, Render, ScrollHandle, SharedString,
    Window, WindowBackgroundAppearance, WindowBounds, WindowOptions,
};
use gpui_component::input::{Input, InputState};
use gpui_component::scroll::{Scrollbar, ScrollbarShow, ScrollbarState};
use gpui_component::{h_flex, v_flex, ActiveTheme, Root, Theme, TitleBar};
use metamus_core::{
    discogs_clear_token, discogs_has_token, discogs_set_token, set_id3v23 as apply_id3v23,
    set_remove_other_tags as apply_remove_other_tags, TagField,
};
use metamus_i18n::Lang;

use crate::panels::{chip, info_icon, primary_button, secondary_button, section_heading};
use crate::theme;

const WINDOW_WIDTH: f32 = 760.;
const WINDOW_HEIGHT: f32 = 540.;
const MIN_WINDOW_WIDTH: f32 = 680.;
const MIN_WINDOW_HEIGHT: f32 = 480.;

const SIDEBAR_WIDTH: f32 = 200.;
const SIDEBAR_ROW_HEIGHT: Pixels = px(28.);
const CONTENT_PADDING: Pixels = px(24.);

/// Строка настройки: ровно 28, как кнопки.
const ROW_HEIGHT: Pixels = px(28.);
/// Две колонки «Поля в Мете»: слева группы, справа поля выбранной группы.
const FIELD_LIST_HEIGHT: Pixels = px(280.);
const GROUP_LIST_WIDTH: Pixels = px(184.);
const FIELD_ITEM_HEIGHT: Pixels = px(24.);

/// Заголовок окна настроек: переводится в момент открытия.
fn window_title() -> &'static str {
    t("ui.settings.metamus-settings")
}

/// Откуда панель «Текст» берёт текст песни.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LyricsSource {
    Lrclib,
    LyricsOvh,
    /// Перебрать оба сервиса: сначала LRCLIB, затем Lyrics.ovh.
    All,
}

impl LyricsSource {
    /// Порядок вариантов в настройках.
    pub const ALL: [Self; 3] = [Self::Lrclib, Self::LyricsOvh, Self::All];
    /// Порядок перебора для «Все источники».
    pub const FALLBACKS: [Self; 2] = [Self::Lrclib, Self::LyricsOvh];

    pub fn label(self) -> &'static str {
        match self {
            Self::Lrclib => "LRCLIB",
            Self::LyricsOvh => "Lyrics.ovh",
            Self::All => t("ui.settings.all-sources"),
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Lrclib => "lrclib",
            Self::LyricsOvh => "lyrics_ovh",
            Self::All => "all",
        }
    }

    fn from_key(value: &str) -> Self {
        match value.trim() {
            "lrclib" => Self::Lrclib,
            "lyrics_ovh" => Self::LyricsOvh,
            _ => Self::All,
        }
    }
}

/// Сколько действий истории хранить по умолчанию.
pub const DEFAULT_HISTORY_LIMIT: usize = 20;
/// Верхняя граница настройки истории: больше незачем держать в памяти.
pub const MAX_HISTORY_LIMIT: usize = 200;

/// Сколько файлов конвертировать одновременно, если ключа в конфиге нет.
pub const DEFAULT_CONVERSION_THREADS: usize = 4;
/// Верхняя граница настройки «Потоков конвертации».
pub const MAX_CONVERSION_THREADS: usize = 8;

/// Все поля, которые видит настройка: 63 поля панели и 7 полей «Прочее».
/// Индекс в этом списке — бит в `hidden_tags`.
fn scanned_fields() -> Vec<metamus_core::TagField> {
    metamus_core::TagField::ALL
        .into_iter()
        .chain(metamus_core::TagField::CUSTOM)
        .collect()
}

fn field_index(field: metamus_core::TagField) -> Option<usize> {
    scanned_fields()
        .iter()
        .position(|candidate| *candidate == field)
}

/// Стандартный набор «как в Apple Music»: основные поля без BPM, рейтинга
/// (счётчика прослушиваний) и «Прочего». Текст песни живёт в панели «Текст»
/// и в маску не входит.
const STANDARD_FIELDS: [TagField; 11] = [
    TagField::Title,
    TagField::Artist,
    TagField::Album,
    TagField::AlbumArtist,
    TagField::Grouping,
    TagField::Year,
    TagField::TrackNumber,
    TagField::DiscNumber,
    TagField::Compilation,
    TagField::Genre,
    TagField::Comment,
];

fn standard_hidden_mask() -> u128 {
    scanned_fields()
        .into_iter()
        .enumerate()
        .filter(|(_, field)| !STANDARD_FIELDS.contains(field))
        .fold(0u128, |mask, (index, _)| mask | (1u128 << index))
}

/// Формат показа дат в «Мете». В файл всегда пишется ISO `YYYY-MM-DD`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DateFormat {
    /// `дд.мм.гггг`
    #[default]
    Dmy,
    /// `гггг-мм-дд`
    Iso,
    /// `мм/дд/гггг`
    Mdy,
}

impl DateFormat {
    pub const ALL: [Self; 3] = [Self::Dmy, Self::Iso, Self::Mdy];

    pub fn label(self) -> &'static str {
        match self {
            Self::Dmy => t("ui.settings.dd-mm-yyyy"),
            Self::Iso => t("ui.settings.yyyy-mm-dd"),
            Self::Mdy => t("ui.settings.mm-dd-yyyy"),
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Dmy => "dmy",
            Self::Iso => "iso",
            Self::Mdy => "mdy",
        }
    }

    fn from_key(value: &str) -> Self {
        match value.trim() {
            "iso" => Self::Iso,
            "mdy" => Self::Mdy,
            _ => Self::Dmy,
        }
    }

    /// Маска ввода: цифры, разделители подставляются сами.
    pub fn mask(self) -> &'static str {
        match self {
            Self::Dmy => "99.99.9999",
            Self::Iso => "9999-99-99",
            Self::Mdy => "99/99/9999",
        }
    }

    fn separator(self) -> char {
        match self {
            Self::Dmy => '.',
            Self::Iso => '-',
            Self::Mdy => '/',
        }
    }

    pub fn format(self, date: DateParts) -> String {
        match self {
            Self::Dmy => format!("{:02}.{:02}.{:04}", date.day, date.month, date.year),
            Self::Iso => format!("{:04}-{:02}-{:02}", date.year, date.month, date.day),
            Self::Mdy => format!("{:02}/{:02}/{:04}", date.month, date.day, date.year),
        }
    }

    pub fn parse(self, text: &str) -> Option<DateParts> {
        let mut raw = text.trim().split(self.separator());
        let first = raw.next()?.parse::<u32>().ok()?;
        let second = raw.next()?.parse::<u32>().ok()?;
        let third = raw.next()?.parse::<u32>().ok()?;
        if raw.next().is_some() {
            return None;
        }
        let (year, month, day) = match self {
            Self::Dmy => (third, second, first),
            Self::Iso => (first, second, third),
            Self::Mdy => (third, first, second),
        };
        if !(1000..=9999).contains(&year) || !(1..=12).contains(&month) {
            return None;
        }
        if !(1..=days_in_month(year, month)).contains(&day) {
            return None;
        }
        Some(DateParts { year, month, day })
    }
}

/// Дата без времени. Отдельная структура, чтобы UI не зависел от chrono.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateParts {
    pub year: u32,
    pub month: u32,
    pub day: u32,
}

impl DateParts {
    pub fn iso(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

pub fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        _ => 31,
    }
}

/// Общие настройки. Параметры обложки сюда не входят: они относятся к
/// конкретной обложке и живут только в диалоге панели «Мета».
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub source: LyricsSource,
    /// Список треков справа, панель модуля слева.
    pub list_on_right: bool,
    /// Битовая маска скрытых полей в панели «Мета»; индексы — по
    /// `TagField::scanned()`, поэтому хватает u128 даже с семью полями «Прочее».
    pub hidden_tags: u128,
    /// Сколько файлов панель «Риппинг» кодирует одновременно (1..=8).
    pub conversion_threads: usize,
    /// Декодировать готовый файл и сверять длительность с исходником.
    pub verify_after_conversion: bool,
    /// Закрывать окно Discogs после применения тегов или обложки.
    pub close_discogs_after_apply: bool,
    /// Как показывать даты в «Мете» (в файл пишется ISO).
    pub date_format: DateFormat,
    /// Язык интерфейса; меняется в настройках.
    pub language: Lang,
    /// Сколько последних действий хранить для отмены и повтора.
    pub history_limit: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            source: LyricsSource::All,
            list_on_right: false,
            hidden_tags: 0,
            conversion_threads: DEFAULT_CONVERSION_THREADS,
            verify_after_conversion: true,
            close_discogs_after_apply: true,
            date_format: DateFormat::default(),
            language: Lang::En,
            history_limit: DEFAULT_HISTORY_LIMIT,
        }
    }
}

impl Settings {
    fn parse(text: &str) -> Self {
        let mut settings = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            match key.trim() {
                "source" => settings.source = LyricsSource::from_key(value),
                "list_on_right" => settings.list_on_right = is_true(value),
                "conversion_threads" => settings.conversion_threads = parse_threads(value),
                "verify_after_conversion" => {
                    settings.verify_after_conversion = is_true(value);
                }
                "close_discogs_after_apply" => {
                    settings.close_discogs_after_apply = is_true(value);
                }
                "date_format" => settings.date_format = DateFormat::from_key(value),
                "language" => settings.language = Lang::from_key(value),
                "history_limit" => settings.history_limit = parse_history_limit(value),
                "hidden_tags" => {
                    for key in value
                        .split(',')
                        .map(str::trim)
                        .filter(|key| !key.is_empty())
                    {
                        if let Some(field) = metamus_core::TagField::from_key(key) {
                            if let Some(index) = field_index(field) {
                                settings.hidden_tags |= 1u128 << index;
                            }
                        }
                    }
                }
                // Ключи cover_* из старых версий игнорируются: глобальных
                // настроек обложки больше нет.
                _ => {}
            }
        }
        settings
    }

    fn load() -> Self {
        settings_path()
            .and_then(|path| fs::read_to_string(path).ok())
            .map(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    fn config_text(self) -> String {
        let hidden = scanned_fields()
            .into_iter()
            .enumerate()
            .filter(|(index, _)| self.hidden_tags & (1u128 << index) != 0)
            .map(|(_, field)| field.key())
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "source={}\nlist_on_right={}\nhidden_tags={}\nconversion_threads={}\nverify_after_conversion={}\nclose_discogs_after_apply={}\ndate_format={}\nlanguage={}\nhistory_limit={}\n",
            self.source.key(),
            if self.list_on_right { 1 } else { 0 },
            hidden,
            self.conversion_threads,
            if self.verify_after_conversion { 1 } else { 0 },
            if self.close_discogs_after_apply { 1 } else { 0 },
            self.date_format.key(),
            self.language.key(),
            self.history_limit
        )
    }

    fn save(self) -> Result<(), String> {
        write_config(settings_path(), self.config_text())
    }
}

/// Формат тегов: общий с панелью «Мета» конфиг `tags.conf`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TagSettings {
    pub id3v23: bool,
    pub remove_other: bool,
}

impl TagSettings {
    fn parse(text: &str) -> Self {
        let mut settings = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            match key.trim() {
                "id3v23" => settings.id3v23 = is_true(value),
                "remove_other" => settings.remove_other = is_true(value),
                _ => {}
            }
        }
        settings
    }

    fn load() -> Self {
        tags_path()
            .and_then(|path| fs::read_to_string(path).ok())
            .map(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    fn save(self) -> Result<(), String> {
        write_config(
            tags_path(),
            format!(
                "id3v23={}\nremove_other={}\n",
                if self.id3v23 { 1 } else { 0 },
                if self.remove_other { 1 } else { 0 }
            ),
        )
    }
}

fn config_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|home| home.join(".config/metamus"))
}

fn settings_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("settings.conf"))
}

fn tags_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("tags.conf"))
}

fn write_config(path: Option<PathBuf>, text: String) -> Result<(), String> {
    let Some(path) = path else {
        return Err(t("ui.settings.no-home").to_string());
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    fs::write(path, text).map_err(|error| error.to_string())
}

fn is_true(value: &str) -> bool {
    matches!(value.trim(), "1" | "true" | "yes")
}

/// Число потоков конвертации: диапазон 1..=8; мусор даёт значение по
/// умолчанию, выход за границы подрезаем, чтобы панель не повисла.
/// Лимит истории: диапазон 1..=MAX; мусор даёт значение по умолчанию.
fn parse_history_limit(value: &str) -> usize {
    value
        .trim()
        .parse::<usize>()
        .map(|limit| limit.clamp(1, MAX_HISTORY_LIMIT))
        .unwrap_or(DEFAULT_HISTORY_LIMIT)
}

fn parse_threads(value: &str) -> usize {
    value
        .trim()
        .parse::<usize>()
        .map(|threads| threads.clamp(1, MAX_CONVERSION_THREADS))
        .unwrap_or(DEFAULT_CONVERSION_THREADS)
}

// ---------------------------------------------------------------------------
// Общее состояние: панели читают его без доступа к окну настроек.
// ---------------------------------------------------------------------------

static SETTINGS: OnceLock<RwLock<Settings>> = OnceLock::new();
static SETTINGS_WINDOW: Mutex<Option<AnyWindowHandle>> = Mutex::new(None);

fn shared() -> &'static RwLock<Settings> {
    SETTINGS.get_or_init(|| RwLock::new(Settings::load()))
}

/// Текущие общие настройки. Панели читают нужные им поля.
pub fn current_settings() -> Settings {
    *shared()
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Источник поиска текста для панели «Текст».
pub fn lyrics_source() -> LyricsSource {
    current_settings().source
}

/// Сколько файлов панель «Риппинг» кодирует одновременно (1..=8).
pub fn conversion_threads() -> usize {
    current_settings().conversion_threads
}

/// Проверять ли готовый файл (полный декод + сверка длительности).
pub fn verify_after_conversion() -> bool {
    current_settings().verify_after_conversion
}

/// Закрывать ли окно Discogs после применения тегов или обложки.
pub fn close_discogs_after_apply() -> bool {
    current_settings().close_discogs_after_apply
}

/// Язык интерфейса из настроек.
pub fn language() -> Lang {
    current_settings().language
}

/// Сколько действий истории хранить.
pub fn history_limit() -> usize {
    current_settings().history_limit
}

fn store(settings: Settings) -> Result<(), String> {
    settings.save()?;
    *shared()
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = settings;
    Ok(())
}

pub fn tag_settings() -> TagSettings {
    TagSettings::load()
}

fn store_tag_settings(settings: TagSettings) -> Result<(), String> {
    settings.save()?;
    apply_id3v23(settings.id3v23);
    apply_remove_other_tags(settings.remove_other);
    Ok(())
}

// ---------------------------------------------------------------------------
// Группы полей «Меты»: маппинг живёт в app-слое, core о группах не знает.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TagGroup {
    Basic,
    Numbers,
    People,
    Release,
    Dates,
    Originals,
    Sort,
    Podcast,
    Service,
    /// Поля без явной группы, включая семь CUSTOM из core.
    Other,
}

impl TagGroup {
    const ALL: [Self; 10] = [
        Self::Basic,
        Self::Numbers,
        Self::People,
        Self::Release,
        Self::Dates,
        Self::Originals,
        Self::Sort,
        Self::Podcast,
        Self::Service,
        Self::Other,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Basic => t("ui.settings.main"),
            Self::Numbers => t("ui.settings.numbers"),
            Self::People => t("ui.settings.people"),
            Self::Release => t("ui.settings.release"),
            Self::Dates => t("ui.settings.dates"),
            Self::Originals => t("ui.settings.originals"),
            Self::Sort => t("ui.settings.sorting"),
            Self::Podcast => t("ui.settings.podcast-and-radio"),
            Self::Service => t("ui.settings.technical"),
            Self::Other => t("ui.settings.other"),
        }
    }

    fn of(field: TagField) -> Self {
        match field {
            TagField::Title
            | TagField::Artist
            | TagField::Album
            | TagField::AlbumArtist
            | TagField::Subtitle
            | TagField::SetSubtitle
            | TagField::Grouping
            | TagField::Genre
            | TagField::Mood
            | TagField::Language
            | TagField::Comment
            | TagField::Work
            | TagField::Movement
            | TagField::MovementNumber
            | TagField::MovementTotal => Self::Basic,
            TagField::TrackNumber
            | TagField::DiscNumber
            | TagField::Bpm
            | TagField::Key
            | TagField::Compilation => Self::Numbers,
            TagField::Composer
            | TagField::Lyricist
            | TagField::Conductor
            | TagField::Performer
            | TagField::Remixer
            | TagField::Producer
            | TagField::Arranger
            | TagField::Writer
            | TagField::Engineer
            | TagField::Publisher => Self::People,
            TagField::Copyright
            | TagField::Isrc
            | TagField::CatalogNumber
            | TagField::Barcode
            | TagField::ReleaseCountry
            | TagField::License => Self::Release,
            TagField::Year
            | TagField::ReleaseDate
            | TagField::OriginalReleaseDate
            | TagField::EncodingTime
            | TagField::TaggingTime => Self::Dates,
            TagField::OriginalAlbum
            | TagField::OriginalArtist
            | TagField::OriginalLyricist
            | TagField::OriginalFileName => Self::Originals,
            TagField::SortAlbum
            | TagField::SortAlbumArtist
            | TagField::SortArtist
            | TagField::SortComposer
            | TagField::SortTitle => Self::Sort,
            TagField::Podcast
            | TagField::PodcastDescription
            | TagField::PodcastId
            | TagField::PodcastUrl
            | TagField::PodcastKeywords
            | TagField::RadioName
            | TagField::RadioOwner => Self::Podcast,
            TagField::Rating
            | TagField::Explicit
            | TagField::Encoder
            | TagField::EncodingInfo
            | TagField::EncodedBy
            | TagField::FileOwner => Self::Service,
            _ => Self::Other,
        }
    }

    fn fields(self) -> Vec<TagField> {
        scanned_fields()
            .into_iter()
            .filter(|field| Self::of(*field) == self)
            .collect()
    }

    /// Группы, в которых есть поля: пустые переключатели не нужны.
    fn active() -> Vec<Self> {
        Self::ALL
            .into_iter()
            .filter(|group| !group.fields().is_empty())
            .collect()
    }
}

/// Три состояния галочки группы, как в Word: все / ни одного / частично.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GroupState {
    All,
    None,
    Mixed,
}

impl GroupState {
    fn next_visible(self) -> bool {
        self != Self::All
    }
}

fn group_state(hidden: u128, group: TagGroup) -> GroupState {
    let fields = group.fields();
    let visible = fields
        .iter()
        .filter(|field| {
            field_index(**field)
                .map(|index| hidden & (1u128 << index) == 0)
                .unwrap_or(false)
        })
        .count();
    if visible == 0 {
        GroupState::None
    } else if visible == fields.len() {
        GroupState::All
    } else {
        GroupState::Mixed
    }
}

/// Включить или выключить все поля группы; биты других групп не трогаем.
fn set_group_visible(hidden: u128, group: TagGroup, visible: bool) -> u128 {
    let mut next = hidden;
    for field in group.fields() {
        let Some(index) = field_index(field) else {
            continue;
        };
        if visible {
            next &= !(1u128 << index);
        } else {
            next |= 1u128 << index;
        }
    }
    next
}

// ---------------------------------------------------------------------------
// Окно настроек: сайдбар категорий и панель выбранной категории.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsCategory {
    General,
    Tags,
    Text,
    Conversion,
    Discogs,
}

impl SettingsCategory {
    const ALL: [Self; 5] = [
        Self::General,
        Self::Tags,
        Self::Text,
        Self::Conversion,
        Self::Discogs,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::General => t("ui.settings.general"),
            Self::Tags => t("common.tags-2"),
            Self::Text => t("common.lyrics"),
            Self::Conversion => t("ui.settings.conversion"),
            Self::Discogs => "Discogs",
        }
    }
}

pub struct SettingsWindow {
    settings: Settings,
    tags: TagSettings,
    category: SettingsCategory,
    focus: FocusHandle,
    /// Выбранная группа полей «Меты».
    tag_group: TagGroup,
    /// Скролл списка полей «Меты»: все поля в окно не влезают.
    field_scroll: ScrollHandle,
    field_bar: ScrollbarState,
    /// Скролл списка групп в левой колонке.
    group_scroll: ScrollHandle,
    group_bar: ScrollbarState,
    /// Поле токена Discogs: маскированное, значение живёт только в Keychain.
    token_input: Entity<InputState>,
    token_present: bool,
    /// Итог последнего сохранения/удаления токена (не значение токена).
    token_status: Option<String>,
}

impl SettingsWindow {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = current_settings();
        // Формат тегов мог измениться из панели «Мета»: показываем то, что
        // лежит на диске, и приводим глобальное состояние к нему.
        let tags = tag_settings();
        apply_id3v23(tags.id3v23);
        apply_remove_other_tags(tags.remove_other);

        let token_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(t("ui.settings.paste-your-discogs-token"))
        });

        Self {
            settings,
            tags,
            category: SettingsCategory::General,
            focus: cx.focus_handle(),
            tag_group: TagGroup::Basic,
            field_scroll: ScrollHandle::new(),
            field_bar: ScrollbarState::default(),
            group_scroll: ScrollHandle::new(),
            group_bar: ScrollbarState::default(),
            token_input,
            token_present: discogs_has_token(),
            token_status: None,
        }
    }

    fn persist(&mut self, next: Settings, cx: &mut Context<Self>) {
        if let Err(error) = store(next) {
            // Конфиг — внутренняя деталь: ошибку не показываем в окне.
            eprintln!(
                "{}",
                metamus_i18n::fill(
                    t("ui.settings.settings-not-saved-error"),
                    &[("error", &(error))]
                )
            );
            cx.notify();
            return;
        }
        self.settings = next;
        // Подсказка в панели «Текст» показывает выбранный источник.
        cx.refresh_windows();
        cx.notify();
    }

    fn persist_tags(&mut self, next: TagSettings, cx: &mut Context<Self>) {
        if let Err(error) = store_tag_settings(next) {
            eprintln!(
                "{}",
                metamus_i18n::fill(
                    t("ui.settings.tag-settings-not-saved-error"),
                    &[("error", &(error))],
                )
            );
            cx.notify();
            return;
        }
        self.tags = next;
        cx.notify();
    }

    fn set_source(&mut self, source: LyricsSource, cx: &mut Context<Self>) {
        if self.settings.source == source {
            return;
        }
        let next = Settings {
            source,
            ..self.settings
        };
        self.persist(next, cx);
    }

    fn set_list_on_right(&mut self, list_on_right: bool, cx: &mut Context<Self>) {
        if self.settings.list_on_right == list_on_right {
            return;
        }
        let next = Settings {
            list_on_right,
            ..self.settings
        };
        self.persist(next, cx);
    }

    fn set_history_limit(&mut self, limit: usize, cx: &mut Context<Self>) {
        if self.settings.history_limit == limit {
            return;
        }
        let next = Settings {
            history_limit: limit,
            ..self.settings
        };
        self.persist(next, cx);
        crate::apply_history_limit(cx, limit);
    }

    fn set_language(&mut self, language: Lang, cx: &mut Context<Self>) {
        if self.settings.language == language {
            return;
        }
        let next = Settings {
            language,
            ..self.settings
        };
        self.persist(next, cx);
        // Меню и остальные окна перерисовываются сразу, без перезапуска.
        crate::apply_language(cx, language);
    }

    fn set_date_format(&mut self, date_format: DateFormat, cx: &mut Context<Self>) {
        if self.settings.date_format == date_format {
            return;
        }
        let next = Settings {
            date_format,
            ..self.settings
        };
        self.persist(next, cx);
    }

    fn set_conversion_threads(&mut self, conversion_threads: usize, cx: &mut Context<Self>) {
        if self.settings.conversion_threads == conversion_threads {
            return;
        }
        let next = Settings {
            conversion_threads,
            ..self.settings
        };
        self.persist(next, cx);
    }

    fn set_close_discogs_after_apply(
        &mut self,
        close_discogs_after_apply: bool,
        cx: &mut Context<Self>,
    ) {
        if self.settings.close_discogs_after_apply == close_discogs_after_apply {
            return;
        }
        let next = Settings {
            close_discogs_after_apply,
            ..self.settings
        };
        self.persist(next, cx);
    }

    fn set_verify_after_conversion(
        &mut self,
        verify_after_conversion: bool,
        cx: &mut Context<Self>,
    ) {
        if self.settings.verify_after_conversion == verify_after_conversion {
            return;
        }
        let next = Settings {
            verify_after_conversion,
            ..self.settings
        };
        self.persist(next, cx);
    }

    fn set_tag_visible(
        &mut self,
        field: metamus_core::TagField,
        visible: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = field_index(field) else {
            return;
        };
        let mut hidden = self.settings.hidden_tags;
        if visible {
            hidden &= !(1u128 << index);
        } else {
            hidden |= 1u128 << index;
        }
        if hidden == self.settings.hidden_tags {
            return;
        }
        let next = Settings {
            hidden_tags: hidden,
            ..self.settings
        };
        self.persist(next, cx);
    }

    fn set_group_visible(&mut self, group: TagGroup, visible: bool, cx: &mut Context<Self>) {
        let hidden = set_group_visible(self.settings.hidden_tags, group, visible);
        if hidden == self.settings.hidden_tags {
            return;
        }
        let next = Settings {
            hidden_tags: hidden,
            ..self.settings
        };
        self.persist(next, cx);
    }

    /// «Сбросить к стандартному»: спрятать всё, кроме Apple Music-набора.
    fn reset_standard(&mut self, cx: &mut Context<Self>) {
        let hidden = standard_hidden_mask();
        if hidden == self.settings.hidden_tags {
            return;
        }
        let next = Settings {
            hidden_tags: hidden,
            ..self.settings
        };
        self.persist(next, cx);
    }

    fn set_id3v23(&mut self, id3v23: bool, cx: &mut Context<Self>) {
        if self.tags.id3v23 == id3v23 {
            return;
        }
        let next = TagSettings {
            id3v23,
            ..self.tags
        };
        self.persist_tags(next, cx);
    }

    fn set_remove_other(&mut self, remove_other: bool, cx: &mut Context<Self>) {
        if self.tags.remove_other == remove_other {
            return;
        }
        let next = TagSettings {
            remove_other,
            ..self.tags
        };
        self.persist_tags(next, cx);
    }

    /// Сохранить токен из поля в Keychain. В конфиг и в статус он не попадает:
    /// наружу отдаём только «сохранён» или текст ошибки без значения.
    fn save_token(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.token_input.read(cx).value().to_string();
        match discogs_set_token(&value) {
            Ok(()) => {
                self.token_present = true;
                self.token_status = Some(t("ui.settings.token-saved-to-keychain").to_string());
                self.token_input.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                });
            }
            Err(error) => self.token_status = Some(error),
        }
        cx.notify();
    }

    /// Удалить токен из Keychain: запросы снова идут анонимно, как раньше.
    fn remove_token(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match discogs_clear_token() {
            Ok(()) => {
                self.token_present = false;
                self.token_status = Some(t("ui.settings.token-removed-from-keychain").to_string());
                self.token_input.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                });
            }
            Err(error) => self.token_status = Some(error),
        }
        cx.notify();
    }

    fn sidebar(&self, cx: &mut Context<Self>, theme: &Theme) -> impl IntoElement {
        let mut list = v_flex()
            .w(px(SIDEBAR_WIDTH))
            .flex_none()
            .h_full()
            .p(px(8.))
            .pt(px(12.))
            .gap(px(2.))
            .bg(theme.background)
            .border_r_1()
            .border_color(theme.border);

        for (index, category) in SettingsCategory::ALL.into_iter().enumerate() {
            let active = self.category == category;
            list = list.child(
                h_flex()
                    .id(ElementId::named_usize("settings-category", index))
                    .h(SIDEBAR_ROW_HEIGHT)
                    .w_full()
                    .flex_none()
                    .items_center()
                    .px(px(10.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(active, |row| {
                        row.bg(theme.blue).text_color(theme.accent_foreground)
                    })
                    .when(!active, |row| {
                        row.text_color(theme.foreground)
                            .hover(|style| style.bg(theme.list_hover))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.category != category {
                            this.category = category;
                            cx.notify();
                        }
                    }))
                    .child(div().text_size(px(12.)).child(category.label())),
            );
        }

        list
    }

    fn content(&self, cx: &mut Context<Self>, theme: &Theme) -> AnyElement {
        match self.category {
            SettingsCategory::General => self.general_content(cx, theme),
            SettingsCategory::Tags => self.tags_content(cx, theme),
            SettingsCategory::Text => self.text_content(cx, theme),
            SettingsCategory::Conversion => self.conversion_content(cx, theme),
            SettingsCategory::Discogs => self.discogs_content(cx, theme),
        }
    }

    fn general_content(&self, cx: &mut Context<Self>, theme: &Theme) -> AnyElement {
        let mut languages = h_flex().gap_1().items_center();
        for language in Lang::ALL {
            languages = languages.child(chip(
                ElementId::Name(format!("settings-language-{}", language.key()).into()),
                language.label(),
                self.settings.language == language,
                cx.listener(move |this, _, _, cx| this.set_language(language, cx)),
                cx,
            ));
        }

        let mut history = h_flex().gap_1().items_center();
        for limit in [10usize, 20, 50, 100] {
            history = history.child(chip(
                ElementId::Name(format!("settings-history-{limit}").into()),
                format!("{limit}"),
                self.settings.history_limit == limit,
                cx.listener(move |this, _, _, cx| this.set_history_limit(limit, cx)),
                cx,
            ));
        }

        let mut sides = h_flex().gap_1().items_center();
        for on_right in [false, true] {
            sides = sides.child(chip(
                ElementId::named_usize("settings-list-side", if on_right { 1 } else { 0 }),
                if on_right {
                    t("ui.settings.right")
                } else {
                    t("ui.settings.left")
                },
                self.settings.list_on_right == on_right,
                cx.listener(move |this, _, _, cx| this.set_list_on_right(on_right, cx)),
                cx,
            ));
        }

        let mut dates = h_flex().gap_1().items_center().flex_wrap();
        for format in DateFormat::ALL {
            dates = dates.child(chip(
                ElementId::Name(format!("settings-date-format-{}", format.key()).into()),
                format.label(),
                self.settings.date_format == format,
                cx.listener(move |this, _, _, cx| this.set_date_format(format, cx)),
                cx,
            ));
        }

        v_flex()
            .w_full()
            .gap(px(8.))
            .child(settings_row(
                t("common.language"),
                Some(t("ui.settings.language-hint")),
                languages,
                theme,
            ))
            .child(settings_row(
                t("ui.settings.history"),
                Some(t("ui.settings.history-hint")),
                history,
                theme,
            ))
            .child(settings_row(
                t("ui.settings.list"),
                Some(t("ui.settings.which-side-of-the-window-the")),
                sides,
                theme,
            ))
            .child(settings_row(
                t("ui.settings.date-format"),
                Some(t("ui.settings.how-dates-appear-in-tags-files")),
                dates,
                theme,
            ))
            .into_any_element()
    }

    fn text_content(&self, cx: &mut Context<Self>, theme: &Theme) -> AnyElement {
        let mut sources = h_flex().gap_1().items_center();
        for source in LyricsSource::ALL {
            sources = sources.child(chip(
                ElementId::named_usize("settings-source", source as usize),
                source.label(),
                self.settings.source == source,
                cx.listener(move |this, _, _, cx| this.set_source(source, cx)),
                cx,
            ));
        }

        v_flex()
            .w_full()
            .gap(px(8.))
            .child(settings_row(
                t("ui.settings.source"),
                Some(t("ui.settings.all-sources-searches-lrclib-first-then")),
                sources,
                theme,
            ))
            .into_any_element()
    }

    fn conversion_content(&self, cx: &mut Context<Self>, theme: &Theme) -> AnyElement {
        let mut threads_row = h_flex().gap_1().items_center().flex_wrap();
        for threads in 1..=MAX_CONVERSION_THREADS {
            threads_row = threads_row.child(chip(
                ElementId::named_usize("settings-conversion-threads", threads),
                threads.to_string(),
                self.settings.conversion_threads == threads,
                cx.listener(move |this, _, _, cx| this.set_conversion_threads(threads, cx)),
                cx,
            ));
        }

        let verify_row = h_flex()
            .id("settings-verify-after-conversion")
            .items_center()
            .gap_2()
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                this.set_verify_after_conversion(!this.settings.verify_after_conversion, cx)
            }))
            .child(checkbox(self.settings.verify_after_conversion, theme))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(theme.foreground)
                    .child(t("ui.settings.verify-after-conversion")),
            );

        v_flex()
            .w_full()
            .gap(px(8.))
            .child(settings_row(
                t("ui.settings.threads"),
                Some(t("ui.settings.how-many-files-encode-at-once")),
                threads_row,
                theme,
            ))
            .child(settings_row(
                t("ui.settings.result"),
                Some(t("ui.settings.full-decode-and-duration-check-against")),
                verify_row,
                theme,
            ))
            .into_any_element()
    }

    fn tags_content(&self, cx: &mut Context<Self>, theme: &Theme) -> AnyElement {
        let mut modes = h_flex().gap_1().items_center();
        for value in [false, true] {
            modes = modes.child(chip(
                ElementId::named_usize("settings-id3", if value { 1 } else { 0 }),
                if value { "ID3v2.3" } else { "ID3v2.4" },
                self.tags.id3v23 == value,
                cx.listener(move |this, _, _, cx| this.set_id3v23(value, cx)),
                cx,
            ));
        }

        let groups: Vec<AnyElement> = TagGroup::active()
            .into_iter()
            .enumerate()
            .map(|(group_index, group)| {
                let state = group_state(self.settings.hidden_tags, group);
                let selected = self.tag_group == group;
                h_flex()
                    .id(ElementId::named_usize("settings-tag-group", group_index))
                    .w_full()
                    .h(FIELD_ITEM_HEIGHT)
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(selected, |row| row.bg(theme.list_active))
                    .when(!selected, |row| {
                        row.hover(|style| style.bg(theme.list_hover))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.tag_group != group {
                            this.tag_group = group;
                            this.field_scroll.set_offset(gpui::point(px(0.), px(0.)));
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .id(ElementId::Name(
                                format!("settings-tag-group-check-{}", group.label()).into(),
                            ))
                            .flex_none()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if this.tag_group != group {
                                    this.tag_group = group;
                                    this.field_scroll.set_offset(gpui::point(px(0.), px(0.)));
                                }
                                this.set_group_visible(group, state.next_visible(), cx);
                            }))
                            .child(tri_checkbox(state, theme)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(11.))
                            .text_color(theme.foreground)
                            .child(group.label()),
                    )
                    .into_any_element()
            })
            .collect();

        let fields: Vec<AnyElement> =
            self.tag_group
                .fields()
                .into_iter()
                .map(|field| {
                    let index = field_index(field).unwrap_or(0);
                    let visible = self.settings.hidden_tags & (1u128 << index) == 0;
                    h_flex()
                        .id(ElementId::Name(
                            format!("settings-tag-{}", field.key()).into(),
                        ))
                        .w_full()
                        .h(FIELD_ITEM_HEIGHT)
                        .flex_none()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.list_hover))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_tag_visible(field, !visible, cx)
                        }))
                        .child(checkbox(visible, theme))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(11.))
                                .text_color(theme.foreground)
                                .child(field.label()),
                        )
                        .into_any_element()
                })
                .collect();

        v_flex()
            .w_full()
            .gap(px(16.))
            .child(settings_row(
                "ID3v2",
                Some(t("ui.settings.id3v2-4-is-the-modern-standard")),
                modes,
                theme,
            ))
            .child(settings_row(
                t("ui.settings.removal"),
                Some(t("ui.settings.when-writing-old-id3v1-ape-tags")),
                h_flex()
                    .id("settings-remove-other")
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_remove_other(!this.tags.remove_other, cx)
                    }))
                    .child(checkbox(self.tags.remove_other, theme))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(theme.foreground)
                            .child(t("ui.settings.remove-id3v1-ape")),
                    ),
                theme,
            ))
            .child(
                v_flex()
                    .w_full()
                    .gap(px(8.))
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_1()
                                    .child(section_heading(t("ui.settings.fields-in-tags"), theme))
                                    .child(info_icon(
                                        "settings-fields-info",
                                        t("ui.settings.choose-a-group-on-the-left"),
                                        theme,
                                    )),
                            )
                            .child(secondary_button(
                                "settings-tags-standard",
                                t("ui.settings.reset-to-default"),
                                true,
                                cx.listener(|this, _, _, cx| this.reset_standard(cx)),
                                cx,
                            )),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .items_start()
                            .gap_2()
                            // Колесо над колонками принадлежит им, а не странице.
                            .on_scroll_wheel(move |_, _, cx| cx.stop_propagation())
                            .child(
                                div()
                                    .id("settings-tag-groups")
                                    .w(GROUP_LIST_WIDTH)
                                    .flex_none()
                                    .h(FIELD_LIST_HEIGHT)
                                    .overflow_y_scroll()
                                    .track_scroll(&self.group_scroll)
                                    .on_scroll_wheel(move |_, _, cx| cx.stop_propagation())
                                    .border_r_1()
                                    .border_color(theme.border)
                                    .child(v_flex().w_full().py_1().children(groups)),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(12.))
                                    .h(FIELD_LIST_HEIGHT)
                                    .rounded_full()
                                    .bg(theme.foreground.opacity(0.06))
                                    .child(
                                        Scrollbar::vertical(&self.group_bar, &self.group_scroll)
                                            .scrollbar_show(ScrollbarShow::Scrolling),
                                    ),
                            )
                            .child(
                                div()
                                    .id("settings-tag-fields")
                                    .flex_1()
                                    .min_w_0()
                                    .h(FIELD_LIST_HEIGHT)
                                    .overflow_y_scroll()
                                    .track_scroll(&self.field_scroll)
                                    .on_scroll_wheel(move |_, _, cx| cx.stop_propagation())
                                    .child(v_flex().w_full().py_1().children(fields)),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(12.))
                                    .h(FIELD_LIST_HEIGHT)
                                    .rounded_full()
                                    .bg(theme.foreground.opacity(0.06))
                                    .child(
                                        Scrollbar::vertical(&self.field_bar, &self.field_scroll)
                                            .scrollbar_show(ScrollbarShow::Scrolling),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// Токен Discogs в общей сетке: «Статус» и «Токен» — подпись слева,
    /// контрол справа. Без секций и абзацев.
    fn discogs_content(&self, cx: &mut Context<Self>, theme: &Theme) -> AnyElement {
        let (status, color) = if self.token_present {
            (t("ui.settings.token-present"), theme.green)
        } else {
            (t("ui.settings.no-token"), theme.warning)
        };

        let status_chip = h_flex()
            .h(px(24.))
            .flex_none()
            .items_center()
            .gap_1()
            .px(px(8.))
            .rounded(px(4.))
            .bg(color.opacity(0.14))
            .text_size(px(11.))
            .text_color(color)
            .child("●")
            .child(status);

        let input_and_buttons = h_flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(ROW_HEIGHT)
                    .px_2()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.input)
                    .child(
                        Input::new(&self.token_input)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .h_full()
                            .w_full()
                            .text_size(px(12.))
                            .text_align(gpui::TextAlign::Left)
                            .text_color(theme.foreground),
                    ),
            )
            .child(primary_button(
                "settings-discogs-save",
                t("ui.settings.save"),
                true,
                cx.listener(|this, _, window, cx| this.save_token(window, cx)),
                cx,
            ))
            .child(secondary_button(
                "settings-discogs-clear",
                t("ui.settings.delete"),
                self.token_present,
                cx.listener(|this, _, window, cx| this.remove_token(window, cx)),
                cx,
            ));

        let mut column = v_flex()
            .w_full()
            .gap(px(8.))
            .child(settings_row(
                t("ui.settings.status"),
                None,
                status_chip,
                theme,
            ))
            .child(settings_row(
                t("ui.settings.token"),
                Some(t("ui.settings.your-personal-discogs-token-lives-in")),
                input_and_buttons,
                theme,
            ));

        if let Some(token_status) = self.token_status.as_ref() {
            column = column.child(
                div()
                    .pl(theme::LABEL_WIDTH + px(8.))
                    .w_full()
                    .min_w_0()
                    .whitespace_normal()
                    .text_size(px(10.5))
                    .text_color(theme.muted_foreground)
                    .child(token_status.clone()),
            );
        }

        let close_row = h_flex()
            .id("settings-discogs-close-after-apply")
            .items_center()
            .gap_2()
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                this.set_close_discogs_after_apply(!this.settings.close_discogs_after_apply, cx)
            }))
            .child(checkbox(self.settings.close_discogs_after_apply, theme))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(theme.foreground)
                    .child(t("ui.settings.close-discogs-window-after-applying")),
            );

        column = column.child(settings_row(
            t("ui.settings.after-applying"),
            Some(t("ui.settings.the-discogs-window-closes-after-apply")),
            close_row,
            theme,
        ));

        column.into_any_element()
    }

    fn footer(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .w_full()
            .flex_none()
            .items_center()
            .justify_end()
            .px(CONTENT_PADDING)
            .py(theme::SECTION_GAP)
            .bg(theme.background)
            .border_t_1()
            .border_color(theme.border)
            .child(secondary_button(
                "settings-done",
                t("ui.settings.done"),
                true,
                cx.listener(|_this, _, window, _cx| window.remove_window()),
                cx,
            ))
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let sidebar = self.sidebar(cx, &theme);
        let content = self.content(cx, &theme);
        let footer = self.footer(&theme, cx);

        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .track_focus(&self.focus)
            .on_key_down(
                cx.listener(|_this, event: &gpui::KeyDownEvent, window, _cx| {
                    if event.keystroke.key == "escape" {
                        window.remove_window();
                    }
                }),
            )
            .child(
                TitleBar::new().child(
                    h_flex().gap_2().items_center().child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.foreground.opacity(0.82))
                            .child(window_title()),
                    ),
                ),
            )
            .child(
                h_flex().flex_1().min_h_0().w_full().child(sidebar).child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .bg(theme.background)
                        .child(
                            div()
                                .id("settings-content")
                                .flex_1()
                                .min_h_0()
                                .w_full()
                                .overflow_y_scroll()
                                .child(
                                    v_flex()
                                        .w_full()
                                        .px(CONTENT_PADDING)
                                        .pt(px(20.))
                                        .pb(px(20.))
                                        .child(content),
                                ),
                        )
                        .child(footer),
                ),
            )
    }
}

/// Корневой слой окна настроек: непрозрачный прямоугольник на всю площадь.
struct SettingsRoot {
    view: gpui::Entity<SettingsWindow>,
}

impl Render for SettingsRoot {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();

        div()
            .relative()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            // Второй слой на весь прямоугольник окна: фон корневого div
            // иногда не закрашивает область шире контента.
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w(px(2000.))
                    .h(px(2000.))
                    .bg(theme.background),
            )
            .child(div().relative().size_full().child(self.view.clone()))
    }
}

/// Открыть окно настроек или сфокусировать уже открытое.
pub fn open_window(cx: &mut App) {
    if focus_existing(cx) {
        return;
    }

    let bounds = Bounds::centered(None, size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), cx);
    let mut titlebar = TitleBar::title_bar_options();
    titlebar.title = Some(window_title().into());

    let opened = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(titlebar),
            window_min_size: Some(size(px(MIN_WINDOW_WIDTH), px(MIN_WINDOW_HEIGHT))),
            window_background: WindowBackgroundAppearance::Opaque,
            ..Default::default()
        },
        |window, cx| {
            window.set_window_title(window_title());
            window.set_background_appearance(WindowBackgroundAppearance::Opaque);
            let view = cx.new(|cx| SettingsWindow::new(window, cx));
            let focus = view.read(cx).focus.clone();
            window.focus(&focus);
            let root_view = cx.new(|_| SettingsRoot { view });
            cx.new(|cx| Root::new(root_view, window, cx))
        },
    );

    match opened {
        Ok(handle) => {
            let mut slot = SETTINGS_WINDOW
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *slot = Some(handle.into());
        }
        Err(error) => eprintln!(
            "{}",
            metamus_i18n::fill(
                t("ui.settings.could-not-open-settings-error"),
                &[("error", &(error))]
            )
        ),
    }
}

/// Переписать заголовок окна настроек после смены языка: содержимое
/// перерисовывается само, а системный заголовок хранится в окне.
pub fn refresh_window_title(cx: &mut App) {
    let handle = {
        let slot = SETTINGS_WINDOW
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *slot
    };
    if let Some(handle) = handle {
        let _ = handle.update(cx, |_, window, _| window.set_window_title(window_title()));
    }
}

fn focus_existing(cx: &mut App) -> bool {
    let handle = {
        let slot = SETTINGS_WINDOW
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *slot
    };
    let Some(handle) = handle else {
        return false;
    };

    let focused = handle
        .update(cx, |_, window, _| {
            window.activate_window();
        })
        .is_ok();
    if !focused {
        let mut slot = SETTINGS_WINDOW
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *slot = None;
    }
    focused
}

/// Чекбокс 16×16: рамка в покое, синяя заливка и «✓» во включённом.
fn checkbox(checked: bool, theme: &Theme) -> impl IntoElement {
    div()
        .flex_none()
        .size(px(16.))
        .rounded(px(3.))
        .border_1()
        .border_color(if checked { theme.blue } else { theme.border })
        .bg(if checked {
            theme.blue
        } else {
            theme.transparent
        })
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.accent_foreground)
        .child(if checked { "✓" } else { "" })
}

/// Галочка группы с тремя состояниями: ✓ / пусто / − (частично).
fn tri_checkbox(state: GroupState, theme: &Theme) -> impl IntoElement {
    let (bg, border, mark) = match state {
        GroupState::All => (theme.blue, theme.blue, "✓"),
        GroupState::Mixed => (theme.blue, theme.blue, "−"),
        GroupState::None => (theme.transparent, theme.border, ""),
    };
    div()
        .flex_none()
        .size(px(16.))
        .rounded(px(3.))
        .border_1()
        .border_color(border)
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.accent_foreground)
        .child(mark)
}

/// Строка настройки: подпись 96 слева, контрол справа, высота 28.
/// Пояснение не абзацем, а иконкой ⓘ рядом с подписью. Сама подпись сжимается
/// и обрезается по символам, поэтому ⓘ не расширяет строку.
fn settings_row(
    label: impl Into<SharedString>,
    info: Option<&'static str>,
    control: impl IntoElement,
    theme: &Theme,
) -> impl IntoElement {
    let label: SharedString = label.into();
    let shown = ellipsize(&label, 14);
    let info_id = ElementId::Name(format!("settings-info-{label}").into());
    h_flex()
        .w_full()
        .h(ROW_HEIGHT)
        .items_center()
        .gap_2()
        .child(
            h_flex()
                .w(theme::LABEL_WIDTH)
                .flex_none()
                .justify_start()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(11.))
                        .text_color(theme.muted_foreground)
                        .child(shown),
                )
                .when_some(info, |row, text| row.child(info_icon(info_id, text, theme))),
        )
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .justify_end()
                .child(control),
        )
}

/// Ручное «…» по символам: подпись с ⓘ не должна выпирать из колонки.
fn ellipsize(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut result: String = text.chars().take(max.saturating_sub(1)).collect();
    result.push('…');
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_round_trips_and_defaults_to_english() {
        assert_eq!(Settings::default().language, Lang::En);
        assert_eq!(Settings::parse("").language, Lang::En);
        let settings = Settings {
            language: Lang::Ru,
            ..Settings::default()
        };
        assert_eq!(Settings::parse(&settings.config_text()).language, Lang::Ru);
    }

    #[test]
    fn date_format_round_trips_and_defaults_to_dmy() {
        assert_eq!(DateFormat::default(), DateFormat::Dmy);
        let settings = Settings::parse("date_format=mdy\n");
        assert_eq!(settings.date_format, DateFormat::Mdy);
        assert!(settings.config_text().contains("date_format=mdy\n"));
        assert_eq!(
            Settings::parse("date_format=unknown\n").date_format,
            DateFormat::Dmy
        );
        assert_eq!(Settings::parse("").date_format, DateFormat::Dmy);
    }

    #[test]
    fn settings_source_round_trip() {
        let text = "source=lyrics_ovh\nlist_on_right=1\ncover_side=1200\ncover_quality=85\ncover_square=1\n";
        let settings = Settings::parse(text);
        assert_eq!(settings.source, LyricsSource::LyricsOvh);
        assert!(settings.list_on_right);
        assert_eq!(settings.source.key(), "lyrics_ovh");
    }

    #[test]
    fn settings_all_sources_round_trip() {
        let settings = Settings::parse("source=all\n");
        assert_eq!(settings.source, LyricsSource::All);
        assert_eq!(settings.source.key(), "all");
        assert_eq!(
            LyricsSource::ALL,
            [
                LyricsSource::Lrclib,
                LyricsSource::LyricsOvh,
                LyricsSource::All
            ]
        );
        assert_eq!(
            LyricsSource::FALLBACKS,
            [LyricsSource::Lrclib, LyricsSource::LyricsOvh]
        );
    }

    #[test]
    fn settings_bad_values_fall_back() {
        let settings = Settings::parse("source=unknown\nlist_on_right=yes\ncover_side=42\n");
        assert_eq!(settings.source, LyricsSource::All);
        assert!(settings.list_on_right);
    }

    #[test]
    fn settings_save_has_no_cover_keys() {
        let text = Settings::default().config_text();
        assert_eq!(
            text,
            "source=all\nlist_on_right=0\nhidden_tags=\nconversion_threads=4\nverify_after_conversion=1\nclose_discogs_after_apply=1\ndate_format=dmy\nlanguage=en\nhistory_limit=20\n"
        );
        assert!(!text.contains("cover_"));
    }

    #[test]
    fn conversion_settings_round_trip() {
        let settings = Settings::parse("conversion_threads=2\nverify_after_conversion=0\n");
        assert_eq!(settings.conversion_threads, 2);
        assert!(!settings.verify_after_conversion);

        let text = settings.config_text();
        assert!(text.contains("conversion_threads=2\n"));
        assert!(text.contains("verify_after_conversion=0\n"));

        let reloaded = Settings::parse(&text);
        assert_eq!(reloaded.conversion_threads, 2);
        assert!(!reloaded.verify_after_conversion);
    }
    #[test]
    fn conversion_settings_default_when_keys_missing() {
        let settings = Settings::parse("source=lrclib\nlist_on_right=1\n");
        assert_eq!(settings.conversion_threads, DEFAULT_CONVERSION_THREADS);
        assert_eq!(DEFAULT_CONVERSION_THREADS, 4);
        assert!(settings.verify_after_conversion);
    }
    #[test]
    fn conversion_threads_stay_within_range() {
        assert_eq!(
            Settings::parse("conversion_threads=1\n").conversion_threads,
            1
        );
        assert_eq!(
            Settings::parse("conversion_threads=8\n").conversion_threads,
            MAX_CONVERSION_THREADS
        );
        assert_eq!(
            Settings::parse("conversion_threads=0\n").conversion_threads,
            1
        );
        assert_eq!(
            Settings::parse("conversion_threads=99\n").conversion_threads,
            MAX_CONVERSION_THREADS
        );
        assert_eq!(
            Settings::parse("conversion_threads=abc\n").conversion_threads,
            DEFAULT_CONVERSION_THREADS
        );
    }

    #[test]
    fn hidden_tags_are_parsed_and_saved_in_all_order() {
        // Старый формат ключа: список ключей TagField через запятую.
        // Порядок в файле может быть любым, в маске важны только биты.
        let settings =
            Settings::parse("hidden_tags=conductor, title ,bogus,mood,media_type,credits\n");
        let bit = |field: metamus_core::TagField| 1u128 << field_index(field).unwrap();

        assert_eq!(
            settings.hidden_tags,
            bit(metamus_core::TagField::Title)
                | bit(metamus_core::TagField::Mood)
                | bit(metamus_core::TagField::Conductor)
                | bit(metamus_core::TagField::MediaType)
                | bit(metamus_core::TagField::Credits)
        );
        assert_eq!(settings.hidden_tags.count_ones(), 5);
        assert_eq!(
            settings.config_text(),
            "source=all\nlist_on_right=0\nhidden_tags=title,mood,conductor,media_type,credits\nconversion_threads=4\nverify_after_conversion=1\nclose_discogs_after_apply=1\ndate_format=dmy\nlanguage=en\nhistory_limit=20\n"
        );
        assert_eq!(
            Settings::parse(&settings.config_text()).hidden_tags,
            settings.hidden_tags
        );
    }
    #[test]
    fn every_scanned_field_has_exactly_one_group() {
        assert_eq!(
            scanned_fields().len(),
            metamus_core::TagField::ALL.len() + metamus_core::TagField::CUSTOM.len()
        );
        assert!(scanned_fields().len() <= 128, "маска hidden_tags — u128");
        let mut grouped: Vec<TagField> = Vec::new();
        for group in TagGroup::ALL {
            for field in group.fields() {
                assert_eq!(TagGroup::of(field), group, "{field:?}");
                grouped.push(field);
            }
        }
        grouped.sort_by_key(|field| field_index(*field));
        let mut scanned = scanned_fields();
        scanned.sort_by_key(|field| field_index(*field));
        assert_eq!(grouped, scanned);
        assert_eq!(TagGroup::of(TagField::MediaType), TagGroup::Other);
        assert_eq!(TagGroup::of(TagField::Credits), TagGroup::Other);
        assert!(TagGroup::active().contains(&TagGroup::Other));
        assert!(TagGroup::active()
            .iter()
            .all(|group| !group.label().trim().is_empty()));
    }

    #[test]
    fn standard_mask_matches_apples_set_and_keeps_groups_consistent() {
        let bit = |field: TagField| 1u128 << field_index(field).unwrap();
        let mask = standard_hidden_mask();
        for field in STANDARD_FIELDS {
            assert_eq!(mask & bit(field), 0, "стандартное поле скрыто: {field:?}");
        }
        for field in [
            TagField::Bpm,
            TagField::Rating,
            TagField::Key,
            TagField::Isrc,
            TagField::Composer,
            TagField::Copyright,
        ] {
            assert_ne!(mask & bit(field), 0, "{field:?} должен быть скрыт");
        }
        assert_ne!(
            mask & bit(TagField::Rating),
            0,
            "рейтинг/прослушивания скрыты"
        );
        assert_ne!(mask & bit(TagField::MediaType), 0, "CUSTOM скрыт");
        assert!(!STANDARD_FIELDS.contains(&TagField::Lyrics));
        assert_eq!(
            mask.count_ones() as usize,
            scanned_fields().len() - STANDARD_FIELDS.len()
        );

        let expected = scanned_fields()
            .into_iter()
            .filter(|field| !STANDARD_FIELDS.contains(field))
            .fold(0u128, |mask, field| mask | bit(field));
        assert_eq!(mask, expected);

        // Галочки групп считаются из той же маски, поэтому состояния
        // обязаны совпадать с индивидуальными галочками.
        for group in TagGroup::active() {
            let fields = group.fields();
            let visible = fields
                .iter()
                .filter(|field| mask & bit(**field) == 0)
                .count();
            let expected = if visible == 0 {
                GroupState::None
            } else if visible == fields.len() {
                GroupState::All
            } else {
                GroupState::Mixed
            };
            assert_eq!(group_state(mask, group), expected, "{group:?}");
        }
        assert_eq!(group_state(mask, TagGroup::Numbers), GroupState::Mixed);
    }

    #[test]
    fn group_checkbox_has_all_none_and_mixed_states() {
        let group = TagGroup::Basic;
        assert_eq!(group_state(0, group), GroupState::All);

        let all_hidden = set_group_visible(0, group, false);
        assert_eq!(group_state(all_hidden, group), GroupState::None);

        let one_hidden = 1u128 << field_index(TagField::Title).unwrap();
        assert_eq!(group_state(one_hidden, group), GroupState::Mixed);
        assert!(!GroupState::All.next_visible());
        assert!(GroupState::Mixed.next_visible());
        assert!(GroupState::None.next_visible());
    }

    #[test]
    fn group_checkbox_toggles_all_fields_and_keeps_the_rest() {
        let group = TagGroup::Basic;
        let other = 1u128 << field_index(TagField::MediaType).unwrap();
        let one_hidden = 1u128 << field_index(TagField::Artist).unwrap();
        let hidden = other | one_hidden;

        let all_on = set_group_visible(hidden, group, true);
        assert_eq!(all_on, other, "чужая группа должна остаться скрытой");
        assert_eq!(group_state(all_on, group), GroupState::All);

        let all_off = set_group_visible(other, group, false);
        assert_eq!(group_state(all_off, group), GroupState::None);
        assert_ne!(all_off & other, 0, "поле «Прочее» не должно потеряться");
        for field in group.fields() {
            let index = field_index(field).unwrap();
            assert_ne!(all_off & (1u128 << index), 0, "{field:?}");
        }
    }

    #[test]
    fn hidden_fields_from_different_groups_survive_a_group_switch() {
        // Маска — единое состояние окна: выбор группы её не трогает.
        let basic = 1u128 << field_index(TagField::Title).unwrap();
        let other = 1u128 << field_index(TagField::MediaType).unwrap();
        let hidden = basic | other;
        assert_eq!(hidden.count_ones(), 2);
        assert!(TagGroup::Basic.fields().contains(&TagField::Title));
        assert!(TagGroup::Other.fields().contains(&TagField::MediaType));
        assert_eq!(TagGroup::of(TagField::Title), TagGroup::Basic);
        assert_ne!(TagGroup::of(TagField::Title), TagGroup::Other);
    }

    #[test]
    fn old_settings_without_hidden_tags_show_every_field() {
        let settings = Settings::parse("source=all\nlist_on_right=0\n");
        assert_eq!(settings.hidden_tags, 0);
        assert_eq!(
            settings.config_text(),
            "source=all\nlist_on_right=0\nhidden_tags=\nconversion_threads=4\nverify_after_conversion=1\nclose_discogs_after_apply=1\ndate_format=dmy\nlanguage=en\nhistory_limit=20\n"
        );
    }

    #[test]
    fn discogs_close_after_apply_is_parsed() {
        // По умолчанию окно Discogs закрывается после применения.
        assert!(Settings::default().close_discogs_after_apply);
        assert!(Settings::parse("source=all\n").close_discogs_after_apply);

        let off = Settings::parse("close_discogs_after_apply=0\n");
        assert!(!off.close_discogs_after_apply);
        let text = off.config_text();
        assert!(text.contains("close_discogs_after_apply=0\n"), "{text}");
        assert!(!Settings::parse(&text).close_discogs_after_apply);
    }

    #[test]
    fn tag_settings_are_parsed() {
        let settings = TagSettings::parse("id3v23=1\nremove_other=0\n");
        assert!(settings.id3v23);
        assert!(!settings.remove_other);
    }

    #[test]
    fn sidebar_has_a_discogs_section() {
        assert_eq!(SettingsCategory::ALL.len(), 5);
        assert!(SettingsCategory::ALL.contains(&SettingsCategory::Discogs));
        assert_eq!(SettingsCategory::Discogs.label(), "Discogs");
    }

    /// Токен Discogs живёт только в Keychain: ни ключа, ни значения в конфиге.
    #[test]
    fn token_is_never_written_to_settings_conf() {
        let text = Settings::parse("discogs_token=SECRET123\ntoken=SECRET123\n").config_text();
        assert_eq!(
            text,
            "source=all\nlist_on_right=0\nhidden_tags=\nconversion_threads=4\nverify_after_conversion=1\nclose_discogs_after_apply=1\ndate_format=dmy\nlanguage=en\nhistory_limit=20\n"
        );
        assert!(!text.contains("SECRET123"), "{text}");
        assert!(!text.contains("token"), "{text}");
        assert!(!text.contains("Authorization"), "{text}");
    }
}
