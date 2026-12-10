//! Иконки для gpui-component: кит рисует их из SVG, поэтому их надо отдать.
//!
//! Пока нужны только «…» в меню вкладки и «×» в диалоге. Файлы лежат в
//! `crates/app/assets/icons` и вшиваются в бинарник.

use std::borrow::Cow;

/// Встроенные иконки.
pub struct Assets;

impl gpui::AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        let icon: Option<&'static [u8]> = match path {
            "icons/ellipsis.svg" => Some(include_bytes!("../assets/icons/ellipsis.svg")),
            "icons/close.svg" => Some(include_bytes!("../assets/icons/close.svg")),
            "icons/tag.svg" => Some(include_bytes!("../assets/icons/tag.svg")),
            "icons/spectrum.svg" => Some(include_bytes!("../assets/icons/spectrum.svg")),
            "icons/text.svg" => Some(include_bytes!("../assets/icons/text.svg")),
            "icons/disc.svg" => Some(include_bytes!("../assets/icons/disc.svg")),
            "icons/columns.svg" => Some(include_bytes!("../assets/icons/columns.svg")),
            "icons/layout.svg" => Some(include_bytes!("../assets/icons/layout.svg")),
            "icons/swap.svg" => Some(include_bytes!("../assets/icons/swap.svg")),
            "icons/image-plus.svg" => Some(include_bytes!("../assets/icons/image-plus.svg")),
            "icons/trash.svg" => Some(include_bytes!("../assets/icons/trash.svg")),
            "icons/download.svg" => Some(include_bytes!("../assets/icons/download.svg")),
            "icons/eye.svg" => Some(include_bytes!("../assets/icons/eye.svg")),
            "icons/resize.svg" => Some(include_bytes!("../assets/icons/resize.svg")),
            "icons/sliders.svg" => Some(include_bytes!("../assets/icons/sliders.svg")),
            "icons/search.svg" => Some(include_bytes!("../assets/icons/search.svg")),
            _ => None,
        };
        Ok(icon.map(Cow::Borrowed))
    }

    fn list(&self, _path: &str) -> gpui::Result<Vec<gpui::SharedString>> {
        Ok(vec![])
    }
}
