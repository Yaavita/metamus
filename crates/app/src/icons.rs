//! Иконки интерфейса.
//!
//! Все SVG лежат в `crates/app/assets/icons`, имеют размер 24×24 в стиле
//! lucide и рисуются штрихом `currentColor`. Поэтому цвет здесь не
//! зашивается в файл, а задаётся через `text_color`.

use gpui::{px, AnyElement, Hsla, IntoElement, Pixels, Styled, Svg};
use metamus_core::Module;

/// Три колонки — переключатель вида списка.
pub const COLUMNS_ICON: &str = "icons/columns.svg";
/// Картинка с плюсом — добавить или заменить обложку.
pub const IMAGE_PLUS_ICON: &str = "icons/image-plus.svg";
/// Корзина — удалить.
pub const TRASH_ICON: &str = "icons/trash.svg";
/// Стрелка вниз — экспортировать или скачать.
pub const DOWNLOAD_ICON: &str = "icons/download.svg";
/// Глаз — предпросмотр.
pub const EYE_ICON: &str = "icons/eye.svg";
/// Три ползунка — настройки.
pub const SLIDERS_ICON: &str = "icons/sliders.svg";
/// Лупа — поиск.
pub const SEARCH_ICON: &str = "icons/search.svg";
/// Кружок с «i» — пояснение.
pub const INFO_ICON: &str = "icons/info.svg";

/// Размер иконки на вкладке модуля.
const MODULE_ICON_SIZE: Pixels = px(16.);

/// Иконка модуля для вкладок: Мета → tag, Текст → text, Спектр → spectrum,
/// Риппинг → disc.
pub fn module_icon(module: Module, color: Hsla) -> AnyElement {
    let path = match module {
        Module::Meta => "icons/tag.svg",
        Module::Lyrics => "icons/text.svg",
        Module::Spectrum => "icons/spectrum.svg",
        Module::Ripping => "icons/disc.svg",
    };
    icon(path, color, MODULE_ICON_SIZE)
}

/// Иконка из `assets/icons` заданного размера и цвета.
pub fn icon(path: &'static str, color: Hsla, size: Pixels) -> AnyElement {
    let svg: Svg = gpui::svg().path(path);
    svg.w(size).h(size).text_color(color).into_any_element()
}
