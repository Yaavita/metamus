//! Общие контролы панелей: кнопки, чипы, футер диалога и строки деталей.
//!
//! Один визуальный язык для всех модулей: primary — синий, secondary/ghost —
//! прозрачные с `list_hover`, chip — 24/r4. Панели подключают эти хелперы
//! вместо локальных копий.
#![allow(dead_code)] // API для панелей: часть хелперов подключим следующими шагами

use gpui::{
    div, prelude::*, px, relative, white, App, ClickEvent, ElementId, FontWeight, Hsla,
    IntoElement, Pixels, SharedString, Window,
};
use gpui_component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_component::tooltip::Tooltip;
use gpui_component::{h_flex, ActiveTheme, Disableable, Theme};

use crate::icons::INFO_ICON;
use crate::theme;

const BUTTON_TEXT_SIZE: Pixels = px(11.5);
const CHIP_TEXT_SIZE: Pixels = px(11.);
/// Ширина подсказки ⓘ: короткой хватает, длинная переносится и не лезет за окно.
pub const INFO_TOOLTIP_WIDTH: f32 = 280.;

/// Текст внутри кнопки: кит задаёт 13 px на обёртке, здесь — точный размер.
fn control_label(label: impl Into<SharedString>, size: Pixels) -> impl IntoElement {
    div()
        .flex_none()
        .line_height(relative(1.))
        .text_size(size)
        .child(label.into())
}

/// Общая рамка кнопки: 28/r6/px10 и один клик-хендлер.
fn action_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    enabled: bool,
    variant: ButtonCustomVariant,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Button {
    Button::new(id)
        .h(theme::BUTTON_HEIGHT)
        .px(px(10.))
        .rounded(theme::BUTTON_RADIUS)
        .custom(variant)
        .child(control_label(label, BUTTON_TEXT_SIZE))
        .disabled(!enabled)
        .on_click(on_click)
}

/// Прозрачная кнопка с hover `list_hover`; цвет текста задаёт вызывающий.
fn ghost_variant(cx: &App, foreground: Hsla) -> ButtonCustomVariant {
    let theme = cx.theme();
    ButtonCustomVariant::new(cx)
        .color(theme.transparent)
        .foreground(foreground)
        .hover(theme.list_hover)
        .active(theme.secondary_active)
}

/// Главное действие: синяя заливка, белый текст, 28/r6/px10.
pub fn primary_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Button {
    let theme = cx.theme();
    let variant = ButtonCustomVariant::new(cx)
        .color(theme.blue)
        .foreground(white())
        .border(theme.blue)
        .hover(theme.blue.opacity(0.9))
        .active(theme.blue.opacity(0.8));
    action_button(id, label, enabled, variant, on_click)
}

/// Второстепенное действие: ghost с обычным цветом текста, 28/r6/px10.
pub fn secondary_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Button {
    let foreground = cx.theme().foreground;
    action_button(id, label, enabled, ghost_variant(cx, foreground), on_click)
}

/// Тихое действие: ghost с muted-текстом, 28/r6/px10.
pub fn ghost_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Button {
    let foreground = cx.theme().muted_foreground;
    action_button(id, label, enabled, ghost_variant(cx, foreground), on_click)
}

/// Вкладка 28/r6: активная — синяя, неактивная — с тонкой рамкой.
pub fn tab_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Button {
    let theme = cx.theme();
    let variant = if active {
        ButtonCustomVariant::new(cx)
            .color(theme.blue)
            .foreground(white())
            .border(theme.blue)
            .hover(theme.blue.opacity(0.9))
            .active(theme.blue.opacity(0.8))
    } else {
        ButtonCustomVariant::new(cx)
            .color(theme.transparent)
            .foreground(theme.muted_foreground)
            .border(theme.border)
            .hover(theme.list_hover)
            .active(theme.secondary_active)
    };

    Button::new(id)
        .h(theme::BUTTON_HEIGHT)
        .px(px(10.))
        .rounded(theme::BUTTON_RADIUS)
        .custom(variant)
        .child(control_label(label, BUTTON_TEXT_SIZE))
        .on_click(on_click)
}

/// Ширина тултипа с учётом окна: на минимальной ширине не больше 280 px.
pub fn info_tooltip_width(viewport_width: f32) -> f32 {
    (viewport_width - 24.).clamp(180., INFO_TOOLTIP_WIDTH)
}

/// Держать тултип внутри окна: тот же clamp, что делает GPUI, но явно и
/// тестируемо. Возвращает левый верхний угол в координатах окна.
pub fn clamp_tooltip_origin(
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    viewport_width: f32,
    viewport_height: f32,
) -> (f32, f32) {
    (
        x.clamp(0., (viewport_width - width).max(0.)),
        y.clamp(0., (viewport_height - height).max(0.)),
    )
}

/// Цвета тултипа из темы: фон поповера, основной текст, рамка. Вынесено
/// отдельно, чтобы тёмная тема проверялась тестом без UI.
pub fn info_tooltip_colors(theme: &Theme) -> (Hsla, Hsla, Hsla) {
    (theme.popover, theme.foreground, theme.border)
}

/// Кружок с «i» для пояснения: текст живёт в тултипе, а не абзацем в окне.
pub fn info_icon(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    theme: &Theme,
) -> impl IntoElement {
    let text: SharedString = text.into();
    div()
        .id(id)
        .flex_none()
        .size(px(16.))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .text_color(theme.muted_foreground)
        .cursor_pointer()
        .hover(move |style| style.bg(theme.list_hover).text_color(theme.foreground))
        .tooltip(move |window, cx| {
            let width = info_tooltip_width(f32::from(window.viewport_size().width));
            let (background, foreground, border) = info_tooltip_colors(cx.theme());
            Tooltip::new(text.clone())
                .w(px(width))
                .whitespace_normal()
                .bg(background)
                .text_color(foreground)
                .border_color(border)
                .text_size(px(11.))
                .line_height(px(16.))
                .build(window, cx)
        })
        .child(
            gpui::svg()
                .path(INFO_ICON)
                .w(px(16.))
                .h(px(16.))
                .text_color(theme.muted_foreground),
        )
}

/// Чип выбора: 24/r4/px8/11 px; активный — синий с белым текстом.
pub fn chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Button {
    let theme = cx.theme();
    let variant = if active {
        ButtonCustomVariant::new(cx)
            .color(theme.blue)
            .foreground(white())
            .border(theme.blue)
            .hover(theme.blue.opacity(0.9))
            .active(theme.blue.opacity(0.8))
    } else {
        ghost_variant(cx, theme.muted_foreground)
    };

    Button::new(id)
        .h(theme::CONTROL_HEIGHT)
        .px(px(8.))
        .rounded(px(4.))
        .border_1()
        .border_color(if active { theme.blue } else { theme.border })
        .custom(variant)
        .child(control_label(label, CHIP_TEXT_SIZE))
        .on_click(on_click)
}

/// Закрывашка 24×24 с глифом × 14 px и hover `list_hover`.
pub fn close_button(
    id: impl Into<ElementId>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Button {
    let theme = cx.theme();
    Button::new(id)
        .w(theme::CONTROL_HEIGHT)
        .h(theme::CONTROL_HEIGHT)
        .p(px(0.))
        .rounded(px(4.))
        .custom(ghost_variant(cx, theme.muted_foreground))
        .child(
            div()
                .text_size(px(14.))
                .line_height(relative(1.))
                .child("×"),
        )
        .on_click(on_click)
}

/// Футер диалога: линия сверху, padding 12/16, статус слева, действия справа.
///
/// Пустой `status` ничего не рисует, но оставляет пружину, прижимающую
/// действия вправо.
pub fn dialog_footer<A, I>(
    theme: &Theme,
    status: impl Into<SharedString>,
    actions: I,
) -> impl IntoElement
where
    A: IntoElement,
    I: IntoIterator<Item = A>,
{
    let status: SharedString = status.into();
    let status_row = div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_size(px(10.5))
        .text_color(theme.muted_foreground)
        .when(!status.is_empty(), |this| this.child(status));

    h_flex()
        .w_full()
        .flex_none()
        .items_center()
        .gap(theme::SECTION_GAP)
        .border_t_1()
        .border_color(theme.border)
        .px(theme::PANEL_PADDING)
        .py(theme::SECTION_GAP)
        .child(status_row)
        .child(
            h_flex()
                .flex_none()
                .items_center()
                .gap_2()
                .children(actions),
        )
}

/// Заголовок секции: 11 px semibold muted, sentence case.
pub fn section_heading(title: impl Into<SharedString>, theme: &Theme) -> impl IntoElement {
    div()
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.muted_foreground)
        .child(title.into())
}

/// Строка «подпись — значение»: h24, label 96 справа, gap 8, px 2, value 12.
pub fn detail_row(
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
    theme: &Theme,
) -> impl IntoElement {
    let value: SharedString = value.into();
    let empty = value.trim().is_empty() || value.trim() == "—";
    let shown: SharedString = if empty { "—".into() } else { value };

    div()
        .h(theme::ROW_HEIGHT)
        .flex()
        .items_center()
        .gap_2()
        .px(px(2.))
        .child(
            div()
                .w(theme::LABEL_WIDTH)
                .flex_none()
                .flex()
                .justify_end()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(px(11.))
                .text_color(theme.muted_foreground)
                .child(label.into()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(px(12.))
                .text_color(if empty {
                    theme.muted_foreground
                } else {
                    theme.foreground
                })
                .child(shown),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::field_reassign_with_default)]
    fn info_tooltip_uses_theme_colors() {
        let mut theme = Theme::default();
        theme.popover = gpui::hsla(0.1, 0.2, 0.15, 1.);
        theme.foreground = gpui::hsla(0.6, 0.1, 0.9, 1.);
        theme.border = gpui::hsla(0.3, 0.1, 0.4, 1.);
        let (background, foreground, border) = info_tooltip_colors(&theme);
        assert_eq!(background, theme.popover);
        assert_eq!(foreground, theme.foreground);
        assert_eq!(border, theme.border);
        assert_ne!(foreground, background, "текст не должен сливаться с фоном");
    }

    #[test]
    fn info_tooltip_width_fits_the_window() {
        assert_eq!(info_tooltip_width(680.), 280.);
        assert_eq!(info_tooltip_width(1280.), INFO_TOOLTIP_WIDTH);
        assert_eq!(info_tooltip_width(280.), 256.);
        assert_eq!(info_tooltip_width(100.), 180.);
    }

    #[test]
    fn tooltip_origin_is_clamped_inside_the_window() {
        assert_eq!(
            clamp_tooltip_origin(600., 20., 280., 100., 680., 540.),
            (400., 20.)
        );
        assert_eq!(
            clamp_tooltip_origin(-12., 500., 280., 100., 680., 540.),
            (0., 440.)
        );
        assert_eq!(
            clamp_tooltip_origin(10., 10., 280., 100., 680., 540.),
            (10., 10.)
        );
    }

    #[test]
    fn tooltip_wider_than_window_starts_at_zero() {
        assert_eq!(
            clamp_tooltip_origin(200., 200., 400., 100., 300., 540.),
            (0., 200.)
        );
    }
}
