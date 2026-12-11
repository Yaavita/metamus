//! Общее состояние окна: треки, сортировка и выделение.
//!
//! Панели и статус-строка читают его из одного места, поэтому выделение
//! одинаково во всех модулях.

use metamus_i18n::t;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use gpui::Context;

use metamus_core::{
    scan_paths_with_progress, Cover, RenameDone, ScanError, ScanResult, TagField, Track, TrackId,
};

use crate::selection::{ClickKind, Selection};

/// По какому столбцу отсортирована таблица.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    Number,
    File,
    Artist,
    Title,
    Album,
    Year,
    TrackNumber,
    Genre,
    Duration,
    Format,
    Bitrate,
    Size,
}

impl SortKey {
    pub fn label(self) -> &'static str {
        match self {
            Self::Number => "№",
            Self::File => t("common.file"),
            Self::Artist => t("ui.model.artist"),
            Self::Title => t("common.title"),
            Self::Album => t("common.album"),
            Self::Year => t("common.year"),
            Self::TrackNumber => t("common.track-2"),
            Self::Genre => t("common.genre"),
            Self::Duration => t("ui.model.length"),
            Self::Format => t("common.format"),
            Self::Bitrate => t("common.bitrate"),
            Self::Size => t("common.size"),
        }
    }
}

/// Одна запись в файл, которую можно отменить и повторить: поле, путь,
/// прежнее и новое значение.
#[derive(Debug, Clone)]
pub struct UndoItem {
    pub track: TrackId,
    pub path: PathBuf,
    pub field: TagField,
    pub previous: Option<String>,
    /// Что записали; `None` — поле удалили.
    pub next: Option<String>,
}

/// Последняя операция записи. Пиксель может задеть несколько файлов сразу,
/// поэтому отменяется вся пачка.
#[derive(Debug, Clone)]
pub struct WriteUndo {
    pub items: Vec<UndoItem>,
}

impl WriteUndo {
    #[allow(dead_code)] // совместимость: панели пишут через `_with_detail`
    pub fn single(item: UndoItem) -> Self {
        Self { items: vec![item] }
    }
}

/// Обложка файла до и после операции: отмена вернёт прежнюю, повтор — новую.
#[derive(Debug, Clone)]
pub struct CoverUndoItem {
    pub track: TrackId,
    pub path: PathBuf,
    /// `None` — до операции обложки не было; отмена её удалит.
    pub previous: Option<Cover>,
    /// `None` — операция удалила обложку; повтор снова её удалит.
    pub next: Option<Cover>,
}

/// Последняя операция с обложками: уменьшение или удаление пачкой.
#[derive(Debug, Clone)]
pub struct CoverUndo {
    pub items: Vec<CoverUndoItem>,
}

/// Что именно можно откатить в одном шаге истории.
#[derive(Debug, Clone)]
pub enum HistoryAction {
    Write(WriteUndo),
    Cover(CoverUndo),
    Rename(Vec<RenameDone>),
}

/// Одно действие в истории: снимок для отката, подпись и время.
///
/// Снимок хранится целиком, поэтому откат старых шагов не зависит от того,
/// что сейчас выделено в таблице.
#[derive(Debug, Clone)]
pub struct HistoryEntry {
    pub action: HistoryAction,
    label: HistoryLabel,
    /// Подробности пачки: сколько записано/не удалось и какие треки.
    detail: Option<Message>,
}

impl HistoryEntry {
    pub(crate) fn new(action: HistoryAction, label: HistoryLabel, detail: Option<Message>) -> Self {
        Self {
            action,
            label,
            detail,
        }
    }

    /// Подпись собирается при показе: после смены языка старые записи
    /// перерисовываются вместе с остальным интерфейсом.
    pub fn label(&self) -> String {
        self.label.render()
    }

    pub fn detail(&self) -> Option<String> {
        self.detail.as_ref().map(Message::render)
    }
}

/// Подпись действия в истории: данные, а не готовый текст.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryLabel {
    Tags {
        count: usize,
        fields: Vec<TagField>,
        more: bool,
    },
    Cover {
        count: usize,
    },
    Rename {
        count: usize,
    },
}

impl HistoryLabel {
    pub fn render(&self) -> String {
        match self {
            Self::Tags {
                count,
                fields,
                more,
            } => {
                if *count == 0 {
                    return t("ui.model.tags-0").to_string();
                }
                let mut names: Vec<&str> = fields.iter().map(|field| field.label()).collect();
                names.sort_unstable();
                if *more {
                    names.truncate(3);
                }
                let key = if *more {
                    "ui.model.tags-shown"
                } else {
                    "ui.model.tags-shown-2"
                };
                metamus_i18n::fill(t(key), &[("0", count), ("shown", &(names.join(", ")))])
            }
            Self::Cover { count } => metamus_i18n::fill(t("ui.model.cover"), &[("0", count)]),
            Self::Rename { count } => metamus_i18n::fill(t("ui.model.rename"), &[("0", count)]),
        }
    }
}

/// Текст, который можно перерисовать после смены языка: хранит ключ и
/// аргументы вместо готовой строки.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Message {
    #[default]
    Empty,
    Key {
        key: &'static str,
        args: Vec<(&'static str, String)>,
    },
    /// Готовый текст, который переводить нечего: путь, ответ сети.
    Raw(String),
    /// Итог пачки: пересобирается из чисел при показе.
    Batch(crate::tag_write::BatchReport),
}

impl Message {
    pub fn key(key: &'static str) -> Self {
        Self::Key {
            key,
            args: Vec::new(),
        }
    }

    pub fn raw(text: impl Into<String>) -> Self {
        Self::Raw(text.into())
    }

    pub fn render(&self) -> String {
        match self {
            Self::Empty => String::new(),
            Self::Key { key, args } => {
                let args: Vec<(&str, &dyn std::fmt::Display)> = args
                    .iter()
                    .map(|(name, value)| (*name, value as &dyn std::fmt::Display))
                    .collect();
                metamus_i18n::fill(t(key), &args)
            }
            Self::Raw(text) => text.clone(),
            Self::Batch(report) => report.status(),
        }
    }
}

impl From<String> for Message {
    fn from(text: String) -> Self {
        Self::Raw(text)
    }
}

impl From<&str> for Message {
    fn from(text: &str) -> Self {
        Self::Raw(text.to_string())
    }
}

/// Итог отката: какие действия отменены, сколько записей восстановлено
/// и что не удалось.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UndoReport {
    /// Подписи отменённых действий, от нового к старому.
    pub actions: Vec<String>,
    /// Сколько полей/обложек/файлов удалось вернуть.
    pub restored: usize,
    pub errors: Vec<String>,
}

/// Снимок истории для фонового отката: действия от нового к старому.
#[derive(Debug, Clone)]
pub struct UndoPlan {
    /// Индекс, до которого история обрежется после успешного/неуспешного отката.
    pub index: usize,
    pub entries: Vec<(String, HistoryAction)>,
}

impl UndoReport {
    /// Короткая строка для уведомления и статуса.
    pub fn summary(&self) -> String {
        let mut text = match self.actions.len() {
            0 => t("ui.model.nothing-to-undo").to_string(),
            1 => metamus_i18n::fill(t("ui.model.undone"), &[("0", &(self.actions[0]))]),
            count => metamus_i18n::fill(t("ui.model.actions-undone-count"), &[("count", &(count))]),
        };
        if self.restored > 0 {
            text.push_str(&metamus_i18n::fill(
                t("ui.model.restored"),
                &[("0", &(self.restored))],
            ));
        }
        if !self.errors.is_empty() {
            text.push_str(&metamus_i18n::fill(
                t("ui.model.errors"),
                &[("0", &(self.errors.len()))],
            ));
        }
        text
    }
}

/// Долгий процесс, который виден в строке состояния независимо от панели.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessStatus {
    /// Ключ подписи: после смены языка строка перерисуется.
    pub label: Message,
    pub current: usize,
    pub total: usize,
}

impl ProcessStatus {
    /// Текст для строки состояния: «ищу текст 3 из 12…», а без счётчика
    /// (`total == 0`, например одиночный поиск) — просто «ищу текст…».
    pub fn status_text(&self) -> String {
        if self.total == 0 {
            format!("{}…", self.label.render())
        } else {
            let label = self.label.render();
            metamus_i18n::fill(
                t("ui.model.0-1-of-2"),
                &[
                    ("0", &(label)),
                    ("1", &(self.current)),
                    ("2", &(self.total)),
                ],
            )
        }
    }
}

/// Что делать с результатом скана: «Открыть папку» заменяет список,
/// перетаскивание и добавление путей — дополняют.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScanMode {
    Replace,
    Append,
}

/// Общий счётчик чтения файлов: фоновые сканы пишут, статус-бар читает.
#[derive(Default)]
struct ScanProgress {
    done: AtomicUsize,
    total: AtomicUsize,
}

/// Библиотека треков и текущее выделение.
pub struct Library {
    tracks: Vec<Track>,
    selection: Selection,
    sort_key: SortKey,
    ascending: bool,
    loading: bool,
    /// Сколько сканов идёт сейчас: загрузка держится, пока счётчик больше нуля.
    active_scans: usize,
    /// Номера сканов: следующий запуск и следующий к применению.
    next_scan: u64,
    next_scan_to_apply: u64,
    /// Готовые результаты, ждущие своей очереди: применяем в порядке запуска,
    /// а не завершения, иначе поздний старый скан затрёт новый. Режим решает,
    /// заменить список или добавить к нему.
    pending_scans: std::collections::BTreeMap<u64, (ScanMode, ScanResult)>,
    /// Прогресс всех идущих сканов: сколько файлов прочитано из скольких.
    scan_progress: Arc<ScanProgress>,
    errors: Vec<ScanError>,
    process: Option<ProcessStatus>,
    /// Идёт фоновая запись тегов/обложек или откат: остальные изменения ждут.
    writing: bool,
    /// Последний статус записи: «сохраняю…», «отменяю…» или итог пачки.
    write_status: Option<String>,
    /// Последние действия, новые в конце. Хранится не больше
    /// `history_limit` (настройка «История»).
    history: Vec<HistoryEntry>,
    /// Отменённые действия: последнее отменённое — в конце, оно повторится
    /// первым. Новая запись очищает стек.
    redo: Vec<HistoryEntry>,
    /// Сколько действий хранить; берётся из настроек.
    history_limit: usize,
    /// Меняется при любом изменении истории: по нему Shell пересобирает меню.
    history_revision: u64,
}

impl Default for Library {
    fn default() -> Self {
        Self {
            tracks: Vec::new(),
            selection: Selection::default(),
            sort_key: SortKey::File,
            ascending: true,
            loading: false,
            active_scans: 0,
            next_scan: 0,
            next_scan_to_apply: 0,
            pending_scans: std::collections::BTreeMap::new(),
            scan_progress: Arc::new(ScanProgress::default()),
            errors: Vec::new(),
            process: None,
            writing: false,
            write_status: None,
            history: Vec::new(),
            redo: Vec::new(),
            history_limit: crate::settings::DEFAULT_HISTORY_LIMIT,
            history_revision: 0,
        }
    }
}

impl Library {
    pub fn new() -> Self {
        Self::default()
    }

    /// Прочитать пути в фоне и добавить/заменить список. Используется и
    /// перетаскиванием в окно, и кнопкой «Открыть папку…».
    pub fn open_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.start_scan(paths, ScanMode::Replace, cx);
    }

    /// Добавить пути к текущему списку (drag&drop).
    pub fn add_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.start_scan(paths, ScanMode::Append, cx);
    }

    fn start_scan(&mut self, paths: Vec<PathBuf>, mode: ScanMode, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        let scan_id = self.begin_scan();
        let progress = self.scan_progress.clone();
        let executor = cx.background_executor().clone();
        // Пока идёт скан, раз в 100 мс перерисовываем строку состояния:
        // счётчик живёт в атомиках, фоновый поток не трогает сущность.
        cx.spawn(async move |this, cx| loop {
            executor.timer(std::time::Duration::from_millis(100)).await;
            let active = this
                .update(cx, |model, cx| {
                    cx.notify();
                    model.active_scans > 0
                })
                .unwrap_or(false);
            if !active {
                break;
            }
        })
        .detach();
        cx.notify();

        let first_path = paths.first().cloned().unwrap_or_default();
        cx.spawn(async move |this, cx| {
            let mut seen = (0usize, 0usize);
            let mut report = move |done: usize, total: usize| {
                progress
                    .done
                    .fetch_add(done.saturating_sub(seen.0), Ordering::Relaxed);
                progress
                    .total
                    .fetch_add(total.saturating_sub(seen.1), Ordering::Relaxed);
                seen = (done, total);
            };
            let mut result = cx
                .background_executor()
                .spawn(async move { scan_paths_with_progress(&paths, &mut report) })
                .await;
            if result.tracks.is_empty() && result.errors.is_empty() {
                result.errors.push(ScanError {
                    path: first_path,
                    message: t("ui.model.no-audio-files-found").to_string(),
                });
            }
            this.update(cx, |model, cx| {
                model.finish_scan(scan_id, mode, result);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn process(&self) -> Option<&ProcessStatus> {
        self.process.as_ref()
    }

    pub fn set_process(&mut self, process: Option<ProcessStatus>) {
        self.process = process;
    }

    /// Снять процесс, только если он принадлежит этому ярлыку: панель не
    /// должна затирать чужую фоновую работу.
    pub fn clear_process(&mut self, label: &str) {
        if self
            .process
            .as_ref()
            .is_some_and(|process| process.label.render() == label)
        {
            self.process = None;
        }
    }

    /// Идёт запись/откат: повторные действия не запускаются, пока не готово.
    pub fn is_writing(&self) -> bool {
        self.writing
    }

    /// Последний статус записи — для строки состояния.
    pub fn write_status(&self) -> Option<&str> {
        self.write_status.as_deref()
    }

    /// Убрать готовый статус после смены языка: он написан на старом.
    /// Во время записи не трогаем — там ещё живой прогресс.
    pub fn clear_status(&mut self) {
        if !self.writing {
            self.write_status = None;
        }
    }

    /// Начать фоновую запись. Второй клик во время записи возвращает `false`
    /// и ничего не запускает; первый статус («сохраняю…») остаётся на месте.
    pub fn begin_write(&mut self, status: impl Into<String>) -> bool {
        if self.writing {
            return false;
        }
        self.writing = true;
        self.write_status = Some(status.into());
        true
    }

    /// Закончить запись. `status` — итог пачки; `None` оставляет строку пустой.
    pub fn finish_write(&mut self, status: Option<String>) {
        self.writing = false;
        self.write_status = status;
    }

    /// Снимок действий для фонового отката. История намеренно не меняется:
    /// её обрежет [`Self::finish_undo`], когда запись уже вернула старые теги.
    pub fn prepare_undo(&mut self, index: usize, only_last: bool) -> Result<UndoPlan, String> {
        if self.writing {
            return Err(t("ui.model.a-write-is-in-progress-wait").to_string());
        }
        if index >= self.history.len() {
            return Err(t("ui.model.action-not-found").to_string());
        }
        if only_last && index + 1 != self.history.len() {
            return Err(t("ui.model.only-the-last-action-can-be").to_string());
        }

        let entries = self.history[index..]
            .iter()
            .rev()
            .map(|entry| (entry.label(), entry.action.clone()))
            .collect();
        self.writing = true;
        self.write_status = Some(t("ui.model.undoing").to_string());
        Ok(UndoPlan { index, entries })
    }

    /// Применить результат фонового отката. Историю обрезаем только когда
    /// откат прошёл целиком: при частичной ошибке запись остаётся, и её можно
    /// повторить из меню. Возвращает отчёт для строки состояния.
    pub fn finish_undo(
        &mut self,
        index: usize,
        tracks: Vec<Track>,
        report: UndoReport,
        remaining: Option<(usize, HistoryAction)>,
    ) -> UndoReport {
        match remaining {
            // Всё откатилось: записи уходят в стек повтора, от старого к новому
            // сверху, чтобы первым повторилось самое старое отменённое.
            None => {
                let undone: Vec<HistoryEntry> = self.history.drain(index..).collect();
                for entry in undone.into_iter().rev() {
                    self.redo.push(entry);
                }
                self.history_revision = self.history_revision.wrapping_add(1);
            }
            // Часть файлов не вернулась: оставляем только недоделанное действие
            // и всё, что было до него. Уже откаченное сверху не повторяем.
            Some((position, action)) => {
                self.redo.clear();
                let keep = self.history.len().saturating_sub(position + 1);
                if let Some(entry) = self.history.get_mut(keep) {
                    entry.action = action;
                    entry.label = history_label(&entry.action);
                    // Старый итог пачки относится к полной операции.
                    entry.detail = None;
                }
                self.history.truncate(keep + 1);
                self.history_revision = self.history_revision.wrapping_add(1);
            }
        }
        for track in tracks {
            self.replace_track(track);
        }
        self.writing = false;
        self.write_status = Some(report.summary());
        report
    }

    /// Подготовить повтор последнего отменённого действия.
    pub fn prepare_redo(&mut self) -> Result<(String, HistoryAction), String> {
        if self.writing {
            return Err(t("ui.model.a-write-is-in-progress-wait").to_string());
        }
        let Some(entry) = self.redo.last() else {
            return Err(t("ui.model.nothing-to-redo").to_string());
        };
        let plan = (entry.label(), entry.action.clone());
        self.writing = true;
        self.write_status = Some(t("ui.model.redoing").to_string());
        Ok(plan)
    }

    /// Применить результат повтора: при успехе действие возвращается в историю,
    /// при частичной ошибке в стеке остаётся только его остаток.
    pub fn finish_redo(
        &mut self,
        remaining: Option<HistoryAction>,
        tracks: Vec<Track>,
        report: UndoReport,
    ) -> UndoReport {
        match remaining {
            None => {
                if let Some(mut entry) = self.redo.pop() {
                    entry.detail = None;
                    self.history.push(entry);
                    if self.history.len() > self.history_limit {
                        self.history.remove(0);
                    }
                }
                self.history_revision = self.history_revision.wrapping_add(1);
            }
            Some(action) => {
                if let Some(entry) = self.redo.last_mut() {
                    entry.action = action;
                    entry.label = history_label(&entry.action);
                    entry.detail = None;
                }
                self.history_revision = self.history_revision.wrapping_add(1);
            }
        }
        for track in tracks {
            self.replace_track(track);
        }
        self.writing = false;
        self.write_status = Some(report.summary());
        report
    }

    /// Стек повтора, ближайшее к повтору действие — последним.
    pub fn redo(&self) -> &[HistoryEntry] {
        &self.redo
    }

    /// Новый лимит истории: лишнее отрезаем сразу, с обоих концов.
    pub fn set_history_limit(&mut self, limit: usize) {
        self.history_limit = limit.max(1);
        while self.history.len() > self.history_limit {
            self.history.remove(0);
        }
        while self.redo.len() > self.history_limit {
            self.redo.remove(0);
        }
    }

    /// Вся история действий, старые записи первыми.
    pub fn history(&self) -> &[HistoryEntry] {
        &self.history
    }

    pub fn history_len(&self) -> usize {
        self.history.len()
    }

    /// Версия истории для пересборки нативного меню.
    pub fn history_revision(&self) -> u64 {
        self.history_revision
    }

    fn push_history_entry(
        &mut self,
        action: HistoryAction,
        label: HistoryLabel,
        detail: Option<Message>,
    ) {
        // Новое действие делает будущее перевёрнутого прошлого неактуальным.
        self.redo.clear();
        self.history.push(HistoryEntry::new(action, label, detail));
        if self.history.len() > self.history_limit {
            self.history.remove(0);
        }
        self.history_revision = self.history_revision.wrapping_add(1);
    }

    /// Совместимость: последняя запись, только если она действительно последняя.
    #[allow(dead_code)] // используется тестами модели
    pub fn last_write(&self) -> Option<&WriteUndo> {
        match &self.history.last()?.action {
            HistoryAction::Write(undo) => Some(undo),
            _ => None,
        }
    }

    #[allow(dead_code)] // совместимость: панели пишут через `_with_detail`
    pub fn record_write(&mut self, undo: WriteUndo) {
        self.record_write_with_detail(undo, None);
    }

    /// Записать пачку и сохранить итог (сколько записано/не удалось) в истории.
    pub fn record_write_with_detail(&mut self, undo: WriteUndo, detail: Option<Message>) {
        let label = write_label(&undo.items);
        self.push_history_entry(HistoryAction::Write(undo), label, detail);
    }

    /// Совместимость со старым API: удалить последнюю запись, если она ещё
    /// последняя. Новый код пользуется `undo_entry`.
    #[allow(dead_code)]
    pub fn clear_last_write(&mut self) {
        if matches!(
            self.history.last().map(|entry| &entry.action),
            Some(HistoryAction::Write(_))
        ) {
            self.history.pop();
            self.history_revision = self.history_revision.wrapping_add(1);
        }
    }

    pub fn last_cover_write(&self) -> Option<&CoverUndo> {
        match &self.history.last()?.action {
            HistoryAction::Cover(undo) => Some(undo),
            _ => None,
        }
    }

    /// Запомнить операцию с обложками.
    #[allow(dead_code)] // совместимость: новый код пишет итог через `_with_detail`
    pub fn record_cover_write(&mut self, undo: CoverUndo) {
        self.record_cover_write_with_detail(undo, None);
    }

    /// Записать обложки и сохранить итог пачки в истории.
    pub fn record_cover_write_with_detail(&mut self, undo: CoverUndo, detail: Option<Message>) {
        let label = HistoryLabel::Cover {
            count: undo.items.len(),
        };
        self.push_history_entry(HistoryAction::Cover(undo), label, detail);
    }

    /// Запомнить переименование пачкой. Пустая пачка ничего не меняла,
    /// поэтому в историю не попадает.
    pub fn record_rename(&mut self, items: Vec<RenameDone>) {
        if items.is_empty() {
            return;
        }
        let label = HistoryLabel::Rename { count: items.len() };
        self.push_history_entry(HistoryAction::Rename(items), label, None);
    }

    #[allow(dead_code)] // используется тестами модели
    pub fn last_rename(&self) -> Option<&[RenameDone]> {
        match &self.history.last()?.action {
            HistoryAction::Rename(items) => Some(items.as_slice()),
            _ => None,
        }
    }

    /// Совместимость со старым API. Новый код пользуется `undo_entry`.
    #[allow(dead_code)]
    pub fn clear_last_rename(&mut self) {
        if matches!(
            self.history.last().map(|entry| &entry.action),
            Some(HistoryAction::Rename(_))
        ) {
            self.history.pop();
            self.history_revision = self.history_revision.wrapping_add(1);
        }
    }

    /// Заменить трек после перечитывания файла.
    pub fn replace_track(&mut self, track: Track) {
        if let Some(existing) = self
            .tracks
            .iter_mut()
            .find(|existing| existing.id == track.id)
        {
            *existing = track;
        }
    }

    pub fn track(&self, id: TrackId) -> Option<&Track> {
        self.tracks.iter().find(|track| track.id == id)
    }

    pub fn track_path(&self, id: TrackId) -> Option<PathBuf> {
        self.track(id)
            .and_then(|track| track.file.as_ref())
            .map(|file| PathBuf::from(&file.path))
    }

    pub fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    pub fn sort_key(&self) -> SortKey {
        self.sort_key
    }

    pub fn ascending(&self) -> bool {
        self.ascending
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    pub fn errors(&self) -> &[ScanError] {
        &self.errors
    }

    pub fn is_selected(&self, id: TrackId) -> bool {
        self.selection.contains(id)
    }

    /// Трек, который показывают панели: первый выделенный **в порядке списка**
    /// (а не по TrackId — после сортировки это разные вещи).
    pub fn selected_track(&self) -> Option<&Track> {
        self.tracks
            .iter()
            .find(|track| self.selection.contains(track.id))
    }

    pub fn selected_tracks(&self) -> impl Iterator<Item = &Track> {
        self.tracks
            .iter()
            .filter(|track| self.selection.contains(track.id))
    }

    /// Идентификаторы выделенных треков в порядке списка.
    pub fn selected_ids(&self) -> Vec<TrackId> {
        self.selected_tracks().map(|track| track.id).collect()
    }

    /// Выделить все треки.
    pub fn select_all(&mut self) {
        let order: Vec<TrackId> = self.tracks.iter().map(|track| track.id).collect();
        let (Some(first), Some(last)) = (order.first(), order.last()) else {
            return;
        };
        self.selection = Selection::single(*first);
        self.selection.apply(*last, ClickKind::Range, &order);
    }

    /// Клик по строке с учётом модификаторов.
    pub fn select(&mut self, id: TrackId, kind: ClickKind) {
        let order: Vec<TrackId> = self.tracks.iter().map(|track| track.id).collect();
        self.selection.apply(id, kind, &order);
    }

    /// Снять выделение целиком — клик по пустому месту таблицы.
    pub fn clear_selection(&mut self) {
        self.selection.clear();
    }

    /// Сколько выбрано и их суммарные длительность/размер.
    pub fn totals(&self) -> (usize, u32, u64) {
        let selected: Vec<&Track> = self.selected_tracks().collect();
        let seconds = selected.iter().map(|track| track.duration_secs).sum();
        let bytes = selected
            .iter()
            .filter_map(|track| track.file.as_ref())
            .map(|file| file.size_bytes)
            .sum();
        (selected.len(), seconds, bytes)
    }

    /// Клик по заголовку столбца: тот же столбец меняет направление.
    pub fn toggle_sort(&mut self, key: SortKey) {
        if self.sort_key == key {
            self.ascending = !self.ascending;
        } else {
            self.sort_key = key;
            self.ascending = true;
        }
        self.sort_tracks();
    }

    pub fn set_loading(&mut self, loading: bool) {
        self.loading = loading;
    }

    /// Начать скан: номер для порядка применения и счётчик активных.
    fn begin_scan(&mut self) -> u64 {
        let id = self.next_scan;
        self.next_scan += 1;
        self.active_scans += 1;
        self.set_loading(true);
        id
    }

    /// Принять результат скана. Применяем строго в порядке запуска:
    /// завершившийся позже старый скан не затрёт более новый результат.
    fn finish_scan(&mut self, id: u64, mode: ScanMode, result: ScanResult) {
        self.pending_scans.insert(id, (mode, result));
        while let Some((mode, result)) = self.pending_scans.remove(&self.next_scan_to_apply) {
            match mode {
                ScanMode::Replace => self.apply_scan(result),
                ScanMode::Append => self.append_scan(result),
            }
            self.next_scan_to_apply += 1;
        }
        self.active_scans = self.active_scans.saturating_sub(1);
        self.loading = self.active_scans > 0;
        if self.active_scans == 0 {
            self.scan_progress.done.store(0, Ordering::Relaxed);
            self.scan_progress.total.store(0, Ordering::Relaxed);
        }
    }

    /// Сколько файлов прочитано и сколько всего в идущих сканах.
    pub fn scan_progress(&self) -> (usize, usize) {
        (
            self.scan_progress.done.load(Ordering::Relaxed),
            self.scan_progress.total.load(Ordering::Relaxed),
        )
    }

    /// Добавить прочитанные файлы к текущему списку.
    ///
    /// Дубликаты (тот же путь) игнорируются, выделение сохраняется.
    pub fn append_scan(&mut self, result: ScanResult) {
        // Ошибки добавленной пачки не должны стереть ошибки уже открытых:
        // один и тот же файл дважды не показываем.
        for error in result.errors {
            let duplicate = self
                .errors
                .iter()
                .any(|existing| existing.path == error.path && existing.message == error.message);
            if !duplicate {
                self.errors.push(error);
            }
        }
        let mut next_id = self
            .tracks
            .iter()
            .map(|track| track.id.get())
            .max()
            .unwrap_or(0);
        let mut added = 0;
        for mut track in result.tracks {
            let duplicate = self.tracks.iter().any(|existing| {
                existing
                    .file
                    .as_ref()
                    .zip(track.file.as_ref())
                    .map(|(left, right)| left.path == right.path)
                    .unwrap_or(false)
            });
            if duplicate {
                continue;
            }
            next_id += 1;
            track.id = TrackId::new(next_id);
            self.tracks.push(track);
            added += 1;
        }
        if added > 0 {
            self.sort_tracks();
            if self.selection.first().is_none() {
                if let Some(track) = self.tracks.first() {
                    self.selection = Selection::single(track.id);
                }
            }
        }
    }

    /// Заменить библиотеку результатом чтения файлов.
    ///
    /// Если ничего не нашлось (например, перетащили картинку), список не
    /// обнуляем: лучше оставить то, что уже открыто, и сказать об ошибке.
    pub fn apply_scan(&mut self, result: ScanResult) {
        if result.tracks.is_empty() {
            self.errors = result.errors;
            return;
        }
        self.errors = result.errors;
        self.tracks = result.tracks;
        self.sort_tracks();
        self.selection = self
            .tracks
            .first()
            .map(|track| Selection::single(track.id))
            .unwrap_or_default();
    }

    /// Убрать трек из списка (файл на диске не трогаем).
    pub fn remove(&mut self, id: TrackId) {
        self.tracks.retain(|track| track.id != id);
        if !self.selection.contains(id) {
            return;
        }
        self.selection = self
            .tracks
            .first()
            .map(|track| Selection::single(track.id))
            .unwrap_or_default();
    }

    /// Убрать всё выделенное из списка.
    pub fn remove_selected(&mut self) {
        let ids: Vec<TrackId> = self.selected_tracks().map(|track| track.id).collect();
        if ids.is_empty() {
            return;
        }
        self.tracks.retain(|track| !ids.contains(&track.id));
        self.selection = self
            .tracks
            .first()
            .map(|track| Selection::single(track.id))
            .unwrap_or_default();
    }

    fn sort_tracks(&mut self) {
        let ascending = self.ascending;
        let key = self.sort_key;
        self.tracks.sort_by(|left, right| {
            let ordering = match key {
                SortKey::Number => left.id.get().cmp(&right.id.get()),
                SortKey::File => key_of(left).cmp(&key_of(right)),
                SortKey::Artist => compare_text(&left.artist, &right.artist),
                SortKey::Title => compare_text(&left.title, &right.title),
                SortKey::Album => compare_text(&left.album, &right.album),
                SortKey::Year => left.year.cmp(&right.year),
                SortKey::TrackNumber => left.track_number.cmp(&right.track_number),
                SortKey::Genre => compare_text(
                    left.genre.as_deref().unwrap_or_default(),
                    right.genre.as_deref().unwrap_or_default(),
                ),
                SortKey::Duration => left.duration_secs.cmp(&right.duration_secs),
                SortKey::Format => left.format.cmp(&right.format),
                SortKey::Bitrate => bitrate(left).cmp(&bitrate(right)),
                SortKey::Size => size(left).cmp(&size(right)),
            };
            if ascending {
                ordering
            } else {
                ordering.reverse()
            }
        });
    }
}

/// Подпись записи: сколько файлов и какие поля затронуты.
/// Подпись для действия: та же, что при первой записи в историю.
fn history_label(action: &HistoryAction) -> HistoryLabel {
    match action {
        HistoryAction::Write(undo) => write_label(&undo.items),
        HistoryAction::Cover(undo) => HistoryLabel::Cover {
            count: undo.items.len(),
        },
        HistoryAction::Rename(items) => HistoryLabel::Rename { count: items.len() },
    }
}

fn write_label(items: &[UndoItem]) -> HistoryLabel {
    let mut fields: Vec<TagField> = items.iter().map(|item| item.field).collect();
    fields.sort_by_key(|field| field.label());
    fields.dedup();
    HistoryLabel::Tags {
        count: items.len(),
        more: fields.len() > 3,
        fields,
    }
}

fn bitrate(track: &Track) -> u32 {
    track
        .file
        .as_ref()
        .map(|file| file.bitrate_kbps)
        .unwrap_or(0)
}

fn size(track: &Track) -> u64 {
    track.file.as_ref().map(|file| file.size_bytes).unwrap_or(0)
}

fn key_of(track: &Track) -> String {
    track
        .file
        .as_ref()
        .map(|file| file.file_name().to_lowercase())
        .unwrap_or_else(|| track.title.to_lowercase())
}

fn compare_text(left: &str, right: &str) -> std::cmp::Ordering {
    left.to_lowercase().cmp(&right.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use metamus_core::RenameDone;

    fn rename(track: u64) -> RenameDone {
        RenameDone {
            track: TrackId::new(track),
            from: PathBuf::from(format!("/tmp/old-{track}.mp3")),
            to: PathBuf::from(format!("/tmp/new-{track}.mp3")),
            created_dirs: Vec::new(),
        }
    }

    fn empty_write() -> WriteUndo {
        WriteUndo { items: Vec::new() }
    }

    fn empty_cover() -> CoverUndo {
        CoverUndo { items: Vec::new() }
    }

    fn scan_error(message: &str) -> ScanError {
        ScanError {
            path: PathBuf::from("/tmp/a.flac"),
            message: message.to_string(),
        }
    }

    #[test]
    fn replace_scan_resets_errors_and_append_keeps_them() {
        let mut library = Library::new();
        let id = library.begin_scan();
        library.finish_scan(
            id,
            ScanMode::Replace,
            ScanResult {
                errors: vec![scan_error("a")],
                ..ScanResult::default()
            },
        );
        assert_eq!(library.errors().len(), 1);

        let id = library.begin_scan();
        library.finish_scan(
            id,
            ScanMode::Append,
            ScanResult {
                errors: vec![scan_error("b")],
                ..ScanResult::default()
            },
        );
        assert_eq!(library.errors().len(), 2);

        let id = library.begin_scan();
        library.finish_scan(
            id,
            ScanMode::Replace,
            ScanResult {
                errors: vec![scan_error("c")],
                ..ScanResult::default()
            },
        );
        assert_eq!(library.errors().len(), 1);
        assert_eq!(library.errors()[0].message, "c");
    }

    #[test]
    fn scans_finish_in_start_order_and_loading_waits_for_all() {
        let mut library = Library::new();
        let first = library.begin_scan();
        let second = library.begin_scan();
        assert!(library.is_loading());

        library.finish_scan(
            second,
            ScanMode::Append,
            ScanResult {
                tracks: Vec::new(),
                errors: vec![scan_error("новый")],
            },
        );
        // Второй скан завершился, первый ещё идёт: индикатор не гаснет,
        // а готовый результат ждёт порядка запуска.
        assert!(library.is_loading());
        assert!(library.errors().is_empty());

        library.finish_scan(
            first,
            ScanMode::Replace,
            ScanResult {
                tracks: Vec::new(),
                errors: vec![scan_error("старый")],
            },
        );
        assert!(!library.is_loading());
        // Старый скан применился первым: его ошибка идёт до ошибки нового.
        assert_eq!(library.errors().len(), 2);
        assert_eq!(library.errors()[0].message, "старый");
        assert_eq!(library.errors()[1].message, "новый");
    }

    #[test]
    fn next_tag_write_forgets_rename_undo() {
        let mut library = Library::new();
        library.record_rename(vec![rename(1)]);
        assert!(library.last_rename().is_some());

        library.record_write(WriteUndo { items: Vec::new() });
        assert!(library.last_rename().is_none());
    }

    #[test]
    fn rename_replaces_previous_tag_undo() {
        let mut library = Library::new();
        library.record_write(WriteUndo { items: Vec::new() });
        assert!(library.last_write().is_some());

        library.record_rename(vec![rename(2)]);
        assert!(library.last_write().is_none());
        assert_eq!(library.last_rename().map(|items| items.len()), Some(1));
    }

    #[test]
    fn clearing_rename_undo_is_explicit() {
        let mut library = Library::new();
        library.record_rename(vec![rename(3)]);
        library.clear_last_rename();
        assert!(library.last_rename().is_none());
    }

    #[test]
    fn history_keeps_order_and_drops_oldest_over_20() {
        let mut library = Library::new();
        let fields = [
            TagField::Title,
            TagField::Artist,
            TagField::Album,
            TagField::Genre,
        ];
        for index in 0..25u64 {
            library.record_write(WriteUndo::single(UndoItem {
                track: TrackId::new(index + 1),
                path: PathBuf::from(format!("/tmp/metamus-history-{index}.flac")),
                field: fields[index as usize % fields.len()],
                previous: None,
                next: None,
            }));
        }

        let limit = crate::settings::DEFAULT_HISTORY_LIMIT;
        assert_eq!(library.history_len(), limit);
        // Первые пять записей вытеснены, порядок оставшихся сохранён.
        assert_eq!(library.history()[0].label(), "Tags · 1 · Artist");
        assert_eq!(library.history()[limit - 1].label(), "Tags · 1 · Title");
    }

    #[test]
    fn undo_moves_the_entry_to_redo_and_redo_returns_it() {
        let mut library = Library::new();
        library.record_write(empty_write());
        let plan = library.prepare_undo(0, true).unwrap();
        library.finish_undo(plan.index, Vec::new(), UndoReport::default(), None);
        assert_eq!(library.history_len(), 0);
        assert_eq!(library.redo().len(), 1);

        let (_, action) = library.prepare_redo().unwrap();
        let report = UndoReport {
            actions: vec!["Tags · 0".to_string()],
            ..UndoReport::default()
        };
        library.finish_redo(None, Vec::new(), report);
        assert_eq!(library.history_len(), 1);
        assert_eq!(library.redo().len(), 0);
        assert!(matches!(action, HistoryAction::Write(_)));
    }

    #[test]
    fn history_revision_changes_for_menu_rebuild() {
        let mut library = Library::new();
        assert_eq!(library.history_revision(), 0);
        library.record_write(empty_write());
        assert_eq!(library.history_revision(), 1);
        let plan = library.prepare_undo(0, true).unwrap();
        library.finish_undo(0, Vec::new(), UndoReport::default(), None);
        assert_eq!(library.history_revision(), 2);
        assert_eq!(plan.entries.len(), 1);
    }

    #[test]
    fn failed_undo_keeps_the_history_entry() {
        let mut library = Library::new();
        library.record_write(empty_write());
        let plan = library.prepare_undo(0, true).unwrap();
        let report = UndoReport {
            errors: vec!["a.flac: не перечитан".to_string()],
            ..UndoReport::default()
        };
        let remaining = Some((0, HistoryAction::Write(empty_write())));
        library.finish_undo(plan.index, Vec::new(), report, remaining);
        // Ошибка отката не должна молча выкидывать запись из истории.
        assert_eq!(library.history_len(), 1);
        assert_eq!(library.history_revision(), 2);
        assert!(!library.is_writing());
    }

    #[test]
    fn partial_undo_keeps_only_the_unfinished_action() {
        let mut library = Library::new();
        library.record_write(empty_write());
        library.record_write(WriteUndo {
            items: vec![UndoItem {
                track: TrackId::new(1),
                path: PathBuf::from("/tmp/a.flac"),
                field: TagField::Title,
                previous: None,
                next: None,
            }],
        });
        let plan = library.prepare_undo(0, false).unwrap();
        let report = UndoReport {
            errors: vec!["b.flac: занято".to_string()],
            ..UndoReport::default()
        };
        // Верхнее действие откатилось, нижнее осталось с одним элементом.
        let remaining = Some((1, HistoryAction::Cover(empty_cover())));
        library.finish_undo(plan.index, Vec::new(), report, remaining);
        assert_eq!(library.history_len(), 1);
        assert!(matches!(
            &library.history()[0].action,
            HistoryAction::Cover(_)
        ));
        // Подпись соответствует остатку, а не всей прежней операции.
        assert_eq!(library.history()[0].label(), "Cover · 0");
        // Недоделанное действие снова последнее: его можно повторить.
        assert!(library.prepare_undo(0, true).is_ok());
    }

    #[test]
    fn write_gate_blocks_second_click() {
        let mut library = Library::new();
        assert!(library.begin_write("сохраняю…"));
        assert!(!library.begin_write("сохраняю…"));
        assert!(library.is_writing());
        assert_eq!(library.write_status(), Some("сохраняю…"));

        library.finish_write(Some("записано 1, пропущено 0".to_string()));
        assert!(!library.is_writing());
        assert_eq!(library.write_status(), Some("записано 1, пропущено 0"));
    }

    #[test]
    fn history_keeps_batch_detail() {
        let mut library = Library::new();
        library.record_write_with_detail(
            empty_write(),
            Some(Message::raw(
                "записано 2, пропущено 1, не удалось 1: bad.flac",
            )),
        );
        assert_eq!(
            library.history()[0].detail().as_deref(),
            Some("записано 2, пропущено 1, не удалось 1: bad.flac")
        );
    }

    #[test]
    fn undo_plan_keeps_history_until_background_finishes() {
        let mut library = Library::new();
        library.record_write(empty_write());
        library.record_cover_write(empty_cover());
        library.record_write(empty_write());

        let plan = library.prepare_undo(1, false).unwrap();
        assert_eq!(
            plan.entries
                .iter()
                .map(|(label, _)| label.as_str())
                .collect::<Vec<_>>(),
            vec!["Tags · 0", "Cover · 0"]
        );
        // Пока фоновый откат не вернулся, история цела и запись заблокирована.
        assert_eq!(library.history_len(), 3);
        assert!(library.is_writing());

        let report = UndoReport {
            actions: plan
                .entries
                .iter()
                .map(|(label, _)| label.clone())
                .collect(),
            ..UndoReport::default()
        };
        library.finish_undo(1, Vec::new(), report, None);
        assert_eq!(library.history_len(), 1);
        assert!(matches!(
            &library.history()[0].action,
            HistoryAction::Write(_)
        ));
        assert!(!library.is_writing());
    }

    #[test]
    fn undo_only_last_refuses_older_without_touching_history() {
        let mut library = Library::new();
        library.record_write(empty_write());
        library.record_cover_write(empty_cover());
        library.record_write(empty_write());

        assert!(library.prepare_undo(1, true).is_err());
        assert_eq!(library.history_len(), 3);
        assert!(!library.is_writing());
        assert!(library.prepare_undo(4, false).is_err());
    }

    #[test]
    fn clear_process_only_removes_matching_label() {
        let mut library = Library::new();
        library.set_process(Some(ProcessStatus {
            label: Message::raw("Конвертирую"),
            current: 1,
            total: 2,
        }));
        library.clear_process("Ищу текст");
        assert!(library.process().is_some());

        library.set_process(Some(ProcessStatus {
            label: Message::raw("Ищу текст"),
            current: 1,
            total: 2,
        }));
        library.clear_process("Ищу текст");
        assert!(library.process().is_none());
    }
}
