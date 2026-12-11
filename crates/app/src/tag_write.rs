//! Фоновая запись тегов и обложек.
//!
//! Все функции здесь делают только файловые операции и не трогают UI: их
//! запускают через `background_executor`. Пачка не останавливается на первой
//! ошибке — неудачные файлы попадают в [`BatchReport`], а остальные пишутся.
//! Отмена и атомарность остаются прежними: одна запись — один `write_field`
//! или `write_cover`, с сохранённым прежним значением для журнала.

use metamus_i18n::t;
use std::path::PathBuf;

use metamus_core::{
    read_cover, read_field, read_track, redo_renames, remove_cover, transform_cover, undo_renames,
    write_cover, write_field, Cover, CoverOptions, RenameDone, TagField, Track, TrackId,
};

use crate::model::{CoverUndo, CoverUndoItem, HistoryAction, UndoItem, UndoReport, WriteUndo};

/// Файл, который не удалось записать. `track` и `path` нужны для отчёта,
/// журнала и чтобы показать, какой именно трек пострадал.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteFailure {
    pub track: TrackId,
    pub path: PathBuf,
    pub message: String,
}

impl WriteFailure {
    fn new(track: TrackId, path: &std::path::Path, message: impl Into<String>) -> Self {
        Self {
            track,
            path: path.to_path_buf(),
            message: message.into(),
        }
    }

    /// Имя файла для статуса: полный путь в строку статуса не влезает.
    pub fn track_label(&self) -> String {
        self.path
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_string)
            .unwrap_or_else(|| self.path.display().to_string())
    }
}

/// Итог пачки: сколько файлов записано/пропущено и какие не удались.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BatchReport {
    pub written: usize,
    pub skipped: usize,
    pub failures: Vec<WriteFailure>,
}

impl BatchReport {
    pub fn failed(&self) -> usize {
        self.failures.len()
    }

    /// Тот же итог для истории: текст соберётся при показе на текущем языке.
    pub fn message(&self) -> crate::model::Message {
        crate::model::Message::Batch(self.clone())
    }

    /// Короткая строка для статус-бара и подписи в истории.
    pub fn status(&self) -> String {
        let mut text = metamus_i18n::fill(
            t("ui.write.written-skipped"),
            &[("0", &(self.written)), ("1", &(self.skipped))],
        );
        if !self.failures.is_empty() {
            text.push_str(&metamus_i18n::fill(
                t("ui.write.failed"),
                &[
                    ("0", &(self.failures.len())),
                    ("1", &(self.failed_tracks(3))),
                ],
            ));
        }
        text
    }

    /// Имена неудачных файлов; длинный список обрезается, но счётчик честный.
    pub fn failed_tracks(&self, limit: usize) -> String {
        let mut names: Vec<String> = self
            .failures
            .iter()
            .map(WriteFailure::track_label)
            .collect();
        if names.len() > limit {
            let rest = names.len() - limit;
            names.truncate(limit);
            names.push(metamus_i18n::fill(
                t("ui.write.and-rest-more"),
                &[("rest", &(rest))],
            ));
        }
        names.join(", ")
    }
}

/// Результат записи поля во все выбранные файлы.
#[derive(Debug, Default)]
pub struct TagOutcome {
    pub items: Vec<UndoItem>,
    pub tracks: Vec<Track>,
    pub report: BatchReport,
}

/// Результат записи или удаления обложек.
#[derive(Debug, Default)]
pub struct CoverOutcome {
    pub items: Vec<CoverUndoItem>,
    pub tracks: Vec<Track>,
    pub report: BatchReport,
}

/// Результат отката: обновлённые треки и отчёт для истории и статуса.
#[derive(Debug, Default)]
pub struct UndoOutcome {
    pub tracks: Vec<Track>,
    pub report: UndoReport,
    /// Первое действие, откатившееся не целиком: его остаток возвращается в
    /// историю вместо всей операции. Более старые действия не трогали.
    pub remaining: Option<(usize, HistoryAction)>,
}

/// Результат повтора: обновлённые треки, отчёт и недоделанный остаток.
#[derive(Debug, Default)]
pub struct RedoOutcome {
    pub tracks: Vec<Track>,
    pub report: UndoReport,
    pub remaining: Option<HistoryAction>,
}

/// Записать одно поле во все файлы пачки.
///
/// `None` — удалить поле. Ошибка одного файла не мешает остальным: он просто
/// попадает в `report.failures`, а успешные записи сохраняются для отмены.
pub fn write_tag_value(
    targets: &[(TrackId, PathBuf)],
    field: TagField,
    value: Option<String>,
) -> TagOutcome {
    let mut outcome = TagOutcome::default();
    let next = value.as_deref().unwrap_or_default().trim();

    for (track, path) in targets {
        let previous = read_field(path, field);
        if previous.as_deref().unwrap_or_default().trim() == next {
            outcome.report.skipped += 1;
            continue;
        }

        let result = match value.as_deref() {
            Some(value) => write_field(path, field, Some(value)),
            None => field.clear(path),
        };
        match result {
            Ok(()) => {
                outcome.report.written += 1;
                outcome.items.push(UndoItem {
                    track: *track,
                    path: path.clone(),
                    field,
                    previous,
                    next: value.clone(),
                });
                push_updated(&mut outcome.tracks, &mut outcome.report, *track, path);
            }
            Err(error) => outcome.report.failures.push(WriteFailure::new(
                *track,
                path,
                metamus_i18n::fill(t("ui.write.not-written-error"), &[("error", &(error))]),
            )),
        }
    }

    outcome
}

/// Записать набор полей (Discogs) в каждый файл пачки.
///
/// Счёт идёт по файлам: файл считается записанным, если в нём изменилось
/// хотя бы одно поле; ошибки собираются по файлу, чтобы в статусе было видно,
/// какой трек не удался.
pub fn write_tag_fields(
    targets: &[(TrackId, PathBuf)],
    fields: &[(TagField, String)],
) -> TagOutcome {
    let mut outcome = TagOutcome::default();

    for (track, path) in targets {
        let mut changed = false;
        let mut errors: Vec<String> = Vec::new();

        for (field, value) in fields {
            let value = value.trim();
            if value.is_empty() {
                continue;
            }
            let previous = read_field(path, *field);
            if previous.as_deref().map(str::trim) == Some(value) {
                continue;
            }
            match write_field(path, *field, Some(value)) {
                Ok(()) => {
                    changed = true;
                    outcome.items.push(UndoItem {
                        track: *track,
                        path: path.clone(),
                        field: *field,
                        previous,
                        next: Some(value.to_string()),
                    });
                }
                Err(error) => errors.push(format!("{}: {error}", field.label())),
            }
        }

        if !errors.is_empty() {
            outcome
                .report
                .failures
                .push(WriteFailure::new(*track, path, errors.join("; ")));
        }
        if changed {
            outcome.report.written += 1;
            push_updated(&mut outcome.tracks, &mut outcome.report, *track, path);
        } else if errors.is_empty() {
            outcome.report.skipped += 1;
        }
    }

    outcome
}

/// Поставить готовую обложку всем файлам пачки.
pub fn apply_cover(targets: &[(TrackId, PathBuf)], cover: &Cover) -> CoverOutcome {
    let mut outcome = CoverOutcome::default();

    for (track, path) in targets {
        // Ошибку чтения прежней обложки не считаем фатальной: запись всё равно
        // возможна, а отмена просто удалит обложку (как и раньше).
        let previous = read_cover(path).ok().flatten();
        match write_cover(path, Some(cover)) {
            Ok(()) => {
                outcome.report.written += 1;
                outcome.items.push(CoverUndoItem {
                    track: *track,
                    path: path.clone(),
                    previous,
                    next: Some(cover.clone()),
                });
                push_updated(&mut outcome.tracks, &mut outcome.report, *track, path);
            }
            Err(error) => outcome.report.failures.push(WriteFailure::new(
                *track,
                path,
                metamus_i18n::fill(t("ui.write.not-written-error"), &[("error", &(error))]),
            )),
        }
    }

    outcome
}

/// Удалить обложки у всех файлов пачки.
pub fn remove_covers(targets: &[(TrackId, PathBuf)]) -> CoverOutcome {
    let mut outcome = CoverOutcome::default();

    for (track, path) in targets {
        match remove_cover(path) {
            Ok(Some(previous)) => {
                outcome.report.written += 1;
                outcome.items.push(CoverUndoItem {
                    track: *track,
                    path: path.clone(),
                    previous: Some(previous),
                    next: None,
                });
                push_updated(&mut outcome.tracks, &mut outcome.report, *track, path);
            }
            Ok(None) => outcome.report.skipped += 1,
            Err(error) => outcome.report.failures.push(WriteFailure::new(
                *track,
                path,
                metamus_i18n::fill(t("ui.write.not-changed-error"), &[("error", &(error))]),
            )),
        }
    }

    outcome
}

/// Уменьшить/обрезать обложки по настройкам диалога.
pub fn resize_covers(targets: &[(TrackId, PathBuf)], options: &CoverOptions) -> CoverOutcome {
    let mut outcome = CoverOutcome::default();

    for (track, path) in targets {
        let previous = match read_cover(path) {
            Ok(Some(previous)) => previous,
            Ok(None) => {
                outcome.report.skipped += 1;
                continue;
            }
            Err(error) => {
                outcome.report.failures.push(WriteFailure::new(
                    *track,
                    path,
                    metamus_i18n::fill(t("ui.write.not-read-error"), &[("error", &(error))]),
                ));
                continue;
            }
        };
        let next = match transform_cover(&previous, options) {
            Ok(Some(next)) => next,
            Ok(None) => {
                outcome.report.skipped += 1;
                continue;
            }
            Err(error) => {
                outcome.report.failures.push(WriteFailure::new(
                    *track,
                    path,
                    metamus_i18n::fill(t("ui.write.not-processed-error"), &[("error", &(error))]),
                ));
                continue;
            }
        };
        match write_cover(path, Some(&next)) {
            Ok(()) => {
                outcome.report.written += 1;
                outcome.items.push(CoverUndoItem {
                    track: *track,
                    path: path.clone(),
                    previous: Some(previous),
                    next: Some(next),
                });
                push_updated(&mut outcome.tracks, &mut outcome.report, *track, path);
            }
            Err(error) => outcome.report.failures.push(WriteFailure::new(
                *track,
                path,
                metamus_i18n::fill(t("ui.write.not-written-error"), &[("error", &(error))]),
            )),
        }
    }

    outcome
}

/// Откатить пачку действий в фоне. История ещё не тронута: модель обрежет её
/// только после того, как эта функция вернёт результат.
///
/// Идём от новых действий к старым и останавливаемся на первом неполном:
/// историю можно обрезать только с конца, и уже возвращённые файлы не должны
/// попасть в повторный откат. Остаток этого действия уходит в `remaining`.
pub fn restore_actions(actions: &[(String, HistoryAction)]) -> UndoOutcome {
    let mut outcome = UndoOutcome::default();

    for (position, (label, action)) in actions.iter().enumerate() {
        outcome.report.actions.push(label.clone());
        match action {
            HistoryAction::Write(undo) => {
                let mut left = Vec::new();
                for item in &undo.items {
                    match write_field(&item.path, item.field, item.previous.as_deref()) {
                        Ok(()) => {
                            outcome.report.restored += 1;
                            reread(
                                &mut outcome.tracks,
                                &mut outcome.report,
                                &item.path,
                                item.track,
                            );
                        }
                        Err(error) => {
                            outcome
                                .report
                                .errors
                                .push(format!("{}: {error}", item.path.display()));
                            left.push(item.clone());
                        }
                    }
                }
                if !left.is_empty() {
                    outcome.remaining =
                        Some((position, HistoryAction::Write(WriteUndo { items: left })));
                    break;
                }
            }
            HistoryAction::Cover(undo) => {
                let mut left = Vec::new();
                for item in &undo.items {
                    match write_cover(&item.path, item.previous.as_ref()) {
                        Ok(()) => {
                            outcome.report.restored += 1;
                            reread(
                                &mut outcome.tracks,
                                &mut outcome.report,
                                &item.path,
                                item.track,
                            );
                        }
                        Err(error) => {
                            outcome
                                .report
                                .errors
                                .push(format!("{}: {error}", item.path.display()));
                            left.push(item.clone());
                        }
                    }
                }
                if !left.is_empty() {
                    outcome.remaining =
                        Some((position, HistoryAction::Cover(CoverUndo { items: left })));
                    break;
                }
            }
            HistoryAction::Rename(items) => {
                let (restored, errors) = undo_renames(items);
                outcome.report.restored += restored.len();
                outcome.report.errors.extend(errors);
                for item in &restored {
                    reread(
                        &mut outcome.tracks,
                        &mut outcome.report,
                        &item.from,
                        item.track,
                    );
                }
                let left: Vec<RenameDone> = items
                    .iter()
                    .filter(|item| !restored.iter().any(|done| done.to == item.to))
                    .cloned()
                    .collect();
                if !left.is_empty() {
                    outcome.remaining = Some((position, HistoryAction::Rename(left)));
                    break;
                }
            }
        }
    }

    outcome
}

/// Повторить отменённое действие: пишем значения, сохранённые в журнале
/// рядом с прежними. Ошибки одного файла не мешают остальным.
pub fn redo_actions(label: &str, action: &HistoryAction) -> RedoOutcome {
    let mut outcome = RedoOutcome::default();
    outcome.report.actions.push(label.to_string());
    match action {
        HistoryAction::Write(undo) => {
            let mut left = Vec::new();
            for item in &undo.items {
                match write_field(&item.path, item.field, item.next.as_deref()) {
                    Ok(()) => {
                        outcome.report.restored += 1;
                        reread(
                            &mut outcome.tracks,
                            &mut outcome.report,
                            &item.path,
                            item.track,
                        );
                    }
                    Err(error) => {
                        outcome
                            .report
                            .errors
                            .push(format!("{}: {error}", item.path.display()));
                        left.push(item.clone());
                    }
                }
            }
            if !left.is_empty() {
                outcome.remaining = Some(HistoryAction::Write(WriteUndo { items: left }));
            }
        }
        HistoryAction::Cover(undo) => {
            let mut left = Vec::new();
            for item in &undo.items {
                match write_cover(&item.path, item.next.as_ref()) {
                    Ok(()) => {
                        outcome.report.restored += 1;
                        reread(
                            &mut outcome.tracks,
                            &mut outcome.report,
                            &item.path,
                            item.track,
                        );
                    }
                    Err(error) => {
                        outcome
                            .report
                            .errors
                            .push(format!("{}: {error}", item.path.display()));
                        left.push(item.clone());
                    }
                }
            }
            if !left.is_empty() {
                outcome.remaining = Some(HistoryAction::Cover(CoverUndo { items: left }));
            }
        }
        HistoryAction::Rename(items) => {
            let (redone, errors) = redo_renames(items);
            outcome.report.restored += redone.len();
            outcome.report.errors.extend(errors);
            for item in &redone {
                reread(
                    &mut outcome.tracks,
                    &mut outcome.report,
                    &item.to,
                    item.track,
                );
            }
            let left: Vec<RenameDone> = items
                .iter()
                .filter(|item| !redone.iter().any(|done| done.to == item.to))
                .cloned()
                .collect();
            if !left.is_empty() {
                outcome.remaining = Some(HistoryAction::Rename(left));
            }
        }
    }
    outcome
}

/// Перечитать трек после отката. Ошибка не отменяет сделанное, но попадает
/// в отчёт: иначе модель осталась бы с устаревшими данными.
fn reread(
    tracks: &mut Vec<Track>,
    report: &mut UndoReport,
    path: &std::path::Path,
    track: TrackId,
) {
    match read_track(path, track.get()) {
        Ok(track) => tracks.push(track),
        Err(error) => report.errors.push(format!("{}: {error}", path.display())),
    }
}

/// Перечитать трек после записи. Ошибка перечитывания не отменяет запись, но
/// попадает в отчёт: иначе пользователь не узнает, что модель устарела.
fn push_updated(
    tracks: &mut Vec<Track>,
    report: &mut BatchReport,
    track: TrackId,
    path: &std::path::Path,
) {
    match read_track(path, track.get()) {
        Ok(updated) => tracks.push(updated),
        Err(error) => report.failures.push(WriteFailure::new(
            track,
            path,
            metamus_i18n::fill(
                t("ui.write.written-but-not-re-read-error"),
                &[("error", &(error))],
            ),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::WriteUndo;
    use metamus_core::RenameDone;

    fn failure(track: u64, path: &str) -> WriteFailure {
        WriteFailure {
            track: TrackId::new(track),
            path: PathBuf::from(path),
            message: "ошибка".to_string(),
        }
    }

    #[test]
    fn batch_report_counts_and_lists_failed_tracks() {
        let report = BatchReport {
            written: 2,
            skipped: 1,
            failures: vec![failure(1, "/tmp/a.flac"), failure(2, "/tmp/b.mp3")],
        };
        assert_eq!(report.failed(), 2);
        assert_eq!(
            report.status(),
            "written 2, skipped 1, failed 2: a.flac, b.mp3"
        );
    }

    #[test]
    fn batch_report_has_no_failure_suffix_when_everything_written() {
        let report = BatchReport {
            written: 3,
            skipped: 0,
            failures: Vec::new(),
        };
        assert_eq!(report.status(), "written 3, skipped 0");
        assert_eq!(report.failed_tracks(3), "");
    }

    #[test]
    fn batch_keeps_going_after_a_bad_file() {
        let source = PathBuf::from("/tmp/rep/full.m4a");
        if !source.exists() {
            eprintln!("нет /tmp/rep/full.m4a — тест пачки пропущен");
            return;
        }
        let directory =
            std::env::temp_dir().join(format!("metamus-batch-write-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let good = directory.join("good.m4a");
        let bad = directory.join("missing.m4a");
        std::fs::copy(&source, &good).unwrap();

        let targets = vec![(TrackId::new(1), good.clone()), (TrackId::new(2), bad)];
        let outcome = write_tag_value(&targets, TagField::Mood, Some("Спокойное".into()));

        assert_eq!(outcome.report.written, 1);
        assert_eq!(outcome.report.failed(), 1);
        assert_eq!(outcome.items.len(), 1);
        assert!(outcome.report.status().contains("missing.m4a"));
        assert_eq!(
            read_field(&good, TagField::Mood).as_deref(),
            Some("Спокойное")
        );

        let _ = std::fs::remove_dir_all(&directory);
    }

    fn tiny_audio_files(name: &str) -> (std::path::PathBuf, Vec<std::path::PathBuf>) {
        let directory = std::env::temp_dir().join(format!("metamus-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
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

    #[test]
    fn empty_lyrics_value_clears_the_tag() {
        let (directory, targets) = tiny_audio_files("lyrics-clear");
        if targets.is_empty() {
            eprintln!("нет ffmpeg — проверка очистки текста пропущена");
            let _ = std::fs::remove_dir_all(&directory);
            return;
        }
        let old = "Первая строка\nВторая строка";
        let expected = targets.len();
        let mut checked = 0;
        for target in targets {
            write_field(&target, TagField::Lyrics, Some(old)).unwrap();
            assert_eq!(read_field(&target, TagField::Lyrics).as_deref(), Some(old));

            let track = TrackId::new(1);
            // Пустая правка приходит как `None` (очистка), но и старый
            // вызов с `Some("")` обязан стирать тег, а не пропускаться.
            for value in [None, Some(String::new())] {
                write_field(&target, TagField::Lyrics, Some(old)).unwrap();
                let outcome = write_tag_value(&[(track, target.clone())], TagField::Lyrics, value);

                assert_eq!(outcome.report.written, 1, "{target:?}");
                assert_eq!(outcome.report.failed(), 0, "{target:?}");
                assert_eq!(read_field(&target, TagField::Lyrics), None, "{target:?}");
                let updated = read_track(&target, 1).unwrap();
                assert_eq!(updated.lyrics, None, "{target:?}");
                assert_eq!(
                    outcome.items[0].previous.as_deref(),
                    Some(old),
                    "{target:?}"
                );
                assert_eq!(outcome.tracks[0].lyrics, None, "{target:?}");
            }
            checked += 1;
        }
        let _ = std::fs::remove_dir_all(&directory);
        assert_eq!(checked, expected);
    }

    #[test]
    fn found_lyrics_are_written_and_restored_from_history() {
        let (directory, targets) = tiny_audio_files("lyrics-autowrite");
        if targets.is_empty() {
            eprintln!("нет ffmpeg — проверка автозаписи текста пропущена");
            let _ = std::fs::remove_dir_all(&directory);
            return;
        }
        let old = "Старый текст";
        let found = "Найденный текст\nВторая строка";
        let expected = targets.len();
        let mut checked = 0;
        for target in targets {
            write_field(&target, TagField::Lyrics, Some(old)).unwrap();
            let track = TrackId::new(1);
            // Так же, как автозапись после поиска: тот же write_tag_value.
            let outcome = write_tag_value(
                &[(track, target.clone())],
                TagField::Lyrics,
                Some(found.to_string()),
            );

            assert_eq!(outcome.report.written, 1, "{target:?}");
            assert_eq!(
                read_field(&target, TagField::Lyrics).as_deref(),
                Some(found)
            );
            assert_eq!(outcome.tracks[0].lyrics.as_deref(), Some(found));
            assert_eq!(outcome.items[0].previous.as_deref(), Some(old));

            // Запись попадает в историю: откат возвращает прежний текст.
            let restored = restore_actions(&[(
                "Текст · автозапись".to_string(),
                HistoryAction::Write(WriteUndo {
                    items: outcome.items,
                }),
            )]);
            assert_eq!(restored.report.restored, 1, "{target:?}");
            assert_eq!(read_field(&target, TagField::Lyrics).as_deref(), Some(old));
            checked += 1;
        }
        let _ = std::fs::remove_dir_all(&directory);
        assert_eq!(checked, expected);
    }

    #[test]
    fn restore_reports_rename_errors() {
        let missing =
            std::env::temp_dir().join(format!("metamus-tag-write-missing-{}", std::process::id()));
        let items = vec![RenameDone {
            track: TrackId::new(1),
            from: missing.join("old.mp3"),
            to: missing.join("new.mp3"),
            created_dirs: Vec::new(),
        }];
        let outcome = restore_actions(&[(
            "Переименование · 1 шт.".to_string(),
            HistoryAction::Rename(items),
        )]);
        assert_eq!(
            outcome.report.actions,
            vec!["Переименование · 1 шт.".to_string()]
        );
        assert_eq!(outcome.report.restored, 0);
        assert!(!outcome.report.errors.is_empty());
    }

    #[test]
    fn batch_report_truncates_long_failure_list() {
        let report = BatchReport {
            written: 0,
            skipped: 0,
            failures: vec![
                failure(1, "/tmp/a.flac"),
                failure(2, "/tmp/b.flac"),
                failure(3, "/tmp/c.flac"),
                failure(4, "/tmp/d.flac"),
            ],
        };
        assert_eq!(report.failed_tracks(2), "a.flac, b.flac, …and 2 more");
    }
}
