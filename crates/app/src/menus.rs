//! Строка меню macOS: статичные пункты и история действий.
//!
//! Меню у macOS нативное и статичное, поэтому список истории пересобирается
//! при каждом изменении `Library::history_revision` (Shell вызывает
//! [`build`] заново). Здесь же живёт чистая функция состава подменю — её
//! проверяют тесты без UI.

use gpui::{Menu, MenuItem};

use crate::actions;
use crate::model::HistoryEntry;

/// Сколько действий показывать в подменю: остальное доступно через «Отменить
/// последнее действие» и историю модели.
pub const HISTORY_MENU_LIMIT: usize = 20;

/// Одна строка подменю истории.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryMenuEntry {
    pub index: usize,
    pub title: String,
    pub current: bool,
}

/// Состав подменю: новые сверху, не больше [`HISTORY_MENU_LIMIT`].
pub fn history_menu(history: &[HistoryEntry]) -> Vec<HistoryMenuEntry> {
    let last = history.len().saturating_sub(1);
    history
        .iter()
        .enumerate()
        .rev()
        .take(HISTORY_MENU_LIMIT)
        .map(|(index, entry)| {
            let label = match entry.detail() {
                Some(detail) => format!("{} · {detail}", entry.label()),
                None => entry.label().to_string(),
            };
            let label = clip(&label, 60);
            HistoryMenuEntry {
                index,
                title: if index == last {
                    format!("{label} — текущее")
                } else {
                    label
                },
                current: index == last,
            }
        })
        .collect()
}

/// Полная строка меню. `history` — снимок модели на момент вызова.
pub fn build(history: &[HistoryEntry]) -> Vec<Menu> {
    let mut history_items = Vec::new();
    if !history.is_empty() {
        let entries = history_menu(history)
            .into_iter()
            .map(|entry| {
                MenuItem::action(entry.title, actions::UndoHistoryAt { index: entry.index })
            })
            .collect();
        history_items.push(MenuItem::submenu(Menu {
            name: "Последние действия".into(),
            items: entries,
        }));
        history_items.push(MenuItem::separator());
    }
    history_items.push(MenuItem::action(
        "Отменить последнее действие",
        actions::UndoLast,
    ));

    vec![
        Menu {
            name: "Metamus".into(),
            items: vec![
                MenuItem::action("Настройки…", actions::OpenSettings),
                MenuItem::action("Закрыть окно", actions::CloseWindow),
                MenuItem::separator(),
                MenuItem::action("Завершить Metamus", actions::Quit),
            ],
        },
        Menu {
            name: "Файл".into(),
            items: vec![MenuItem::action("Открыть папку…", actions::OpenFolder)],
        },
        Menu {
            name: "Панели".into(),
            items: vec![
                MenuItem::action("Мета", actions::ShowMeta),
                MenuItem::action("Текст", actions::ShowLyrics),
                MenuItem::action("Спектр", actions::ShowSpectrum),
                MenuItem::action("Риппинг", actions::ShowRipping),
                MenuItem::separator(),
                MenuItem::action("Закрыть панель", actions::ClosePanel),
            ],
        },
        Menu {
            name: "История действий".into(),
            items: history_items,
        },
        Menu {
            name: "Инструменты".into(),
            items: vec![
                MenuItem::action("Найти и заменить…", actions::FindReplace),
                MenuItem::action("Переименовать по шаблону…", actions::RenameFiles),
                MenuItem::action("Автонумерация…", actions::NumberTracks),
                MenuItem::separator(),
                MenuItem::action("Экспорт CSV…", actions::ExportCsv),
                MenuItem::action("Импорт CSV…", actions::ImportCsv),
            ],
        },
    ]
}

/// Ручное «…» по символам: на кириллице стандартный truncate опасен.
fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut result: String = text.chars().take(max.saturating_sub(1)).collect();
    result.push('…');
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{HistoryAction, UndoItem, WriteUndo};
    use metamus_core::{TagField, TrackId};
    use std::path::PathBuf;

    fn entry(label: &str) -> HistoryEntry {
        HistoryEntry {
            action: HistoryAction::Write(WriteUndo {
                items: vec![UndoItem {
                    track: TrackId::new(1),
                    path: PathBuf::from("/tmp/a.flac"),
                    field: TagField::Title,
                    previous: None,
                }],
            }),
            label: label.to_string(),
            detail: None,
        }
    }

    #[test]
    fn history_menu_is_newest_first_and_marks_current() {
        let history = vec![entry("первое"), entry("второе"), entry("третье")];
        let menu = history_menu(&history);
        assert_eq!(
            menu.iter().map(|item| item.index).collect::<Vec<_>>(),
            vec![2, 1, 0]
        );
        assert!(menu[0].current);
        assert_eq!(menu[0].title, "третье — текущее");
        assert!(!menu[1].current);
        assert!(menu.iter().all(|item| !item.title.trim().is_empty()));
    }

    #[test]
    fn history_menu_is_limited_to_the_model_history() {
        let history: Vec<HistoryEntry> = (0..25)
            .map(|index| entry(&format!("действие {index}")))
            .collect();
        let menu = history_menu(&history);
        assert_eq!(menu.len(), HISTORY_MENU_LIMIT);
        assert_eq!(menu[0].index, 24);
        assert_eq!(menu.last().unwrap().index, 5);
    }

    #[test]
    fn empty_history_has_no_submenu() {
        let menus = build(&[]);
        let history = menus
            .iter()
            .find(|menu| menu.name == "История действий")
            .unwrap();
        assert!(history
            .items
            .iter()
            .any(|item| matches!(item, MenuItem::Action { .. })));
        assert!(!history
            .items
            .iter()
            .any(|item| matches!(item, MenuItem::Submenu(_))));
    }

    #[test]
    fn filled_history_has_submenu() {
        let menus = build(&[entry("одно")]);
        let history = menus
            .iter()
            .find(|menu| menu.name == "История действий")
            .unwrap();
        assert!(history
            .items
            .iter()
            .any(|item| matches!(item, MenuItem::Submenu(_))));
    }

    #[test]
    fn menu_names_are_not_empty() {
        let menus = build(&[entry("одно")]);
        for menu in menus {
            assert!(!menu.name.is_empty());
            assert!(!menu.items.is_empty());
        }
    }
}
