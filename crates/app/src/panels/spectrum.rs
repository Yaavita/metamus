//! Панель «Спектр»: тепловая карта выбранного трека с осями частот и времени.
//!
//! Спектрограмма считается в фоне (`background_executor`), кэшируется по
//! пути файла и переиспользуется при повторном выборе трека. На экран
//! выводится одна текстура (`RenderImage`), а не десятки тысяч квадов:
//! именно это убирало лаги при открытой панели. Оси и подписи — обычные
//! элементы поверх картинки, поэтому их видно при любой ширине панели.
//! Панель активна только когда открыта: закрытая ничего не считает и не
//! держит фоновую задачу.

use metamus_i18n::t;
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use gpui::{
    canvas, div, fill, img, point, prelude::*, px, relative, rgb, size, AnyElement, Bounds,
    Context, Div, Entity, FontWeight, Hsla, ImageSource, MouseMoveEvent, ObjectFit, Render,
    RenderImage, Rgba, Task, Window,
};
use gpui_component::{h_flex, v_flex, ActiveTheme, Theme};
use metamus_core::format_duration;
use metamus_core::spectrum::{self, Spectrogram};
use metamus_core::Track;

use crate::model::Library;

/// Ширина полосы частотных подписей.
const FREQ_AXIS_WIDTH: f32 = 54.0;
/// Ширина цветовой шкалы справа.
const COLOR_BAR_WIDTH: f32 = 30.0;
/// Высота нижней шкалы времени: «0» на частоте и «0:00» на времени
/// не должны слипаться.
const TIME_AXIS_HEIGHT: f32 = 20.0;
/// Сколько меток времени на нижней шкале в широкой панели.
const TIME_TICKS: usize = 6;
/// Сколько меток времени остаётся в узкой панели.
const COMPACT_TIME_TICKS: usize = 5;
/// Порог «узкой» панели по внутренней ширине: панель уже 360 px
/// (за вычетом 8 px отступа с каждой стороны) прячет легенду.
const COMPACT_CONTENT_WIDTH: f32 = 344.0;
/// Подписи частот не чаще, чем раз в 2 кГц.
const FREQ_TICK_STEP_HZ: f32 = 2_000.0;
/// Сколько последних треков держим в памяти: каждая пара «сетка + текстура»
/// весит около 6–7 МБ, поэтому кэш ограничен, а не растёт на всю библиотеку.
const CACHE_LIMIT: usize = 6;

/// Подпись: оси, легенда, строка идентичности, HUD.
const CAPTION_SIZE: f32 = 10.5;
const CAPTION_LINE_HEIGHT: f32 = 12.0;
/// Заголовок пустого состояния.
const LABEL_SIZE: f32 = 11.0;
const LABEL_LINE_HEIGHT: f32 = 13.0;
/// Спектр — документированное исключение из PANEL_PADDING = 16:
/// график должен быть full-bleed, поэтому отступ 8 px.
const PANEL_PADDING: f32 = 8.0;

/// Готовая к показу спектрограмма: сетка, текстура и подсказка о срезе.
struct Rendered {
    spectrogram: Arc<Spectrogram>,
    image: Arc<RenderImage>,
    top_frequency_hz: Option<f32>,
}

/// Панель спектрограммы выбранного трека.
pub struct SpectrumPanel {
    model: Entity<Library>,
    /// Посчитанные спектрограммы по пути файла (не больше [`CACHE_LIMIT`]).
    cache: HashMap<PathBuf, Arc<Rendered>>,
    /// Порядок добавления в кэш, чтобы вытеснять самые старые.
    cache_order: VecDeque<PathBuf>,
    /// Путь, который сейчас показан или считается.
    current: Option<PathBuf>,
    loading: bool,
    error: Option<String>,
    /// Номер запроса: результат старого расчёта не должен перебить новый.
    generation: u64,
    /// Курсор над графиком: доли `0..1` по x и y (y — сверху).
    hover: Option<(f32, f32)>,
    /// Панель открыта: пока закрыта, ничего не считаем.
    active: bool,
    /// Узкая панель: легенда сжимается до полосы, временных меток меньше.
    compact: bool,
    /// Текущая фоновая задача; при закрытии панели отменяем её.
    task: Option<Task<()>>,
    /// Флаг для уже запущенного расчёта: панель просит его остановиться.
    cancel: Option<Arc<AtomicBool>>,
}

impl SpectrumPanel {
    pub fn new(model: Entity<Library>, cx: &mut Context<Self>) -> Self {
        let panel = Self {
            model: model.clone(),
            cache: HashMap::new(),
            cache_order: VecDeque::new(),
            current: None,
            loading: false,
            error: None,
            generation: 0,
            hover: None,
            // Открывает и закрывает панель shell через `set_active`: до этого
            // момента не считаем ничего, даже если трек уже выбран.
            active: false,
            compact: false,
            task: None,
            cancel: None,
        };
        cx.observe(&model, |this, _, cx| this.sync(cx)).detach();
        panel
    }

    /// Открыта ли панель. Закрытая панель не грузит процессор.
    pub fn set_active(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.active == active {
            return;
        }
        self.active = active;
        self.generation = self.generation.wrapping_add(1);
        self.task.take();
        self.stop_compute();
        self.loading = false;
        self.current = None;
        self.error = None;

        if active {
            self.sync(cx);
        } else {
            cx.notify();
        }
    }

    /// Попросить текущий расчёт остановиться (потоки проверяют флаг по окнам).
    fn stop_compute(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Сверить выбранный трек с тем, что уже на экране.
    fn sync(&mut self, cx: &mut Context<Self>) {
        if !self.active {
            return;
        }
        let path = self
            .model
            .read(cx)
            .selected_track()
            .and_then(|track| track.file.as_ref())
            .map(|file| PathBuf::from(&file.path));
        self.show(path, cx);
    }

    fn show(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.current == path {
            return;
        }

        self.task.take();
        self.stop_compute();
        self.generation = self.generation.wrapping_add(1);
        self.current = path.clone();
        self.error = None;
        self.loading = false;
        self.hover = None;

        let Some(path) = path else {
            cx.notify();
            return;
        };
        if self.cache.contains_key(&path) {
            cx.notify();
            return;
        }

        self.loading = true;
        let generation = self.generation;
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(cancel.clone());
        cx.notify();

        self.task = Some(cx.spawn(async move |this, cx| {
            // Выделение может меняться стрелками быстрее, чем считается
            // спектрограмма. Не запускаем расчёт на каждый промежуточный
            // трек: ждём, пока выбор «устоится».
            cx.background_executor()
                .timer(Duration::from_millis(120))
                .await;
            let fresh = this
                .update(cx, |this, _| this.generation == generation)
                .unwrap_or(false);
            if !fresh {
                return;
            }

            let compute_path = path.clone();
            let compute_cancel = cancel.clone();
            let result =
                cx.background_executor()
                    .spawn(async move {
                        spectrum::compute_with_cancel(&compute_path, Some(compute_cancel))
                    })
                    .await;

            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(spectrogram) => {
                        let spectrogram = Arc::new(spectrogram);
                        let image = build_image(&spectrogram);
                        let top_frequency_hz = spectrogram.top_frequency_hz();
                        while this.cache_order.len() >= CACHE_LIMIT {
                            match this.cache_order.pop_front() {
                                Some(old) => {
                                    this.cache.remove(&old);
                                }
                                None => break,
                            }
                        }
                        this.cache_order.push_back(path.clone());
                        this.cache.insert(
                            path,
                            Arc::new(Rendered {
                                spectrogram,
                                image,
                                top_frequency_hz,
                            }),
                        );
                    }
                    Err(error) => {
                        this.error = Some(error);
                    }
                }
                // Один notify на готовый результат, без промежуточных кадров.
                cx.notify();
            })
            .ok();
        }));
    }
}

impl Render for SpectrumPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (has_track, identity) = {
            let model = self.model.read(cx);
            let track = model.selected_track();
            let mut identity = track.and_then(track_identity);
            let selected = model.selected_tracks().count();
            if selected > 1 {
                if let Some(text) = identity {
                    identity = Some(metamus_i18n::fill(
                        t("ui.spectrum.text-first-of-selected-selected"),
                        &[("text", &(text)), ("selected", &(selected))],
                    ));
                }
            }
            (track.is_some(), identity)
        };
        let rendered = self
            .current
            .as_ref()
            .and_then(|path| self.cache.get(path))
            .cloned();
        let loading = self.loading;
        let error = self.error.clone();

        let content = if let Some(rendered) = rendered {
            spectrum_view(rendered, self.hover, identity, self.compact, &theme, cx)
        } else if loading {
            centered_note(
                t("ui.spectrum.computing-spectrogram"),
                t("ui.spectrum.the-file-decodes-in-the-background"),
                theme.muted_foreground,
            )
            .into_any_element()
        } else if let Some(error) = error {
            centered_note(
                t("ui.spectrum.could-not-compute-the-spectrum"),
                error,
                theme.danger,
            )
            .into_any_element()
        } else if has_track {
            centered_note(
                t("ui.spectrum.spectrogram-unavailable"),
                t("ui.spectrum.the-track-has-no-audio-file"),
                theme.muted_foreground,
            )
            .into_any_element()
        } else {
            centered_note(t("common.select-a-track"), "", theme.muted_foreground).into_any_element()
        };

        v_flex()
            .size_full()
            // 8 px — исключение из общего PANEL_PADDING: plot full-bleed.
            .p(px(PANEL_PADDING))
            .bg(theme.background)
            .child(content)
    }
}

/// Спектрограмма с осями: картинка на всю область, подписи по краям.
fn spectrum_view(
    rendered: Arc<Rendered>,
    hover: Option<(f32, f32)>,
    identity: Option<String>,
    compact: bool,
    theme: &Theme,
    cx: &mut Context<SpectrumPanel>,
) -> AnyElement {
    let spectrogram = rendered.spectrogram.clone();
    let image = rendered.image.clone();
    let top_hz = rendered.top_frequency_hz;
    let time_ticks = time_tick_count(compact);
    let plot_bounds = Rc::new(Cell::new(Bounds::new(
        point(px(0.), px(0.)),
        size(px(0.), px(0.)),
    )));
    let plot_bounds_for_paint = plot_bounds.clone();
    let plot_bounds_for_move = plot_bounds.clone();
    let on_move = cx.listener(move |this, event: &MouseMoveEvent, _window, cx| {
        let bounds = plot_bounds_for_move.get();
        let width = f32::from(bounds.size.width);
        let height = f32::from(bounds.size.height);
        if width < 1.0 || height < 1.0 {
            return;
        }
        let x = ((f32::from(event.position.x - bounds.origin.x)) / width).clamp(0.0, 1.0);
        let y = ((f32::from(event.position.y - bounds.origin.y)) / height).clamp(0.0, 1.0);
        let next = Some((x, y));
        if this.hover != next {
            this.hover = next;
            cx.notify();
        }
    });
    let on_hover = cx.listener(|this, hovered: &bool, _window, cx| {
        if !*hovered && this.hover.is_some() {
            this.hover = None;
            cx.notify();
        }
    });

    let image_element = img(ImageSource::Render(image))
        .object_fit(ObjectFit::Fill)
        .absolute()
        .inset_0()
        .size_full();

    let mut plot = div()
        .relative()
        .flex_1()
        .min_w_0()
        .h_full()
        .overflow_hidden()
        .rounded(px(4.))
        .border_1()
        .border_color(theme.border)
        .child(image_element)
        .child(grid_overlay(
            spectrogram.clone(),
            theme,
            plot_bounds_for_paint,
            time_ticks,
        ))
        .id("spectrum-plot")
        .on_mouse_move(on_move)
        .on_hover(on_hover);

    if let Some(hover) = hover {
        plot = plot.child(hover_layer(hover, &spectrogram, theme));
    }

    if let Some(cutoff_hz) = top_hz {
        if cutoff_hz + 800.0 < spectrogram.max_freq_hz {
            plot = plot.child(cutoff_line(cutoff_hz, spectrogram.max_freq_hz, theme));
        }
        plot = plot.child(cutoff_badge(cutoff_hz, &spectrogram, theme));
    }

    let plot_row = h_flex()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(frequency_axis(&spectrogram, theme))
        .child(plot)
        .child(color_bar(theme, compact));

    let mut view = v_flex().flex_1().min_h_0().w_full();
    if let Some(identity) = identity {
        view = view.child(
            div()
                .flex_none()
                .h(px(24.))
                .w_full()
                .min_w_0()
                .flex()
                .items_center()
                .px(px(2.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(px(CAPTION_SIZE))
                .line_height(px(CAPTION_LINE_HEIGHT))
                .text_color(theme.muted_foreground)
                .child(identity),
        );
    }
    view = view
        .child(plot_row)
        .child(time_axis_row(&spectrogram, theme, time_ticks, compact));

    // Ширину панели узнаём на этапе prepaint: от неё зависит, оставлять ли
    // легенду и сколько рисовать меток времени. Смена категории ширины
    // планирует один перерендер через defer, а не дёргает кадр в цикле.
    let entity = cx.weak_entity();
    view.on_children_prepainted(move |children, window, cx| {
        let width = children
            .iter()
            .map(|bounds| f32::from(bounds.size.width))
            .fold(0.0, f32::max);
        if width < 1.0 {
            return;
        }
        let measured_compact = width < COMPACT_CONTENT_WIDTH;
        if measured_compact == compact {
            return;
        }
        let entity = entity.clone();
        window.defer(cx, move |_window, cx| {
            entity
                .update(cx, |this, cx| {
                    if this.compact != measured_compact {
                        this.compact = measured_compact;
                        cx.notify();
                    }
                })
                .ok();
        });
    })
    .into_any_element()
}

/// Подсказка в углу: до какой частоты в файле реально есть энергия.
///
/// Это не приговор и не автодействие: 90-й процентиль верхней границы по
/// колонкам. Срез 16 кГц у mp3 видно сразу, но и тихая lossless-запись
/// может не иметь энергии у Найквиста — поэтому «~».
fn cutoff_badge(cutoff_hz: f32, spectrogram: &Spectrogram, theme: &Theme) -> Div {
    let max_hz = spectrogram.max_freq_hz;
    let lost = cutoff_hz + 800.0 < max_hz;
    // Для lossy — предупреждение о срезе, для полного спектра — спокойная
    // справка. Одна значащая цифра: «≈16 кГц», а не «≈16,1 кГц».
    let (text, color) = if lost {
        (
            metamus_i18n::fill(
                t("ui.spectrum.hz-khz"),
                &[("hz", &(format!("{:.0}", cutoff_hz / 1000.0)))],
            ),
            theme.warning.opacity(0.75),
        )
    } else {
        (
            metamus_i18n::fill(
                t("ui.spectrum.band-up-to-hz-khz"),
                &[("hz", &(format!("{:.0}", max_hz / 1000.0)))],
            ),
            theme.muted_foreground,
        )
    };
    div()
        .absolute()
        .top(px(6.))
        .right(px(6.))
        .px(px(6.))
        .py(px(2.))
        .rounded(px(4.))
        .bg(theme.background.opacity(0.82))
        .border_1()
        .border_color(theme.border)
        .text_size(px(CAPTION_SIZE))
        .line_height(px(CAPTION_LINE_HEIGHT))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color)
        .child(text)
}

/// Перекрестие и показания под курсором: время, частота, уровень.
fn hover_layer(hover: (f32, f32), spectrogram: &Spectrogram, theme: &Theme) -> AnyElement {
    let (x, y) = (hover.0.clamp(0.0, 1.0), hover.1.clamp(0.0, 1.0));
    let color = theme.foreground.opacity(0.45);
    let column =
        ((x * spectrogram.columns as f32) as usize).min(spectrogram.columns.saturating_sub(1));
    let row =
        (((1.0 - y) * spectrogram.rows as f32) as usize).min(spectrogram.rows.saturating_sub(1));
    let value = spectrogram.value(row, column);
    let seconds = (spectrogram.duration_secs * x) as u32;
    let hz = (spectrogram.max_freq_hz * (1.0 - y)).max(0.0);
    let db = -((1.0 - value) * 80.0);

    div()
        .absolute()
        .inset_0()
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(relative(x))
                .w(px(1.))
                .bg(color),
        )
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(relative(y))
                .h(px(1.))
                .bg(color),
        )
        .child(
            div()
                .absolute()
                .left(px(6.))
                .top(px(6.))
                .px(px(5.))
                .py(px(2.))
                .rounded(px(4.))
                .bg(theme.background.opacity(0.86))
                .border_1()
                .border_color(theme.border)
                .text_size(px(CAPTION_SIZE))
                .line_height(px(CAPTION_LINE_HEIGHT))
                .text_color(theme.foreground.opacity(0.9))
                .child(metamus_i18n::fill(
                    t("ui.spectrum.time-hz-khz-db-db"),
                    &[
                        ("time", &(format_duration(seconds))),
                        ("hz", &(format!("{:.1}", hz / 1000.0))),
                        ("db", &(format!("{:.0}", db.abs()))),
                    ],
                )),
        )
        .into_any_element()
}

/// Пунктир по границе энергии: глаз сразу цепляется за срез, а не ищет его.
fn cutoff_line(cutoff_hz: f32, max_hz: f32, theme: &Theme) -> AnyElement {
    let color = theme.warning.opacity(0.6);
    canvas(
        move |bounds, _, _| bounds,
        move |bounds, _, window, _| {
            let width = f32::from(bounds.size.width);
            let height = f32::from(bounds.size.height);
            if width < 1.0 || height < 1.0 || max_hz <= 0.0 {
                return;
            }
            let fraction = (cutoff_hz / max_hz).clamp(0.0, 1.0);
            let y = bounds.origin.y + px((height - 1.0) * (1.0 - fraction));
            let mut x = 0.0;
            while x < width {
                let length = (width - x).min(5.0);
                window.paint_quad(fill(
                    Bounds::new(point(bounds.origin.x + px(x), y), size(px(length), px(1.))),
                    color,
                ));
                x += 9.0;
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full()
    .into_any_element()
}

/// Тонкая сетка поверх картинки: горизонтали по частотам, вертикали по времени.
fn grid_overlay(
    spectrogram: Arc<Spectrogram>,
    theme: &Theme,
    bounds_sink: Rc<Cell<Bounds<gpui::Pixels>>>,
    time_ticks: usize,
) -> AnyElement {
    let grid = theme.foreground.opacity(0.10);
    let strong = theme.foreground.opacity(0.18);
    canvas(
        move |bounds, _, _| bounds,
        move |bounds, _, window, _| {
            bounds_sink.set(bounds);
            let width = f32::from(bounds.size.width);
            let height = f32::from(bounds.size.height);
            if width < 1.0 || height < 1.0 {
                return;
            }

            for hz in frequency_ticks(&spectrogram) {
                let fraction = (hz / spectrogram.max_freq_hz).clamp(0.0, 1.0);
                let y = bounds.origin.y + px((height - 1.0) * (1.0 - fraction));
                window.paint_quad(fill(
                    Bounds::new(point(bounds.origin.x, y), size(px(width), px(1.))),
                    if fraction > 0.999 { strong } else { grid },
                ));
            }

            for index in 0..time_ticks {
                let fraction = index as f32 / (time_ticks - 1) as f32;
                let x = bounds.origin.x + px((width - 1.0) * fraction);
                window.paint_quad(fill(
                    Bounds::new(point(x, bounds.origin.y), size(px(1.), px(height))),
                    grid,
                ));
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full()
    .into_any_element()
}

/// Вертикальная шкала частот: подписи стоят по фактическому row полосы.
fn frequency_axis(spectrogram: &Spectrogram, theme: &Theme) -> Div {
    let ticks = frequency_ticks(spectrogram);
    let muted = theme.muted_foreground;
    let dim = theme.muted_foreground.opacity(0.4);
    let mut axis = div()
        .relative()
        .flex_none()
        .w(px(FREQ_AXIS_WIDTH))
        .h_full()
        .pr(px(6.));

    for (index, hz) in ticks.iter().copied().enumerate() {
        let fraction = (hz / spectrogram.max_freq_hz).clamp(0.0, 1.0);
        let top = 1.0 - fraction;
        let is_top = index + 1 == ticks.len();
        let label = if is_top {
            metamus_i18n::fill(
                t("ui.spectrum.hz-khz-2"),
                &[("hz", &(format!("{:.0}", hz / 1000.0)))],
            )
        } else {
            format!("{:.0}", hz / 1000.0)
        };

        let mut text = div()
            .absolute()
            .right(px(0.))
            .text_size(px(CAPTION_SIZE))
            .line_height(px(CAPTION_LINE_HEIGHT))
            .text_color(muted)
            .child(label);
        if top <= 0.02 {
            // Верхняя подпись не прилипает к границе plot.
            text = text.top(px(3.));
        } else if top >= 0.98 {
            text = text.bottom_0();
        } else {
            text = text.top(relative(top)).mt(px(-6.));
        }

        let mut tick = div().absolute().right(px(0.)).w(px(5.)).h(px(1.)).bg(dim);
        if top <= 0.02 {
            tick = tick.top_0();
        } else if top >= 0.98 {
            tick = tick.bottom_0();
        } else {
            tick = tick.top(relative(top));
        }

        axis = axis.child(text).child(tick);
    }

    axis
}

/// Нижняя шкала времени: подписи выровнены по edges области графика.
fn time_axis_row(
    spectrogram: &Spectrogram,
    theme: &Theme,
    time_ticks: usize,
    compact: bool,
) -> Div {
    let muted = theme.muted_foreground;
    let mut labels = h_flex()
        .flex_1()
        .min_w_0()
        .h_full()
        .items_center()
        .justify_between();
    for index in 0..time_ticks {
        let fraction = index as f32 / (time_ticks - 1) as f32;
        let seconds = (spectrogram.duration_secs * fraction) as u32;
        labels = labels.child(
            div()
                .text_size(px(CAPTION_SIZE))
                .line_height(px(CAPTION_LINE_HEIGHT))
                .text_color(muted)
                .child(format_duration(seconds)),
        );
    }

    let color_width = if compact { 4.0 } else { COLOR_BAR_WIDTH };
    h_flex()
        .flex_none()
        .h(px(TIME_AXIS_HEIGHT))
        .w_full()
        .child(div().flex_none().w(px(FREQ_AXIS_WIDTH + 1.)))
        .child(labels)
        .child(div().flex_none().w(px(color_width + 1.)))
}

/// Цветовая шкала справа: яркий верх — 0 дБ, тёмный низ — −80 дБ.
///
/// В узкой панели от легенды остаётся полоса 4 px без подписей, чтобы
/// оси не съедали четверть ширины.
fn color_bar(theme: &Theme, compact: bool) -> Div {
    let label = theme.muted_foreground;
    let width = if compact { 4.0 } else { COLOR_BAR_WIDTH };
    let (bar_left, bar_width, inset) = if compact {
        (0.0, 4.0, 0.0)
    } else {
        (7.0, 7.0, 13.0)
    };

    let mut bar = div().flex_none().relative().w(px(width)).h_full().child(
        canvas(
            |bounds, _, _| bounds,
            |bounds, _, window, _| {
                let height = f32::from(bounds.size.height);
                let width = f32::from(bounds.size.width);
                if height < 1.0 || width < 1.0 {
                    return;
                }
                let bands = 96usize;
                let band_height = height / bands as f32;
                for index in 0..bands {
                    let value = 1.0 - index as f32 / (bands - 1) as f32;
                    let color = heat_color(value);
                    window.paint_quad(fill(
                        Bounds::new(
                            point(
                                bounds.origin.x,
                                bounds.origin.y + px(index as f32 * band_height),
                            ),
                            size(px(width), px(band_height + 0.5)),
                        ),
                        color,
                    ));
                }
            },
        )
        .absolute()
        .top(px(inset))
        .bottom(px(inset))
        .left(px(bar_left))
        .w(px(bar_width))
        .rounded(px(if compact { 1. } else { 2. })),
    );

    if !compact {
        bar = bar
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left(px(7.))
                    .text_size(px(CAPTION_SIZE))
                    .line_height(px(CAPTION_LINE_HEIGHT))
                    .text_color(label)
                    .child(t("ui.spectrum.0-db")),
            )
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left(px(7.))
                    .text_size(px(CAPTION_SIZE))
                    .line_height(px(CAPTION_LINE_HEIGHT))
                    .text_color(label)
                    .child("−80"),
            );
    }

    bar
}

/// Сколько меток времени рисовать при текущей ширине панели.
fn time_tick_count(compact: bool) -> usize {
    if compact {
        COMPACT_TIME_TICKS
    } else {
        TIME_TICKS
    }
}

/// Строка «чей это спектр»: `low.mp3 · MP3 · 128 кбит/с`.
///
/// Ничего не придумываем, если файла нет: у трека без FileInfo строки нет.
fn track_identity(track: &Track) -> Option<String> {
    let file = track.file.as_ref()?;
    let mut parts = Vec::with_capacity(3);
    parts.push(file.file_name().to_string());
    parts.push(track.format.label().to_string());
    if file.bitrate_kbps > 0 {
        parts.push(metamus_i18n::fill(
            t("common.kbps"),
            &[("0", &(file.bitrate_kbps))],
        ));
    }
    Some(parts.join(" · "))
}

/// Подписи частот: 0, 2, 4, … кГц с шагом, который не превращается в кашу.
fn frequency_ticks(spectrogram: &Spectrogram) -> Vec<f32> {
    let max = spectrogram.max_freq_hz;
    let step = if max <= 26_000.0 {
        FREQ_TICK_STEP_HZ
    } else if max <= 52_000.0 {
        5_000.0
    } else {
        10_000.0
    };
    let last = (max / step).floor() * step;
    (0..=((last / step) as usize))
        .map(|index| index as f32 * step)
        .collect()
}

/// Заглушка по центру области: заголовок и пояснение.
fn centered_note(
    title: impl Into<String>,
    hint: impl Into<String>,
    color: Hsla,
) -> impl IntoElement {
    let hint = hint.into();
    let show_hint = !hint.is_empty();
    div()
        .flex_1()
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_1()
        .child(
            div()
                .max_w(px(320.))
                .text_size(px(LABEL_SIZE))
                .line_height(px(LABEL_LINE_HEIGHT))
                .text_color(color)
                .child(title.into()),
        )
        .when(show_hint, |this| {
            this.child(
                div()
                    .max_w(px(320.))
                    .text_size(px(CAPTION_SIZE))
                    .line_height(px(CAPTION_LINE_HEIGHT))
                    .text_color(color)
                    .child(hint),
            )
        })
}

/// Собрать текстуру BGRA из сетки `0..1`: одна картинка вместо тысяч квадов.
fn build_image(spectrogram: &Spectrogram) -> Arc<RenderImage> {
    let width = spectrogram.columns.max(1);
    let height = spectrogram.rows.max(1);
    let mut data = vec![0u8; width * height * 4];

    for y in 0..height {
        let row = height - 1 - y;
        for x in 0..width {
            let value = spectrogram.value(row, x);
            let color = heat_color(value);
            let index = (y * width + x) * 4;
            // RenderImage ждёт BGRA; RGB-значение храним в порядке источника.
            data[index] = (color.b * 255.0).round() as u8;
            data[index + 1] = (color.g * 255.0).round() as u8;
            data[index + 2] = (color.r * 255.0).round() as u8;
            data[index + 3] = 255;
        }
    }

    let buffer = image::RgbaImage::from_raw(width as u32, height as u32, data)
        .expect("ui.spectrum.texture-buffer-is-exactly-the-right");
    let frame = image::Frame::new(buffer);
    Arc::new(RenderImage::new(vec![frame]))
}

/// Палитра «почти чёрный → тёмно-синий → фиолетовый → жёлтый → белый».
fn heat_color(value: f32) -> Rgba {
    static LUT: OnceLock<[Rgba; 256]> = OnceLock::new();
    let lut = LUT.get_or_init(|| std::array::from_fn(|index| heat_stop(index as f32 / 255.0)));
    lut[((value.clamp(0.0, 1.0) * 255.0).round() as usize).min(255)]
}

fn heat_stop(value: f32) -> Rgba {
    /// (позиция, цвет RGB)
    const STOPS: [(f32, u32); 8] = [
        (0.00, 0x05060a),
        (0.18, 0x0b1533),
        (0.38, 0x2b1a5e),
        (0.56, 0x6d1f7a),
        (0.72, 0xc42f5c),
        (0.86, 0xff8a2a),
        (0.95, 0xffe66d),
        (1.00, 0xfffbe8),
    ];

    let value = value.clamp(0.0, 1.0);
    let mut segment = 0;
    while segment + 2 < STOPS.len() && value > STOPS[segment + 1].0 {
        segment += 1;
    }

    let (start, from) = STOPS[segment];
    let (end, to) = STOPS[segment + 1];
    let mix = ((value - start) / (end - start).max(f32::EPSILON)).clamp(0.0, 1.0);
    let channel = |shift: u32| {
        let left = ((from >> shift) & 0xff) as f32;
        let right = ((to >> shift) & 0xff) as f32;
        (left + (right - left) * mix).round() as u32
    };
    rgb((channel(16) << 16) | (channel(8) << 8) | channel(0))
}
