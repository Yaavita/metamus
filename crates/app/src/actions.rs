//! Действия строки меню macOS. Обработчики живут в Shell.

use gpui::{actions, Action};

actions!(
    metamus,
    [
        ShowMeta,
        ShowLyrics,
        ShowSpectrum,
        ShowRipping,
        ClosePanel,
        OpenSettings,
        OpenFolder,
        FindReplace,
        RenameFiles,
        NumberTracks,
        ExportCsv,
        ImportCsv,
        UndoLast,
        CloseWindow,
        Quit,
    ]
);

/// Откатить конкретное действие из меню истории; индекс — в истории модели.
#[derive(Clone, PartialEq, Eq, Debug, Action)]
#[action(namespace = metamus, no_json)]
pub struct UndoHistoryAt {
    pub index: usize,
}

/// Переключить язык интерфейса из меню «Metamus → Язык».
#[derive(Clone, PartialEq, Eq, Debug, Action)]
#[action(namespace = metamus, no_json)]
pub struct SetLanguage {
    pub lang: metamus_i18n::Lang,
}
