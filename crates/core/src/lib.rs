//! Доменные типы metamus.
//!
//! Этот crate ничего не знает про UI. Теги, чтение файлов и поиск текста —
//! здесь, экран и контролы — в `metamus-app`.

mod cover;
mod discogs;
mod format;
mod lyrics;
mod module;
mod scan;
mod sidebar;
pub mod spectrum;
mod tools;
mod track;
mod write;

pub use cover::{
    adjust_cover, cover_from_bytes, cover_from_file, read_cover, remove_cover, shrink_cover,
    transform_cover, write_cover, Cover, CoverChange, CoverFormat, CoverOptions, COVER_MAX_SIDE,
};
pub use discogs::{
    clear_token as discogs_clear_token, download_cover, has_token as discogs_has_token,
    load_token as discogs_load_token, position_number, release, search_releases,
    set_token as discogs_set_token, token as discogs_token, DiscogsCredit, DiscogsImage,
    DiscogsRelease, DiscogsReleaseDetails, DiscogsTrack,
};
pub use format::AudioFormat;
pub use lyrics::{
    parse as parse_lyrics, parse_ovh as parse_lyrics_ovh, search as search_lyrics,
    search_ovh as search_lyrics_ovh, LyricsHit,
};
pub use module::{Module, MODULE_TABS};
pub use scan::{
    read_track, scan_paths, scan_paths_with_progress, ScanError, ScanResult, AUDIO_EXTENSIONS,
};
pub use sidebar::SidebarSide;
pub use tools::{
    apply_field_edits, apply_renames, csv_header, csv_import_plan, escape_field, export_csv,
    numbering_plan, parse_csv, redo_renames, rename_plan, render_rename, replace_literal,
    replace_plan, undo_renames, AppliedEdit, BatchOutcome, CsvDocument, CsvField, CsvFieldChange,
    CsvImportPlan, CsvRow, CsvTrackChange, FieldEdit, NumberingEdit, NumberingGroup,
    NumberingMember, NumberingPlan, RenameDone, RenameItem, RenameOutcome, RenamePlan,
    ReplaceChange, ReplaceField, ReplacePlan, CSV_FIELDS, DEFAULT_RENAME_TEMPLATE, REPLACE_FIELDS,
};
pub use track::{format_duration, format_size, FileInfo, Track, TrackId};
pub use write::{
    read_field, read_numbers, set_id3v23, set_remove_other_tags, write_field, TagField,
    TrackNumbers,
};
