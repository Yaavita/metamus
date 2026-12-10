//! Панели окна: таблица файлов и модули (Мета / Спектр / Текст / Риппинг).

pub mod files;
pub mod lyrics;
pub mod meta;
pub mod ripping;
pub mod spectrum;
pub mod tools;
pub mod ui;

pub use files::FilesPanel;
pub use lyrics::LyricsPanel;
pub use meta::MetaPanel;
pub use ripping::RippingPanel;
pub use spectrum::SpectrumPanel;
pub use tools::ToolsPanel;
// Публичный API панелей; до подключения вызовов в других модулях реэкспорт
// выглядит как неиспользуемый импорт.
#[allow(unused_imports)]
pub use ui::{
    chip, close_button, detail_row, dialog_footer, ghost_button, info_icon, primary_button,
    secondary_button, section_heading, tab_button,
};

use gpui::{div, prelude::*, px, FontWeight};
use gpui_component::Theme;
use metamus_core::AudioFormat;

use crate::theme;

/// Заголовок секции в инфо-панели (совместимая обёртка над [`section_heading`]).
pub fn section_title(title: &'static str, theme: &Theme) -> impl IntoElement {
    section_heading(title, theme)
}

/// Строка «подпись — значение», как в Meta: подпись справа, значение слева.
///
/// Совместимая обёртка над [`detail_row`]: старые вызовы с `String` работают.
pub fn tag_row(label: &'static str, value: String, theme: &Theme) -> impl IntoElement {
    detail_row(label, value, theme)
}

/// Бейдж формата для таблицы.
pub fn format_badge(format: AudioFormat, theme: &Theme) -> impl IntoElement {
    let (background, foreground) = theme::badge_colors(theme, format);

    div()
        .h(px(16.))
        .px(px(5.))
        .flex()
        .flex_none()
        .items_center()
        .bg(background)
        .rounded(px(4.))
        .text_size(px(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(foreground)
        .child(format.label())
}
