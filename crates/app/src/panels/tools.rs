//! Инструменты таблицы: автонумерация, CSV и переименование.
//!
//! Открываются из меню правого клика по шапке таблицы. Любая опасная
//! операция сначала показывает план: что и у кого изменится. Применение —
//! только явной кнопкой, запись тегов идёт пачкой с откатом при ошибке,
//! переименование не выходит за пределы папки и не перезаписывает файлы.

use metamus_i18n::t;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::process::Command;

use gpui::{
    div, prelude::*, px, AnyElement, Context, Entity, FocusHandle, KeyDownEvent, MouseButton,
    Render, SharedString, Window,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{h_flex, v_flex, ActiveTheme, Theme, WindowExt};
use metamus_core::{
    apply_field_edits, apply_renames, csv_import_plan, export_csv, numbering_plan, parse_csv,
    rename_plan, replace_plan, CsvImportPlan, FieldEdit, NumberingPlan, RenamePlan, ReplaceField,
    ReplacePlan, Track, TrackId, DEFAULT_RENAME_TEMPLATE, REPLACE_FIELDS,
};

use crate::model::{Library, UndoItem, WriteUndo};
use crate::panels::{
    chip, close_button, dialog_footer, primary_button, secondary_button, section_heading,
};
use crate::theme;

/// Что именно попадёт в операцию, если выделения нет.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    Selected,
    All,
}

impl Scope {
    fn note(self) -> &'static str {
        match self {
            Self::Selected => t("выделенные"),
            Self::All => t("весь список"),
        }
    }
}

#[derive(Clone)]
struct NumberingState {
    plan: NumberingPlan,
    scope: Scope,
}

#[derive(Clone)]
struct ExportState {
    tracks: Vec<Track>,
    scope: Scope,
}

#[derive(Clone)]
struct ImportState {
    plan: CsvImportPlan,
    source: PathBuf,
}

#[derive(Clone)]
struct RenameState {
    plan: RenamePlan,
    scope: Scope,
}

#[derive(Clone)]
struct ReplaceState {
    plan: ReplacePlan,
    scope: Scope,
}

#[derive(Clone)]
enum Mode {
    Numbering(NumberingState),
    Export(ExportState),
    Import(ImportState),
    Rename(RenameState),
    Replace(ReplaceState),
}

/// Наложение поверх таблицы: предпросмотр и явное применение.
pub struct ToolsPanel {
    model: Entity<Library>,
    mode: Option<Mode>,
    template: Option<Entity<InputState>>,
    find: Option<Entity<InputState>>,
    replacement: Option<Entity<InputState>>,
    replace_fields: [bool; REPLACE_FIELDS.len()],
    case_sensitive: bool,
    export_delimiter: char,
    busy: bool,
    /// Ошибка последней попытки — остаётся в диалоге, пока его не закроют.
    notice: Option<String>,
    /// Фокус на самом наложении: Esc работает и в режимах без поля ввода.
    focus: FocusHandle,
    /// Передать фокус наложению после ближайшего кадра.
    request_focus: bool,
}

impl ToolsPanel {
    pub fn new(model: Entity<Library>, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        Self {
            model,
            mode: None,
            template: None,
            find: None,
            replacement: None,
            replace_fields: default_replace_fields(),
            case_sensitive: false,
            export_delimiter: ';',
            busy: false,
            notice: None,
            focus: cx.focus_handle(),
            request_focus: false,
        }
    }

    pub fn is_open(&self) -> bool {
        self.mode.is_some()
    }

    /// Выделенные в порядке таблицы; если ничего не выбрано — весь список.
    fn targets(&self, cx: &Context<Self>) -> (Vec<Track>, Scope) {
        let library = self.model.read(cx);
        let selected: Vec<Track> = library.selected_tracks().cloned().collect();
        if selected.is_empty() {
            (library.tracks().to_vec(), Scope::All)
        } else {
            (selected, Scope::Selected)
        }
    }

    pub fn open_numbering(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let (tracks, scope) = self.targets(cx);
        let refs: Vec<&Track> = tracks.iter().collect();
        self.mode = Some(Mode::Numbering(NumberingState {
            plan: numbering_plan(&refs),
            scope,
        }));
        self.notice = None;
        self.request_focus = true;
        cx.notify();
    }

    pub fn open_export(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let (tracks, scope) = self.targets(cx);
        self.mode = Some(Mode::Export(ExportState { tracks, scope }));
        self.notice = None;
        self.request_focus = true;
        cx.notify();
    }

    /// Системный диалог выбора CSV, разбор в фоне, затем предпросмотр.
    pub fn open_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        // Импорт ищет строки по path во всём открытом списке: CSV может
        // содержать и невыделенные треки.
        let tracks = self.model.read(cx).tracks().to_vec();
        self.busy = true;
        self.notice = None;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let output = cx
                .background_executor()
                .spawn(async {
                    Command::new("osascript")
                        .arg("-e")
                        .arg(t("POSIX path of (choose file with prompt \"Выберите CSV для импорта\" of type {\"public.text\"})"))
                        .output()
                })
                .await;
            let path = match output {
                Ok(output) if output.status.success() => {
                    String::from_utf8_lossy(&output.stdout).trim().to_string()
                }
                // Отмена в системном диалоге — тихо.
                _ => String::new(),
            };
            if path.is_empty() {
                this.update_in(cx, |this, _, cx| {
                    this.busy = false;
                    cx.notify();
                })
                .ok();
                return;
            }
            let source = PathBuf::from(&path);
            let read_path = PathBuf::from(&path);
            let result = cx
                .background_executor()
                .spawn(async move {
                    let text = std::fs::read_to_string(&read_path)
                        .map_err(|error| metamus_i18n::fill(t("не удалось прочитать CSV: {error}"), &[("error", &(error))]))?;
                    let document = parse_csv(&text)?;
                    let refs: Vec<&Track> = tracks.iter().collect();
                    Ok::<CsvImportPlan, String>(csv_import_plan(&document, &refs))
                })
                .await;

            match result {
                Ok(plan) => {
                    this.update_in(cx, move |this, _, cx| {
                        this.busy = false;
                        this.mode = Some(Mode::Import(ImportState { plan, source }));
                        this.request_focus = true;
                        cx.notify();
                    })
                    .ok();
                }
                Err(error) => {
                    this.update_in(cx, move |this, window, cx| {
                        this.busy = false;
                        this.notice = Some(error.clone());
                        window.push_notification(error, cx);
                        cx.notify();
                    })
                    .ok();
                }
            }
        })
        .detach();
    }

    pub fn open_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.template.is_none() {
            let state = cx.new(|cx| {
                InputState::new(window, cx).default_value(DEFAULT_RENAME_TEMPLATE.to_string())
            });
            cx.subscribe_in(
                &state,
                window,
                |this, _input, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => this.refresh_rename(cx),
                    InputEvent::PressEnter { .. } => this.apply_current(window, cx),
                    _ => {}
                },
            )
            .detach();
            self.template = Some(state);
        }
        self.notice = None;
        self.refresh_rename(cx);

        if let Some(state) = self.template.clone() {
            window.defer(cx, move |window, cx| {
                state.update(cx, |input, cx| input.focus(window, cx));
            });
        }
        cx.notify();
    }

    /// Пересчитать план переименования по текущему тексту шаблона.
    fn refresh_rename(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(template) = self.template.as_ref() else {
            return;
        };
        let text = template.read(cx).value().to_string();
        let (tracks, scope) = self.targets(cx);
        let refs: Vec<&Track> = tracks.iter().collect();
        let plan = rename_plan(&refs, &text);
        match self.mode.as_mut() {
            Some(Mode::Rename(state)) => state.plan = plan,
            _ => self.mode = Some(Mode::Rename(RenameState { plan, scope })),
        }
        cx.notify();
    }

    pub fn open_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.find.is_none() {
            let state = cx.new(|cx| InputState::new(window, cx));
            cx.subscribe_in(
                &state,
                window,
                |this, _input, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => this.refresh_replace(cx),
                    InputEvent::PressEnter { .. } => this.apply_current(window, cx),
                    _ => {}
                },
            )
            .detach();
            self.find = Some(state);
        }
        if self.replacement.is_none() {
            let state = cx.new(|cx| InputState::new(window, cx));
            cx.subscribe_in(
                &state,
                window,
                |this, _input, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => this.refresh_replace(cx),
                    InputEvent::PressEnter { .. } => this.apply_current(window, cx),
                    _ => {}
                },
            )
            .detach();
            self.replacement = Some(state);
        }
        self.notice = None;
        self.refresh_replace(cx);
        if let Some(state) = self.find.clone() {
            window.defer(cx, move |window, cx| {
                state.update(cx, |input, cx| input.focus(window, cx));
            });
        }
        cx.notify();
    }

    /// Пересчитать предпросмотр замены по текущим полям и галочкам.
    fn refresh_replace(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let (Some(find), Some(replacement)) = (self.find.as_ref(), self.replacement.as_ref())
        else {
            return;
        };
        let find = find.read(cx).value().to_string();
        let replacement = replacement.read(cx).value().to_string();
        let flags = self.replace_fields;
        let fields: Vec<ReplaceField> = REPLACE_FIELDS
            .iter()
            .enumerate()
            .filter(|(index, _)| flags[*index])
            .map(|(_, field)| *field)
            .collect();
        let (tracks, scope) = self.targets(cx);
        let refs: Vec<&Track> = tracks.iter().collect();
        let plan = replace_plan(&refs, &find, &replacement, &fields, self.case_sensitive);
        match self.mode.as_mut() {
            Some(Mode::Replace(state)) => state.plan = plan,
            _ => self.mode = Some(Mode::Replace(ReplaceState { plan, scope })),
        }
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.mode = None;
        self.notice = None;
        cx.notify();
    }

    fn apply_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        match self.mode.clone() {
            Some(Mode::Numbering(state)) => self.apply_numbering(state, window, cx),
            Some(Mode::Export(_)) => self.save_export(window, cx),
            Some(Mode::Import(state)) => self.apply_import(state, window, cx),
            Some(Mode::Rename(state)) => self.apply_rename(state, window, cx),
            Some(Mode::Replace(state)) => self.apply_replace(state, window, cx),
            None => {}
        }
    }

    fn apply_numbering(
        &mut self,
        state: NumberingState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let edits = state.plan.field_edits();
        let tracks: HashMap<PathBuf, TrackId> = state
            .plan
            .edits
            .iter()
            .map(|edit| (edit.path.clone(), edit.track))
            .collect();
        self.run_tag_batch(t("автонумерация"), edits, tracks, window, cx);
    }

    fn apply_import(&mut self, state: ImportState, window: &mut Window, cx: &mut Context<Self>) {
        let edits = state.plan.field_edits();
        let tracks: HashMap<PathBuf, TrackId> = state
            .plan
            .changes
            .iter()
            .map(|change| (change.path.clone(), change.track))
            .collect();
        self.run_tag_batch(t("импорт CSV"), edits, tracks, window, cx);
    }

    fn apply_replace(&mut self, state: ReplaceState, window: &mut Window, cx: &mut Context<Self>) {
        let edits = state.plan.field_edits();
        let tracks: HashMap<PathBuf, TrackId> = state
            .plan
            .changes
            .iter()
            .map(|change| (change.path.clone(), change.track))
            .collect();
        self.run_tag_batch(t("поиск и замена"), edits, tracks, window, cx);
    }

    fn apply_rename(&mut self, state: RenameState, window: &mut Window, cx: &mut Context<Self>) {
        if !state.plan.problems.is_empty() || state.plan.changed() == 0 {
            return;
        }
        let plan = state.plan;
        self.busy = true;
        self.notice = None;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let (outcome, updated) = cx
                .background_executor()
                .spawn(async move {
                    let outcome = apply_renames(&plan);
                    let mut updated = Vec::new();
                    for done in &outcome.done {
                        if let Ok(track) = metamus_core::read_track(&done.to, done.track.get()) {
                            updated.push(track);
                        }
                    }
                    (outcome, updated)
                })
                .await;

            this.update_in(cx, move |this, window, cx| {
                this.busy = false;
                let done = outcome.done.clone();
                let count = done.len();
                this.model.update(cx, |model, cx| {
                    for track in updated {
                        model.replace_track(track);
                    }
                    if !done.is_empty() {
                        model.record_rename(done);
                    }
                    cx.notify();
                });
                if outcome.errors.is_empty() {
                    this.mode = None;
                    this.notice = None;
                    window.push_notification(
                        metamus_i18n::fill(
                            t("переименовано файлов: {count}"),
                            &[("count", &(count))],
                        ),
                        cx,
                    );
                } else {
                    let error = outcome.errors.join("; ");
                    this.notice = Some(error.clone());
                    window.push_notification(
                        metamus_i18n::fill(t("переименование: {error}"), &[("error", &(error))]),
                        cx,
                    );
                    if !outcome.rolled_back {
                        this.mode = None;
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Записать пачку тегов в фоне, затем обновить треки и журнал отмены.
    fn run_tag_batch(
        &mut self,
        action: &'static str,
        edits: Vec<FieldEdit>,
        tracks: HashMap<PathBuf, TrackId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy || edits.is_empty() {
            return;
        }
        let started = self.model.update(cx, |model, cx| {
            let started = model.begin_write(t("сохраняю…"));
            if started {
                cx.notify();
            }
            started
        });
        if !started {
            return;
        }
        self.busy = true;
        self.notice = None;
        cx.notify();

        let read_tracks = tracks.clone();
        cx.spawn_in(window, async move |this, cx| {
            let (outcome, updated) = cx
                .background_executor()
                .spawn(async move {
                    let outcome = apply_field_edits(&edits);
                    let mut seen: HashSet<PathBuf> = HashSet::new();
                    let mut updated = Vec::new();
                    for applied in &outcome.applied {
                        if !seen.insert(applied.path.clone()) {
                            continue;
                        }
                        if let Some(id) = read_tracks.get(&applied.path) {
                            if let Ok(track) = metamus_core::read_track(&applied.path, id.get()) {
                                updated.push(track);
                            }
                        }
                    }
                    (outcome, updated)
                })
                .await;

            this.update_in(cx, move |this, window, cx| {
                this.busy = false;
                let failed = !outcome.errors.is_empty();
                let rolled_back = outcome.rolled_back;
                let applied = outcome.applied.len();
                let files = outcome
                    .applied
                    .iter()
                    .map(|item| item.path.clone())
                    .collect::<HashSet<_>>()
                    .len();
                let mut undo_items = Vec::new();
                for item in &outcome.applied {
                    if let Some(track) = tracks.get(&item.path) {
                        undo_items.push(UndoItem {
                            track: *track,
                            path: item.path.clone(),
                            field: item.field,
                            previous: item.previous.clone(),
                        });
                    }
                }
                let status = if failed {
                    outcome.errors.join("; ")
                } else {
                    metamus_i18n::fill(
                        t("{action}: записано {applied} полей в {files} файлах"),
                        &[
                            ("action", &(action)),
                            ("applied", &(applied)),
                            ("files", &(files)),
                        ],
                    )
                };
                this.model.update(cx, |model, cx| {
                    for track in updated {
                        model.replace_track(track);
                    }
                    if !undo_items.is_empty() {
                        model.record_write_with_detail(
                            WriteUndo { items: undo_items },
                            Some(status.clone()),
                        );
                    }
                    model.finish_write(Some(status.clone()));
                    cx.notify();
                });

                if failed {
                    this.notice = Some(status.clone());
                    window.push_notification(format!("{action}: {status}"), cx);
                    if !rolled_back {
                        this.mode = None;
                    }
                } else {
                    this.mode = None;
                    this.notice = None;
                    window.push_notification(status, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Спросить имя файла через osascript и сохранить CSV.
    fn save_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Mode::Export(state)) = self.mode.as_ref() else {
            return;
        };
        let tracks = state.tracks.clone();
        let delimiter = self.export_delimiter;
        let refs: Vec<&Track> = tracks.iter().collect();
        let content = export_csv(&refs, delimiter);
        self.busy = true;
        self.notice = None;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let output = cx
                .background_executor()
                .spawn(async {
                    Command::new("osascript")
                        .arg("-e")
                        .arg(t("POSIX path of (choose file name with prompt \"Куда сохранить CSV\" default name \"metamus.csv\")"))
                        .output()
                })
                .await;
            let path = match output {
                Ok(output) if output.status.success() => {
                    String::from_utf8_lossy(&output.stdout).trim().to_string()
                }
                _ => String::new(),
            };
            if path.is_empty() {
                this.update_in(cx, |this, _, cx| {
                    this.busy = false;
                    cx.notify();
                })
                .ok();
                return;
            }
            let result = std::fs::write(&path, content.as_bytes());
            this.update_in(cx, move |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(()) => {
                        this.mode = None;
                        this.notice = None;
                        window.push_notification(metamus_i18n::fill(t("CSV сохранён: {path}"), &[("path", &(path))]), cx);
                    }
                    Err(error) => {
                        let message = metamus_i18n::fill(t("не удалось сохранить: {error}"), &[("error", &(error))]);
                        this.notice = Some(message.clone());
                        window.push_notification(format!("CSV: {message}"), cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn body(&self, mode: &Mode, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        match mode {
            Mode::Numbering(state) => numbering_body(state, theme),
            Mode::Export(state) => self.export_body(state, theme, cx),
            Mode::Import(state) => import_body(state, theme),
            Mode::Rename(state) => self.rename_body(state, theme),
            Mode::Replace(state) => self.replace_body(state, theme, cx),
        }
    }

    fn export_body(
        &self,
        state: &ExportState,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let semi = chip(
            "tools-delim-semi",
            ";",
            self.export_delimiter == ';',
            cx.listener(|this, _, _, cx| {
                this.export_delimiter = ';';
                cx.notify();
            }),
            cx,
        );
        let comma = chip(
            "tools-delim-comma",
            ",",
            self.export_delimiter == ',',
            cx.listener(|this, _, _, cx| {
                this.export_delimiter = ',';
                cx.notify();
            }),
            cx,
        );

        // Предпросмотр теми же байтами, что уйдут в файл; сохраняем те же
        // правила CSV, чтобы вид не расходился с результатом.
        let sample_len = state.tracks.len().min(10);
        let sample: Vec<&Track> = state.tracks.iter().take(sample_len).collect();
        let mut preview = export_csv(&sample, self.export_delimiter);
        if state.tracks.len() > sample_len {
            let rest = state.tracks.len() - sample_len;
            preview.push_str(&metamus_i18n::fill(
                t("\n… ещё {} {}"),
                &[("0", &(rest)), ("1", &(tracks_word(rest)))],
            ));
        }

        v_flex()
            .h_full()
            .gap(theme::SECTION_GAP)
            .child(note(
                metamus_i18n::fill(t("{} · {} {}. В CSV попадут все столбцы: путь, теги, длительность, формат, битрейт, размер."), &[("0", &(state.scope.note())), ("1", &(state.tracks.len())), ("2", &(tracks_word(state.tracks.len())))]),
                theme,
            ))
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(field_label(t("Разделитель"), theme))
                    .child(semi)
                    .child(comma),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .gap_2()
                    .p_3()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .flex_none()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(section_heading(t("Предпросмотр CSV"), theme))
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(theme.muted_foreground)
                                    .child(format!(
                                        "{} {}",
                                        state.tracks.len(),
                                        tracks_word(state.tracks.len())
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .id("tools-csv-preview")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .text_size(px(10.5))
                            .line_height(px(15.))
                            .text_color(theme.foreground.opacity(0.82))
                            .whitespace_normal()
                            .child(preview),
                    ),
            )
            .child(note(
                t("duration — секунды, size — байты, bitrate — кбит/с."),
                theme,
            ))
            .child(note(
                t("Файлы музыки не меняются. Имя и место спросит системный диалог."),
                theme,
            ))
            .into_any_element()
    }

    fn rename_body(&self, state: &RenameState, theme: &Theme) -> AnyElement {
        let mut body = v_flex().gap(theme::SECTION_GAP);
        if let Some(input) = self.template.as_ref() {
            body = body.child(labeled_input("Шаблон", input, theme));
        }
        body = body
            .child(
                div()
                    .text_size(px(10.5))
                    .line_height(px(15.))
                    .text_color(theme.muted_foreground)
                    .whitespace_normal()
                    .child(
                        "{track:02} {artist} {title} {album} {album_artist} {disc:02} {year} {format} {ext}",
                    ),
            )
            .child(note(
                t("Подпапки: {album_artist}/{album}/{track:02} {title}. Выход за папку трека запрещён."),
                theme,
            ))
            .child(note(
                metamus_i18n::fill(t("{} · изменится {}, без изменений {}. Занятые имена блокируют операцию."), &[("0", &(state.scope.note())), ("1", &(state.plan.changed())), ("2", &(state.plan.items.len().saturating_sub(state.plan.changed())))]),
                theme,
            ));

        if !state.plan.problems.is_empty() {
            body = body.child(danger_box(
                t("Пока нельзя применить"),
                &state.plan.problems,
                theme,
            ));
        }
        if state.plan.items.is_empty() {
            body = body.child(note(
                t("Некого переименовывать: в списке нет файлов."),
                theme,
            ));
        } else {
            body = body.child(
                v_flex()
                    .gap_1()
                    .children(state.plan.items.iter().map(|item| {
                        h_flex()
                            .gap_2()
                            .items_center()
                            .min_h(theme::ROW_HEIGHT)
                            .min_w_0()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_size(px(12.))
                                    .text_color(theme.muted_foreground)
                                    .child(item.old_name.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(10.5))
                                    .text_color(theme.muted_foreground)
                                    .child("→"),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_size(px(12.))
                                    .text_color(if item.unchanged {
                                        theme.muted_foreground
                                    } else {
                                        theme.foreground
                                    })
                                    .child(item.new_name.clone()),
                            )
                            .when(item.unchanged, |row| {
                                row.child(
                                    div()
                                        .flex_none()
                                        .text_size(px(10.5))
                                        .text_color(theme.muted_foreground)
                                        .child(t("Без изменений")),
                                )
                            })
                            .into_any_element()
                    })),
            );
        }
        body.into_any_element()
    }

    fn replace_body(
        &self,
        state: &ReplaceState,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut body = v_flex().gap(theme::SECTION_GAP);
        if let Some(find) = self.find.as_ref() {
            body = body.child(labeled_input("Найти", find, theme));
        }
        if let Some(replacement) = self.replacement.as_ref() {
            body = body.child(labeled_input("Заменить на", replacement, theme));
        }

        let flags = self.replace_fields;
        let field_chips: Vec<_> = REPLACE_FIELDS
            .iter()
            .enumerate()
            .map(|(index, field)| {
                chip(
                    gpui::ElementId::named_usize("replace-field", index),
                    field.label(),
                    flags[index],
                    cx.listener(move |this, _, _, cx| {
                        this.replace_fields[index] = !this.replace_fields[index];
                        this.refresh_replace(cx);
                    }),
                    cx,
                )
            })
            .collect();
        body = body.child(
            v_flex()
                .gap_2()
                .child(section_heading(t("Поля"), theme))
                .child(h_flex().gap_1().flex_wrap().children(field_chips)),
        );

        body = body.child(chip(
            "replace-case",
            t("Учитывать регистр"),
            self.case_sensitive,
            cx.listener(|this, _, _, cx| {
                this.case_sensitive = !this.case_sensitive;
                this.refresh_replace(cx);
            }),
            cx,
        ));

        body = body
            .child(note(
                t("Замена литеральная, без regex. Пустая замена удаляет найденное; пустое «найти» ничего не меняет."),
                theme,
            ))
            .child(note(
                metamus_i18n::fill(t("{} · изменений: {} у {} {}."), &[("0", &(state.scope.note())), ("1", &(state.plan.changes.len())), ("2", &(state.plan.tracks)), ("3", &(tracks_word(state.plan.tracks)))]),
                theme,
            ));

        if state.plan.changes.is_empty() {
            body = body.child(note(
                t("Совпадений нет. Проверьте «найти», регистр и выбранные поля."),
                theme,
            ));
            return body.into_any_element();
        }

        body = body.child(
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .h(theme::ROW_HEIGHT)
                        .gap_2()
                        .px_2()
                        .items_center()
                        .text_size(px(10.5))
                        .text_color(theme.muted_foreground)
                        .child(div().w(px(132.)).flex_none().child(t("Файл")))
                        .child(div().w(theme::LABEL_WIDTH).flex_none().child(t("Поле")))
                        .child(div().flex_1().min_w_0().child(t("Было")))
                        .child(div().w(px(10.)).flex_none().child(""))
                        .child(div().flex_1().min_w_0().child(t("Станет"))),
                )
                .children(state.plan.changes.iter().map(|change| {
                    h_flex()
                        .h(px(30.))
                        .gap_2()
                        .items_center()
                        .min_w_0()
                        .px_2()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.background)
                        .child(
                            div()
                                .w(px(132.))
                                .flex_none()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(10.5))
                                .text_color(theme.muted_foreground)
                                .child(change.file.clone()),
                        )
                        .child(
                            div()
                                .w(theme::LABEL_WIDTH)
                                .flex_none()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(10.5))
                                .text_color(theme.muted_foreground)
                                .child(change.field.label()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(12.))
                                .text_color(theme.muted_foreground)
                                .child(change.previous.clone()),
                        )
                        .child(
                            div()
                                .w(px(10.))
                                .flex_none()
                                .text_size(px(10.5))
                                .text_color(theme.muted_foreground)
                                .child("→"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(12.))
                                .text_color(theme.foreground)
                                .child(if change.next.is_empty() {
                                    "—".to_string()
                                } else {
                                    change.next.clone()
                                }),
                        )
                        .into_any_element()
                })),
        );
        body.into_any_element()
    }
}

impl Render for ToolsPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.mode.is_none() {
            self.request_focus = false;
            return div().into_any_element();
        }
        // В режимах без полей ввода (нумерация, экспорт) фокус
        // остаётся у таблицы — без него Esc до наложения не доходит.
        if self.request_focus {
            self.request_focus = false;
            let focus = self.focus.clone();
            window.defer(cx, move |window, _| focus.focus(window));
        }
        let Some(mode) = self.mode.as_ref() else {
            return div().into_any_element();
        };
        let theme = cx.theme().clone();
        let (title, subtitle, apply_disabled, height) = match mode {
            Mode::Numbering(state) => (
                t("Автонумерация"),
                format!(
                    "{} · {} {}, {} {}",
                    state.scope.note(),
                    state.plan.groups.len(),
                    groups_word(state.plan.groups.len()),
                    state.plan.edits.len(),
                    files_word(state.plan.edits.len())
                ),
                self.busy || state.plan.edits.is_empty(),
                540.,
            ),
            Mode::Export(state) => (
                t("Экспорт CSV"),
                format!(
                    "{} · {} {}",
                    state.scope.note(),
                    state.tracks.len(),
                    tracks_word(state.tracks.len())
                ),
                self.busy || state.tracks.is_empty(),
                540.,
            ),
            Mode::Import(state) => (
                t("Импорт CSV"),
                state
                    .source
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| "CSV".to_string()),
                self.busy || state.plan.changes.is_empty(),
                540.,
            ),
            Mode::Rename(state) => (
                t("Переименование по шаблону"),
                format!(
                    "{} · {} {}",
                    state.scope.note(),
                    state.plan.items.len(),
                    files_word(state.plan.items.len())
                ),
                self.busy || !state.plan.problems.is_empty() || state.plan.changed() == 0,
                540.,
            ),
            Mode::Replace(state) => (
                t("Найти и заменить"),
                metamus_i18n::fill(
                    t("{} · изменений: {}"),
                    &[
                        ("0", &(state.scope.note())),
                        ("1", &(state.plan.changes.len())),
                    ],
                ),
                self.busy || state.plan.changes.is_empty(),
                560.,
            ),
        };

        let hint = if self.busy {
            t("Работаю…").to_string()
        } else if let Some(notice) = &self.notice {
            notice.clone()
        } else {
            match mode {
                Mode::Numbering(_) => {
                    t("Порядок берётся из таблицы. Отмена — в строке состояния.").to_string()
                }
                Mode::Export(_) => {
                    t("Имя и место спросит системный диалог. Музыка не меняется.").to_string()
                }
                Mode::Import(_) => {
                    t("Пустые ячейки не применяются. Путь сопоставляется с открытым списком.")
                        .to_string()
                }
                Mode::Rename(_) => {
                    t("Подпапки — внутри папки трека. Существующие файлы не перезаписываются.")
                        .to_string()
                }
                Mode::Replace(_) => {
                    t("Замена литеральная. Отмена — в строке состояния.").to_string()
                }
            }
        };
        let body = self.body(mode, &theme, cx);
        let actions = vec![
            secondary_button(
                "tools-cancel",
                t("Отмена"),
                !self.busy,
                cx.listener(|this, _, _, cx| this.close(cx)),
                cx,
            ),
            primary_button(
                "tools-apply",
                t("Применить"),
                !apply_disabled,
                cx.listener(|this, _, window, cx| this.apply_current(window, cx)),
                cx,
            ),
        ];

        div()
            .id("tools-overlay")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close(cx);
                    cx.stop_propagation();
                }
            }))
            // Клик мимо окна: capture-фаза ловит его даже на соседней
            // панели, куда scrim наложения не достаёт.
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close(cx)))
            .occlude()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .bg(theme.overlay)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.close(cx)),
            )
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(720.))
                    .h(px(height))
                    .min_h_0()
                    .bg(theme.popover)
                    .text_color(theme.foreground)
                    .border_1()
                    .border_color(theme.border)
                    .rounded(px(10.))
                    .shadow_md()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        h_flex()
                            .flex_none()
                            .h(px(46.))
                            .px(theme::PANEL_PADDING)
                            .items_center()
                            .justify_between()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(theme.muted_foreground)
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .child(subtitle),
                                    ),
                            )
                            .child(close_button(
                                "tools-header-close",
                                cx.listener(|this, _, _, cx| this.close(cx)),
                                cx,
                            )),
                    )
                    .child(
                        div()
                            .id("tools-body")
                            .flex_1()
                            .min_h_0()
                            .p(theme::PANEL_PADDING)
                            .overflow_y_scroll()
                            .child(body),
                    )
                    .child(dialog_footer(&theme, hint, actions)),
            )
            .into_any_element()
    }
}

fn field_label(text: impl Into<SharedString>, theme: &Theme) -> AnyElement {
    div()
        .w(theme::LABEL_WIDTH)
        .flex_none()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_size(px(11.))
        .text_color(theme.muted_foreground)
        .child(text.into())
        .into_any_element()
}

fn labeled_input(label: &'static str, state: &Entity<InputState>, theme: &Theme) -> AnyElement {
    h_flex()
        .gap_2()
        .items_center()
        .child(field_label(label, theme))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h(px(30.))
                .px_2()
                .flex()
                .items_center()
                .rounded(px(6.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.input)
                .child(
                    Input::new(state)
                        .appearance(false)
                        .bordered(false)
                        .focus_bordered(false)
                        .h_full()
                        .w_full()
                        .text_size(px(12.))
                        .text_color(theme.foreground),
                ),
        )
        .into_any_element()
}

fn default_replace_fields() -> [bool; REPLACE_FIELDS.len()] {
    REPLACE_FIELDS.map(|field| {
        matches!(
            field,
            ReplaceField::Title
                | ReplaceField::Artist
                | ReplaceField::Album
                | ReplaceField::Genre
                | ReplaceField::Comment
                | ReplaceField::Composer
        )
    })
}

fn note(text: impl Into<SharedString>, theme: &Theme) -> AnyElement {
    div()
        .text_size(px(12.))
        .line_height(px(18.))
        .text_color(theme.muted_foreground)
        .whitespace_normal()
        .child(text.into())
        .into_any_element()
}

fn danger_box(title: &str, lines: &[String], theme: &Theme) -> AnyElement {
    const LIMIT: usize = 8;
    v_flex()
        .gap_1()
        .p_2()
        .rounded(px(8.))
        .bg(theme.danger.opacity(0.10))
        .border_1()
        .border_color(theme.danger.opacity(0.40))
        .child(
            div()
                .text_size(px(11.))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.danger)
                .child(title.to_string()),
        )
        .children(lines.iter().take(LIMIT).map(|line| {
            div()
                .text_size(px(11.))
                .line_height(px(15.))
                .text_color(theme.danger)
                .whitespace_normal()
                .child(line.clone())
        }))
        .when(lines.len() > LIMIT, |box_| {
            box_.child(
                div()
                    .text_size(px(11.))
                    .text_color(theme.danger)
                    .child(metamus_i18n::fill(
                        t("…и ещё {}"),
                        &[("0", &(lines.len() - LIMIT))],
                    )),
            )
        })
        .into_any_element()
}

fn numbering_body(state: &NumberingState, theme: &Theme) -> AnyElement {
    let plan = &state.plan;
    let mut body = v_flex().gap(theme::SECTION_GAP).child(note(
        t("Порядок — как в таблице. В каждый файл запишется номер трека 1..N и «всего треков» N по своей группе."),
        theme,
    ));

    if plan.groups.is_empty() {
        body = body.child(note(t("Нет треков для нумерации."), theme));
        return body.into_any_element();
    }
    if plan.edits.is_empty() {
        body = body.child(note(
            t("Все номера уже на месте — записывать нечего."),
            theme,
        ));
    }
    if plan.skipped_without_file > 0 {
        body = body.child(note(
            metamus_i18n::fill(
                t("Без файла пропущено: {} {} — писать некуда."),
                &[
                    ("0", &(plan.skipped_without_file)),
                    ("1", &(tracks_word(plan.skipped_without_file))),
                ],
            ),
            theme,
        ));
    }

    body = body.child(v_flex().gap_2().children(plan.groups.iter().map(|group| {
        v_flex()
            .gap_2()
            .p_3()
            .rounded(px(8.))
            .min_w_0()
            .overflow_hidden()
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(12.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(group.label.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(10.5))
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "{} {}",
                                group.members.len(),
                                tracks_word(group.members.len())
                            )),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .text_size(px(11.))
                    .child(
                        div()
                            .flex_none()
                            .text_color(theme.muted_foreground)
                            .child(t("было")),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_color(theme.foreground.opacity(0.82))
                            .child(group.before_label()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(theme.muted_foreground)
                            .child(t("→ станет")),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(if group.changed() > 0 {
                                theme.success
                            } else {
                                theme.muted_foreground
                            })
                            .child(group.after_label()),
                    ),
            )
            .child(
                v_flex()
                    .gap_0p5()
                    .children(group.members.iter().map(|member| {
                        let previous = member
                            .before
                            .map(|number| number.to_string())
                            .unwrap_or_else(|| "—".to_string());
                        let transition = if member.changed {
                            format!("{previous} → {}", member.after)
                        } else {
                            previous
                        };
                        h_flex()
                            .h(theme::ROW_HEIGHT)
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .w(px(26.))
                                    .flex_none()
                                    .text_size(px(11.))
                                    .text_color(theme.muted_foreground)
                                    .child(format!("{:02}", member.after)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_size(px(12.))
                                    .text_color(theme.foreground.opacity(0.86))
                                    .child(member.label.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.))
                                    .text_color(if member.changed {
                                        theme.success
                                    } else {
                                        theme.muted_foreground
                                    })
                                    .child(transition),
                            )
                            .into_any_element()
                    })),
            )
            .into_any_element()
    })));
    body.into_any_element()
}

fn import_body(state: &ImportState, theme: &Theme) -> AnyElement {
    let plan = &state.plan;
    let mut body = v_flex().gap(theme::SECTION_GAP).child(note(
        metamus_i18n::fill(
            t("Изменений: {} {}, {} {}. Без изменений: {}. Пустые ячейки не применяются."),
            &[
                ("0", &(plan.changed_tracks())),
                ("1", &(tracks_word(plan.changed_tracks()))),
                ("2", &(plan.changed_fields())),
                ("3", &(fields_word(plan.changed_fields()))),
                ("4", &(plan.unchanged)),
            ],
        ),
        theme,
    ));

    if !plan.problems.is_empty() {
        body = body.child(danger_box(t("Замечания к CSV"), &plan.problems, theme));
    }
    if !plan.missing.is_empty() {
        let mut lines: Vec<String> = plan
            .missing
            .iter()
            .take(6)
            .map(|path| metamus_i18n::fill(t("нет в списке: {path}"), &[("path", &(path))]))
            .collect();
        if plan.missing.len() > 6 {
            lines.push(metamus_i18n::fill(
                t("…и ещё {}"),
                &[("0", &(plan.missing.len() - 6))],
            ));
        }
        body = body.child(danger_box(t("Не найдены в списке"), &lines, theme));
    }
    if !plan.ignored_columns.is_empty() {
        body = body.child(note(
            metamus_i18n::fill(
                t("Не применяются (только для чтения): {}."),
                &[("0", &(plan.ignored_columns.join(", ")))],
            ),
            theme,
        ));
    }
    if plan.changes.is_empty() {
        body = body.child(note(
            t("Изменений нет: либо всё совпадает, либо подходящих строк не нашлось."),
            theme,
        ));
        return body.into_any_element();
    }

    body = body.child(v_flex().gap_2().children(plan.changes.iter().map(|change| {
        v_flex()
            .gap_2()
            .min_w_0()
            .overflow_hidden()
            .p_3()
            .rounded(px(8.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(theme.foreground)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(change.label.clone()),
            )
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.muted_foreground)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(change.path.display().to_string()),
            )
            .children(change.fields.iter().map(|field| {
                h_flex()
                    .h(theme::ROW_HEIGHT)
                    .gap_2()
                    .items_center()
                    .min_w_0()
                    .child(field_label(field.label, theme))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .child(if field.previous.is_empty() {
                                "—".to_string()
                            } else {
                                field.previous.clone()
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(10.5))
                            .text_color(theme.muted_foreground)
                            .child("→"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(12.))
                            .text_color(theme.foreground)
                            .child(field.next.clone()),
                    )
                    .into_any_element()
            }))
            .into_any_element()
    })));
    body.into_any_element()
}

fn tracks_word(count: usize) -> &'static str {
    let last_two = count % 100;
    let last = count % 10;
    if (11..=14).contains(&last_two) {
        t("треков")
    } else if last == 1 {
        t("трек")
    } else if (2..=4).contains(&last) {
        t("трека")
    } else {
        t("треков")
    }
}

fn files_word(count: usize) -> &'static str {
    let last_two = count % 100;
    let last = count % 10;
    if (11..=14).contains(&last_two) {
        t("файлов")
    } else if last == 1 {
        t("файл")
    } else if (2..=4).contains(&last) {
        t("файла")
    } else {
        t("файлов")
    }
}

fn groups_word(count: usize) -> &'static str {
    let last_two = count % 100;
    let last = count % 10;
    if (11..=14).contains(&last_two) {
        t("групп")
    } else if last == 1 {
        t("группа")
    } else if (2..=4).contains(&last) {
        t("группы")
    } else {
        t("групп")
    }
}

fn fields_word(count: usize) -> &'static str {
    let last_two = count % 100;
    let last = count % 10;
    if (11..=14).contains(&last_two) {
        t("полей")
    } else if last == 1 {
        t("поле")
    } else if (2..=4).contains(&last) {
        t("поля")
    } else {
        t("полей")
    }
}
