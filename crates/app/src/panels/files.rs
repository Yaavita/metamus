//! Таблица файлов: сортировка, столбцы, выделение, удаление из списка.

use metamus_i18n::t;
use std::path::PathBuf;
use std::process::Command;

use gpui::{
    canvas, div, img, prelude::*, px, AnyElement, App, Bounds, ClickEvent, Context, DragMoveEvent,
    Entity, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent, ObjectFit, Point, Render,
    ScrollHandle, SharedString, Window,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::scroll::{Scrollbar, ScrollbarShow, ScrollbarState};
use gpui_component::tooltip::Tooltip;
use gpui_component::{h_flex, v_flex, ActiveTheme, Theme, WindowExt};
use metamus_core::{TagField, Track, TrackId};

use crate::model::{Library, SortKey, WriteUndo};
use crate::panels::{close_button, format_badge, primary_button, ToolsPanel};
use crate::selection::ClickKind;
use crate::tag_write::{self, TagOutcome};
use crate::theme;

/// Столбцы таблицы в порядке отображения.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Column {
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

/// Ширина overlay-скроллбара справа: контент не должен под него заезжать.
const SCROLLBAR_GUTTER: f32 = 12.;

pub const COLUMNS: [Column; 12] = [
    Column::Number,
    Column::File,
    Column::Artist,
    Column::Title,
    Column::Album,
    Column::Year,
    Column::TrackNumber,
    Column::Genre,
    Column::Duration,
    Column::Format,
    Column::Bitrate,
    Column::Size,
];

impl Column {
    fn index(self) -> usize {
        COLUMNS
            .iter()
            .position(|column| *column == self)
            .unwrap_or(0)
    }

    fn sort_key(self) -> SortKey {
        match self {
            Self::Number => SortKey::Number,
            Self::File => SortKey::File,
            Self::Artist => SortKey::Artist,
            Self::Title => SortKey::Title,
            Self::Album => SortKey::Album,
            Self::Year => SortKey::Year,
            Self::TrackNumber => SortKey::TrackNumber,
            Self::Genre => SortKey::Genre,
            Self::Duration => SortKey::Duration,
            Self::Format => SortKey::Format,
            Self::Bitrate => SortKey::Bitrate,
            Self::Size => SortKey::Size,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Number => t("ui.files.cover"),
            _ => self.sort_key().label(),
        }
    }

    fn width(self) -> f32 {
        match self {
            Self::Number => 44.,
            Self::File => 175.,
            Self::Artist => 120.,
            Self::Title => 190.,
            Self::Album => 110.,
            Self::Year => 44.,
            Self::TrackNumber => 48.,
            Self::Genre => 100.,
            Self::Duration => 48.,
            Self::Format => 64.,
            Self::Bitrate => 66.,
            Self::Size => 58.,
        }
    }

    fn default_visible(self) -> bool {
        matches!(
            self,
            Self::Number
                | Self::File
                | Self::Artist
                | Self::Title
                | Self::Album
                | Self::Duration
                | Self::Format
        )
    }

    /// «Обложка» и «Файл» — якорные столбцы, их нельзя спрятать.
    fn can_hide(self) -> bool {
        !matches!(self, Self::File | Self::Number)
    }

    /// Обложка — автоматический столбец, его ширину не тянем.
    fn is_resizable(self) -> bool {
        !matches!(self, Self::Number)
    }

    /// Числовые столбцы прижимаем к правому краю.
    fn right_aligned(self) -> bool {
        matches!(self, Self::Duration | Self::Bitrate | Self::Size)
    }

    /// Поле тега, которое правится прямо в ячейке этого столбца.
    ///
    /// У «Файл», «Формат», «Длит.», «Битрейт», «Размер» и «№» прямого тега
    /// нет — правка в них не открывается.
    fn tag_field(self) -> Option<TagField> {
        match self {
            Self::Artist => Some(TagField::Artist),
            Self::Title => Some(TagField::Title),
            Self::Album => Some(TagField::Album),
            Self::Year => Some(TagField::Year),
            Self::TrackNumber => Some(TagField::TrackNumber),
            Self::Genre => Some(TagField::Genre),
            Self::Number
            | Self::File
            | Self::Duration
            | Self::Format
            | Self::Bitrate
            | Self::Size => None,
        }
    }

    fn value(self, track: &Track) -> String {
        match self {
            Self::Number => String::new(),
            Self::File => track
                .file
                .as_ref()
                .map(|file| file.file_name().to_string())
                .unwrap_or_else(|| track.title.clone()),
            Self::Artist => track.artist.clone(),
            Self::Title => {
                if track.title.is_empty() {
                    track
                        .file
                        .as_ref()
                        .map(|file| file.file_name().to_string())
                        .unwrap_or_default()
                } else {
                    track.title.clone()
                }
            }
            Self::Album => track.album.clone(),
            Self::Year => track.year.map(|year| year.to_string()).unwrap_or_default(),
            Self::TrackNumber => match (track.track_number, track.total_tracks) {
                (Some(number), Some(total)) => format!("{number}/{total}"),
                (Some(number), None) => number.to_string(),
                _ => String::new(),
            },
            Self::Genre => track.genre.clone().unwrap_or_default(),
            Self::Duration => track.duration_label(),
            Self::Format => track.format.label().to_string(),
            Self::Bitrate => track
                .file
                .as_ref()
                .map(|file| metamus_i18n::fill(t("common.kbps"), &[("0", &(file.bitrate_kbps))]))
                .unwrap_or_default(),
            Self::Size => track
                .file
                .as_ref()
                .map(|file| file.size_label())
                .unwrap_or_default(),
        }
    }
}

/// Грубая оценка: значение не влезает в ячейку — покажем тултип с полным.
fn value_is_cut(value: &str, width: f32) -> bool {
    if value.is_empty() {
        return false;
    }
    // 12 px, средняя ширина глифа ~0.52 от кегля.
    value.chars().count() as f32 * 6.2 > width - 16.
}

/// Миниатюра обложки в первом столбце: 24×24, с заглушкой, если обложки нет.
fn cover_thumb(track: &Track, theme: &Theme) -> AnyElement {
    let path = track.file.as_ref().and_then(|file| file.cover_path.clone());
    match path {
        Some(path) => div()
            .flex_none()
            .size(px(24.))
            .rounded(px(3.))
            .overflow_hidden()
            .bg(theme.input)
            .child(
                img(PathBuf::from(path))
                    .object_fit(ObjectFit::Contain)
                    .size_full(),
            )
            .into_any_element(),
        None => div()
            .flex_none()
            .size(px(24.))
            .rounded(px(3.))
            .bg(theme.foreground.opacity(0.06))
            .border_1()
            .border_color(theme.border)
            .into_any_element(),
    }
}

/// Quick Look для звука. Helper активирует панель — этого достаточно, чтобы
/// аудио-превью начало играть само, без пробела и без System Events.
fn open_audio_preview(path: &std::path::Path) {
    // В бандле лежит qlpreview.app: это стандартная панель Quick Look, которая
    // сама запускает воспроизведение, не подменяет menu bar и не требует
    // System Events/Accessibility. Повторный запуск переключает уже открытую
    // панель, а не плодит helper-процессы.
    let helper = std::env::current_exe().ok().and_then(|exe| {
        let dir = exe.parent()?;
        let bundled = dir.join("../Resources/qlpreview.app/Contents/MacOS/qlpreview");
        if bundled.is_file() {
            Some(bundled)
        } else {
            let legacy = dir.join("qlpreview");
            legacy.is_file().then_some(legacy)
        }
    });
    if let Some(helper) = helper {
        let _ = Command::new(helper).arg(path).spawn();
        return;
    }
    // Запуск из cargo без бандла: обычный Quick Look без автозапуска.
    let _ = Command::new("qlmanage").arg("-p").arg(path).spawn();
}

/// Обрезать текст по доступной ширине с настоящим «…». Своими руками:
/// GPUI-овский truncate/text_ellipsis на кириллице иногда режет строку
/// посреди символа и роняет приложение (P0 из аудита 2).
fn ellipsize(value: &str, width: f32, font_size: f32) -> String {
    let char_width = (font_size * 0.52).max(1.);
    let max = ((width / char_width).floor() as usize).max(1);
    if value.chars().count() <= max {
        return value.to_string();
    }
    let mut result: String = value.chars().take(max.saturating_sub(1)).collect();
    result.push('…');
    result
}

/// Значение поля тега в том виде, в каком оно правится в ячейке.
fn field_value(track: &Track, field: TagField) -> String {
    match field {
        TagField::Artist => track.artist.clone(),
        TagField::Title => track.title.clone(),
        TagField::Album => track.album.clone(),
        TagField::Year => track.year.map(|year| year.to_string()).unwrap_or_default(),
        TagField::TrackNumber => track
            .track_number
            .map(|number| number.to_string())
            .unwrap_or_default(),
        TagField::Genre => track.genre.clone().unwrap_or_default(),
        _ => String::new(),
    }
}

/// Контекстное меню строки.
struct RowMenu {
    id: metamus_core::TrackId,
    path: Option<PathBuf>,
    position: Point<gpui::Pixels>,
}

/// Значение, которое тянется за разделитель столбца.
struct ResizeColumn {
    column: Column,
}

/// Невидимый «призрак» drag-and-drop: ресайз без картинки и без прокрутки.
struct ResizeGhost;

impl Render for ResizeGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size(px(1.))
    }
}

/// Откуда и с какой ширины начали тянуть разделитель.
#[derive(Clone, Copy)]
struct ColumnDrag {
    column: Column,
    start_x: f32,
    start_width: f32,
}

/// Диапазон строк для окна прокрутки: видимое плюс запас сверху и снизу.
/// Чистая функция, чтобы проверить края без UI.
fn row_range(
    count: usize,
    row_height: f32,
    offset: f32,
    viewport: f32,
    overscan: usize,
) -> std::ops::Range<usize> {
    if count == 0 || row_height <= 0. {
        return 0..0;
    }
    let first = (offset.max(0.) / row_height).floor() as usize;
    let first = first.saturating_sub(overscan).min(count);
    let visible = (viewport.max(0.) / row_height).ceil() as usize;
    let last = (first + visible + overscan * 2).min(count);
    first..last
}

/// Таблица файлов — главная панель окна.
pub struct FilesPanel {
    model: Entity<Library>,
    scroll: ScrollHandle,
    scrollbar: ScrollbarState,
    /// Ячейка, которую сейчас правят: поле, трек и поле ввода.
    editing: Option<(TagField, TrackId, Entity<InputState>)>,
    /// Строка, от которой ходят стрелками (последняя выбранная мышью/клавиатурой).
    cursor: Option<TrackId>,
    /// Пытались ли уже отдать фокус таблице при старте.
    focused_once: bool,
    visible: [bool; COLUMNS.len()],
    /// Текущие ширины столбцов: инициализируются из Column::width, тянутся в шапке.
    widths: [f32; COLUMNS.len()],
    /// Текущий ресайз разделителя.
    column_drag: Option<ColumnDrag>,
    /// После ресайза первый клик по заголовку не сортирует.
    suppress_sort: bool,
    chooser_open: bool,
    menu: Option<RowMenu>,
    tools: Entity<ToolsPanel>,
    /// Открыт системный выбор папки: кнопка и Cmd+O не запускают второй.
    choosing_folder: bool,
    /// Прошлый кадр: инструменты были открыты — вернуть фокус таблице.
    tools_were_open: bool,
    focus: FocusHandle,
    bounds: Bounds<gpui::Pixels>,
}

impl FilesPanel {
    pub fn new(model: Entity<Library>, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        let tools = cx.new(|cx| ToolsPanel::new(model.clone(), cx));
        // Shell рисует оверлей инструментов поверх окна, поэтому об открытии
        // и закрытии сообщаем вверх по цепочке наблюдения.
        cx.observe(&tools, |_, _, cx| cx.notify()).detach();
        Self {
            model,
            scroll: ScrollHandle::new(),
            scrollbar: ScrollbarState::default(),
            editing: None,
            cursor: None,
            focused_once: false,
            visible: COLUMNS.map(Column::default_visible),
            widths: COLUMNS.map(Column::width),
            column_drag: None,
            suppress_sort: false,
            chooser_open: false,
            menu: None,
            tools,
            choosing_folder: false,
            tools_were_open: false,
            focus: cx.focus_handle(),
            bounds: Bounds::default(),
        }
    }

    /// Открыт ли оверлей инструментов: его рисует Shell поверх всего окна.
    pub fn tools_is_open(&self, cx: &App) -> bool {
        self.tools.read(cx).is_open()
    }

    /// Панель инструментов для оверлея в Shell.
    pub fn tools_view(&self) -> Entity<ToolsPanel> {
        self.tools.clone()
    }

    pub fn open_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tools
            .update(cx, |tools, cx| tools.open_replace(window, cx));
    }

    pub fn open_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tools
            .update(cx, |tools, cx| tools.open_rename(window, cx));
    }

    pub fn open_numbering(&mut self, cx: &mut Context<Self>) {
        self.tools.update(cx, |tools, cx| tools.open_numbering(cx));
    }

    pub fn open_export(&mut self, cx: &mut Context<Self>) {
        self.tools.update(cx, |tools, cx| tools.open_export(cx));
    }

    /// «Открыть папку…»: системный диалог, затем обычное фоновое сканирование.
    /// Диалог запускается отдельным процессом, как в «Риппинге».
    pub fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.choosing_folder {
            return;
        }
        self.choosing_folder = true;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async {
                    crate::panels::ripping::choose_folder_with_prompt(t(
                        "ui.files.choose-a-music-folder",
                    ))
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.choosing_folder = false;
                match result {
                    Ok(Some(folder)) => {
                        this.model
                            .update(cx, |model, cx| model.open_paths(vec![folder], cx));
                    }
                    Ok(None) => {}
                    Err(error) => window.push_notification(error, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn open_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tools
            .update(cx, |tools, cx| tools.open_import(window, cx));
    }

    /// Идёт ли сейчас правка ячейки этого трека.
    fn editing_track(&self, id: TrackId) -> bool {
        matches!(self.editing.as_ref(), Some((_, track, _)) if *track == id)
    }

    /// Поле ввода для ячейки, если её правят прямо сейчас.
    fn editing_state(&self, field: TagField, id: TrackId) -> Option<Entity<InputState>> {
        self.editing.as_ref().and_then(|(current, track, state)| {
            if *current == field && *track == id {
                Some(state.clone())
            } else {
                None
            }
        })
    }

    /// Открыть правку значения в ячейке.
    fn start_edit(
        &mut self,
        track_id: TrackId,
        field: TagField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Пока идёт фоновая запись, вторую правку не открываем.
        if self.model.read(cx).is_writing() {
            return;
        }
        if self
            .editing
            .as_ref()
            .map(|(current, track, _)| (*current, *track))
            == Some((field, track_id))
        {
            return;
        }
        // Перешли из другой ячейки — сначала дописываем её.
        if let Some((previous_field, previous_track, previous_state)) = self.editing.clone() {
            self.commit(previous_track, previous_field, &previous_state, window, cx);
        }

        let Some(track) = self.model.read(cx).track(track_id).cloned() else {
            return;
        };
        let value = field_value(&track, field);
        let state = cx.new(|cx| InputState::new(window, cx).default_value(value));

        cx.subscribe_in(
            &state,
            window,
            move |this, input, event: &InputEvent, window, cx| {
                let ours = this
                    .editing
                    .as_ref()
                    .map(|(current, track, entity)| {
                        *current == field
                            && *track == track_id
                            && entity.entity_id() == input.entity_id()
                    })
                    .unwrap_or(false);
                if !ours {
                    return;
                }
                match event {
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        this.commit(track_id, field, input, window, cx);
                    }
                    _ => {}
                }
            },
        )
        .detach();

        self.editing = Some((field, track_id, state.clone()));
        window.defer(cx, move |window, cx| {
            let text = state.read(cx).value().to_string();
            state.update(cx, |input, cx| {
                input.set_value(text, window, cx);
                input.focus(window, cx);
            });
            window.defer(cx, move |window, cx| {
                window.dispatch_keystroke(gpui::Keystroke::parse("cmd-a").unwrap(), cx);
            });
        });
        cx.notify();
    }

    /// Записать значение в тег и перечитать трек — в фоне, чтобы таблица не
    /// замирала на медленном диске. Повторный клик во время записи отсекается
    /// общим флагом модели.
    fn commit(
        &mut self,
        track_id: TrackId,
        field: TagField,
        input: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.model.read(cx).is_writing() {
            cx.notify();
            return;
        }
        let value = input.read(cx).value().to_string();
        self.editing = None;

        let Some(track) = self.model.read(cx).track(track_id).cloned() else {
            cx.notify();
            return;
        };
        // Ничего не изменили — файл не трогаем.
        if field_value(&track, field).trim() == value.trim() {
            cx.notify();
            return;
        }
        let Some(path) = self.model.read(cx).track_path(track_id) else {
            cx.notify();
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
            cx.notify();
            return;
        }

        let targets = vec![(track_id, path)];
        let write_value = Some(value);
        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { tag_write::write_tag_value(&targets, field, write_value) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.finish_tag_write(outcome, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Обновить модель и журнал после фоновой записи одной ячейки.
    fn finish_tag_write(
        &mut self,
        outcome: TagOutcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        if failed > 0 {
            window.push_notification(
                metamus_i18n::fill(t("common.writing-detail"), &[("detail", &(detail))]),
                cx,
            );
        }
        cx.notify();
    }

    /// Индекс строки, от которой отсчитывают стрелки.
    fn current_index(&self, order: &[TrackId], library: &Library) -> Option<usize> {
        if let Some(index) = self
            .cursor
            .and_then(|cursor| order.iter().position(|id| *id == cursor))
        {
            return Some(index);
        }
        library
            .tracks()
            .iter()
            .position(|track| library.is_selected(track.id))
    }

    /// Стрелки и Home/End: одна строка или диапазон при зажатом Shift.
    fn move_selection(&mut self, key: &str, extend: bool, cx: &mut Context<Self>) {
        let (order, target) = {
            let library = self.model.read(cx);
            let order: Vec<TrackId> = library.tracks().iter().map(|track| track.id).collect();
            if order.is_empty() {
                return;
            }
            let last = order.len() - 1;
            let current = self.current_index(&order, library);
            let target = match key {
                "up" => current.map_or(last, |index| index.saturating_sub(1)),
                "down" => current.map_or(0, |index| (index + 1).min(last)),
                "home" => 0,
                "end" => last,
                _ => return,
            };
            (order, target)
        };

        let id = order[target];
        let kind = if extend {
            ClickKind::Range
        } else {
            ClickKind::Plain
        };
        self.cursor = Some(id);
        self.model.update(cx, |model, cx| {
            model.select(id, kind);
            cx.notify();
        });
        self.reveal_row(target);
        cx.notify();
    }

    /// Прокрутить таблицу так, чтобы строка была видна целиком.
    fn reveal_row(&self, index: usize) {
        let viewport = self.scroll.bounds().size.height;
        if viewport <= px(0.) {
            return;
        }
        let row_height = theme::TABLE_ROW_HEIGHT;
        let top = row_height * index as f32;
        let bottom = top + row_height;

        let mut offset = self.scroll.offset().y;
        let visible_top = -offset;
        let visible_bottom = visible_top + viewport;
        if top < visible_top {
            offset = -top;
        } else if bottom > visible_bottom {
            offset = viewport - bottom;
        }

        // Не уходим за пределы прокрутки.
        let min_offset = -self.scroll.max_offset().height;
        if offset < min_offset {
            offset = min_offset;
        }
        if offset > px(0.) {
            offset = px(0.);
        }
        let current = self.scroll.offset();
        if offset != current.y {
            self.scroll.set_offset(Point {
                x: current.x,
                y: offset,
            });
        }
    }

    /// Клик мимо строк: ниже последней строки таблицы.
    fn is_empty_area(&self, position: Point<gpui::Pixels>, cx: &Context<Self>) -> bool {
        let viewport = self.scroll.bounds();
        if viewport.size.height <= px(0.) || !viewport.contains(&position) {
            return false;
        }
        let offset = self.scroll.offset();
        let content_y = position.y - viewport.top() - offset.y;
        let rows_bottom = theme::TABLE_ROW_HEIGHT * self.model.read(cx).tracks().len() as f32;
        content_y >= rows_bottom
    }

    fn is_visible(&self, column: Column) -> bool {
        self.visible[column.index()]
    }

    fn visible_columns(&self) -> impl Iterator<Item = Column> + '_ {
        COLUMNS
            .into_iter()
            .filter(move |column| self.visible[column.index()])
    }

    fn width_of(&self, column: Column) -> f32 {
        self.widths[column.index()]
    }

    /// Минимальная ширина колонки при подгонке под панель.
    /// «Обложку», «Длит.» и «Формат» ниже родной ширины не сжимаем.
    fn min_layout_width(column: Column) -> f32 {
        match column {
            Column::Number => 44.,
            Column::Duration => 48.,
            Column::Format => 64.,
            Column::File | Column::Title => 56.,
            _ => 36.,
        }
    }

    /// Ширины на этот кадр: таблица занимает всю панель без горизонтального
    /// скролла. Растягиваем/ужимаем только «Файл» и «Название»; вторичные
    /// колонки трогаем лишь когда иначе не влезть.
    fn layout_widths(&self) -> [f32; COLUMNS.len()] {
        let mut widths = self.widths;
        let panel = f32::from(self.bounds.size.width);
        if panel <= 0. {
            return widths;
        }

        for column in self.visible_columns() {
            widths[column.index()] = self.width_of(column).max(Self::min_layout_width(column));
        }

        // 12 px справа — место под overlay-скроллбар.
        let number = Column::Number.index();
        let available = (panel - SCROLLBAR_GUTTER - widths[number]).max(0.);
        let total: f32 = self
            .visible_columns()
            .filter(|column| *column != Column::Number)
            .map(|column| widths[column.index()])
            .sum();
        if total <= 0. {
            return widths;
        }

        let growers: Vec<Column> = self
            .visible_columns()
            .filter(|column| matches!(*column, Column::File | Column::Title))
            .collect();

        if total < available {
            let weight: f32 = growers.iter().map(|column| widths[column.index()]).sum();
            if weight > 0. {
                let extra = available - total;
                for column in growers {
                    widths[column.index()] += extra * widths[column.index()] / weight;
                }
            }
            return widths;
        }

        let mut deficit = total - available;

        // 1) ужимаем «Файл»/«Название» до минимума;
        let capacity: f32 = growers
            .iter()
            .map(|column| (widths[column.index()] - Self::min_layout_width(*column)).max(0.))
            .sum();
        let shrink = deficit.min(capacity);
        if shrink > 0. && capacity > 0. {
            for column in &growers {
                let room = (widths[column.index()] - Self::min_layout_width(*column)).max(0.);
                widths[column.index()] -= shrink * room / capacity;
            }
            deficit -= shrink;
        }

        // 2) если всё ещё не влезли — вторичные колонки (кроме якорных).
        if deficit > 0.5 {
            let secondary: Vec<Column> = self
                .visible_columns()
                .filter(|column| {
                    !matches!(
                        *column,
                        Column::Number
                            | Column::File
                            | Column::Title
                            | Column::Duration
                            | Column::Format
                    )
                })
                .collect();
            let capacity: f32 = secondary
                .iter()
                .map(|column| (widths[column.index()] - Self::min_layout_width(*column)).max(0.))
                .sum();
            let shrink = deficit.min(capacity);
            if shrink > 0. && capacity > 0. {
                for column in &secondary {
                    let room = (widths[column.index()] - Self::min_layout_width(*column)).max(0.);
                    widths[column.index()] -= shrink * room / capacity;
                }
            }
        }

        widths
    }

    /// Движение мыши во время ресайза разделителя в шапке.
    fn resize_columns(&mut self, event: &DragMoveEvent<ResizeColumn>, cx: &mut Context<Self>) {
        let column = event.drag(cx).column;
        if !column.is_resizable() {
            return;
        }
        let x = f32::from(event.event.position.x);
        let drag = match self.column_drag {
            Some(current) if current.column == column => current,
            _ => {
                // Первое движение: запоминаем старт; дальше считаем от него,
                // чтобы край шёл за мышью ровно.
                self.column_drag = Some(ColumnDrag {
                    column,
                    start_x: x,
                    start_width: self.width_of(column),
                });
                self.suppress_sort = true;
                return;
            }
        };

        let width = (drag.start_width + (x - drag.start_x)).clamp(40., 600.);
        let index = column.index();
        if (self.widths[index] - width).abs() > 0.25 {
            self.widths[index] = width;
            cx.notify();
        }
    }

    fn header_cell(
        &self,
        column: Column,
        library: &Library,
        theme: &Theme,
        cx: &Context<Self>,
        widths: &[f32; COLUMNS.len()],
    ) -> AnyElement {
        let active = library.sort_key() == column.sort_key();
        let arrow = if !active {
            ""
        } else if library.ascending() {
            "▲"
        } else {
            "▼"
        };
        let is_last = self.visible_columns().last() == Some(column);
        let right = column.right_aligned();
        let cover = column == Column::Number;
        let width = widths[column.index()];

        let mut cell = div()
            .id(gpui::ElementId::named_usize("sort", column.index()))
            .w(px(width))
            .flex_none()
            .min_w_0()
            .h_full()
            .relative()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            // Заголовок не должен вылезать в соседнюю колонку ни при какой ширине.
            .overflow_hidden()
            // Разделитель не рисуем у последнего столбца — край ровный.
            .when(!is_last, |cell| {
                cell.border_r_1().border_color(theme.border)
            })
            .text_size(px(11.))
            .text_color(if active {
                theme.foreground
            } else {
                theme.muted_foreground
            })
            .when(active, |cell| cell.font_weight(gpui::FontWeight::SEMIBOLD))
            .cursor_pointer()
            .hover(|style| style.bg(theme.list_hover).text_color(theme.foreground))
            .active(|style| style.bg(theme.foreground.opacity(0.09)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    // Новое нажатие — значит, это уже не «хвост» ресайза.
                    this.suppress_sort = false;
                }),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                // Правый клик открывает меню столбцов, сортировать не должен.
                if !event.standard_click() {
                    return;
                }
                // Mouse-up после ресайза не должен менять сортировку.
                if this.suppress_sort {
                    this.suppress_sort = false;
                    return;
                }
                // Клик по заголовку тоже фокусирует таблицу: стрелки работают.
                this.focus.focus(window);
                this.model.update(cx, |model, cx| {
                    model.toggle_sort(column.sort_key());
                    cx.notify();
                });
            }))
            .when(right, |cell| cell.justify_end())
            .when(!right, |cell| cell.justify_between());

        if !cover {
            // «…» считаем сами: под стрелку оставляем 12 px, чтобы не наезжала.
            let label_width = (width - 16. - if active { 12. } else { 0. }).max(8.);
            let label = ellipsize(column.label(), label_width, 11.);
            if right {
                cell = cell.child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(label),
                );
            } else {
                cell = cell.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(label),
                );
            }
        }

        if active {
            // Один индикатор сортировки на столбец (аудит 3.7): у широких —
            // стрелка, у узких — полоса по низу. Вместе не показываем никогда.
            if width >= 96. {
                // Стрелка поверх ячейки, не двигая текст. У правых столбцов
                // она слева, чтобы не наезжать на подпись.
                cell = cell.relative().child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .when(right, |arrow| arrow.left(px(2.)))
                        .when(!right, |arrow| arrow.right(px(3.)))
                        .flex()
                        .items_center()
                        .text_size(px(10.))
                        .text_color(theme.blue)
                        .child(arrow),
                );
            } else {
                cell = cell.relative().child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(2.))
                        .bg(theme.blue),
                );
            }
        }

        if column.is_resizable() {
            // Зона 6 px на разделителе: тянем ширину, заголовок при этом не сортирует.
            cell = cell.child(
                div()
                    .id(gpui::ElementId::named_usize("col-resize", column.index()))
                    .absolute()
                    .top_0()
                    .right_0()
                    .bottom_0()
                    .w(px(6.))
                    .cursor_col_resize()
                    .hover(|style| style.bg(theme.blue.opacity(0.35)))
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            // Новая попытка ресайза всегда начинается с чистого старта.
                            this.column_drag = None;
                            this.focus.focus(window);
                            cx.notify();
                        }),
                    )
                    .on_drag(ResizeColumn { column }, |_, _, _, cx| {
                        cx.new(|_| ResizeGhost)
                    }),
            );
        }

        cell.into_any_element()
    }

    fn row(
        &self,
        index: usize,
        track: &Track,
        selected: bool,
        cx: &Context<Self>,
        theme: &Theme,
        widths: &[f32; COLUMNS.len()],
    ) -> AnyElement {
        let id = track.id;
        let reveal_path = track.file.as_ref().map(|file| PathBuf::from(&file.path));
        let cells = self.visible_columns().map(|column| {
            let tag_field = column.tag_field();
            let editing = tag_field.and_then(|field| self.editing_state(field, id));
            let tone = if selected {
                // В выделенной строке акцент — на имени и названии, а
                // альбом/длительность/формат остаются вторичными.
                match column {
                    Column::Album | Column::Duration | Column::Format => theme.muted_foreground,
                    _ => theme.foreground,
                }
            } else {
                match column {
                    Column::Artist | Column::Title | Column::File => theme.foreground,
                    _ => theme.muted_foreground,
                }
            };
            let cell = div()
                .w(px(widths[column.index()]))
                .flex_none()
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .px_2()
                // Правящуюся ячейку не обрезаем: в ней живёт поле ввода.
                .when(editing.is_none(), |cell| {
                    cell.overflow_hidden().whitespace_nowrap()
                })
                .text_size(px(12.))
                .text_color(tone);

            match editing {
                // Правка: поле ввода в размер ячейки, без рамки и фона.
                Some(state) => cell
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                                if event.keystroke.key == "escape" {
                                    this.editing = None;
                                    cx.notify();
                                }
                            }))
                            .child(gpui::Styled::h(
                                Input::new(&state)
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .px_0()
                                    .py_0()
                                    .text_size(px(12.)),
                                theme::TABLE_ROW_HEIGHT,
                            )),
                    )
                    .into_any_element(),
                None => {
                    let cell = if column == Column::Number {
                        // Обложка вместо номера; без обложки — нейтральный квадрат.
                        cell.justify_center().child(cover_thumb(track, theme))
                    } else if column == Column::Format {
                        cell.child(format_badge(track.format, theme))
                    } else {
                        let column_width = widths[column.index()];
                        let value = ellipsize(&column.value(track), column_width - 16., 12.);
                        let mut content = div()
                            .w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap();
                        if column.right_aligned() {
                            // Числа прижимаем вправо; тот же truncate остаётся.
                            content = content.flex().justify_end();
                        }
                        // Тултип с полным значением — только для обрезанных.
                        let full: Option<SharedString> =
                            value_is_cut(&value, column_width).then(|| value.clone().into());
                        let content = content.child(value);
                        let content: AnyElement = match full {
                            Some(full) => content
                                .id(gpui::ElementId::named_usize(
                                    "file-value",
                                    index * COLUMNS.len() + column.index(),
                                ))
                                .tooltip(move |window, cx| {
                                    Tooltip::new(full.clone()).build(window, cx)
                                })
                                .into_any_element(),
                            None => content.into_any_element(),
                        };
                        cell.child(content)
                    };
                    // Двойной клик по ячейке открывает в ней правку тега.
                    match tag_field {
                        Some(field) => cell
                            .id(gpui::ElementId::named_usize(
                                "file-cell",
                                index * COLUMNS.len() + column.index(),
                            ))
                            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                                if event.click_count() >= 2 {
                                    this.start_edit(id, field, window, cx);
                                }
                            }))
                            .into_any_element(),
                        None => cell.into_any_element(),
                    }
                }
            }
        });

        h_flex()
            .id(gpui::ElementId::named_usize("file-row", index))
            .h(theme::TABLE_ROW_HEIGHT)
            .cursor_pointer()
            .when(selected, |row| row.bg(theme.list_active))
            .when(!selected, |row| {
                row.hover(|style| style.bg(theme.list_hover))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, window, _cx| {
                    // Клик внутри правящейся ячейки не должен отнимать фокус.
                    if !this.editing_track(id) {
                        this.focus.focus(window);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.focus.focus(window);
                    // Меню относится к строке под курсором. Если она уже в
                    // выделении — сохраняем всю пачку; иначе выделяем только её.
                    this.cursor = Some(id);
                    // Меню строки и меню столбцов одновременно не живут.
                    this.chooser_open = false;
                    if !this.model.read(cx).is_selected(id) {
                        this.model.update(cx, |model, cx| {
                            model.select(id, ClickKind::Plain);
                            cx.notify();
                        });
                    }
                    this.menu = Some(RowMenu {
                        id,
                        path: reveal_path.clone(),
                        position: event.position,
                    });
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if this.editing_track(id) {
                    return;
                }
                let modifiers = event.modifiers();
                let kind = if modifiers.shift {
                    ClickKind::Range
                } else if modifiers.platform {
                    ClickKind::Toggle
                } else {
                    ClickKind::Plain
                };
                this.cursor = Some(id);
                this.focus.focus(window);
                this.model.update(cx, |model, cx| {
                    model.select(id, kind);
                    cx.notify();
                });
            }))
            .children(cells)
            // Добирает доли пикселя, чтобы строка гарантированно шла до края.
            .child(div().flex_1())
            .into_any_element()
    }

    fn chooser(&self, theme: &Theme, cx: &Context<Self>) -> AnyElement {
        // Ширина фиксированная, но не шире панели: попап не уезжает за край.
        let panel_width = f32::from(self.bounds.size.width);
        let width = 236.0f32.min((panel_width - 16.).max(120.));

        let items = COLUMNS.into_iter().map(|column| {
            let visible = self.is_visible(column);
            let can_hide = column.can_hide();
            let label_width =
                (width - 8. - 16. - 14. - 8. - if can_hide { 0. } else { 62. }).max(24.);
            let label = ellipsize(column.label(), label_width, 11.);

            h_flex()
                .id(gpui::ElementId::named_usize(
                    "column-toggle",
                    column.index(),
                ))
                .h(px(24.))
                .px_2()
                .gap_2()
                .items_center()
                .rounded(px(4.))
                .when(can_hide, |row| {
                    row.cursor_pointer()
                        .hover(|style| style.bg(theme.list_hover))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !can_hide {
                        return;
                    }
                    let index = column.index();
                    let visible_count = this.visible.iter().filter(|value| **value).count();
                    if this.visible[index] && visible_count <= 1 {
                        return;
                    }
                    this.visible[index] = !this.visible[index];
                    cx.notify();
                }))
                .child(
                    div()
                        .size(px(14.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .border_1()
                        .border_color(if visible { theme.blue } else { theme.border })
                        .rounded(px(4.))
                        .bg(if visible {
                            theme.blue
                        } else {
                            theme.background
                        })
                        .text_size(px(10.))
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(theme.accent_foreground)
                        .child(if visible { "✓" } else { "" }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(11.))
                        .text_color(if can_hide {
                            theme.foreground
                        } else {
                            theme.muted_foreground
                        })
                        .child(label),
                )
                .when(!can_hide, |row| {
                    row.child(
                        div()
                            .flex_none()
                            .text_size(px(10.))
                            .text_color(theme.muted_foreground)
                            .child(t("ui.files.pinned")),
                    )
                })
        });

        v_flex()
            .absolute()
            .top(theme::TABLE_HEADER_HEIGHT)
            .right(px(8.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .w(px(width))
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .rounded(px(8.))
            .overflow_hidden()
            .shadow_md()
            // Единый заголовок поповера: h28, 11 semibold, close 20×24.
            .child(
                h_flex()
                    .h(px(28.))
                    .px_2()
                    .gap_2()
                    .items_center()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(crate::icons::icon(
                        crate::icons::COLUMNS_ICON,
                        theme.muted_foreground,
                        px(12.),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(11.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child(ellipsize(
                                t("ui.files.columns"),
                                (width - 68.).max(24.),
                                11.,
                            )),
                    )
                    .child(close_button(
                        "chooser-close",
                        cx.listener(|this, _, _, cx| {
                            this.chooser_open = false;
                            cx.notify();
                        }),
                        cx,
                    )),
            )
            .child(v_flex().p_1().gap_0p5().children(items))
            .into_any_element()
    }

    fn context_menu(&self, theme: &Theme, cx: &Context<Self>) -> AnyElement {
        let Some(menu) = &self.menu else {
            return div().into_any_element();
        };
        let id = menu.id;
        let path = menu.path.clone();
        let local = menu.position - self.bounds.origin;
        let selected_count = self.model.read(cx).selected_ids().len();
        let remove_all = selected_count > 1 && self.model.read(cx).is_selected(id);

        // Держим меню внутри панели: у правого/нижнего края сдвигаем внутрь.
        let item_count = if path.is_some() { 3. } else { 1. };
        let height = 8. + item_count * 28. + (item_count - 1.) * 2.;
        let panel = self.bounds.size;
        let max_left = (f32::from(panel.width) - 200. - 4.).max(4.);
        let max_top = (f32::from(panel.height) - height - 4.).max(4.);
        let left = f32::from(local.x).clamp(4., max_left);
        let top = f32::from(local.y).clamp(4., max_top);

        // Строка меню — как в истории/полях: 28 px, px 8, r4.
        let item = |label: String, danger: bool, theme: &Theme| {
            h_flex()
                .h(px(28.))
                .px_2()
                .items_center()
                .rounded(px(4.))
                .cursor_pointer()
                .text_size(px(11.))
                .text_color(if danger {
                    theme.danger
                } else {
                    theme.foreground
                })
                .hover(|style| style.bg(theme.list_hover))
                .child(label)
        };

        v_flex()
            .absolute()
            .left(px(left))
            .top(px(top))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .w(px(200.))
            .p_1()
            .gap_0p5()
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .rounded(px(8.))
            .shadow_md()
            .child(
                item(
                    if remove_all {
                        metamus_i18n::fill(
                            t("ui.files.remove-selected-selected-count"),
                            &[("selected_count", &(selected_count))],
                        )
                    } else {
                        t("ui.files.remove-from-list").to_string()
                    },
                    true,
                    theme,
                )
                .id("menu-remove")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.model.update(cx, |model, cx| {
                        if remove_all {
                            model.remove_selected();
                        } else {
                            model.remove(id);
                        }
                        cx.notify();
                    });
                    this.menu = None;
                    cx.notify();
                })),
            )
            .when_some(path.clone(), |this, path| {
                this.child(
                    item(t("ui.files.play").to_string(), false, theme)
                        .id("menu-play")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            open_audio_preview(&path);
                            this.menu = None;
                            cx.notify();
                        })),
                )
            })
            .when_some(path, |this, path| {
                this.child(
                    item(t("ui.files.show-in-folder").to_string(), false, theme)
                        .id("menu-reveal")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let _ = Command::new("open").arg("-R").arg(&path).spawn();
                            this.menu = None;
                            cx.notify();
                        })),
                )
            })
            .into_any_element()
    }

    fn empty_state(&self, loading: bool, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let (title, hint) = if loading {
            (
                t("common.reading-files"),
                t("ui.files.this-may-take-a-few-seconds"),
            )
        } else {
            (
                t("ui.files.drag-a-folder-or-files-here"),
                t("ui.files.the-app-only-reads-tags-and"),
            )
        };
        let choose = (!loading).then(|| {
            primary_button(
                "empty-open-folder",
                if self.choosing_folder {
                    t("common.choosing-a-folder")
                } else {
                    t("common.open-folder")
                },
                !self.choosing_folder,
                cx.listener(|this, _, window, cx| this.choose_folder(window, cx)),
                cx,
            )
        });

        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_1()
            .child(
                div()
                    .max_w(px(360.))
                    .text_size(px(13.))
                    .text_color(if loading {
                        theme.foreground
                    } else {
                        theme.foreground.opacity(0.86)
                    })
                    .child(title),
            )
            .child(
                div()
                    .max_w(px(360.))
                    .text_size(px(11.))
                    .text_color(theme.muted_foreground)
                    .child(hint),
            )
            .when_some(choose, |column, button| {
                column.child(div().h(px(8.))).child(button)
            })
            .into_any_element()
    }
}

impl Render for FilesPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let chooser_open = self.chooser_open;
        let menu_open = self.menu.is_some();
        let tools_open = self.tools.read(cx).is_open();
        // Закрыли инструмент — клавиши снова принадлежат таблице.
        if self.tools_were_open && !tools_open {
            self.tools_were_open = false;
            let focus = self.focus.clone();
            window.defer(cx, move |window, _| focus.focus(window));
        } else {
            self.tools_were_open = tools_open;
        }
        let view = cx.entity().clone();

        // Как только появились треки, таблица забирает фокус: стрелки и Cmd+A
        // работают сразу, без обязательного клика.
        if !self.focused_once && !self.model.read(cx).tracks().is_empty() {
            self.focused_once = true;
            let focus = self.focus.clone();
            window.defer(cx, move |window, _| focus.focus(window));
        }

        let widths = self.layout_widths();
        let (header, rows, top_spacer, bottom_spacer, empty) = {
            let library = self.model.read(cx);
            let header = h_flex()
                .flex_none()
                .h(theme::TABLE_HEADER_HEIGHT)
                .border_b_1()
                .border_color(theme.border)
                .text_size(px(11.))
                .text_color(theme.muted_foreground)
                // Правый клик по любому заголовку открывает меню столбцов.
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, window, cx| {
                        this.focus.focus(window);
                        this.menu = None;
                        this.chooser_open = true;
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .on_drag_move::<ResizeColumn>(cx.listener(
                    |this, event: &DragMoveEvent<ResizeColumn>, _, cx| {
                        this.resize_columns(event, cx);
                    },
                ))
                // Шапка вне вертикального скролла: двигаем её только по X,
                // тем же offset, что и тело таблицы.
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .overflow_hidden()
                        .child(
                            h_flex()
                                .absolute()
                                .top_0()
                                .left_0()
                                .h_full()
                                .w_full()
                                .children(self.visible_columns().map(|column| {
                                    self.header_cell(column, library, &theme, cx, &widths)
                                }))
                                // Добирает доли пикселя до правого края панели.
                                .child(div().flex_1()),
                        ),
                );
            // Окно прокрутки: элементы создаются только для видимых строк,
            // иначе тысяча треков строится заново на каждый рендер.
            let row_height = f32::from(theme::TABLE_ROW_HEIGHT);
            let viewport = {
                let height = f32::from(self.scroll.bounds().size.height);
                // Первый кадр до раскладки: места под строки ещё нет, берём
                // разумный запас — после раскладки окно уточнит диапазон.
                if height > 0. {
                    height
                } else {
                    800.
                }
            };
            let offset = -f32::from(self.scroll.offset().y);
            let count = library.tracks().len();
            let range = row_range(count, row_height, offset, viewport, 6);
            let rows: Vec<AnyElement> = library
                .tracks()
                .iter()
                .enumerate()
                .skip(range.start)
                .take(range.len())
                .map(|(index, track)| {
                    self.row(
                        index,
                        track,
                        library.is_selected(track.id),
                        cx,
                        &theme,
                        &widths,
                    )
                })
                .collect();
            let top_spacer = range.start as f32 * row_height;
            let bottom_spacer = (count - range.end) as f32 * row_height;
            let empty = library.tracks().is_empty();
            (header, rows, top_spacer, bottom_spacer, empty)
        };
        let empty = if empty {
            let loading = self.model.read(cx).is_loading();
            Some(self.empty_state(loading, &theme, cx))
        } else {
            None
        };

        v_flex()
            .relative()
            .size_full()
            .bg(theme.background)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _window, cx| {
                // Пока открыт инструмент, клавиши принадлежат его полю ввода.
                if this.tools.read(cx).is_open() {
                    return;
                }
                let keystroke = &event.keystroke;
                let key = keystroke.key.as_str();
                if key == "space" && !keystroke.modifiers.platform {
                    if this.editing.is_none() {
                        let path = this
                            .model
                            .read(cx)
                            .selected_tracks()
                            .next()
                            .and_then(|track| track.file.as_ref())
                            .map(|file| PathBuf::from(&file.path));
                        if let Some(path) = path {
                            open_audio_preview(&path);
                            cx.stop_propagation();
                        }
                    }
                    return;
                }
                if keystroke.modifiers.platform && key == "a" {
                    this.cursor = None;
                    this.model.update(cx, |model, cx| {
                        model.select_all();
                        cx.notify();
                    });
                    cx.stop_propagation();
                    return;
                }
                match key {
                    "up" | "down" | "home" | "end" => {
                        this.move_selection(key, keystroke.modifiers.shift, cx);
                        cx.stop_propagation();
                    }
                    "delete" | "backspace" => {
                        this.model.update(cx, |model, cx| {
                            model.remove_selected();
                            cx.notify();
                        });
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        // Ширины колонок считаются от реальной ширины панели:
                        // после изменения размера нужен один перерисов.
                        let changed = view.update(cx, |this, _| {
                            let changed = (f32::from(this.bounds.size.width)
                                - f32::from(bounds.size.width))
                            .abs()
                                > 0.5
                                || (f32::from(this.bounds.size.height)
                                    - f32::from(bounds.size.height))
                                .abs()
                                    > 0.5;
                            this.bounds = bounds;
                            changed
                        });
                        if changed {
                            window.request_animation_frame();
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(header)
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("table-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_scroll()
                            .track_scroll(&self.scroll)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                                    if !this.is_empty_area(event.position, cx) {
                                        return;
                                    }
                                    // Клик по пустому месту — снять выделение.
                                    this.focus.focus(window);
                                    this.cursor = None;
                                    this.model.update(cx, |model, cx| {
                                        model.clear_selection();
                                        cx.notify();
                                    });
                                    cx.notify();
                                }),
                            )
                            .child(
                                v_flex()
                                    .w_full()
                                    .min_w_0()
                                    .when(top_spacer > 0., |list| {
                                        list.child(div().flex_none().h(px(top_spacer)))
                                    })
                                    .children(rows)
                                    .when(bottom_spacer > 0., |list| {
                                        list.child(div().flex_none().h(px(bottom_spacer)))
                                    }),
                            ),
                    )
                    // Полосы прокрутки поверх правого и нижнего края таблицы.
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .right_0()
                            .bottom_0()
                            .left_0()
                            .child(
                                Scrollbar::vertical(&self.scrollbar, &self.scroll)
                                    .scrollbar_show(ScrollbarShow::Always),
                            ),
                    ),
            )
            .when_some(empty, |this, empty| {
                this.child(div().absolute().inset_0().child(empty))
            })
            .when(chooser_open, |this| this.child(self.chooser(&theme, cx)))
            .when(menu_open, |this| this.child(self.context_menu(&theme, cx)))
            .when(chooser_open || menu_open, |this| {
                this.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        if this.chooser_open || this.menu.is_some() {
                            this.chooser_open = false;
                            this.menu = None;
                            cx.notify();
                        }
                    }),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::row_range;

    #[test]
    fn row_range_covers_only_the_visible_window() {
        // 1000 строк по 24 px, окно 480 px, запас 6 сверху и снизу.
        assert_eq!(row_range(1000, 24., 0., 480., 6), 0..32);
        // Середина: первая видимая строка 100, начало окна 94.
        assert_eq!(row_range(1000, 24., 2400., 480., 6), 94..126);
        // Конец списка не выходит за количество строк.
        let end = row_range(1000, 24., 24000., 480., 6);
        assert_eq!(end.end, 1000);
        assert!(end.start < 1000);
        // Пустой список и нулевая высота строки.
        assert_eq!(row_range(0, 24., 0., 480., 6), 0..0);
        assert_eq!(row_range(10, 0., 0., 480., 6), 0..0);
    }
}
