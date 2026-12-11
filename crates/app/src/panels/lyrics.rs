//! Панель «Текст»: текст из тега, правка на месте, запись в файл.
//!
//! Поиск бывает одиночный и пакетный (выделено несколько треков). Найденный
//! текст пишется сразу — это осознанное исключение из правила «ничего не
//! применять автоматически» (см. `docs/DECISIONS.md`): запись идёт тем же
//! атомарным путём с журналом «было/стало». Список вариантов остаётся, чтобы
//! заменить текст другим вручную.

use gpui::{div, prelude::*, px, AnyElement, Context, ElementId, Entity, Render, Window};
use gpui_component::input::{Input, InputState};
use gpui_component::tooltip::Tooltip;
use gpui_component::{h_flex, v_flex, ActiveTheme, WindowExt};
use metamus_core::{format_duration, LyricsHit, TagField, TrackId};
use metamus_i18n::t;

use crate::model::{Library, ProcessStatus, WriteUndo};
use crate::panels::{ghost_button, primary_button, secondary_button, section_heading};
use crate::settings::{self, LyricsSource};
use crate::tag_write::{self, TagOutcome};
use crate::theme;

/// Ключ подписи фонового поиска в общей строке состояния.
const SEARCH_PROCESS_KEY: &str = "ui.lyrics.searching-process";
/// Поисковик для пакетной кнопки «Поиск в интернете».
const WEB_SEARCH_URL: &str = "https://duckduckgo.com/?q=";
/// Поиск текста на LRCLIB в браузере, когда сервисы не нашли его сами.
const LRCLIB_SEARCH_URL: &str = "https://lrclib.net/search?q=";

/// Найденные варианты и сервис, который их отдал. Первый вариант — ближайший
/// по длительности; его и пишем автоматически.
#[derive(Debug, Clone)]
struct FoundLyrics {
    hits: Vec<LyricsHit>,
    source: LyricsSource,
}

impl FoundLyrics {
    fn first(&self) -> Option<&LyricsHit> {
        self.hits.first()
    }
}

/// Строка пакетного поиска: трек и то, что удалось узнать и записать.
#[derive(Debug, Clone)]
struct BatchEntry {
    track: TrackId,
    title: String,
    artist: String,
    outcome: BatchOutcome,
    /// Итог авто-записи: `Ok` — текст в файле (в том числе «уже был»),
    /// `Err` — причина, по которой записать не вышло.
    written: Option<Result<String, String>>,
}

#[derive(Debug, Clone)]
enum BatchOutcome {
    Pending,
    Found(FoundLyrics),
    NotFound { detail: String },
    Failed { detail: String },
}

/// Состояние пакетного поиска: список треков и итог по ним.
#[derive(Debug, Clone)]
struct BatchSearch {
    entries: Vec<BatchEntry>,
    source: LyricsSource,
    finished: bool,
}

impl BatchSearch {
    fn found_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| matches!(&entry.outcome, BatchOutcome::Found(_)))
            .count()
    }

    fn not_found_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| matches!(&entry.outcome, BatchOutcome::NotFound { .. }))
            .count()
    }

    fn failed_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| matches!(&entry.outcome, BatchOutcome::Failed { .. }))
            .count()
    }

    /// Сколько найденных текстов реально оказалось в файлах.
    fn written_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| matches!(&entry.written, Some(Ok(_))))
            .count()
    }

    /// Тот же итог с заглавной буквы — для шапки списка в панели.
    fn header_summary(&self) -> String {
        let text = self.summary();
        let mut chars = text.chars();
        match chars.next() {
            Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
            None => text,
        }
    }

    /// Строка над списком: во время поиска прогресс живёт в статус-баре,
    /// здесь — только короткий итог.
    fn summary(&self) -> String {
        if !self.finished {
            return t("ui.lyrics.searching-for-lyrics").to_string();
        }
        search_summary(
            self.found_count(),
            self.not_found_count(),
            self.failed_count(),
            self.written_count(),
        )
    }
}

/// Неудачный одиночный поиск: что искали и, если открыт, поле нового запроса.
///
/// Вместо тупикового тоста панель показывает действия: повторить, искать по
/// другому запросу, открыть LRCLIB в браузере.
#[derive(Clone)]
struct MissingSearch {
    track: TrackId,
    artist: String,
    title: String,
    /// `None` — поиск ещё идёт; иначе текст, который видит пользователь.
    detail: Option<String>,
    /// Открытое поле «исполнитель — название».
    query: Option<Entity<InputState>>,
}

/// Снимок трека для фонового пакетного поиска.
struct BatchTarget {
    track: TrackId,
    title: String,
    query_title: String,
    artist: String,
    seconds: u32,
    path: Option<std::path::PathBuf>,
}

/// Найденные варианты одного трека, открытые вручную после автозаписи.
#[derive(Clone)]
struct SearchResults {
    track: TrackId,
    source: LyricsSource,
    hits: Vec<LyricsHit>,
    /// Какой вариант сейчас лежит в файле.
    written: Option<usize>,
    /// Чем закончилась последняя запись, если что-то пошло не так.
    note: Option<String>,
}

/// Панель текста песни.
pub struct LyricsPanel {
    model: Entity<Library>,
    editing: Option<Entity<InputState>>,
    /// К какому треку относится открытый редактор: при смене выделения
    /// редактор закрывается, чтобы не записать чужой текст.
    editing_track: Option<TrackId>,
    searching: bool,
    found_note: Option<String>,
    /// Пакетные результаты показываются вместо текста, пока пользователь
    /// не закроет список или не откроет найденный текст.
    batch: Option<BatchSearch>,
    /// Пакетный поиск живёт дольше одного кадра: старый фоновый цикл не
    /// должен дописывать результаты в новое состояние.
    batch_generation: u64,
    /// Одиночный поиск, который ничего не нашёл, и его варианты действий.
    missing: Option<MissingSearch>,
    /// Варианты найденного текста: первый записан, остальные можно выбрать.
    results: Option<SearchResults>,
}

impl LyricsPanel {
    pub fn new(model: Entity<Library>, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |this, _, cx| {
            let current = this.model.read(cx).selected_track().map(|track| track.id);
            if this.editing.is_some() && current != this.editing_track {
                this.editing = None;
                this.editing_track = None;
                this.found_note = None;
            }
            // Чужой поиск не должен показывать варианты для прежнего трека.
            if this
                .missing
                .as_ref()
                .is_some_and(|missing| Some(missing.track) != current)
            {
                this.missing = None;
            }
            if this
                .results
                .as_ref()
                .is_some_and(|results| Some(results.track) != current)
            {
                this.results = None;
            }
            cx.notify();
        })
        .detach();
        Self {
            model,
            editing: None,
            editing_track: None,
            searching: false,
            found_note: None,
            batch: None,
            batch_generation: 0,
            missing: None,
            results: None,
        }
    }

    fn open_editor(
        &mut self,
        track_id: TrackId,
        text: String,
        note: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = cx.new(|cx| {
            InputState::new(window, cx)
                .multi_line()
                .placeholder(t("ui.lyrics.paste-the-song-lyrics"))
                .default_value(text)
        });
        let focus_state = state.clone();
        // Input появляется только в следующем кадре; фокус ставим после
        // монтирования, иначе paste уходит в пустоту.
        window.defer(cx, move |window, cx| {
            focus_state.update(cx, |input, cx| input.focus(window, cx));
        });
        self.editing = Some(state);
        self.editing_track = Some(track_id);
        self.found_note = Some(note);
        cx.notify();
    }

    /// Закрыть редактор без записи. В просмотре снова виден текст из тега.
    fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        self.editing = None;
        self.editing_track = None;
        self.found_note = None;
        cx.notify();
    }

    /// Забыть пакетный список; фоновый цикл после этого остановится.
    fn drop_batch(&mut self, cx: &mut Context<Self>) {
        self.batch_generation = self.batch_generation.wrapping_add(1);
        self.batch = None;
        self.results = None;
        self.searching = false;
        self.clear_search_process(cx);
    }

    fn close_batch(&mut self, cx: &mut Context<Self>) {
        self.drop_batch(cx);
        cx.notify();
    }

    /// Показать пакетный поиск в общей строке состояния.
    fn set_search_process(&self, current: usize, total: usize, cx: &mut Context<Self>) {
        self.model.update(cx, |model, cx| {
            model.set_process(Some(search_progress(current, total)));
            cx.notify();
        });
    }

    /// Снять только свой процесс, не трогая чужую фоновую работу.
    fn clear_search_process(&self, cx: &mut Context<Self>) {
        self.model.update(cx, |model, cx| {
            // Язык могли переключить во время поиска: снимаем ярлык на любом.
            for lang in metamus_i18n::Lang::ALL {
                model.clear_process(metamus_i18n::text(lang, SEARCH_PROCESS_KEY));
            }
            cx.notify();
        });
    }

    /// Открыть редактор с текущим текстом тега. Пустой тег — нормальный
    /// случай: пользователь вставит свой текст и запишет его.
    fn edit_tag(&mut self, track_id: TrackId, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_batch(cx);
        self.missing = None;
        self.results = None;
        let Some(track) = self.model.read(cx).track(track_id).cloned() else {
            return;
        };
        let text = track.lyrics.clone().unwrap_or_default();
        self.open_editor(
            track_id,
            text,
            t("ui.lyrics.edit-tag").to_string(),
            window,
            cx,
        );
    }

    /// «Поиск»: один трек — запись найденного, несколько — пакетный поиск
    /// со списком результатов.
    fn search_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.searching {
            return;
        }
        let targets: Vec<BatchTarget> = self
            .model
            .read(cx)
            .selected_tracks()
            .map(|track| {
                let title = track.title.trim().to_string();
                let display = if title.is_empty() {
                    track
                        .file
                        .as_ref()
                        .map(|file| file.file_name().to_string())
                        .unwrap_or_else(|| t("ui.lyrics.untitled").to_string())
                } else {
                    title.clone()
                };
                BatchTarget {
                    track: track.id,
                    title: display,
                    query_title: title,
                    artist: track.artist.clone(),
                    seconds: track.duration_secs,
                    path: track
                        .file
                        .as_ref()
                        .map(|file| std::path::PathBuf::from(&file.path)),
                }
            })
            .collect();

        match targets.len() {
            0 => {}
            1 => self.search_single(targets[0].track, window, cx),
            _ => self.search_batch(targets, window, cx),
        }
    }

    /// Одиночный поиск: источник выбирается в настройках, найденный текст
    /// сразу записывается в файл.
    fn search_single(&mut self, track_id: TrackId, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_batch(cx);
        let Some(track) = self.model.read(cx).track(track_id).cloned() else {
            return;
        };
        let artist = track.artist.clone();
        let title = track.title.clone();
        self.start_search(track_id, artist, title, window, cx);
    }

    /// Одиночный поиск по явному запросу: из тегов или из поля «другой запрос».
    ///
    /// Найденный текст сразу пишется в файл (осознанное исключение из правила
    /// «ничего автоматом»); если вариантов несколько, первый записан, а список
    /// остаётся, чтобы заменить его другим вручную.
    fn start_search(
        &mut self,
        track_id: TrackId,
        artist: String,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.searching {
            return;
        }
        if self.model.read(cx).track(track_id).is_none() {
            return;
        }
        if title.trim().is_empty() {
            window.push_notification(t("ui.lyrics.title-is-empty-nothing-to-search"), cx);
            return;
        }

        let seconds = self
            .model
            .read(cx)
            .track(track_id)
            .map(|track| track.duration_secs)
            .unwrap_or_default();
        let path = self.model.read(cx).track_path(track_id);
        let source = settings::lyrics_source();
        self.searching = true;
        self.found_note = None;
        self.results = None;
        self.missing = Some(MissingSearch {
            track: track_id,
            artist: artist.clone(),
            title: title.clone(),
            detail: None,
            query: None,
        });
        // Одиночный поиск без счётчика: в статусе просто «ищу текст…».
        self.set_search_process(0, 0, cx);
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { search_in_source(source, &title, &artist, seconds) })
                .await;

            // Нашли — сразу пишем первый вариант тем же атомарным путём, что
            // и ручная запись, чтобы работали журнал и отмена.
            let mut write_outcome = None;
            let mut write_error = None;
            if let (Ok(Some(found)), Some(path)) = (&result, path.clone()) {
                if let Some(hit) = auto_write_hit(found) {
                    let started = this
                        .update_in(cx, |this, _, cx| this.begin_auto_write(cx))
                        .unwrap_or(false);
                    if started {
                        let targets = vec![(track_id, path)];
                        let text = hit.lyrics.clone();
                        write_outcome = Some(
                            cx.background_executor()
                                .spawn(async move {
                                    tag_write::write_tag_value(
                                        &targets,
                                        TagField::Lyrics,
                                        Some(text),
                                    )
                                })
                                .await,
                        );
                    } else {
                        write_error =
                            Some(t("ui.lyrics.not-written-another-write-is-in").to_string());
                    }
                } else {
                    write_error = Some(t("ui.lyrics.not-written-empty-lyrics").to_string());
                }
            } else if matches!(&result, Ok(Some(_))) {
                write_error = Some(t("ui.lyrics.not-written-the-track-has-no").to_string());
            }

            this.update_in(cx, move |this, window, cx| {
                this.searching = false;
                this.clear_search_process(cx);
                match result {
                    Ok(Some(found)) => {
                        this.missing = None;
                        let (written, note) = match write_outcome {
                            Some(outcome) => {
                                let (failed, detail) = this.apply_write(outcome, cx);
                                if failed > 0 {
                                    window.push_notification(
                                        metamus_i18n::fill(
                                            t("ui.lyrics.could-not-write-lyrics-detail"),
                                            &[("detail", &(detail))],
                                        ),
                                        cx,
                                    );
                                    (false, Some(detail))
                                } else {
                                    (true, None)
                                }
                            }
                            None => (false, write_error),
                        };
                        let summary = single_summary(&found, written);
                        this.model.update(cx, |model, cx| {
                            model.finish_write(Some(summary));
                            cx.notify();
                        });
                        // Чужому треку варианты не показываем: выделение могли
                        // сменить, пока шёл поиск (запись при этом уже сделана).
                        if this.model.read(cx).selected_track().map(|track| track.id)
                            == Some(track_id)
                        {
                            if found.hits.len() > 1 {
                                this.results = Some(SearchResults {
                                    track: track_id,
                                    source: found.source,
                                    hits: found.hits,
                                    written: written.then_some(0),
                                    note: note.clone(),
                                });
                            } else if written {
                                this.found_note = Some(metamus_i18n::fill(
                                    t("ui.lyrics.written"),
                                    &[("0", &(format_note(&found)))],
                                ));
                            } else {
                                this.found_note = note;
                            }
                        }
                        cx.notify();
                    }
                    Ok(None) => {
                        this.set_missing_detail(Some(missing_detail(source)));
                        this.model.update(cx, |model, cx| {
                            model.finish_write(Some(t("common.no-lyrics-found").to_string()));
                            cx.notify();
                        });
                        cx.notify();
                    }
                    Err(error) => {
                        this.set_missing_detail(Some(metamus_i18n::fill(
                            t("ui.lyrics.lyrics-search-error"),
                            &[("error", &(error))],
                        )));
                        this.model.update(cx, |model, cx| {
                            model.finish_write(Some(
                                t("ui.lyrics.no-lyrics-found-search-error").to_string(),
                            ));
                            cx.notify();
                        });
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Показать/обновить причину неудачи в панели вариантов.
    fn set_missing_detail(&mut self, detail: Option<String>) {
        if let Some(missing) = self.missing.as_mut() {
            missing.detail = detail;
        }
    }

    /// Открыть поле «исполнитель — название» с предзаполнением из тегов.
    fn open_requery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(missing) = self.missing.as_ref() else {
            return;
        };
        let text = query_text(&missing.artist, &missing.title);
        let state = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t("ui.lyrics.artist-title"))
                .default_value(text)
        });
        let focus_state = state.clone();
        window.defer(cx, move |window, cx| {
            focus_state.update(cx, |input, cx| input.focus(window, cx));
        });
        if let Some(missing) = self.missing.as_mut() {
            missing.query = Some(state);
        }
        cx.notify();
    }

    fn cancel_requery(&mut self, cx: &mut Context<Self>) {
        if let Some(missing) = self.missing.as_mut() {
            missing.query = None;
        }
        cx.notify();
    }

    /// Взять запрос из поля и искать заново — уже по другим словам.
    fn submit_requery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(missing) = self.missing.as_ref() else {
            return;
        };
        let Some(query) = missing.query.clone() else {
            return;
        };
        let text = query.read(cx).value().to_string();
        let (artist, title) = parse_query(&text);
        let track = missing.track;
        if let Some(missing) = self.missing.as_mut() {
            missing.query = None;
        }
        self.start_search(track, artist, title, window, cx);
    }

    /// Пакетный поиск: треки идут по очереди. Прогресс — в общей строке
    /// состояния, найденный текст каждого трека пишется сразу, в конце —
    /// итог «текст найден: N, не найден: M · записано K».
    fn search_batch(
        &mut self,
        targets: Vec<BatchTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if targets.len() < 2 {
            return;
        }
        let source = settings::lyrics_source();
        let entries = targets
            .iter()
            .map(|target| BatchEntry {
                track: target.track,
                title: target.title.clone(),
                artist: target.artist.clone(),
                outcome: BatchOutcome::Pending,
                written: None,
            })
            .collect();

        self.editing = None;
        self.editing_track = None;
        self.found_note = None;
        self.missing = None;
        self.results = None;
        self.searching = true;
        self.batch_generation = self.batch_generation.wrapping_add(1);
        let generation = self.batch_generation;
        self.batch = Some(BatchSearch {
            entries,
            source,
            finished: false,
        });
        self.set_search_process(1, targets.len(), cx);
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let total = targets.len();
            for (index, target) in targets.into_iter().enumerate() {
                let track = target.track;
                let path = target.path.clone();
                let active = this
                    .update_in(cx, move |this, _, cx| {
                        if this.batch_generation != generation {
                            return false;
                        }
                        this.set_search_process(index + 1, total, cx);
                        true
                    })
                    .unwrap_or(false);
                if !active {
                    break;
                }

                let outcome = if target.query_title.trim().is_empty() {
                    BatchOutcome::NotFound {
                        detail: t("ui.lyrics.the-track-has-no-title-nothing").to_string(),
                    }
                } else {
                    let title = target.query_title;
                    let artist = target.artist;
                    let seconds = target.seconds;
                    let result = cx
                        .background_executor()
                        .spawn(async move { search_in_source(source, &title, &artist, seconds) })
                        .await;
                    match result {
                        Ok(Some(found)) => BatchOutcome::Found(found),
                        Ok(None) => BatchOutcome::NotFound {
                            detail: missing_detail(source),
                        },
                        Err(error) => BatchOutcome::Failed { detail: error },
                    }
                };

                // Список закрыли, пока шёл поиск, — не пишем и выходим.
                let still_running = this
                    .update_in(cx, |this, _, _| this.batch_generation == generation)
                    .unwrap_or(false);
                if !still_running {
                    break;
                }

                // Нашли — сразу пишем первый вариант тем же путём, что и
                // ручная запись (атомарно, с журналом «было/стало»).
                let mut write_outcome = None;
                let mut write_note = None;
                if let BatchOutcome::Found(found) = &outcome {
                    if let Some(hit) = auto_write_hit(found) {
                        match path {
                            Some(path) => {
                                let started = this
                                    .update_in(cx, |this, _, cx| this.begin_auto_write(cx))
                                    .unwrap_or(false);
                                if started {
                                    let text = hit.lyrics.clone();
                                    let targets = vec![(track, path)];
                                    write_outcome = Some(
                                        cx.background_executor()
                                            .spawn(async move {
                                                tag_write::write_tag_value(
                                                    &targets,
                                                    TagField::Lyrics,
                                                    Some(text),
                                                )
                                            })
                                            .await,
                                    );
                                } else {
                                    write_note = Some(
                                        t("ui.lyrics.not-written-another-write-is-in").to_string(),
                                    );
                                }
                            }
                            None => {
                                write_note =
                                    Some(t("ui.lyrics.not-written-the-track-has-no").to_string())
                            }
                        }
                    }
                }

                let keep_going = this
                    .update_in(cx, move |this, _, cx| {
                        if this.batch_generation != generation {
                            return false;
                        }
                        let mut entry_written: Option<Result<String, String>> = write_note.map(Err);
                        if let Some(outcome) = write_outcome {
                            let (failed, detail) = this.apply_write(outcome, cx);
                            entry_written = Some(if failed > 0 { Err(detail) } else { Ok(detail) });
                        }
                        let finished = {
                            let Some(batch) = this.batch.as_mut() else {
                                return false;
                            };
                            if let Some(entry) = batch.entries.get_mut(index) {
                                entry.outcome = outcome;
                                entry.written = entry_written;
                            }
                            if index + 1 >= total {
                                batch.finished = true;
                            }
                            batch.finished
                        };
                        if finished {
                            this.searching = false;
                            this.clear_search_process(cx);
                            let summary = this
                                .batch
                                .as_ref()
                                .map(BatchSearch::summary)
                                .unwrap_or_default();
                            this.model.update(cx, |model, cx| {
                                model.finish_write(Some(summary));
                                cx.notify();
                            });
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    /// Открыть браузер с поиском текста, если сервисы не нашли его.
    fn open_web_search(
        &self,
        artist: &str,
        title: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let url = web_search_url(artist, title);
        if let Err(error) = std::process::Command::new("open").arg(&url).spawn() {
            window.push_notification(
                metamus_i18n::fill(
                    t("ui.lyrics.could-not-open-the-browser-error"),
                    &[("error", &(error))],
                ),
                cx,
            );
        }
    }

    /// Открыть поиск LRCLIB в браузере по тому же запросу.
    fn open_lrclib(&self, artist: &str, title: &str, window: &mut Window, cx: &mut Context<Self>) {
        let url = lrclib_search_url(artist, title);
        if let Err(error) = std::process::Command::new("open").arg(&url).spawn() {
            window.push_notification(
                metamus_i18n::fill(
                    t("ui.lyrics.could-not-open-the-browser-error"),
                    &[("error", &(error))],
                ),
                cx,
            );
        }
    }

    /// Показать найденные варианты трека; `written` — записан ли первый.
    fn open_results(
        &mut self,
        track: TrackId,
        found: FoundLyrics,
        written: bool,
        cx: &mut Context<Self>,
    ) {
        self.results = Some(SearchResults {
            track,
            source: found.source,
            hits: found.hits,
            written: written.then_some(0),
            note: None,
        });
        cx.notify();
    }

    /// Открыть найденный в пакете текст; трек мог исчезнуть из списка.
    fn open_found(
        &mut self,
        track_id: TrackId,
        lyrics: String,
        note: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.model.read(cx).track(track_id).is_none() {
            window.push_notification(t("ui.lyrics.this-track-is-no-longer-in"), cx);
            return;
        }
        self.open_editor(track_id, lyrics, note, window, cx);
    }

    fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.read(cx).is_writing() {
            return;
        }
        let Some(track_id) = self.editing_track else {
            return;
        };
        let Some(input) = self.editing.clone() else {
            return;
        };
        let value = input.read(cx).value().to_string();
        // Пустой редактор — это не «нет изменений», а явная очистка тега.
        let next = lyrics_write_value(&value);
        let current = self
            .model
            .read(cx)
            .track(track_id)
            .and_then(|track| track.lyrics.clone());
        if next.as_deref().unwrap_or_default().trim()
            == current.as_deref().unwrap_or_default().trim()
        {
            // Ничего не поменяли — файл не трогаем, редактор просто закрываем.
            self.cancel_edit(cx);
            return;
        }
        let Some(path) = self.model.read(cx).track_path(track_id) else {
            return;
        };
        let started = self.model.update(cx, |model, cx| {
            let started = model.begin_write(t("common.saving"));
            if started {
                cx.notify();
            }
            started
        });
        if !started {
            return;
        }

        let targets = vec![(track_id, path)];
        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { tag_write::write_tag_value(&targets, TagField::Lyrics, next) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.finish_write(outcome, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Начать фоновую запись текста; `false` — уже идёт другая.
    fn begin_auto_write(&mut self, cx: &mut Context<Self>) -> bool {
        self.model.update(cx, |model, cx| {
            let started = model.begin_write(t("ui.lyrics.writing-lyrics"));
            if started {
                cx.notify();
            }
            started
        })
    }

    /// Применить результат записи: перечитать треки, записать историю
    /// «было/стало» и снять флаг записи. Возвращает число ошибок и итог.
    fn apply_write(&mut self, outcome: TagOutcome, cx: &mut Context<Self>) -> (usize, String) {
        let message = outcome.report.message();
        let detail = message.render();
        let failed = outcome.report.failed();
        self.model.update(cx, |model, cx| {
            for track in outcome.tracks {
                model.replace_track(track);
            }
            if !outcome.items.is_empty() {
                model.record_write_with_detail(
                    WriteUndo {
                        items: outcome.items,
                    },
                    Some(message.clone()),
                );
            }
            model.finish_write(Some(detail.clone()));
            cx.notify();
        });
        (failed, detail)
    }

    /// Закрыть редактор и обновить модель после фоновой записи текста.
    fn finish_write(&mut self, outcome: TagOutcome, window: &mut Window, cx: &mut Context<Self>) {
        let (failed, detail) = self.apply_write(outcome, cx);
        if failed > 0 {
            window.push_notification(
                metamus_i18n::fill(
                    t("ui.lyrics.could-not-write-lyrics-detail"),
                    &[("detail", &(detail))],
                ),
                cx,
            );
        } else {
            self.editing = None;
            self.editing_track = None;
            self.found_note = None;
        }
        cx.notify();
    }

    /// Записать другой найденный вариант поверх текущего — вручную, по кнопке.
    fn write_variant(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.read(cx).is_writing() {
            return;
        }
        let Some(results) = self.results.as_ref() else {
            return;
        };
        let Some(hit) = results.hits.get(index).cloned() else {
            return;
        };
        let track = results.track;
        let Some(path) = self.model.read(cx).track_path(track) else {
            return;
        };
        if !self.begin_auto_write(cx) {
            return;
        }
        let targets = vec![(track, path)];
        let text = hit.lyrics;
        cx.spawn_in(window, async move |this, cx| {
            let outcome =
                cx.background_executor()
                    .spawn(async move {
                        tag_write::write_tag_value(&targets, TagField::Lyrics, Some(text))
                    })
                    .await;
            this.update_in(cx, |this, window, cx| {
                let (failed, detail) = this.apply_write(outcome, cx);
                if let Some(results) = this.results.as_mut() {
                    if failed > 0 {
                        results.note = Some(detail.clone());
                    } else {
                        results.written = Some(index);
                        results.note = None;
                    }
                }
                if failed > 0 {
                    window.push_notification(
                        metamus_i18n::fill(
                            t("ui.lyrics.could-not-write-lyrics-detail"),
                            &[("detail", &(detail))],
                        ),
                        cx,
                    );
                } else {
                    let summary = this
                        .results
                        .as_ref()
                        .and_then(|results| results.hits.get(index))
                        .map(|hit| {
                            metamus_i18n::fill(
                                t("ui.lyrics.lyrics-replaced"),
                                &[("0", &(hit.track)), ("1", &(hit.artist))],
                            )
                        })
                        .unwrap_or_else(|| t("ui.lyrics.lyrics-replaced-2").to_string());
                    this.model.update(cx, |model, cx| {
                        model.finish_write(Some(summary));
                        cx.notify();
                    });
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn close_results(&mut self, cx: &mut Context<Self>) {
        self.results = None;
        self.found_note = None;
        cx.notify();
    }

    /// Пакетный вид: итог, строки треков и действия по найденному.
    fn batch_view(
        &self,
        batch: &BatchSearch,
        theme: &gpui_component::Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let title = batch.header_summary();
        let header = h_flex()
            .w_full()
            .flex_none()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(12.))
                    .text_color(theme.foreground)
                    .child(title),
            )
            .child(ghost_button(
                "lyrics-batch-close",
                t("ui.lyrics.close"),
                true,
                cx.listener(|this, _, _, cx| this.close_batch(cx)),
                cx,
            ));

        let mut rows = v_flex().w_full().gap(px(2.));
        for (index, entry) in batch.entries.iter().enumerate() {
            let found = match &entry.outcome {
                BatchOutcome::Found(found) => Some(found),
                _ => None,
            };
            let source = found.map_or(batch.source.label(), |found| found.source.label());
            let subtitle = if entry.artist.trim().is_empty() {
                source.to_string()
            } else {
                format!("{} · {}", entry.artist, source)
            };
            let (status, status_color) = match (&entry.outcome, &entry.written) {
                (BatchOutcome::Pending, _) => (t("ui.lyrics.searching"), theme.muted_foreground),
                (BatchOutcome::Found(_), Some(Ok(_))) => (t("ui.lyrics.written-2"), theme.green),
                (BatchOutcome::Found(_), Some(Err(_))) => {
                    (t("ui.lyrics.not-written"), theme.warning)
                }
                (BatchOutcome::Found(_), None) => (t("ui.lyrics.found"), theme.green),
                (BatchOutcome::NotFound { .. }, _) => (t("ui.lyrics.not-found"), theme.yellow),
                (BatchOutcome::Failed { .. }, _) => (t("ui.lyrics.error"), theme.danger),
            };
            let detail = match (&entry.outcome, &entry.written) {
                (BatchOutcome::Pending, _) => t("ui.lyrics.search-in-progress").to_string(),
                (BatchOutcome::Found(found), Some(Ok(note))) => {
                    format!("{} · {note}", format_note(found))
                }
                (BatchOutcome::Found(found), Some(Err(reason))) => {
                    format!("{} · {reason}", format_note(found))
                }
                (BatchOutcome::Found(found), None) => format_note(found),
                (BatchOutcome::NotFound { detail }, _) => {
                    format!("{detail} {}", source_hint(batch.source))
                }
                (BatchOutcome::Failed { detail }, _) => detail.clone(),
            };
            let tip = format!("{}\n{detail}", entry.title);

            let action: Option<AnyElement> = match &entry.outcome {
                BatchOutcome::Found(found) => {
                    let track = entry.track;
                    if found.hits.len() > 1 {
                        let found = found.clone();
                        let written = matches!(entry.written, Some(Ok(_)));
                        Some(
                            secondary_button(
                                ElementId::named_usize("lyrics-batch-variants", index),
                                metamus_i18n::fill(
                                    t("ui.lyrics.options"),
                                    &[("0", &(found.hits.len()))],
                                ),
                                true,
                                cx.listener(move |this, _, _, cx| {
                                    this.open_results(track, found.clone(), written, cx);
                                }),
                                cx,
                            )
                            .tooltip(t("ui.lyrics.write-another-found-option"))
                            .into_any_element(),
                        )
                    } else {
                        let lyrics = found
                            .first()
                            .map(|hit| hit.lyrics.clone())
                            .unwrap_or_default();
                        let note = format_note(found);
                        Some(
                            secondary_button(
                                ElementId::named_usize("lyrics-batch-open", index),
                                t("ui.lyrics.open"),
                                true,
                                cx.listener(move |this, _, window, cx| {
                                    this.open_found(
                                        track,
                                        lyrics.clone(),
                                        note.clone(),
                                        window,
                                        cx,
                                    );
                                }),
                                cx,
                            )
                            .tooltip(t("ui.lyrics.open-lyrics-in-the-editor"))
                            .into_any_element(),
                        )
                    }
                }
                BatchOutcome::Pending => None,
                BatchOutcome::NotFound { .. } | BatchOutcome::Failed { .. } => {
                    let artist = entry.artist.clone();
                    let title = entry.title.clone();
                    Some(
                        ghost_button(
                            ElementId::named_usize("lyrics-batch-web", index),
                            t("ui.lyrics.search-the-web"),
                            true,
                            cx.listener(move |this, _, window, cx| {
                                this.open_web_search(&artist, &title, window, cx);
                            }),
                            cx,
                        )
                        .tooltip(t("ui.lyrics.find-lyrics-in-the-browser"))
                        .into_any_element(),
                    )
                }
            };

            let row = v_flex()
                .id(ElementId::named_usize("lyrics-batch-row", index))
                .w_full()
                .gap(px(2.))
                .p(px(6.))
                .rounded(px(4.))
                .hover(|style| style.bg(theme.list_hover))
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .id(ElementId::named_usize("lyrics-batch-title", index))
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(11.))
                                .text_color(theme.foreground)
                                .tooltip({
                                    let full = entry.title.clone();
                                    move |window, cx| Tooltip::new(full.clone()).build(window, cx)
                                })
                                .child(shorten(&entry.title, 40)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(10.5))
                                .text_color(status_color)
                                .child(status),
                        ),
                )
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .id(ElementId::named_usize("lyrics-batch-meta", index))
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(10.5))
                                .text_color(theme.muted_foreground)
                                .tooltip(move |window, cx| {
                                    Tooltip::new(tip.clone()).build(window, cx)
                                })
                                .child(shorten(&subtitle, 44)),
                        )
                        .when_some(action, |line, action| {
                            line.child(div().flex_none().child(action))
                        }),
                );
            rows = rows.child(row);
        }

        let mut body = v_flex()
            .w_full()
            .flex_1()
            .min_h_0()
            .gap_2()
            .child(header)
            .child(
                div()
                    .id("lyrics-batch-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .child(rows),
            );
        if batch.finished && batch.found_count() > 0 {
            body = body.child(
                div()
                    .flex_none()
                    .text_size(px(10.5))
                    .line_height(px(15.))
                    .text_color(theme.muted_foreground)
                    .child(t("ui.lyrics.lyrics-were-written-automatically-options")),
            );
        }
        body.into_any_element()
    }

    /// Варианты найденного текста: первый записан, остальные — на замену.
    fn results_view(
        &self,
        results: &SearchResults,
        theme: &gpui_component::Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = if results.written.is_some() {
            t("ui.lyrics.the-first-one-was-written-to")
        } else {
            t("ui.lyrics.could-not-write")
        };
        let title = metamus_i18n::fill(
            t("ui.lyrics.options-found-state"),
            &[
                ("0", &(results.hits.len())),
                ("1", &(results.source.label())),
                ("state", &(state)),
            ],
        );
        let header = h_flex()
            .w_full()
            .flex_none()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(12.))
                    .text_color(theme.foreground)
                    .child(title),
            )
            .child(ghost_button(
                "lyrics-results-close",
                t("ui.lyrics.close"),
                true,
                cx.listener(|this, _, _, cx| this.close_results(cx)),
                cx,
            ));

        let mut rows = v_flex().w_full().gap(px(2.));
        for (index, hit) in results.hits.iter().enumerate() {
            let written = results.written == Some(index);
            let mut meta = format!("{} · {}", hit.track, hit.artist);
            if !hit.album.is_empty() {
                meta.push_str(&format!(" · {}", hit.album));
            }
            if hit.duration_secs > 0 {
                meta.push_str(&format!(" · {}", format_duration(hit.duration_secs)));
            }
            let preview = hit.lyrics.lines().next().unwrap_or_default().to_string();
            let tip = format!("{meta}\n{preview}");
            let action: AnyElement = if written {
                div()
                    .flex_none()
                    .text_size(px(10.5))
                    .text_color(theme.green)
                    .child(t("ui.lyrics.written-3"))
                    .into_any_element()
            } else {
                secondary_button(
                    ElementId::named_usize("lyrics-variant-write", index),
                    t("ui.lyrics.write"),
                    true,
                    cx.listener(move |this, _, window, cx| {
                        this.write_variant(index, window, cx);
                    }),
                    cx,
                )
                .tooltip(t("ui.lyrics.replace-the-tag-lyrics-with-this"))
                .into_any_element()
            };

            let row = v_flex()
                .id(ElementId::named_usize("lyrics-results-row", index))
                .w_full()
                .gap(px(2.))
                .p(px(6.))
                .rounded(px(4.))
                .hover(|style| style.bg(theme.list_hover))
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .id(ElementId::named_usize("lyrics-results-title", index))
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(11.))
                                .text_color(theme.foreground)
                                .tooltip(move |window, cx| {
                                    Tooltip::new(tip.clone()).build(window, cx)
                                })
                                .child(shorten(&meta, 56)),
                        )
                        .child(div().flex_none().child(action)),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(10.5))
                        .text_color(theme.muted_foreground)
                        .child(shorten(&preview, 56)),
                );
            rows = rows.child(row);
        }

        let note = results
            .note
            .clone()
            .unwrap_or_else(|| t("ui.lyrics.choose-an-option-it-will-replace").to_string());
        v_flex()
            .w_full()
            .flex_1()
            .min_h_0()
            .gap_2()
            .child(header)
            .child(
                div()
                    .id("lyrics-results-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .child(rows),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(10.5))
                    .line_height(px(15.))
                    .text_color(theme.muted_foreground)
                    .child(note),
            )
            .into_any_element()
    }

    /// «Ничего не найдено» — не тупик, а три варианта продолжить поиск.
    fn missing_view(
        &self,
        missing: &MissingSearch,
        theme: &gpui_component::Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let searching = missing.detail.is_none() && self.searching;
        let detail = missing
            .detail
            .clone()
            .unwrap_or_else(|| t("ui.lyrics.searching-for-lyrics").to_string());
        let hint = source_hint(settings::lyrics_source());

        let mut panel = v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .items_center()
            .justify_center()
            .gap_2()
            .child(
                div()
                    .w_full()
                    .max_w(px(360.))
                    .text_center()
                    .text_size(px(12.))
                    .text_color(if searching {
                        theme.muted_foreground
                    } else {
                        theme.foreground
                    })
                    .child(detail),
            );
        if !searching {
            panel = panel.child(
                div()
                    .w_full()
                    .max_w(px(360.))
                    .text_center()
                    .text_size(px(10.5))
                    .line_height(px(15.))
                    .text_color(theme.muted_foreground)
                    .child(hint),
            );
        }

        if let Some(state) = missing.query.as_ref() {
            let query_row = h_flex()
                .w_full()
                .max_w(px(360.))
                .items_center()
                .justify_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(state).w_full().h(px(28.))),
                )
                .child(secondary_button(
                    "lyrics-query-cancel",
                    t("common.cancel"),
                    true,
                    cx.listener(|this, _, _, cx| this.cancel_requery(cx)),
                    cx,
                ))
                .child(primary_button(
                    "lyrics-query-run",
                    t("common.find"),
                    !searching,
                    cx.listener(|this, _, window, cx| this.submit_requery(window, cx)),
                    cx,
                ));
            panel = panel.child(
                div()
                    .w_full()
                    .max_w(px(360.))
                    .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                        if event.keystroke.key == "enter" {
                            this.submit_requery(window, cx);
                        }
                    }))
                    .child(query_row),
            );
        }

        if !searching {
            let mut actions = h_flex().flex_none().items_center().gap_2();
            for action in missing_actions() {
                let button = match action {
                    MissingAction::Retry => secondary_button(
                        "lyrics-missing-retry",
                        t("ui.lyrics.search-again"),
                        true,
                        cx.listener(|this, _, window, cx| {
                            let Some(missing) = this.missing.clone() else {
                                return;
                            };
                            this.start_search(
                                missing.track,
                                missing.artist.clone(),
                                missing.title.clone(),
                                window,
                                cx,
                            );
                        }),
                        cx,
                    ),
                    MissingAction::Browser => ghost_button(
                        "lyrics-missing-browser",
                        t("ui.lyrics.open-in-browser"),
                        true,
                        cx.listener(|this, _, window, cx| {
                            let Some(missing) = this.missing.clone() else {
                                return;
                            };
                            this.open_lrclib(&missing.artist, &missing.title, window, cx);
                        }),
                        cx,
                    )
                    .tooltip(t("ui.lyrics.search-on-lrclib-net")),
                    MissingAction::NewQuery => primary_button(
                        "lyrics-missing-query",
                        t("ui.lyrics.search-with-a-different-query"),
                        missing.query.is_none(),
                        cx.listener(|this, _, window, cx| this.open_requery(window, cx)),
                        cx,
                    )
                    .tooltip(t("ui.lyrics.the-artist-title-field-prefilled-from")),
                };
                actions = actions.child(button);
            }
            panel = panel.child(actions);
        }

        panel.into_any_element()
    }
}

impl Render for LyricsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let track = self.model.read(cx).selected_track().cloned();
        let selected_count = self.model.read(cx).selected_tracks().count();
        let lyrics = track
            .as_ref()
            .and_then(|track| track.lyrics.clone())
            .filter(|text| !text.trim().is_empty());
        let track_id = track.as_ref().map(|track| track.id);
        let editing = self.editing.clone();
        let searching = self.searching;
        let editing_mode = editing.is_some();
        let source = settings::lyrics_source();
        let note = self
            .found_note
            .clone()
            .filter(|note| !note.trim().is_empty());
        let actions = panel_actions(editing_mode, searching, lyrics.is_some());

        let search_tip = if selected_count > 1 {
            metamus_i18n::fill(
                t("ui.lyrics.find-and-write-lyrics-for-the"),
                &[("selected_count", &(selected_count))],
            )
        } else {
            metamus_i18n::fill(
                t("ui.lyrics.find-and-write-lyrics"),
                &[("0", &(source_in_phrase(source)))],
            )
        };

        let header_row = track_id.map(|_| {
            h_flex()
                .w_full()
                .flex_none()
                .h(px(28.))
                .mb(px(8.))
                .items_center()
                .child(section_heading(t("ui.lyrics.song-lyrics"), &theme))
        });

        let body = match editing {
            Some(state) => div()
                .flex_1()
                .min_h_0()
                .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        this.cancel_edit(cx);
                    }
                }))
                .child(
                    Input::new(&state)
                        .appearance(false)
                        .bordered(false)
                        .h_full(),
                )
                .into_any_element(),
            None => match self
                .results
                .as_ref()
                .filter(|results| Some(results.track) == track_id)
            {
                Some(results) => self.results_view(results, &theme, cx),
                None => match self.batch.as_ref() {
                    Some(batch) => self.batch_view(batch, &theme, cx),
                    None => match self
                        .missing
                        .as_ref()
                        .filter(|missing| Some(missing.track) == track_id)
                    {
                        Some(missing) => self.missing_view(missing, &theme, cx),
                        None => match lyrics {
                            Some(text) => div()
                                .id("lyrics-scroll")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .cursor_pointer()
                                .tooltip(|window, cx| {
                                    Tooltip::new(t("ui.lyrics.click-to-edit-the-lyrics"))
                                        .build(window, cx)
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if let Some(track_id) = track_id {
                                        this.edit_tag(track_id, window, cx);
                                    }
                                }))
                                .child(
                                    div()
                                        .pb(px(8.))
                                        .text_size(px(12.))
                                        .line_height(px(18.))
                                        .text_color(theme.foreground.opacity(0.92))
                                        .child(text),
                                )
                                .into_any_element(),
                            None => v_flex()
                                .flex_1()
                                .min_h_0()
                                .items_center()
                                .justify_center()
                                .gap_1()
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(theme.muted_foreground)
                                        .child(if track.is_some() {
                                            t("ui.lyrics.no-lyrics")
                                        } else {
                                            t("common.select-a-track")
                                        }),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(theme.muted_foreground)
                                        .child(if track.is_some() {
                                            metamus_i18n::fill(
                                                t("ui.lyrics.edit-pastes-lyrics-by-hand-search"),
                                                &[("0", &(source_in_phrase(source)))],
                                            )
                                        } else {
                                            t("ui.lyrics.song-lyrics-appear-after-you-select")
                                                .to_string()
                                        }),
                                )
                                .into_any_element(),
                        },
                    },
                },
            },
        };

        // Все действия — в одном месте, в футере панели: в правке это
        // «Отмена»/«Записать», в просмотре — «Изменить» и «Поиск».
        let footer = track_id.map(|track_id| {
            let mut note_row = div()
                .id("lyrics-note")
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(px(10.5))
                .line_height(px(14.))
                .text_color(theme.muted_foreground);
            if let Some(note) = note.clone() {
                let tip = note.clone();
                note_row = note_row
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .child(note);
            }

            let mut actions_row = h_flex().flex_none().items_center().gap_2();
            if actions.cancel {
                actions_row = actions_row.child(secondary_button(
                    "lyrics-cancel",
                    t("common.cancel"),
                    true,
                    cx.listener(|this, _, _, cx| this.cancel_edit(cx)),
                    cx,
                ));
            }
            if actions.save {
                actions_row = actions_row.child(primary_button(
                    "lyrics-save",
                    t("ui.lyrics.write"),
                    true,
                    cx.listener(|this, _, window, cx| this.commit(window, cx)),
                    cx,
                ));
            }
            if actions.edit || actions.search {
                let edit_button = if actions.edit_primary {
                    primary_button(
                        "lyrics-edit",
                        t("ui.lyrics.edit"),
                        actions.edit_enabled,
                        cx.listener(move |this, _, window, cx| {
                            this.edit_tag(track_id, window, cx);
                        }),
                        cx,
                    )
                    .tooltip(t("ui.lyrics.open-the-lyrics-editor"))
                } else {
                    secondary_button(
                        "lyrics-edit",
                        t("ui.lyrics.edit"),
                        actions.edit_enabled,
                        cx.listener(move |this, _, window, cx| {
                            this.edit_tag(track_id, window, cx);
                        }),
                        cx,
                    )
                    .tooltip(t("ui.lyrics.open-the-lyrics-editor"))
                };
                let search_button = if actions.search_primary {
                    primary_button(
                        "lyrics-search",
                        actions.search_label,
                        actions.search_enabled,
                        cx.listener(|this, _, window, cx| this.search_action(window, cx)),
                        cx,
                    )
                } else {
                    secondary_button(
                        "lyrics-search",
                        actions.search_label,
                        actions.search_enabled,
                        cx.listener(|this, _, window, cx| this.search_action(window, cx)),
                        cx,
                    )
                }
                .tooltip(search_tip.clone());
                // Главное действие — крайнее справа.
                if actions.edit_primary {
                    actions_row = actions_row.child(search_button).child(edit_button);
                } else {
                    actions_row = actions_row.child(edit_button).child(search_button);
                }
            }

            h_flex()
                .w_full()
                .flex_none()
                .items_center()
                .gap_3()
                .mt(px(8.))
                .pt(theme::SECTION_GAP)
                .border_t_1()
                .border_color(theme.border)
                .child(note_row)
                .child(actions_row)
        });

        v_flex()
            .size_full()
            .bg(theme.background)
            .px(theme::PANEL_PADDING)
            .pt(theme::PANEL_PADDING)
            .pb(theme::PANEL_PADDING)
            .when_some(header_row, |panel, row| panel.child(row))
            .child(body)
            .when_some(footer, |panel, footer| panel.child(footer))
    }
}

// ---------------------------------------------------------------------------
// Поиск по источникам: отдельно от UI, чтобы одинаково работать в одиночном
// и пакетном сценарии.
// ---------------------------------------------------------------------------

/// Действия панели: в правке — только «Отмена»/«Записать», в просмотре —
/// «Изменить» и «Поиск». Главное действие на экране одно и оно primary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PanelActions {
    edit: bool,
    search: bool,
    save: bool,
    cancel: bool,
    edit_primary: bool,
    search_primary: bool,
    edit_enabled: bool,
    search_enabled: bool,
    search_label: &'static str,
}

fn panel_actions(editing: bool, searching: bool, has_lyrics: bool) -> PanelActions {
    if editing {
        // Пока идёт правка, других действий на экране нет.
        return PanelActions {
            edit: false,
            search: false,
            save: true,
            cancel: true,
            edit_primary: false,
            search_primary: false,
            edit_enabled: false,
            search_enabled: false,
            search_label: t("common.search"),
        };
    }
    PanelActions {
        edit: true,
        search: true,
        save: false,
        cancel: false,
        // Есть текст — вероятнее его поправить; нет текста — найти.
        edit_primary: has_lyrics,
        search_primary: !has_lyrics,
        edit_enabled: !searching,
        search_enabled: !searching,
        search_label: if searching {
            t("ui.lyrics.searching")
        } else {
            t("common.search")
        },
    }
}

/// Варианты после неудачного поиска; главный — поиск по другому запросу.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MissingAction {
    Retry,
    Browser,
    NewQuery,
}

fn missing_actions() -> [MissingAction; 3] {
    [
        MissingAction::Retry,
        MissingAction::Browser,
        MissingAction::NewQuery,
    ]
}

/// Запрос «исполнитель — название» для поля нового поиска.
fn query_text(artist: &str, title: &str) -> String {
    let artist = artist.trim();
    let title = title.trim();
    if artist.is_empty() {
        title.to_string()
    } else if title.is_empty() {
        artist.to_string()
    } else {
        format!("{artist} — {title}")
    }
}

/// Разобрать запрос обратно: разделитель — тире с пробелами или без.
/// Без разделителя весь текст считается названием, исполнитель пустой.
fn parse_query(query: &str) -> (String, String) {
    let query = query.trim();
    for separator in [" — ", " – ", " - "] {
        if let Some((artist, title)) = query.split_once(separator) {
            return (artist.trim().to_string(), title.trim().to_string());
        }
    }
    for separator in ['—', '–'] {
        if let Some((artist, title)) = query.split_once(separator) {
            return (artist.trim().to_string(), title.trim().to_string());
        }
    }
    (String::new(), query.to_string())
}

/// Страница поиска LRCLIB для кнопки «Открыть в браузере».
fn lrclib_search_url(artist: &str, title: &str) -> String {
    let query = format!("{} {}", artist.trim(), title.trim());
    format!("{LRCLIB_SEARCH_URL}{}", encode_query(query.trim()))
}

/// Значение для записи в тег: пустой или пробельный текст — это `None`
/// (удалить поле), иначе — сам текст. Так «Сохранить» с пустым редактором
/// не путается с «ничего не изменил».
fn lyrics_write_value(text: &str) -> Option<String> {
    if text.trim().is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

/// Найти текст в одном источнике; `None` — сервис ответил «нет текста».
///
/// Возвращаем все варианты: первый сразу записывается, остальные остаются в
/// списке, чтобы текст можно было заменить вручную.
fn search_in_source(
    source: LyricsSource,
    title: &str,
    artist: &str,
    seconds: u32,
) -> Result<Option<FoundLyrics>, String> {
    match source {
        LyricsSource::Lrclib => {
            let hits = metamus_core::search_lyrics(title, artist, seconds)?;
            if hits.is_empty() {
                Ok(None)
            } else {
                Ok(Some(FoundLyrics {
                    hits,
                    source: LyricsSource::Lrclib,
                }))
            }
        }
        LyricsSource::LyricsOvh => match metamus_core::search_lyrics_ovh(title, artist) {
            Ok(hit) => Ok(Some(FoundLyrics {
                hits: vec![hit],
                source: LyricsSource::LyricsOvh,
            })),
            Err(error) if is_not_found(&error) => Ok(None),
            Err(error) => Err(error),
        },
        LyricsSource::All => {
            let mut errors = Vec::new();
            for source in LyricsSource::FALLBACKS {
                match search_in_source(source, title, artist, seconds) {
                    Ok(Some(found)) => return Ok(Some(found)),
                    Ok(None) => {}
                    Err(error) => errors.push(error),
                }
            }
            // Если оба сервиса не ответили — это ошибка, а не «нет текста».
            if errors.len() == LyricsSource::FALLBACKS.len() {
                Err(errors.join("; "))
            } else {
                Ok(None)
            }
        }
    }
}

/// Какой вариант писать автоматически: первый непустой. LRCLIB уже отсортировал
/// варианты по близости длительности, поэтому «первый» — самый вероятный.
fn auto_write_hit(found: &FoundLyrics) -> Option<&LyricsHit> {
    found.hits.iter().find(|hit| !hit.lyrics.trim().is_empty())
}

/// Статус поиска в общей строке состояния: «ищу текст 3 из 12…».
fn search_progress(current: usize, total: usize) -> ProcessStatus {
    ProcessStatus {
        label: crate::model::Message::key(SEARCH_PROCESS_KEY),
        current,
        total,
    }
}

/// Итог пакетного поиска для строки состояния и шапки списка.
fn search_summary(found: usize, not_found: usize, failed: usize, written: usize) -> String {
    let mut text = metamus_i18n::fill(
        t("ui.lyrics.lyrics-found-found-not-found-not"),
        &[("found", &(found)), ("not_found", &(not_found))],
    );
    if written > 0 {
        text.push_str(&metamus_i18n::fill(
            t("ui.lyrics.written-written"),
            &[("written", &(written))],
        ));
    }
    if failed > 0 {
        text.push_str(&metamus_i18n::fill(
            t("ui.lyrics.errors-failed"),
            &[("failed", &(failed))],
        ));
    }
    text
}

/// Итог одиночного поиска: что нашли, куда записали и почему нет.
fn single_summary(found: &FoundLyrics, written: bool) -> String {
    if written {
        metamus_i18n::fill(
            t("ui.lyrics.lyrics-found-and-written"),
            &[("0", &(format_note(found)))],
        )
    } else {
        metamus_i18n::fill(
            t("ui.lyrics.lyrics-found-but-not-written"),
            &[("0", &(format_note(found)))],
        )
    }
}

/// Lyrics.ovh отвечает 404/`{"error": ...}` на отсутствие текста; это не
/// сетевая ошибка, а нормальный «не найдено».
fn is_not_found(error: &str) -> bool {
    error.contains(t("common.no-lyrics-found"))
}

/// Подпись найденного текста: сервис, трек, исполнитель и альбом.
fn format_note(found: &FoundLyrics) -> String {
    let Some(hit) = found.first() else {
        return found.source.label().to_string();
    };
    match found.source {
        LyricsSource::Lrclib => format!(
            "LRCLIB · {} — {}{}",
            hit.track,
            hit.artist,
            if hit.album.is_empty() {
                String::new()
            } else {
                format!(" · {}", hit.album)
            }
        ),
        LyricsSource::LyricsOvh => format!("Lyrics.ovh · {} — {}", hit.track, hit.artist),
        LyricsSource::All => metamus_i18n::fill(
            t("ui.lyrics.all-sources"),
            &[("0", &(hit.track)), ("1", &(hit.artist))],
        ),
    }
}

/// Где искать, словами для пустого состояния и подсказки кнопки.
fn source_in_phrase(source: LyricsSource) -> &'static str {
    match source {
        LyricsSource::Lrclib => t("ui.lyrics.in-lrclib"),
        LyricsSource::LyricsOvh => t("ui.lyrics.in-lyrics-ovh"),
        LyricsSource::All => t("ui.lyrics.in-lrclib-and-lyrics-ovh"),
    }
}

/// Подсказка, куда пойти, если выбранный сервис ничего не нашёл.
fn source_hint(source: LyricsSource) -> &'static str {
    match source {
        LyricsSource::Lrclib => t("ui.lyrics.in-settings-you-can-choose-all"),
        LyricsSource::LyricsOvh => t("ui.lyrics.in-settings-you-can-choose-all-2"),
        LyricsSource::All => t("ui.lyrics.check-the-title-and-artist-in"),
    }
}

fn missing_detail(source: LyricsSource) -> String {
    match source {
        LyricsSource::Lrclib => t("ui.lyrics.lyrics-not-found-in-lrclib").to_string(),
        LyricsSource::LyricsOvh => t("ui.lyrics.lyrics-not-found-in-lyrics-ovh").to_string(),
        LyricsSource::All => t("ui.lyrics.lyrics-not-found-in-lrclib-or").to_string(),
    }
}

/// Ссылка на поиск текста в браузере: исполнитель, название и «lyrics».
fn web_search_url(artist: &str, title: &str) -> String {
    let query = format!("{} {} lyrics", artist.trim(), title.trim());
    format!("{WEB_SEARCH_URL}{}", encode_query(query.trim()))
}

/// Процентное кодирование query-параметра; своих зависимостей не тянем.
fn encode_query(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Ручное «…», чтобы длинная строка не упиралась в край без символа.
fn shorten(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut shortened: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    while shortened.ends_with(' ') {
        shortened.pop();
    }
    shortened.push('…');
    shortened
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit() -> LyricsHit {
        LyricsHit {
            track: "Teardrop".to_string(),
            artist: "Massive Attack".to_string(),
            album: "Mezzanine".to_string(),
            duration_secs: 333,
            lyrics: "Love, love, love".to_string(),
        }
    }

    fn found(hits: Vec<LyricsHit>) -> FoundLyrics {
        FoundLyrics {
            hits,
            source: LyricsSource::Lrclib,
        }
    }

    fn entry(outcome: BatchOutcome) -> BatchEntry {
        BatchEntry {
            track: TrackId::new(1),
            title: "Teardrop".to_string(),
            artist: "Massive Attack".to_string(),
            outcome,
            written: None,
        }
    }

    #[test]
    fn note_names_the_source_that_returned_the_text() {
        let lrclib = found(vec![hit()]);
        let note = format_note(&lrclib);
        assert!(note.starts_with("LRCLIB · "));
        assert!(note.contains("Mezzanine"));

        let ovh = FoundLyrics {
            hits: vec![hit()],
            source: LyricsSource::LyricsOvh,
        };
        assert!(format_note(&ovh).starts_with("Lyrics.ovh · "));
    }

    #[test]
    fn auto_write_takes_the_first_variant() {
        let mut second = hit();
        second.lyrics = "Второй вариант".to_string();
        let both = found(vec![hit(), second]);
        let chosen = auto_write_hit(&both).expect("вариант есть");
        assert_eq!(chosen.lyrics, "Love, love, love");

        let empty = found(vec![]);
        assert!(auto_write_hit(&empty).is_none());
    }

    #[test]
    fn search_progress_text_has_counter_or_not() {
        let batch = search_progress(3, 12);
        assert_eq!(batch.label.render(), "searching lyrics");
        assert_eq!((batch.current, batch.total), (3, 12));
        assert_eq!(batch.status_text(), "searching lyrics 3 of 12…");

        let single = search_progress(0, 0);
        assert_eq!(single.status_text(), "searching lyrics…");
    }

    #[test]
    fn finished_search_reports_found_and_missing() {
        assert_eq!(
            search_summary(9, 2, 1, 8),
            "lyrics found: 9, not found: 2 · written: 8 · errors: 1"
        );
        assert_eq!(search_summary(0, 2, 0, 0), "lyrics found: 0, not found: 2");

        let single = found(vec![hit()]);
        assert!(single_summary(&single, true).starts_with("lyrics found and written · "));
        assert!(single_summary(&single, false).starts_with("lyrics found but not written · "));
    }

    #[test]
    fn source_hint_points_to_the_other_source() {
        let lrclib = source_hint(LyricsSource::Lrclib);
        assert!(lrclib.contains("All Sources"));
        assert!(lrclib.contains("Lyrics.ovh"));

        let ovh = source_hint(LyricsSource::LyricsOvh);
        assert!(ovh.contains("All Sources"));
        assert!(ovh.contains("LRCLIB"));
    }

    #[test]
    fn all_sources_failure_mentions_both_services() {
        let message = missing_detail(LyricsSource::All);
        assert!(message.starts_with("Lyrics not found"));
        assert!(message.contains("LRCLIB"));
        assert!(message.contains("Lyrics.ovh"));
    }

    #[test]
    fn empty_editor_text_means_clear_tag() {
        assert_eq!(lyrics_write_value(""), None);
        assert_eq!(lyrics_write_value("  \n\t "), None);
        assert_eq!(
            lyrics_write_value("Первая строка"),
            Some("Первая строка".to_string())
        );
    }

    #[test]
    fn editing_leaves_only_cancel_and_save() {
        let actions = panel_actions(true, false, true);
        assert!(!actions.edit, "«Изменить» в правке не показывается");
        assert!(!actions.search, "«Поиск» в правке не показывается");
        assert!(actions.cancel);
        assert!(actions.save);
        assert!(!actions.edit_primary);
        assert!(!actions.search_primary);
    }

    #[test]
    fn view_actions_have_exactly_one_primary() {
        let with_text = panel_actions(false, false, true);
        assert!(with_text.edit && with_text.search);
        assert_eq!(
            usize::from(with_text.edit_primary) + usize::from(with_text.search_primary),
            1
        );
        assert!(with_text.edit_primary, "есть текст — главное «Изменить»");

        let without_text = panel_actions(false, false, false);
        assert!(without_text.search_primary, "нет текста — главное «Поиск»");
        assert!(!without_text.edit_primary);

        let searching = panel_actions(false, true, false);
        assert!(!searching.edit_enabled);
        assert!(!searching.search_enabled);
        assert_eq!(searching.search_label, "Searching…");
    }

    #[test]
    fn missing_search_offers_three_ways_out() {
        let actions = missing_actions();
        assert_eq!(actions.len(), 3);
        assert!(actions.contains(&MissingAction::Retry));
        assert!(actions.contains(&MissingAction::NewQuery));
        assert!(actions.contains(&MissingAction::Browser));
        // Главное действие — новое поле запроса, а не повтор того же поиска.
        assert_eq!(actions[actions.len() - 1], MissingAction::NewQuery);
    }

    #[test]
    fn query_round_trips_through_the_field() {
        assert_eq!(query_text("Кино", "Группа крови"), "Кино — Группа крови");
        assert_eq!(
            parse_query("Кино — Группа крови"),
            ("Кино".to_string(), "Группа крови".to_string())
        );
        assert_eq!(
            parse_query("Massive Attack - Teardrop"),
            ("Massive Attack".to_string(), "Teardrop".to_string())
        );
        assert_eq!(
            parse_query("Кино—Группа крови"),
            ("Кино".to_string(), "Группа крови".to_string())
        );
        assert_eq!(
            parse_query("Группа крови"),
            (String::new(), "Группа крови".to_string())
        );
        assert_eq!(query_text("", "Группа крови"), "Группа крови");
    }

    #[test]
    fn lrclib_browser_url_encodes_the_query() {
        let url = lrclib_search_url("Кино", "Группа крови");
        assert!(url.starts_with("https://lrclib.net/search?q="));
        assert!(url.contains("%D0%9A%D0%B8%D0%BD%D0%BE"));
        assert_eq!(
            lrclib_search_url("Massive Attack", "Teardrop"),
            "https://lrclib.net/search?q=Massive%20Attack%20Teardrop"
        );
    }

    #[test]
    fn ovh_not_found_is_not_a_transport_error() {
        assert!(is_not_found("Lyrics.ovh: no lyrics found"));
        assert!(!is_not_found("LRCLIB: timeout"));
    }

    #[test]
    fn batch_summary_keeps_progress_out_of_the_panel() {
        let mut batch = BatchSearch {
            entries: vec![entry(BatchOutcome::Pending), entry(BatchOutcome::Pending)],
            source: LyricsSource::Lrclib,
            finished: false,
        };
        assert_eq!(batch.summary(), "Searching for lyrics…");

        batch.finished = true;
        batch.entries[0].outcome = BatchOutcome::NotFound {
            detail: missing_detail(LyricsSource::Lrclib),
        };
        batch.entries[1].outcome = BatchOutcome::NotFound {
            detail: missing_detail(LyricsSource::Lrclib),
        };
        assert_eq!(batch.summary(), "lyrics found: 0, not found: 2");
        assert_eq!(batch.header_summary(), "Lyrics found: 0, not found: 2");

        batch.entries[0].outcome = BatchOutcome::Found(found(vec![hit()]));
        batch.entries[0].written = Some(Ok("записано 1, пропущено 0".to_string()));
        assert_eq!(
            batch.summary(),
            "lyrics found: 1, not found: 1 · written: 1"
        );
    }

    #[test]
    fn web_search_url_contains_artist_title_and_lyrics() {
        assert_eq!(
            web_search_url("Massive Attack", "Teardrop"),
            "https://duckduckgo.com/?q=Massive%20Attack%20Teardrop%20lyrics"
        );
        let url = web_search_url("Кино", "Группа крови");
        assert!(url.starts_with("https://duckduckgo.com/?q="));
        assert!(url.contains("%D0%9A%D0%B8%D0%BD%D0%BE"));
        assert!(url.ends_with("%20lyrics"));
    }

    #[test]
    fn shorten_counts_characters_not_bytes() {
        assert_eq!(shorten("Группа крови", 8), "Группа…");
        assert_eq!(shorten("abc", 3), "abc");
        assert_eq!(shorten("abcdef", 4), "abc…");
    }
}
