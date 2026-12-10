//! Модуль панели: то, что переключается вкладками.

use metamus_i18n::t;

/// Модуль правой панели. Порядок в [`MODULE_TABS`] — порядок вкладок в окне.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Module {
    #[default]
    Meta,
    Spectrum,
    Lyrics,
    Ripping,
}

/// Вкладки в том порядке, в котором они стоят в окне.
pub const MODULE_TABS: [Module; 4] = [
    Module::Meta,
    Module::Lyrics,
    Module::Spectrum,
    Module::Ripping,
];

impl Module {
    /// Подпись на вкладке.
    pub fn label(self) -> &'static str {
        match self {
            Self::Meta => t("common.tags"),
            Self::Spectrum => t("common.spectrum"),
            Self::Lyrics => t("common.lyrics"),
            Self::Ripping => t("common.ripping"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_cover_every_module_in_window_order() {
        assert_eq!(
            MODULE_TABS.map(Module::label),
            ["Tags", "Lyrics", "Spectrum", "Ripping"]
        );
    }

    #[test]
    fn default_module_is_meta() {
        assert_eq!(Module::default(), Module::Meta);
    }
}
