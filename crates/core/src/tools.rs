//! Инструменты таблицы: автонумерация, CSV и переименование файлов.
//!
//! Здесь только планы и их явное применение. Построение плана ничего не
//! меняет: оно читает текущее состояние и готовит предпросмотр. Запись тегов
//! идёт атомарно по файлу (см. `write.rs`), пачка откатывается при ошибке.
//! Переименование не выходит за пределы папки файла и никогда не перезаписывает
//! существующий файл.

use metamus_i18n::t;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::{read_field, write_field, TagField, Track, TrackId};

// ---------------------------------------------------------------------------
// Автонумерация
// ---------------------------------------------------------------------------

/// Один трек в группе автонумерации.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumberingMember {
    pub track: TrackId,
    /// «Исполнитель — название» или имя файла, если тегов нет.
    pub label: String,
    pub before: Option<u16>,
    pub after: u16,
    /// Меняется номер или общий счётчик (или и то, и другое).
    pub changed: bool,
}

/// Альбом (плюс диск), внутри которого номера идут подряд.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumberingGroup {
    pub label: String,
    pub members: Vec<NumberingMember>,
}

impl NumberingGroup {
    /// «3, 1, 2» или «—», если номеров не было.
    pub fn before_label(&self) -> String {
        let values: Vec<String> = self
            .members
            .iter()
            .map(|member| {
                member
                    .before
                    .map(|number| number.to_string())
                    .unwrap_or_else(|| "—".to_string())
            })
            .collect();
        values.join(", ")
    }

    /// «1–3» или «1».
    pub fn after_label(&self) -> String {
        match self.members.len() {
            0 => "—".to_string(),
            1 => "1".to_string(),
            count => format!("1–{count}"),
        }
    }

    pub fn changed(&self) -> usize {
        self.members.iter().filter(|member| member.changed).count()
    }
}

/// Что записать в один файл. `write_number` / `write_total` отсекают
/// поля, которые уже совпадают.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumberingEdit {
    pub track: TrackId,
    pub path: PathBuf,
    pub number: u16,
    pub total: u16,
    pub write_number: bool,
    pub write_total: bool,
}

/// Готовый к предпросмотру план автонумерации.
#[derive(Debug, Clone, Default)]
pub struct NumberingPlan {
    pub groups: Vec<NumberingGroup>,
    pub edits: Vec<NumberingEdit>,
    /// Треки без файла (теоретически могут быть в списке) — их не нумеруем.
    pub skipped_without_file: usize,
}

impl NumberingPlan {
    /// Изменения тегов для атомарной пачки.
    pub fn field_edits(&self) -> Vec<FieldEdit> {
        let mut edits = Vec::new();
        for edit in &self.edits {
            if edit.write_number {
                edits.push(FieldEdit {
                    path: edit.path.clone(),
                    field: TagField::TrackNumber,
                    value: Some(edit.number.to_string()),
                });
            }
            if edit.write_total {
                edits.push(FieldEdit {
                    path: edit.path.clone(),
                    field: TagField::TrackTotal,
                    value: Some(edit.total.to_string()),
                });
            }
        }
        edits
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct GroupKey {
    artist: String,
    album: String,
    /// Диск по умолчанию — первый: `None` и `Some(1)` не должны расходиться.
    disc: u16,
}

struct GroupBuilder {
    artist: String,
    album: String,
    disc: u16,
    tracks: Vec<TrackId>,
}

fn group_key(track: &Track) -> GroupKey {
    let artist = track
        .album_artist
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(track.artist.trim())
        .to_string();
    GroupKey {
        artist,
        album: track.album.trim().to_string(),
        disc: track.disc_number.unwrap_or(1),
    }
}

fn group_label(artist: &str, album: &str, disc: u16) -> String {
    let mut label = match (artist.is_empty(), album.is_empty()) {
        (true, true) => t("core.tools.no-album").to_string(),
        (true, false) => album.to_string(),
        (false, true) => {
            metamus_i18n::fill(t("core.tools.artist-no-album"), &[("artist", &(artist))])
        }
        (false, false) => format!("{artist} — {album}"),
    };
    if disc > 1 {
        label.push_str(&metamus_i18n::fill(
            t("core.tools.disc-disc"),
            &[("disc", &(disc))],
        ));
    }
    label
}

fn track_label(track: &Track) -> String {
    let name = track.display_name();
    if !name.trim().is_empty() {
        return name;
    }
    track
        .file
        .as_ref()
        .map(|file| file.file_name().to_string())
        .unwrap_or_else(|| t("core.tools.untitled").to_string())
}

/// Сгруппировать треки по артисту альбома, альбому и диску и пронумеровать
/// 1..N в том порядке, в каком они лежат в `tracks` (то есть в порядке таблицы).
pub fn numbering_plan(tracks: &[&Track]) -> NumberingPlan {
    let mut plan = NumberingPlan::default();
    let mut builders: Vec<GroupBuilder> = Vec::new();
    let mut indexes: HashMap<GroupKey, usize> = HashMap::new();

    for track in tracks {
        // Без файла писать некуда: такой трек не участвует в нумерации,
        // иначе в применённых номерах осталась бы дыра.
        if track.file.is_none() {
            plan.skipped_without_file += 1;
            continue;
        }
        let key = group_key(track);
        let next = builders.len();
        let index = *indexes.entry(key).or_insert_with(|| {
            builders.push(GroupBuilder {
                artist: track
                    .album_artist
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .unwrap_or(track.artist.trim())
                    .to_string(),
                album: track.album.trim().to_string(),
                disc: track.disc_number.unwrap_or(1),
                tracks: Vec::new(),
            });
            next
        });
        builders[index].tracks.push(track.id);
    }

    let by_id: HashMap<TrackId, &Track> = tracks.iter().map(|track| (track.id, *track)).collect();

    for builder in builders {
        let total = u16::try_from(builder.tracks.len()).unwrap_or(u16::MAX);
        let label = group_label(&builder.artist, &builder.album, builder.disc);
        let mut group = NumberingGroup {
            label,
            members: Vec::new(),
        };
        for (position, id) in builder.tracks.iter().enumerate() {
            let Some(track) = by_id.get(id).copied() else {
                continue;
            };
            let after = u16::try_from(position + 1).unwrap_or(u16::MAX);
            let changed = track.track_number != Some(after) || track.total_tracks != Some(total);
            group.members.push(NumberingMember {
                track: track.id,
                label: track_label(track),
                before: track.track_number,
                after,
                changed,
            });

            let Some(file) = track.file.as_ref() else {
                continue;
            };
            if !changed {
                continue;
            }
            let write_number = track.track_number != Some(after);
            let write_total = track.total_tracks != Some(total);
            plan.edits.push(NumberingEdit {
                track: track.id,
                path: PathBuf::from(&file.path),
                number: after,
                total,
                write_number,
                write_total,
            });
        }
        plan.groups.push(group);
    }

    plan
}

// ---------------------------------------------------------------------------
// CSV
// ---------------------------------------------------------------------------

/// Поля CSV в фиксированном порядке.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CsvField {
    Path,
    Artist,
    Title,
    Album,
    AlbumArtist,
    Year,
    TrackNumber,
    TotalTracks,
    DiscNumber,
    Genre,
    Duration,
    Format,
    Bitrate,
    Size,
}

pub const CSV_FIELDS: [CsvField; 14] = [
    CsvField::Path,
    CsvField::Artist,
    CsvField::Title,
    CsvField::Album,
    CsvField::AlbumArtist,
    CsvField::Year,
    CsvField::TrackNumber,
    CsvField::TotalTracks,
    CsvField::DiscNumber,
    CsvField::Genre,
    CsvField::Duration,
    CsvField::Format,
    CsvField::Bitrate,
    CsvField::Size,
];

impl CsvField {
    pub fn header(self) -> &'static str {
        match self {
            Self::Path => "path",
            Self::Artist => "artist",
            Self::Title => "title",
            Self::Album => "album",
            Self::AlbumArtist => "album_artist",
            Self::Year => "year",
            Self::TrackNumber => "track_number",
            Self::TotalTracks => "total_tracks",
            Self::DiscNumber => "disc_number",
            Self::Genre => "genre",
            Self::Duration => "duration",
            Self::Format => "format",
            Self::Bitrate => "bitrate",
            Self::Size => "size",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Path => t("common.path"),
            Self::Artist => t("common.artist"),
            Self::Title => t("common.title"),
            Self::Album => t("common.album"),
            Self::AlbumArtist => t("common.album-artist"),
            Self::Year => t("common.year"),
            Self::TrackNumber => t("common.track-2"),
            Self::TotalTracks => t("common.track-count"),
            Self::DiscNumber => t("common.disc"),
            Self::Genre => t("common.genre"),
            Self::Duration => t("core.tools.duration"),
            Self::Format => t("common.format"),
            Self::Bitrate => t("common.bitrate"),
            Self::Size => t("common.size"),
        }
    }

    /// Поля, которые можно записать в тег. Остальные — только для чтения.
    pub fn tag_field(self) -> Option<TagField> {
        match self {
            Self::Artist => Some(TagField::Artist),
            Self::Title => Some(TagField::Title),
            Self::Album => Some(TagField::Album),
            Self::AlbumArtist => Some(TagField::AlbumArtist),
            Self::Year => Some(TagField::Year),
            Self::TrackNumber => Some(TagField::TrackNumber),
            Self::TotalTracks => Some(TagField::TrackTotal),
            Self::DiscNumber => Some(TagField::DiscNumber),
            Self::Genre => Some(TagField::Genre),
            Self::Path | Self::Duration | Self::Format | Self::Bitrate | Self::Size => None,
        }
    }

    fn is_numeric(self) -> bool {
        matches!(
            self,
            Self::Year | Self::TrackNumber | Self::TotalTracks | Self::DiscNumber
        )
    }

    fn from_header(header: &str) -> Option<Self> {
        CSV_FIELDS
            .iter()
            .copied()
            .find(|field| field.header().eq_ignore_ascii_case(header))
    }

    /// Текущее значение поля у трека — и для экспорта, и для «было» в импорте.
    pub fn current_value(self, track: &Track) -> String {
        match self {
            Self::Path => track
                .file
                .as_ref()
                .map(|file| file.path.clone())
                .unwrap_or_default(),
            Self::Artist => track.artist.clone(),
            Self::Title => track.title.clone(),
            Self::Album => track.album.clone(),
            Self::AlbumArtist => track.album_artist.clone().unwrap_or_default(),
            Self::Year => track.year.map(|year| year.to_string()).unwrap_or_default(),
            Self::TrackNumber => track
                .track_number
                .map(|number| number.to_string())
                .unwrap_or_default(),
            Self::TotalTracks => track
                .total_tracks
                .map(|number| number.to_string())
                .unwrap_or_default(),
            Self::DiscNumber => track
                .disc_number
                .map(|number| number.to_string())
                .unwrap_or_default(),
            Self::Genre => track.genre.clone().unwrap_or_default(),
            Self::Duration => track.duration_secs.to_string(),
            Self::Format => track.format.label().to_string(),
            Self::Bitrate => track
                .file
                .as_ref()
                .map(|file| file.bitrate_kbps.to_string())
                .unwrap_or_default(),
            Self::Size => track
                .file
                .as_ref()
                .map(|file| file.size_bytes.to_string())
                .unwrap_or_default(),
        }
    }
}

/// Шапка CSV без перевода строки — для предпросмотра в диалоге.
pub fn csv_header(delimiter: char) -> String {
    CSV_FIELDS
        .iter()
        .map(|field| escape_field(field.header(), delimiter))
        .collect::<Vec<_>>()
        .join(&delimiter.to_string())
}

/// Экранирование поля по RFC 4180.
pub fn escape_field(value: &str, delimiter: char) -> String {
    let needs_quotes = value.contains(delimiter)
        || value.contains('"')
        || value.contains('\n')
        || value.contains('\r')
        || value.starts_with(' ')
        || value.ends_with(' ');
    if !needs_quotes {
        return value.to_string();
    }
    let mut escaped = String::with_capacity(value.len() + 2);
    escaped.push('"');
    for ch in value.chars() {
        if ch == '"' {
            escaped.push('"');
        }
        escaped.push(ch);
    }
    escaped.push('"');
    escaped
}

/// CSV для выделенных/всех треков. Строки заканчиваются CRLF, как в RFC 4180.
pub fn export_csv(tracks: &[&Track], delimiter: char) -> String {
    let mut output = String::new();
    output.push_str(&csv_header(delimiter));
    output.push_str("\r\n");
    for track in tracks {
        let row: Vec<String> = CSV_FIELDS
            .iter()
            .map(|field| escape_field(&field.current_value(track), delimiter))
            .collect();
        output.push_str(&row.join(&delimiter.to_string()));
        output.push_str("\r\n");
    }
    output
}

/// Строка CSV с известными полями.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsvRow {
    pub line: usize,
    pub path: String,
    pub fields: BTreeMap<CsvField, String>,
}

/// Разобранный CSV.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsvDocument {
    pub delimiter: char,
    pub rows: Vec<CsvRow>,
    /// Столбцы, которых нет в нашем списке (импорт их игнорирует).
    pub unknown_headers: Vec<String>,
    /// Некритичные проблемы при разборе (битые строки и т.п.).
    pub problems: Vec<String>,
}

fn detect_delimiter(text: &str) -> char {
    let first_line = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("");
    let mut commas = 0usize;
    let mut semicolons = 0usize;
    let mut in_quotes = false;
    let mut chars = first_line.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                } else {
                    in_quotes = false;
                }
            }
            continue;
        }
        match ch {
            '"' => in_quotes = true,
            ',' => commas += 1,
            ';' => semicolons += 1,
            _ => {}
        }
    }
    if semicolons > commas {
        ';'
    } else {
        ','
    }
}

/// Записи CSV: (строка начала записи, значения). Кавычки по RFC 4180,
/// перевод строки внутри кавычек допустим.
fn parse_records(text: &str, delimiter: char) -> Result<Vec<(usize, Vec<String>)>, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut records: Vec<(usize, Vec<String>)> = Vec::new();
    let mut record: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut line = 1usize;
    let mut record_line = 1usize;
    let mut started = false;
    let mut index = 0usize;

    while index < chars.len() {
        let ch = chars[index];
        if in_quotes {
            if ch == '"' {
                if chars.get(index + 1) == Some(&'"') {
                    field.push('"');
                    index += 2;
                } else {
                    in_quotes = false;
                    index += 1;
                }
                continue;
            }
            if ch == '\n' {
                line += 1;
            }
            field.push(ch);
            index += 1;
            continue;
        }

        match ch {
            '"' if field.is_empty() => {
                in_quotes = true;
                started = true;
                index += 1;
            }
            '"' => {
                // Кавычка не в начале поля — RFC это не разрешает, но
                // выкидывать всю строку из-за неё не будем.
                field.push('"');
                started = true;
                index += 1;
            }
            c if c == delimiter => {
                record.push(std::mem::take(&mut field));
                started = true;
                index += 1;
            }
            '\r' | '\n' => {
                if ch == '\r' && chars.get(index + 1) == Some(&'\n') {
                    index += 2;
                } else {
                    index += 1;
                }
                line += 1;
                record.push(std::mem::take(&mut field));
                records.push((record_line, std::mem::take(&mut record)));
                record_line = line;
                started = false;
            }
            _ => {
                field.push(ch);
                started = true;
                index += 1;
            }
        }
    }

    if in_quotes {
        return Err(metamus_i18n::fill(
            t("core.tools.unclosed-quote-on-line-record-line"),
            &[("record_line", &(record_line))],
        ));
    }
    if started || !field.is_empty() || !record.is_empty() {
        record.push(field);
        records.push((record_line, record));
    }

    // Пустые строки в CSV (в том числе хвост файла) не несут данных.
    records.retain(|(_, values)| values.iter().any(|value| !value.trim().is_empty()));
    Ok(records)
}

/// Разобрать CSV. Разделитель определяется по шапке, кодировка — UTF-8
/// (BOM допускается). Столбец `path` обязателен.
pub fn parse_csv(text: &str) -> Result<CsvDocument, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let delimiter = detect_delimiter(text);
    let records = parse_records(text, delimiter)?;
    let Some((_, header)) = records.first() else {
        return Err(t("core.tools.csv-is-empty").to_string());
    };
    if header.iter().all(|value| value.trim().is_empty()) {
        return Err(t("core.tools.csv-has-no-header").to_string());
    }

    let mut problems = Vec::new();
    let mut columns: BTreeMap<usize, CsvField> = BTreeMap::new();
    let mut seen: HashSet<CsvField> = HashSet::new();
    let mut unknown_headers = Vec::new();
    for (index, raw) in header.iter().enumerate() {
        let name = raw.trim();
        if name.is_empty() {
            continue;
        }
        match CsvField::from_header(name) {
            Some(field) => {
                if seen.insert(field) {
                    columns.insert(index, field);
                } else {
                    problems.push(metamus_i18n::fill(
                        t("core.tools.column-name-appears-twice"),
                        &[("name", &(name))],
                    ));
                }
            }
            None => unknown_headers.push(name.to_string()),
        }
    }
    if !seen.contains(&CsvField::Path) {
        return Err(t("core.tools.csv-has-no-path-column").to_string());
    }

    let mut rows = Vec::new();
    for (line, values) in records.iter().skip(1) {
        if values.len() > header.len() {
            problems.push(metamus_i18n::fill(
                t("core.tools.line-line-more-fields-than-in"),
                &[
                    ("line", &(line)),
                    ("1", &(values.len())),
                    ("2", &(header.len())),
                ],
            ));
        }
        let mut row = CsvRow {
            line: *line,
            path: String::new(),
            fields: BTreeMap::new(),
        };
        for (index, field) in &columns {
            let value = values.get(*index).cloned().unwrap_or_default();
            if *field == CsvField::Path {
                row.path = value.trim().to_string();
            } else {
                row.fields.insert(*field, value);
            }
        }
        if row.path.is_empty() {
            problems.push(metamus_i18n::fill(
                t("core.tools.line-line-empty-path-skipped"),
                &[("line", &(line))],
            ));
            continue;
        }
        rows.push(row);
    }

    Ok(CsvDocument {
        delimiter,
        rows,
        unknown_headers,
        problems,
    })
}

/// Изменение одного тега при импорте.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsvFieldChange {
    pub field: TagField,
    pub label: &'static str,
    pub previous: String,
    pub next: String,
}

/// Изменения одного трека из CSV.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsvTrackChange {
    pub track: TrackId,
    pub path: PathBuf,
    pub label: String,
    pub fields: Vec<CsvFieldChange>,
}

/// План импорта: что и у кого изменится.
#[derive(Debug, Clone, Default)]
pub struct CsvImportPlan {
    pub changes: Vec<CsvTrackChange>,
    pub unchanged: usize,
    /// Пути из CSV, которых нет в открытом списке.
    pub missing: Vec<String>,
    pub problems: Vec<String>,
    /// Столбцы только для чтения (или неизвестные), которые не применяются.
    pub ignored_columns: Vec<String>,
}

impl CsvImportPlan {
    pub fn field_edits(&self) -> Vec<FieldEdit> {
        let mut edits = Vec::new();
        for change in &self.changes {
            for field in &change.fields {
                edits.push(FieldEdit {
                    path: change.path.clone(),
                    field: field.field,
                    value: Some(field.next.clone()),
                });
            }
        }
        edits
    }

    pub fn changed_tracks(&self) -> usize {
        self.changes.len()
    }

    pub fn changed_fields(&self) -> usize {
        self.changes.iter().map(|change| change.fields.len()).sum()
    }
}

/// Сопоставить строки CSV с треками списка по пути и посчитать дифф.
pub fn csv_import_plan(doc: &CsvDocument, tracks: &[&Track]) -> CsvImportPlan {
    let mut plan = CsvImportPlan {
        problems: doc.problems.clone(),
        ..CsvImportPlan::default()
    };

    let mut by_path: HashMap<&str, &Track> = HashMap::new();
    let mut by_canonical: HashMap<PathBuf, &Track> = HashMap::new();
    for track in tracks {
        let Some(file) = &track.file else {
            continue;
        };
        by_path.entry(file.path.as_str()).or_insert(track);
        if let Ok(canonical) = fs::canonicalize(&file.path) {
            by_canonical.entry(canonical).or_insert(track);
        }
    }

    let mut ignored: BTreeSet<String> = BTreeSet::new();
    for row in &doc.rows {
        for field in row.fields.keys() {
            if field.tag_field().is_none() {
                ignored.insert(field.label().to_string());
            }
        }
    }
    for header in &doc.unknown_headers {
        ignored.insert(header.clone());
    }
    plan.ignored_columns = ignored.into_iter().collect();

    let mut used: HashSet<TrackId> = HashSet::new();
    for row in &doc.rows {
        let track = by_path.get(row.path.as_str()).copied().or_else(|| {
            fs::canonicalize(&row.path)
                .ok()
                .and_then(|path| by_canonical.get(&path).copied())
        });
        let Some(track) = track else {
            plan.missing.push(row.path.clone());
            continue;
        };
        if !used.insert(track.id) {
            plan.problems.push(metamus_i18n::fill(
                t("core.tools.line-track-already-appeared-in-the"),
                &[("0", &(row.line)), ("1", &(track_label(track)))],
            ));
            continue;
        }

        let mut fields = Vec::new();
        let mut bad = false;
        for (field, raw) in &row.fields {
            let Some(tag_field) = field.tag_field() else {
                continue;
            };
            let next = raw.trim();
            if next.is_empty() {
                // Пустое поле — «не трогать», а не «очистить»: импорт не должен
                // удалять теги по недосмотру.
                continue;
            }
            if field.is_numeric() && next.parse::<u16>().is_err() {
                plan.problems.push(metamus_i18n::fill(
                    t("core.tools.line-next-is-not-a-number"),
                    &[
                        ("0", &(row.line)),
                        ("1", &(field.label())),
                        ("next", &(next)),
                    ],
                ));
                bad = true;
                break;
            }
            let previous = field.current_value(track);
            if previous.trim() == next {
                continue;
            }
            fields.push(CsvFieldChange {
                field: tag_field,
                label: tag_field.label(),
                previous,
                next: next.to_string(),
            });
        }
        if bad {
            continue;
        }
        if fields.is_empty() {
            plan.unchanged += 1;
            continue;
        }
        let Some(file) = &track.file else {
            continue;
        };
        plan.changes.push(CsvTrackChange {
            track: track.id,
            path: PathBuf::from(&file.path),
            label: track_label(track),
            fields,
        });
    }

    plan
}

// ---------------------------------------------------------------------------
// Атомарное применение тегов пачкой
// ---------------------------------------------------------------------------

/// Одна запись в тег.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldEdit {
    pub path: PathBuf,
    pub field: TagField,
    pub value: Option<String>,
}

/// Успешно записанное поле и его прежнее значение — для журнала отмены.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedEdit {
    pub path: PathBuf,
    pub field: TagField,
    pub previous: Option<String>,
    /// Что записали; `None` — поле удалили.
    pub next: Option<String>,
}

/// Результат пачки. `rolled_back` — все уже записанные поля возвращены,
/// список `applied` при этом пуст.
#[derive(Debug, Clone, Default)]
pub struct BatchOutcome {
    pub applied: Vec<AppliedEdit>,
    pub errors: Vec<String>,
    pub rolled_back: bool,
}

/// Записать пачку полей. Каждый файл пишется атомарно; если правка любого
/// файла не удалась, уже сделанные возвращаются к прежним значениям.
pub fn apply_field_edits(edits: &[FieldEdit]) -> BatchOutcome {
    let mut applied: Vec<AppliedEdit> = Vec::new();
    let mut errors = Vec::new();

    for edit in edits {
        let previous = read_field(&edit.path, edit.field);
        match write_field(&edit.path, edit.field, edit.value.as_deref()) {
            Ok(()) => applied.push(AppliedEdit {
                path: edit.path.clone(),
                field: edit.field,
                previous,
                next: edit.value.clone(),
            }),
            Err(error) => {
                errors.push(format!(
                    "{}: {} — {error}",
                    edit.path.display(),
                    edit.field.label()
                ));

                let mut rollback_errors = Vec::new();
                let mut still_applied = Vec::new();
                for done in applied.drain(..).rev() {
                    match write_field(&done.path, done.field, done.previous.as_deref()) {
                        Ok(()) => {}
                        Err(error) => {
                            rollback_errors.push(metamus_i18n::fill(
                                t("core.tools.could-not-roll-back-error"),
                                &[
                                    ("0", &(done.path.display())),
                                    ("1", &(done.field.label())),
                                    ("error", &(error)),
                                ],
                            ));
                            still_applied.push(done);
                        }
                    }
                }
                if rollback_errors.is_empty() {
                    return BatchOutcome {
                        applied: Vec::new(),
                        errors,
                        rolled_back: true,
                    };
                }
                still_applied.reverse();
                errors.extend(rollback_errors);
                return BatchOutcome {
                    applied: still_applied,
                    errors,
                    rolled_back: false,
                };
            }
        }
    }

    BatchOutcome {
        applied,
        errors,
        rolled_back: false,
    }
}

// ---------------------------------------------------------------------------
// Поиск и замена в тегах
// ---------------------------------------------------------------------------

/// Текстовые поля, по которым умеет искать «Найти и заменить».
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ReplaceField {
    Title,
    Artist,
    Album,
    AlbumArtist,
    Genre,
    Comment,
    Composer,
    Copyright,
    Isrc,
    Key,
}

pub const REPLACE_FIELDS: [ReplaceField; 10] = [
    ReplaceField::Title,
    ReplaceField::Artist,
    ReplaceField::Album,
    ReplaceField::AlbumArtist,
    ReplaceField::Genre,
    ReplaceField::Comment,
    ReplaceField::Composer,
    ReplaceField::Copyright,
    ReplaceField::Isrc,
    ReplaceField::Key,
];

impl ReplaceField {
    pub fn label(self) -> &'static str {
        match self {
            Self::Title => t("common.title"),
            Self::Artist => t("common.artist"),
            Self::Album => t("common.album"),
            Self::AlbumArtist => t("common.album-artist"),
            Self::Genre => t("common.genre"),
            Self::Comment => t("common.comment"),
            Self::Composer => t("common.composer"),
            Self::Copyright => "Copyright",
            Self::Isrc => "ISRC",
            Self::Key => t("common.key"),
        }
    }

    pub fn tag_field(self) -> TagField {
        match self {
            Self::Title => TagField::Title,
            Self::Artist => TagField::Artist,
            Self::Album => TagField::Album,
            Self::AlbumArtist => TagField::AlbumArtist,
            Self::Genre => TagField::Genre,
            Self::Comment => TagField::Comment,
            Self::Composer => TagField::Composer,
            Self::Copyright => TagField::Copyright,
            Self::Isrc => TagField::Isrc,
            Self::Key => TagField::Key,
        }
    }

    fn current_value(self, track: &Track) -> String {
        match self {
            Self::Title => track.title.clone(),
            Self::Artist => track.artist.clone(),
            Self::Album => track.album.clone(),
            Self::AlbumArtist => track.album_artist.clone().unwrap_or_default(),
            Self::Genre => track.genre.clone().unwrap_or_default(),
            Self::Comment => track.comment.clone().unwrap_or_default(),
            Self::Composer => track.composer.clone().unwrap_or_default(),
            Self::Copyright => track.copyright.clone().unwrap_or_default(),
            Self::Isrc => track.isrc.clone().unwrap_or_default(),
            Self::Key => track.key.clone().unwrap_or_default(),
        }
    }
}

fn chars_equal(left: char, right: char, case_sensitive: bool) -> bool {
    if left == right {
        return true;
    }
    if case_sensitive {
        return false;
    }
    left.to_lowercase().eq(right.to_lowercase())
}

/// Литеральная замена всех вхождений (без regex). Пустой `find` ничего не меняет.
pub fn replace_literal(text: &str, find: &str, replacement: &str, case_sensitive: bool) -> String {
    if find.is_empty() || text.is_empty() {
        return text.to_string();
    }
    let haystack: Vec<(usize, char)> = text.char_indices().collect();
    let needle: Vec<char> = find.chars().collect();
    if needle.len() > haystack.len() {
        return text.to_string();
    }

    let mut output = String::with_capacity(text.len());
    let mut last = 0usize;
    let mut index = 0usize;
    while index + needle.len() <= haystack.len() {
        let matches = needle.iter().enumerate().all(|(offset, expected)| {
            chars_equal(haystack[index + offset].1, *expected, case_sensitive)
        });
        if matches {
            let start = haystack[index].0;
            output.push_str(&text[last..start]);
            output.push_str(replacement);
            index += needle.len();
            last = if index < haystack.len() {
                haystack[index].0
            } else {
                text.len()
            };
        } else {
            index += 1;
        }
    }
    output.push_str(&text[last..]);
    output
}

/// Одно изменение тега при замене.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplaceChange {
    pub track: TrackId,
    pub path: PathBuf,
    /// Имя файла — для строки предпросмотра.
    pub file: String,
    pub field: ReplaceField,
    pub previous: String,
    pub next: String,
}

/// План замены: ровно то, что попадёт в файлы после кнопки.
#[derive(Debug, Clone, Default)]
pub struct ReplacePlan {
    pub changes: Vec<ReplaceChange>,
    /// Сколько разных треков затронуто.
    pub tracks: usize,
}

impl ReplacePlan {
    pub fn field_edits(&self) -> Vec<FieldEdit> {
        self.changes
            .iter()
            .map(|change| FieldEdit {
                path: change.path.clone(),
                field: change.field.tag_field(),
                value: Some(change.next.clone()),
            })
            .collect()
    }
}

/// Найти литерал в выбранных полях выбранных/всех треков и посчитать замены.
pub fn replace_plan(
    tracks: &[&Track],
    find: &str,
    replacement: &str,
    fields: &[ReplaceField],
    case_sensitive: bool,
) -> ReplacePlan {
    let mut plan = ReplacePlan::default();
    if find.is_empty() {
        return plan;
    }
    let selected: HashSet<ReplaceField> = fields.iter().copied().collect();
    if selected.is_empty() {
        return plan;
    }

    let mut seen: HashSet<TrackId> = HashSet::new();
    for track in tracks {
        if !seen.insert(track.id) {
            continue;
        }
        let Some(file) = track.file.as_ref() else {
            continue;
        };
        let mut track_changed = false;
        for field in REPLACE_FIELDS {
            if !selected.contains(&field) {
                continue;
            }
            let previous = field.current_value(track);
            if previous.is_empty() {
                continue;
            }
            let next = replace_literal(&previous, find, replacement, case_sensitive);
            if next == previous {
                continue;
            }
            plan.changes.push(ReplaceChange {
                track: track.id,
                path: PathBuf::from(&file.path),
                file: file.file_name().to_string(),
                field,
                previous,
                next,
            });
            track_changed = true;
        }
        if track_changed {
            plan.tracks += 1;
        }
    }
    plan
}

// ---------------------------------------------------------------------------
// Переименование по шаблону
// ---------------------------------------------------------------------------

/// Шаблон по умолчанию: «03 Кино - Пыль.flac».
pub const DEFAULT_RENAME_TEMPLATE: &str = "{track:02} {artist} - {title}";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RenameField {
    Track,
    Disc,
    Artist,
    Title,
    Album,
    AlbumArtist,
    Year,
    Format,
    Ext,
}

impl RenameField {
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "track" => Some(Self::Track),
            "disc" => Some(Self::Disc),
            "artist" => Some(Self::Artist),
            "title" => Some(Self::Title),
            "album" => Some(Self::Album),
            "album_artist" => Some(Self::AlbumArtist),
            "year" => Some(Self::Year),
            "format" => Some(Self::Format),
            "ext" => Some(Self::Ext),
            _ => None,
        }
    }

    fn value(self, track: &Track, extension: &str) -> String {
        match self {
            Self::Track => track
                .track_number
                .map(|number| number.to_string())
                .unwrap_or_default(),
            Self::Disc => track
                .disc_number
                .map(|number| number.to_string())
                .unwrap_or_default(),
            Self::Artist => track.artist.clone(),
            Self::Title => track.title.clone(),
            Self::Album => track.album.clone(),
            Self::AlbumArtist => track
                .album_artist
                .clone()
                .unwrap_or_else(|| track.artist.clone()),
            Self::Year => track.year.map(|year| year.to_string()).unwrap_or_default(),
            Self::Format => track.format.label().to_lowercase(),
            Self::Ext => extension.to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TemplatePart {
    Literal(String),
    Field {
        field: RenameField,
        width: Option<usize>,
    },
}

fn parse_width(format: &str) -> Option<usize> {
    let digits = format.strip_prefix('0')?;
    if digits.is_empty() || !digits.chars().all(|ch| ch.is_ascii_digit()) {
        return None;
    }
    let width = digits.parse::<usize>().ok()?;
    (1..=6).contains(&width).then_some(width)
}

fn parse_template(template: &str) -> Result<(Vec<TemplatePart>, bool), String> {
    if template.contains('\\') {
        return Err(t("core.tools.use-for-subfolders-not").to_string());
    }
    let chars: Vec<char> = template.chars().collect();
    let mut parts = Vec::new();
    let mut literal = String::new();
    let mut has_extension = false;
    let mut index = 0usize;

    while index < chars.len() {
        match chars[index] {
            '{' => {
                if chars.get(index + 1) == Some(&'{') {
                    literal.push('{');
                    index += 2;
                    continue;
                }
                let Some(offset) = chars[index + 1..].iter().position(|ch| *ch == '}') else {
                    return Err(t("core.tools.unclosed-in-the-template").to_string());
                };
                let end = index + 1 + offset;
                let body: String = chars[index + 1..end].iter().collect();
                let (name, width) = match body.split_once(':') {
                    Some((name, format)) => {
                        let width = parse_width(format.trim()).ok_or_else(|| {
                            metamus_i18n::fill(
                                t("core.tools.format-body-use-02-track-and"),
                                &[("body", &(body))],
                            )
                        })?;
                        (name.trim(), Some(width))
                    }
                    None => (body.trim(), None),
                };
                let field = RenameField::from_name(name).ok_or_else(|| {
                    metamus_i18n::fill(t("core.tools.unknown-field-name"), &[("name", &(name))])
                })?;
                if width.is_some() && !matches!(field, RenameField::Track | RenameField::Disc) {
                    return Err(metamus_i18n::fill(
                        t("core.tools.leading-zeros-are-only-allowed-for"),
                        &[("name", &(name))],
                    ));
                }
                if field == RenameField::Ext {
                    has_extension = true;
                }
                if !literal.is_empty() {
                    parts.push(TemplatePart::Literal(std::mem::take(&mut literal)));
                }
                parts.push(TemplatePart::Field { field, width });
                index = end + 1;
            }
            '}' => {
                if chars.get(index + 1) == Some(&'}') {
                    index += 2;
                } else {
                    index += 1;
                }
                literal.push('}');
            }
            ch => {
                literal.push(ch);
                index += 1;
            }
        }
    }
    if !literal.is_empty() {
        parts.push(TemplatePart::Literal(literal));
    }
    Ok((parts, has_extension))
}

/// Убрать недопустимые в имени символы и лишние пробелы.
fn tidy_component(name: &str) -> String {
    let mut cleaned = String::with_capacity(name.len());
    for ch in name.chars() {
        match ch {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0' => cleaned.push('-'),
            ch if ch.is_control() => cleaned.push('-'),
            ch => cleaned.push(ch),
        }
    }
    let mut collapsed = String::with_capacity(cleaned.len());
    let mut space = false;
    for ch in cleaned.chars() {
        if ch.is_whitespace() {
            if !space {
                collapsed.push(' ');
            }
            space = true;
        } else {
            collapsed.push(ch);
            space = false;
        }
    }
    collapsed
        .trim()
        .trim_end_matches('.')
        .trim_end()
        .to_string()
}

/// Значение тега не должно создавать новые папки: путь делят только
/// литеральные `/` шаблона.
fn safe_value(value: &str) -> String {
    value
        .chars()
        .map(|ch| if ch == '/' || ch == '\\' { '-' } else { ch })
        .collect()
}

fn extension_of(track: &Track) -> String {
    track
        .file
        .as_ref()
        .and_then(|file| Path::new(&file.path).extension())
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_string()
}

/// Относительный путь по шаблону: `/` создаёт подпапки внутри папки трека.
/// Расширение добавляется, если в шаблоне нет `{ext}`.
pub fn render_rename(template: &str, track: &Track) -> Result<String, String> {
    let (parts, has_extension) = parse_template(template)?;
    let extension = extension_of(track);
    let mut raw = String::new();
    for part in parts {
        match part {
            TemplatePart::Literal(text) => raw.push_str(&text),
            TemplatePart::Field { field, width } => {
                let mut value = safe_value(&field.value(track, &extension));
                if let Some(width) = width {
                    if let Ok(number) = value.parse::<u64>() {
                        value = format!("{number:0width$}");
                    }
                }
                raw.push_str(&value);
            }
        }
    }

    let mut components: Vec<String> = Vec::new();
    for raw_component in raw.split('/') {
        let component = tidy_component(raw_component);
        if component.is_empty() {
            return Err(t("core.tools.empty-path-segment-in-the-template").to_string());
        }
        if component == "." || component == ".." {
            return Err(t("core.tools.the-template-must-stay-inside-the").to_string());
        }
        components.push(component);
    }
    if components.is_empty() {
        return Err(t("core.tools.empty-file-name").to_string());
    }
    let last = components.len() - 1;
    if !has_extension && !extension.is_empty() {
        components[last].push('.');
        components[last].push_str(&extension);
    }
    if components[last].len() > 240 {
        return Err(t("core.tools.file-name-too-long").to_string());
    }
    let relative = components.join("/");
    if relative.len() > 900 {
        return Err(t("core.tools.path-too-long").to_string());
    }
    Ok(relative)
}

/// Один файл в плане переименования. `new_name` — относительный путь от
/// текущей папки файла: он может содержать подпапки через `/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameItem {
    pub track: TrackId,
    pub from: PathBuf,
    pub to: PathBuf,
    pub old_name: String,
    pub new_name: String,
    pub unchanged: bool,
}

/// План переименования. Если `problems` не пуст, применять нельзя.
#[derive(Debug, Clone, Default)]
pub struct RenamePlan {
    pub template: String,
    pub items: Vec<RenameItem>,
    pub problems: Vec<String>,
}

impl RenamePlan {
    pub fn changed(&self) -> usize {
        self.items.iter().filter(|item| !item.unchanged).count()
    }
}

fn same_file(left: &Path, right: &Path) -> bool {
    match (fs::canonicalize(left), fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => left.to_string_lossy().to_lowercase() == right.to_string_lossy().to_lowercase(),
    }
}

/// Путь остаётся внутри базовой папки: без `..`, абсолютных путей и
/// символических ссылок, ведущих наружу. Проверяем и существующие части
/// пути — до создания новых папок.
fn target_path_problem(base: &Path, relative: &str) -> Option<String> {
    for component in Path::new(relative).components() {
        match component {
            std::path::Component::Normal(_) => {}
            _ => return Some(t("core.tools.the-path-must-stay-inside-the").to_string()),
        }
    }
    let target = base.join(relative);
    if !target.starts_with(base) {
        return Some(t("core.tools.the-path-leaves-the-track-folder").to_string());
    }
    let base_canonical = fs::canonicalize(base).ok();
    let mut cursor = target.parent();
    while let Some(directory) = cursor {
        if directory == base || directory.exists() {
            if directory.exists() && !directory.is_dir() {
                return Some(metamus_i18n::fill(
                    t("core.tools.a-file-is-in-the-way"),
                    &[("0", &(directory.display()))],
                ));
            }
            if let Some(base_canonical) = base_canonical.as_ref() {
                match fs::canonicalize(directory) {
                    Ok(canonical) => {
                        if !canonical.starts_with(base_canonical) {
                            return Some(
                                t("core.tools.the-path-leaves-the-track-folder").to_string(),
                            );
                        }
                    }
                    Err(_) => {
                        return Some(metamus_i18n::fill(
                            t("core.tools.could-not-check-path"),
                            &[("0", &(directory.display()))],
                        ));
                    }
                }
            }
            break;
        }
        cursor = directory.parent();
    }
    None
}

/// Создать недостающие папки по одной, чтобы знать, что именно создали мы
/// (это пригодится при откате).
fn ensure_dirs(parent: &Path, base: &Path) -> Result<Vec<PathBuf>, String> {
    let mut missing = Vec::new();
    let mut cursor = parent;
    while cursor != base && !cursor.exists() {
        missing.push(cursor.to_path_buf());
        let Some(next) = cursor.parent() else {
            break;
        };
        if next == cursor {
            break;
        }
        cursor = next;
    }
    missing.reverse();

    let mut created = Vec::new();
    for directory in missing {
        match fs::create_dir(&directory) {
            Ok(()) => created.push(directory),
            Err(error)
                if error.kind() == std::io::ErrorKind::AlreadyExists && directory.is_dir() => {}
            Err(error) => {
                cleanup_dirs(&created);
                return Err(metamus_i18n::fill(
                    t("core.tools.could-not-create-folder-error"),
                    &[("0", &(directory.display())), ("error", &(error))],
                ));
            }
        }
    }
    Ok(created)
}

/// Удалить только опустевшие папки, созданные операцией.
fn cleanup_dirs(dirs: &[PathBuf]) {
    let mut unique: Vec<PathBuf> = Vec::new();
    for directory in dirs {
        if !unique.contains(directory) {
            unique.push(directory.clone());
        }
    }
    unique.sort_by_key(|path| std::cmp::Reverse(path.components().count()));
    for directory in unique {
        let _ = fs::remove_dir(directory);
    }
}

/// Построить план: подпапки внутри папки трека, без перезаписи и дублей.
pub fn rename_plan(tracks: &[&Track], template: &str) -> RenamePlan {
    let mut plan = RenamePlan {
        template: template.to_string(),
        ..RenamePlan::default()
    };
    if let Err(error) = parse_template(template) {
        plan.problems.push(error);
        return plan;
    }

    let mut targets: HashMap<String, String> = HashMap::new();
    let mut seen: HashSet<TrackId> = HashSet::new();
    for track in tracks {
        if !seen.insert(track.id) {
            continue;
        }
        let Some(file) = track.file.as_ref() else {
            plan.problems.push(metamus_i18n::fill(
                t("core.tools.no-file"),
                &[("0", &(track_label(track)))],
            ));
            continue;
        };
        let from = PathBuf::from(&file.path);
        let Some(parent) = from.parent() else {
            plan.problems.push(metamus_i18n::fill(
                t("core.tools.the-file-has-no-parent-folder"),
                &[("0", &(track_label(track)))],
            ));
            continue;
        };
        if !from.exists() {
            plan.problems.push(metamus_i18n::fill(
                t("core.tools.file-not-found"),
                &[("0", &(from.display()))],
            ));
            continue;
        }
        let new_name = match render_rename(template, track) {
            Ok(name) => name,
            Err(error) => {
                plan.problems
                    .push(format!("{}: {error}", track_label(track)));
                continue;
            }
        };
        let to = parent.join(Path::new(&new_name));
        let old_name = from
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        if let Some(problem) = target_path_problem(parent, &new_name) {
            plan.problems
                .push(format!("{}: {problem}", track_label(track)));
        }
        if from == to {
            plan.items.push(RenameItem {
                track: track.id,
                from,
                to,
                old_name,
                new_name,
                unchanged: true,
            });
            continue;
        }
        let key = to.to_string_lossy().to_lowercase();
        if let Some(previous) = targets.insert(key, track_label(track)) {
            plan.problems.push(metamus_i18n::fill(
                t("core.tools.new-name-is-one-name-for"),
                &[
                    ("new_name", &(new_name)),
                    ("previous", &(previous)),
                    ("2", &(track_label(track))),
                ],
            ));
        }
        if to.exists() && !same_file(&from, &to) {
            plan.problems.push(metamus_i18n::fill(
                t("core.tools.new-name-already-exists"),
                &[("new_name", &(new_name))],
            ));
        }
        plan.items.push(RenameItem {
            track: track.id,
            from,
            to,
            old_name,
            new_name,
            unchanged: false,
        });
    }
    plan
}

/// Успешно выполненное переименование (для обратного хода).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameDone {
    pub track: TrackId,
    pub from: PathBuf,
    pub to: PathBuf,
    /// Подпапки, созданные этой операцией; при отмене удаляем пустые.
    pub created_dirs: Vec<PathBuf>,
}

/// Итог переименования пачкой.
#[derive(Debug, Clone, Default)]
pub struct RenameOutcome {
    pub done: Vec<RenameDone>,
    pub errors: Vec<String>,
    pub rolled_back: bool,
}

/// Переименовать все файлы плана, при необходимости создав подпапки.
/// При ошибке уже переименованные возвращаются на место, созданные папки
/// удаляются, если опустели. План с ошибками не применяется вовсе.
pub fn apply_renames(plan: &RenamePlan) -> RenameOutcome {
    if !plan.problems.is_empty() {
        return RenameOutcome {
            done: Vec::new(),
            errors: vec![t("core.tools.the-plan-has-errors-nothing-was").to_string()],
            rolled_back: true,
        };
    }

    let mut done: Vec<RenameDone> = Vec::new();
    let mut errors = Vec::new();
    let mut created_all: Vec<PathBuf> = Vec::new();

    for item in plan.items.iter().filter(|item| !item.unchanged) {
        let mut item_created: Vec<PathBuf> = Vec::new();
        let result = (|| -> Result<(), String> {
            let Some(base) = item.from.parent() else {
                return Err(t("common.the-file-has-no-parent-folder").to_string());
            };
            // Перепроверяем прямо перед rename: между предпросмотром и кнопкой
            // в папке мог появиться файл-тёзка, а rename на Unix перезаписывает.
            if !item.from.exists() {
                return Err(t("core.tools.the-file-is-gone").to_string());
            }
            if item.to.exists() && !same_file(&item.from, &item.to) {
                return Err(t("core.tools.the-name-is-taken-by-another").to_string());
            }
            if let Some(problem) = target_path_problem(base, &item.new_name) {
                return Err(problem);
            }
            let Some(destination_parent) = item.to.parent() else {
                return Err(t("core.tools.no-destination-folder").to_string());
            };
            item_created = ensure_dirs(destination_parent, base)?;
            if let Some(problem) = target_path_problem(base, &item.new_name) {
                return Err(problem);
            }
            fs::rename(&item.from, &item.to).map_err(|error| error.to_string())
        })();

        match result {
            Ok(()) => {
                created_all.extend(item_created.iter().cloned());
                done.push(RenameDone {
                    track: item.track,
                    from: item.from.clone(),
                    to: item.to.clone(),
                    created_dirs: item_created,
                });
            }
            Err(error) => {
                errors.push(format!("{}: {error}", item.from.display()));
                let mut rollback_errors = Vec::new();
                let mut still_done = Vec::new();
                for previous in done.drain(..).rev() {
                    match fs::rename(&previous.to, &previous.from) {
                        Ok(()) => {}
                        Err(error) => {
                            rollback_errors.push(metamus_i18n::fill(
                                t("core.tools.could-not-restore-error"),
                                &[("0", &(previous.to.display())), ("error", &(error))],
                            ));
                            still_done.push(previous);
                        }
                    }
                }
                created_all.extend(item_created);
                cleanup_dirs(&created_all);
                if rollback_errors.is_empty() {
                    return RenameOutcome {
                        done: Vec::new(),
                        errors,
                        rolled_back: true,
                    };
                }
                still_done.reverse();
                errors.extend(rollback_errors);
                return RenameOutcome {
                    done: still_done,
                    errors,
                    rolled_back: false,
                };
            }
        }
    }

    RenameOutcome {
        done,
        errors,
        rolled_back: false,
    }
}

/// Повторить переименования после отмены: снова from → to, созданные
/// подпапки восстанавливаются.
pub fn redo_renames(done: &[RenameDone]) -> (Vec<RenameDone>, Vec<String>) {
    let mut redone = Vec::new();
    let mut errors = Vec::new();
    for item in done {
        let prepared = item.created_dirs.iter().try_for_each(fs::create_dir_all);
        if let Err(error) = prepared {
            errors.push(metamus_i18n::fill(
                t("core.tools.could-not-redo-error"),
                &[("0", &(item.to.display())), ("error", &(error))],
            ));
            continue;
        }
        match fs::rename(&item.from, &item.to) {
            Ok(()) => redone.push(item.clone()),
            Err(error) => errors.push(metamus_i18n::fill(
                t("core.tools.could-not-redo-error"),
                &[("0", &(item.to.display())), ("error", &(error))],
            )),
        }
    }
    (redone, errors)
}

/// Обратный ход переименования: вернуть файлы на прежние имена и убрать
/// опустевшие папки, созданные операцией.
pub fn undo_renames(done: &[RenameDone]) -> (Vec<RenameDone>, Vec<String>) {
    let mut restored = Vec::new();
    let mut errors = Vec::new();
    let mut created = Vec::new();
    for item in done.iter().rev() {
        created.extend(item.created_dirs.iter().cloned());
        // На регистронезависимой ФС прежнее имя может «существовать» —
        // это тот же файл, сменивший только регистр.
        if item.from.exists() && !same_file(&item.to, &item.from) {
            errors.push(metamus_i18n::fill(
                t("core.tools.already-exists-cannot-restore"),
                &[("0", &(item.from.display()))],
            ));
            continue;
        }
        match fs::rename(&item.to, &item.from) {
            Ok(()) => restored.push(item.clone()),
            Err(error) => errors.push(metamus_i18n::fill(
                t("core.tools.could-not-restore-error"),
                &[("0", &(item.to.display())), ("error", &(error))],
            )),
        }
    }
    cleanup_dirs(&created);
    (restored, errors)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{read_track, AudioFormat, FileInfo};

    fn file(path: &str) -> FileInfo {
        FileInfo {
            path: path.to_string(),
            cover_path: None,
            cover_width: None,
            cover_height: None,
            cover_bytes: None,
            size_bytes: 1000,
            bitrate_kbps: 320,
            sample_rate_hz: 44_100,
            channels: 2,
        }
    }

    fn track(id: u64, artist: &str, album: &str, disc: Option<u16>) -> Track {
        Track {
            id: TrackId::new(id),
            title: format!("Трек {id}"),
            artist: artist.to_string(),
            album: album.to_string(),
            album_artist: None,
            grouping: None,
            year: None,
            track_number: None,
            total_tracks: None,
            disc_number: disc,
            total_discs: None,
            compilation: None,
            genre: None,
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
            file: Some(file(&format!("/tmp/metamus-tools/{id}.flac"))),
        }
    }

    fn with_number(mut track: Track, number: u16, total: Option<u16>) -> Track {
        track.track_number = Some(number);
        track.total_tracks = total;
        track
    }

    fn temp_dir(name: &str) -> PathBuf {
        let directory =
            PathBuf::from("/tmp").join(format!("metamus-tools-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn numbering_follows_table_order_and_writes_total() {
        let first = with_number(track(1, "Кино", "Группа крови", None), 3, None);
        let second = with_number(track(2, "Кино", "Группа крови", None), 1, None);

        let plan = numbering_plan(&[&first, &second]);
        assert_eq!(plan.groups.len(), 1);
        let group = &plan.groups[0];
        assert_eq!(group.label, "Кино — Группа крови");
        assert_eq!(group.before_label(), "3, 1");
        assert_eq!(group.after_label(), "1–2");
        assert_eq!(group.changed(), 2);
        assert_eq!(plan.edits.len(), 2);
        assert_eq!(plan.edits[0].number, 1);
        assert_eq!(plan.edits[1].number, 2);
        assert!(plan.edits.iter().all(|edit| edit.total == 2));
        assert!(plan.edits.iter().all(|edit| edit.write_number));
    }

    #[test]
    fn numbering_splits_discs_and_uses_album_artist() {
        let mut one = with_number(track(1, "Разные", "Сборник", Some(1)), 1, None);
        one.album_artist = Some("VA".to_string());
        let mut two = with_number(track(2, "Другой", "Сборник", Some(1)), 2, None);
        two.album_artist = Some("VA".to_string());
        let three = with_number(track(3, "VA", "Сборник", Some(2)), 1, None);

        let plan = numbering_plan(&[&one, &two, &three]);
        assert_eq!(plan.groups.len(), 2);
        assert_eq!(plan.groups[0].label, "VA — Сборник");
        assert_eq!(plan.groups[1].label, "VA — Сборник · disc 2");
        assert_eq!(plan.groups[0].members.len(), 2);
        assert_eq!(plan.groups[1].members.len(), 1);
        assert!(plan.edits.iter().filter(|edit| edit.total == 2).count() == 2);
    }

    #[test]
    fn numbering_keeps_unchanged_tracks_out_of_edits() {
        let first = with_number(track(1, "Кино", "Альбом", None), 1, Some(2));
        let second = with_number(track(2, "Кино", "Альбом", None), 2, Some(2));

        let plan = numbering_plan(&[&first, &second]);
        assert!(plan.edits.is_empty());
        assert_eq!(plan.groups[0].changed(), 0);
        assert_eq!(plan.groups[0].before_label(), "1, 2");
        assert_eq!(plan.groups[0].after_label(), "1–2");
    }

    #[test]
    fn numbering_skips_tracks_without_file() {
        let mut no_file = with_number(track(1, "Кино", "Альбом", None), 5, None);
        no_file.file = None;
        let with_file = with_number(track(2, "Кино", "Альбом", None), 6, None);

        let plan = numbering_plan(&[&no_file, &with_file]);
        assert_eq!(plan.skipped_without_file, 1);
        assert_eq!(plan.edits.len(), 1);
        assert_eq!(plan.edits[0].number, 1);
        assert_eq!(plan.edits[0].total, 1);
        assert_eq!(plan.groups[0].members.len(), 1);
    }

    #[test]
    fn csv_escaping_is_rfc4180() {
        assert_eq!(escape_field("plain", ';'), "plain");
        assert_eq!(escape_field("a;b", ';'), "\"a;b\"");
        assert_eq!(escape_field("a,b", ';'), "a,b");
        assert_eq!(escape_field("say \"hi\"", ','), "\"say \"\"hi\"\"\"");
        assert_eq!(escape_field("line\nbreak", ','), "\"line\nbreak\"");
        assert_eq!(escape_field(" padded ", ','), "\" padded \"");
    }

    #[test]
    fn csv_header_keeps_the_required_columns() {
        assert_eq!(
            csv_header(';'),
            "path;artist;title;album;album_artist;year;track_number;total_tracks;disc_number;genre;duration;format;bitrate;size"
        );
        assert_eq!(CSV_FIELDS.len(), 14);
    }

    #[test]
    fn export_and_parse_round_trip() {
        let mut first = with_number(track(1, "Кино", "Группа крови", Some(1)), 3, Some(11));
        first.title = "Пыль; или нет".to_string();
        first.album_artist = Some("Кино".to_string());
        first.genre = Some("Рок".to_string());
        first.year = Some(1988);
        let second = track(2, "Кино", "Группа крови", None);

        let text = export_csv(&[&first, &second], ';');
        assert!(text.starts_with("path;artist;title;"));
        assert!(text.contains("\"Пыль; или нет\""));
        assert!(text.ends_with("\r\n"));
        assert_eq!(text.lines().count(), 3);

        let document = parse_csv(&text).unwrap();
        assert_eq!(document.delimiter, ';');
        assert_eq!(document.rows.len(), 2);
        assert_eq!(document.rows[0].path, "/tmp/metamus-tools/1.flac");
        assert_eq!(
            document.rows[0]
                .fields
                .get(&CsvField::Title)
                .map(String::as_str),
            Some("Пыль; или нет")
        );
        assert_eq!(
            document.rows[0]
                .fields
                .get(&CsvField::Year)
                .map(String::as_str),
            Some("1988")
        );
    }

    #[test]
    fn csv_import_diffs_only_mutable_non_empty_fields() {
        let mut first = with_number(track(1, "Кино", "Группа крови", Some(1)), 3, Some(11));
        first.album_artist = Some("Кино".to_string());
        first.year = Some(1988);
        let second = track(2, "Кино", "Группа крови", None);

        let text = "\u{feff}path;artist;title;album;album_artist;year;track_number;total_tracks;disc_number;genre;duration;format;bitrate;size\r\n\
/tmp/metamus-tools/1.flac;Кино;;;Кино;1989;4;12;1;Рок;0;FLAC;320;1000\r\n\
/tmp/metamus-tools/2.flac;;Новое;;;;;;;Джаз;0;FLAC;320;1000\r\n\
/tmp/metamus-tools/missing.flac;;;;;;;;;;;;;\r\n";
        let document = parse_csv(text).unwrap();
        assert_eq!(document.rows.len(), 3);
        let plan = csv_import_plan(&document, &[&first, &second]);
        assert_eq!(plan.changes.len(), 2);
        assert_eq!(plan.missing, vec!["/tmp/metamus-tools/missing.flac"]);

        let first_change = &plan.changes[0];
        assert_eq!(first_change.fields.len(), 4);
        assert!(first_change
            .fields
            .iter()
            .any(|field| field.field == TagField::Year
                && field.previous == "1988"
                && field.next == "1989"));
        assert!(first_change
            .fields
            .iter()
            .any(|field| field.field == TagField::TrackNumber && field.next == "4"));
        assert!(first_change
            .fields
            .iter()
            .any(|field| field.field == TagField::TrackTotal && field.next == "12"));

        let second_change = &plan.changes[1];
        assert_eq!(second_change.fields.len(), 2);
        assert!(second_change
            .fields
            .iter()
            .any(|field| field.field == TagField::Title && field.next == "Новое"));
        assert!(second_change
            .fields
            .iter()
            .any(|field| field.field == TagField::Genre && field.next == "Джаз"));
        assert!(plan.ignored_columns.iter().any(|name| name == "Duration"));
        assert_eq!(plan.field_edits().len(), 6);
    }

    #[test]
    fn exported_csv_imports_without_changes() {
        let mut song = with_number(track(1, "Кино", "Группа крови", Some(1)), 3, Some(11));
        song.album_artist = Some("Кино".to_string());
        song.year = Some(1988);
        song.genre = Some("Рок".to_string());
        let text = export_csv(&[&song], ',');
        let document = parse_csv(&text).unwrap();
        let plan = csv_import_plan(&document, &[&song]);
        assert!(plan.changes.is_empty(), "{:?}", plan.changes);
        assert_eq!(plan.unchanged, 1);
        assert!(plan
            .ignored_columns
            .iter()
            .any(|column| column == "Duration"));
    }

    #[test]
    fn numbering_updates_only_total_when_number_is_right() {
        let first = with_number(track(1, "Кино", "Альбом", None), 1, None);
        let second = with_number(track(2, "Кино", "Альбом", None), 2, None);
        let plan = numbering_plan(&[&first, &second]);
        assert_eq!(plan.edits.len(), 2);
        assert!(plan.edits.iter().all(|edit| !edit.write_number));
        assert!(plan.edits.iter().all(|edit| edit.write_total));
        assert!(plan
            .edits
            .iter()
            .all(|edit| edit.total == 2 && edit.number <= 2));
    }

    #[test]
    fn csv_import_reports_bad_numbers_and_duplicate_rows() {
        let track = with_number(track(1, "Кино", "Альбом", None), 1, None);
        let text = "path;year;track_number\n\
/tmp/metamus-tools/1.flac;не-год;2\n\
/tmp/metamus-tools/1.flac;1999;2\n";
        let document = parse_csv(text).unwrap();
        let plan = csv_import_plan(&document, &[&track]);
        assert!(plan.changes.is_empty());
        assert!(plan
            .problems
            .iter()
            .any(|problem| problem.contains("not a number")));
        assert!(plan
            .problems
            .iter()
            .any(|problem| problem.contains("already appeared")));
    }

    #[test]
    fn csv_without_path_is_an_error() {
        let error = parse_csv("artist,title\nКино,Пыль\n").unwrap_err();
        assert!(error.contains("path"));
    }

    #[test]
    fn literal_replace_is_global_case_aware_and_supports_deletion() {
        assert_eq!(replace_literal("A a A", "a", "x", true), "A x A");
        assert_eq!(replace_literal("A a A", "a", "x", false), "x x x");
        assert_eq!(
            replace_literal("Кино кино КИНО", "кино", "X", false),
            "X X X"
        );
        assert_eq!(replace_literal("aaaa", "aa", "b", true), "bb");
        assert_eq!(replace_literal("abc", "b", "", true), "ac");
        assert_eq!(replace_literal("abc", "", "x", true), "abc");
        assert_eq!(replace_literal("abc", "zz", "x", true), "abc");
    }

    #[test]
    fn replace_plan_touches_only_selected_fields_and_tracks() {
        let mut first = track(1, "Кино", "Группа крови", None);
        first.title = "Пыль и пыль".to_string();
        first.genre = Some("Пыль-рок".to_string());
        first.comment = Some("Пыль".to_string());
        let mut second = track(2, "Кино", "Группа крови", None);
        second.title = "Звезда".to_string();

        let plan = replace_plan(
            &[&first, &second],
            "пыль",
            "ПЕПЕЛ",
            &[ReplaceField::Title, ReplaceField::Genre],
            false,
        );
        assert_eq!(plan.tracks, 1);
        assert_eq!(plan.changes.len(), 2);
        let title = plan
            .changes
            .iter()
            .find(|change| change.field == ReplaceField::Title)
            .unwrap();
        assert_eq!(title.previous, "Пыль и пыль");
        assert_eq!(title.next, "ПЕПЕЛ и ПЕПЕЛ");
        assert_eq!(title.file, "1.flac");
        let genre = plan
            .changes
            .iter()
            .find(|change| change.field == ReplaceField::Genre)
            .unwrap();
        assert_eq!(genre.previous, "Пыль-рок");
        assert_eq!(genre.next, "ПЕПЕЛ-рок");
        assert!(plan
            .changes
            .iter()
            .all(|change| change.field != ReplaceField::Comment));

        let edits = plan.field_edits();
        assert_eq!(edits.len(), 2);
        assert!(edits
            .iter()
            .any(|edit| edit.field == TagField::Title
                && edit.value.as_deref() == Some("ПЕПЕЛ и ПЕПЕЛ")));
    }

    #[test]
    fn replace_plan_is_empty_without_query_or_fields() {
        let mut song = track(1, "Кино", "Альбом", None);
        song.title = "Пыль".to_string();
        assert!(
            replace_plan(&[&song], "", "x", &[ReplaceField::Title], true)
                .changes
                .is_empty()
        );
        assert!(replace_plan(&[&song], "Пыль", "x", &[], true)
            .changes
            .is_empty());
        assert!(
            replace_plan(&[&song], "нет", "x", &[ReplaceField::Title], true)
                .changes
                .is_empty()
        );
    }

    #[test]
    fn replace_plan_skips_tracks_without_file() {
        let mut song = track(1, "Кино", "Альбом", None);
        song.title = "Пыль".to_string();
        song.file = None;
        let plan = replace_plan(&[&song], "Пыль", "Пепел", &[ReplaceField::Title], true);
        assert!(plan.changes.is_empty());
        assert_eq!(plan.tracks, 0);
    }

    #[test]
    fn rename_template_renders_numbers_and_extension() {
        let mut song = with_number(track(1, "Кино", "Группа крови", None), 3, None);
        song.title = "Пыль".to_string();
        assert_eq!(
            render_rename(DEFAULT_RENAME_TEMPLATE, &song).unwrap(),
            "03 Кино - Пыль.flac"
        );
        assert_eq!(
            render_rename("{track:03} {title}.{ext}", &song).unwrap(),
            "003 Пыль.flac"
        );
        assert_eq!(
            render_rename("{album_artist}/{title}", &song).unwrap(),
            "Кино/Пыль.flac"
        );
        assert!(render_rename("../{title}", &song).is_err());
        assert!(render_rename("/{title}", &song).is_err());
        assert!(render_rename("{title}/..", &song).is_err());
        assert!(render_rename("{nope}", &song).is_err());
    }

    #[test]
    fn rename_sanitizes_forbidden_characters() {
        let mut song = with_number(track(1, "Кино", "Альбом", None), 1, None);
        song.title = "A/B: C?".to_string();
        let name = render_rename(DEFAULT_RENAME_TEMPLATE, &song).unwrap();
        assert_eq!(name, "01 Кино - A-B- C-.flac");
        assert!(!name.contains('/'));
        assert!(!name.contains(':'));
    }

    #[test]
    fn rename_empty_name_is_an_error() {
        let mut song = track(1, "", "", None);
        song.title.clear();
        song.file = Some(file("/tmp/metamus-tools/1.flac"));
        assert!(render_rename("{artist}{title}", &song).is_err());
    }

    #[test]
    fn rename_creates_subfolders_and_undo_removes_them() {
        let directory = temp_dir("rename-folders");
        let source = directory.join("a.mp3");
        fs::write(&source, b"a").unwrap();
        let mut song = with_number(track(1, "Кино", "Группа крови", None), 3, None);
        song.title = "Пыль".to_string();
        song.file = Some(file(source.to_str().unwrap()));

        let plan = rename_plan(&[&song], "{artist}/{album}/{track:02} {title}");
        assert!(plan.problems.is_empty(), "{:?}", plan.problems);
        let item = &plan.items[0];
        assert_eq!(item.new_name, "Кино/Группа крови/03 Пыль.mp3");
        let target = directory
            .join("Кино")
            .join("Группа крови")
            .join("03 Пыль.mp3");

        let outcome = apply_renames(&plan);
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert_eq!(outcome.done.len(), 1);
        assert!(target.exists());
        assert!(!source.exists());
        assert_eq!(outcome.done[0].created_dirs.len(), 2);

        let (restored, errors) = undo_renames(&outcome.done);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(restored.len(), 1);
        assert!(source.exists());
        assert!(!target.exists());
        assert!(!directory.join("Кино").exists());

        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn rename_refuses_subfolder_that_is_a_file() {
        let directory = temp_dir("rename-file-in-path");
        let source = directory.join("a.mp3");
        fs::write(&source, b"a").unwrap();
        fs::write(directory.join("Кино"), b"not a dir").unwrap();
        let mut song = track(1, "Кино", "Альбом", None);
        song.title = "Пыль".to_string();
        song.file = Some(file(source.to_str().unwrap()));

        let plan = rename_plan(&[&song], "{artist}/{title}");
        assert!(plan
            .problems
            .iter()
            .any(|problem| problem.contains("in the way")));
        let outcome = apply_renames(&plan);
        assert!(outcome.done.is_empty());
        assert!(source.exists());

        let _ = fs::remove_dir_all(&directory);
    }

    #[cfg(unix)]
    #[test]
    fn rename_refuses_symlink_escape() {
        let directory = temp_dir("rename-symlink");
        let outside = temp_dir("rename-symlink-outside");
        let source = directory.join("a.mp3");
        fs::write(&source, b"a").unwrap();
        std::os::unix::fs::symlink(&outside, directory.join("link")).unwrap();
        let mut song = track(1, "link", "Альбом", None);
        song.title = "Пыль".to_string();
        song.file = Some(file(source.to_str().unwrap()));

        let plan = rename_plan(&[&song], "{artist}/{title}");
        assert!(plan
            .problems
            .iter()
            .any(|problem| problem.contains("leaves the track folder")));

        let _ = fs::remove_dir_all(&directory);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn rename_plan_skips_unchanged_path() {
        let directory = temp_dir("rename-unchanged");
        let source = directory.join("01 Пыль.mp3");
        fs::write(&source, b"same").unwrap();
        let mut song = with_number(track(1, "Кино", "Группа крови", None), 1, None);
        song.title = "Пыль".to_string();
        song.file = Some(file(source.to_str().unwrap()));

        let plan = rename_plan(&[&song], "{track:02} {title}");
        assert!(plan.problems.is_empty(), "{:?}", plan.problems);
        assert_eq!(plan.items.len(), 1);
        assert!(plan.items[0].unchanged);
        let outcome = apply_renames(&plan);
        assert!(outcome.done.is_empty());
        assert!(source.exists());

        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn rename_tag_value_cannot_create_a_folder() {
        let mut song = track(1, "AC/DC", "Альбом", None);
        song.title = "Пыль".to_string();
        assert_eq!(
            render_rename("{artist}/{title}", &song).unwrap(),
            "AC-DC/Пыль.flac"
        );
    }

    #[test]
    fn rename_plan_refuses_overwrite_and_duplicates() {
        let directory = temp_dir("rename-plan");
        let source = directory.join("source.mp3");
        let taken = directory.join("taken.mp3");
        fs::write(&source, b"x").unwrap();
        fs::write(&taken, b"y").unwrap();

        let mut song = track(1, "Кино", "Альбом", None);
        song.title = "taken".to_string();
        song.file = Some(file(source.to_str().unwrap()));
        let plan = rename_plan(&[&song], "{title}");
        assert!(plan
            .problems
            .iter()
            .any(|problem| problem.contains("already exists")));
        let outcome = apply_renames(&plan);
        assert!(outcome.done.is_empty());
        assert!(source.exists());
        assert_eq!(fs::read(&taken).unwrap(), b"y");

        let mut first = track(1, "Кино", "Альбом", None);
        first.title = "Same".to_string();
        first.file = Some(file(directory.join("one.mp3").to_str().unwrap()));
        let mut second = track(2, "Кино", "Альбом", None);
        second.title = "Same".to_string();
        second.file = Some(file(directory.join("two.mp3").to_str().unwrap()));
        fs::write(directory.join("one.mp3"), b"1").unwrap();
        fs::write(directory.join("two.mp3"), b"2").unwrap();
        let plan = rename_plan(&[&first, &second], "{title}");
        assert!(plan
            .problems
            .iter()
            .any(|problem| problem.contains("one name for two tracks")));

        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn rename_case_only_is_allowed_and_undone() {
        let directory = temp_dir("rename-case");
        let source = directory.join("Song.mp3");
        fs::write(&source, b"case").unwrap();
        let mut song = track(1, "Кино", "Альбом", None);
        song.title = "song".to_string();
        song.file = Some(file(source.to_str().unwrap()));

        let plan = rename_plan(&[&song], "{title}");
        assert!(plan.problems.is_empty(), "{:?}", plan.problems);
        let outcome = apply_renames(&plan);
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert_eq!(outcome.done.len(), 1);
        let names: Vec<String> = fs::read_dir(&directory)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .collect();
        assert!(names.contains(&"song.mp3".to_string()));

        let (restored, errors) = undo_renames(&outcome.done);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(restored.len(), 1);
        let names: Vec<String> = fs::read_dir(&directory)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .collect();
        assert!(names.contains(&"Song.mp3".to_string()));

        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn rename_apply_refuses_target_that_appeared_after_preview() {
        let directory = temp_dir("rename-race");
        let source = directory.join("a.mp3");
        fs::write(&source, b"a").unwrap();
        let mut song = track(1, "Кино", "Альбом", None);
        song.title = "safe".to_string();
        song.file = Some(file(source.to_str().unwrap()));

        let plan = rename_plan(&[&song], "{title}");
        assert!(plan.problems.is_empty(), "{:?}", plan.problems);
        let target = directory.join("safe.mp3");
        fs::write(&target, b"came later").unwrap();

        let outcome = apply_renames(&plan);
        assert!(outcome.done.is_empty());
        assert!(outcome.errors.iter().any(|error| error.contains("taken")));
        assert_eq!(fs::read(&source).unwrap(), b"a");
        assert_eq!(fs::read(&target).unwrap(), b"came later");

        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn rename_apply_and_undo_move_files_back() {
        let directory = temp_dir("rename-apply");
        let first_path = directory.join("a.mp3");
        let second_path = directory.join("b.mp3");
        fs::write(&first_path, b"a").unwrap();
        fs::write(&second_path, b"b").unwrap();

        let mut first = track(1, "Кино", "Альбом", None);
        first.title = "Alpha".to_string();
        first.track_number = Some(1);
        first.file = Some(file(first_path.to_str().unwrap()));
        let mut second = track(2, "Кино", "Альбом", None);
        second.title = "Beta".to_string();
        second.track_number = Some(2);
        second.file = Some(file(second_path.to_str().unwrap()));

        let plan = rename_plan(&[&first, &second], "{track:02} {title}");
        assert!(plan.problems.is_empty(), "{:?}", plan.problems);
        let outcome = apply_renames(&plan);
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert_eq!(outcome.done.len(), 2);

        let alpha = directory.join("01 Alpha.mp3");
        let beta = directory.join("02 Beta.mp3");
        assert!(alpha.exists());
        assert!(beta.exists());
        assert!(!first_path.exists());
        assert!(!second_path.exists());

        let (restored, errors) = undo_renames(&outcome.done);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(restored.len(), 2);
        assert!(first_path.exists());
        assert!(second_path.exists());
        assert!(!alpha.exists());

        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn replace_plan_applies_to_a_real_file_copy() {
        let source = PathBuf::from("/tmp/edit-test/edit.mp3");
        if !source.exists() {
            return;
        }
        let directory = temp_dir("replace-apply");
        let copy = directory.join("edit.mp3");
        fs::copy(&source, &copy).unwrap();
        write_field(&copy, TagField::Title, Some("metamus test")).unwrap();
        let track = read_track(&copy, 1).unwrap();

        let plan = replace_plan(&[&track], "metamus", "tool", &[ReplaceField::Title], true);
        assert_eq!(plan.changes.len(), 1, "{:?}", plan.changes);
        let outcome = apply_field_edits(&plan.field_edits());
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert_eq!(read_track(&copy, 1).unwrap().title, "tool test");

        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn apply_field_edits_rolls_back_on_failure() {
        let source = PathBuf::from("/tmp/edit-test/edit.mp3");
        if !source.exists() {
            return;
        }
        let directory = temp_dir("apply");
        let copy = directory.join("edit.mp3");
        fs::copy(&source, &copy).unwrap();
        let original = read_field(&copy, TagField::Title);

        let outcome = apply_field_edits(&[
            FieldEdit {
                path: copy.clone(),
                field: TagField::Title,
                value: Some("metamus tools".to_string()),
            },
            FieldEdit {
                path: copy.clone(),
                field: TagField::TrackNumber,
                value: Some("7".to_string()),
            },
            FieldEdit {
                path: copy.clone(),
                field: TagField::TrackTotal,
                value: Some("12".to_string()),
            },
            FieldEdit {
                path: directory.join("нет-такого.mp3"),
                field: TagField::Artist,
                value: Some("x".to_string()),
            },
        ]);
        assert_eq!(outcome.errors.len(), 1, "{:?}", outcome.errors);
        assert!(outcome.rolled_back);
        assert!(outcome.applied.is_empty());
        assert_eq!(read_field(&copy, TagField::Title), original);

        let outcome = apply_field_edits(&[
            FieldEdit {
                path: copy.clone(),
                field: TagField::Title,
                value: Some("metamus tools".to_string()),
            },
            FieldEdit {
                path: copy.clone(),
                field: TagField::TrackNumber,
                value: Some("7".to_string()),
            },
            FieldEdit {
                path: copy.clone(),
                field: TagField::TrackTotal,
                value: Some("12".to_string()),
            },
        ]);
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert_eq!(outcome.applied.len(), 3);
        let reread = read_track(&copy, 1).unwrap();
        assert_eq!(reread.title, "metamus tools");
        assert_eq!(reread.track_number, Some(7));
        assert_eq!(reread.total_tracks, Some(12));

        let _ = fs::remove_dir_all(&directory);
    }
}
