//! Строка меню macOS: статичные пункты и история действий.
//!
//! Меню у macOS нативное и статичное, поэтому список истории пересобирается
//! при каждом изменении `Library::history_revision` (Shell вызывает
//! [`build`] заново). Здесь же живёт чистая функция состава подменю — её
//! проверяют тесты без UI.

use gpui::{Menu, MenuItem};
use metamus_i18n::t;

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
                    metamus_i18n::fill(t("ui.menus.label-current"), &[("label", &(label))])
                } else {
                    label
                },
                current: index == last,
            }
        })
        .collect()
}

/// Полная строка меню. `history` и `redo` — снимок модели на момент вызова.
pub fn build(history: &[HistoryEntry], redo: &[HistoryEntry]) -> Vec<Menu> {
    let undo_title = match history.last() {
        Some(entry) => metamus_i18n::fill(t("ui.menus.undo-named"), &[("0", &(entry.label()))]),
        None => t("ui.menus.undo").to_string(),
    };
    let redo_title = match redo.last() {
        Some(entry) => metamus_i18n::fill(t("ui.menus.redo-named"), &[("0", &(entry.label()))]),
        None => t("ui.menus.redo").to_string(),
    };

    let mut edit_items = vec![
        MenuItem::action(undo_title, actions::UndoLast),
        MenuItem::action(redo_title, actions::RedoLast),
        MenuItem::separator(),
        MenuItem::action(t("ui.menus.cut"), gpui_component::input::Cut),
        MenuItem::action(t("ui.menus.copy"), gpui_component::input::Copy),
        MenuItem::action(t("ui.menus.paste"), gpui_component::input::Paste),
        MenuItem::action(t("ui.menus.select-all"), gpui_component::input::SelectAll),
        MenuItem::separator(),
        MenuItem::action(t("ui.menus.find-and-replace"), actions::FindReplace),
    ];
    if !history.is_empty() {
        let entries = history_menu(history)
            .into_iter()
            .map(|entry| {
                MenuItem::action(entry.title, actions::UndoHistoryAt { index: entry.index })
            })
            .collect();
        edit_items.push(MenuItem::separator());
        edit_items.push(MenuItem::submenu(Menu {
            name: t("ui.menus.recent-actions").into(),
            items: entries,
        }));
    }

    vec![
        Menu {
            name: "Metamus".into(),
            items: vec![
                MenuItem::action(t("ui.menus.about"), actions::AboutMetamus),
                MenuItem::separator(),
                MenuItem::action(t("ui.menus.settings"), actions::OpenSettings),
                MenuItem::separator(),
                MenuItem::os_submenu(t("ui.menus.services"), gpui::SystemMenuType::Services),
                MenuItem::separator(),
                MenuItem::action(t("ui.menus.hide"), actions::HideApp),
                MenuItem::action(t("ui.menus.hide-others"), actions::HideOthers),
                MenuItem::separator(),
                MenuItem::action(t("ui.menus.quit-metamus"), actions::Quit),
            ],
        },
        Menu {
            name: t("common.file").into(),
            items: vec![
                MenuItem::action(t("common.open-folder"), actions::OpenFolder),
                MenuItem::separator(),
                MenuItem::action(t("ui.menus.import-csv"), actions::ImportCsv),
                MenuItem::action(t("ui.menus.export-csv"), actions::ExportCsv),
                MenuItem::separator(),
                MenuItem::action(t("ui.menus.close-window"), actions::CloseWindow),
            ],
        },
        Menu {
            name: t("ui.menus.edit").into(),
            items: edit_items,
        },
        Menu {
            name: t("ui.menus.view").into(),
            items: vec![
                MenuItem::submenu(Menu {
                    name: t("ui.menus.panels").into(),
                    items: vec![
                        MenuItem::action(t("common.tags"), actions::ShowMeta),
                        MenuItem::action(t("common.lyrics"), actions::ShowLyrics),
                        MenuItem::action(t("common.spectrum"), actions::ShowSpectrum),
                        MenuItem::action(t("common.ripping"), actions::ShowRipping),
                        MenuItem::separator(),
                        MenuItem::action(t("ui.menus.close-panel"), actions::ClosePanel),
                    ],
                }),
                MenuItem::separator(),
                MenuItem::action(t("ui.menus.fullscreen"), actions::ToggleFullscreen),
            ],
        },
        Menu {
            name: t("ui.menus.tools").into(),
            items: vec![
                MenuItem::action(t("ui.menus.rename-from-template"), actions::RenameFiles),
                MenuItem::action(t("ui.menus.auto-numbering"), actions::NumberTracks),
            ],
        },
        Menu {
            name: t("ui.menus.window").into(),
            items: vec![
                MenuItem::action(t("ui.menus.minimize"), actions::MinimizeWindow),
                MenuItem::action(t("ui.menus.zoom"), actions::ZoomWindow),
            ],
        },
        Menu {
            name: t("ui.menus.help").into(),
            items: vec![MenuItem::action(
                t("ui.menus.metamus-help"),
                actions::OpenHelp,
            )],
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
    use crate::model::{HistoryAction, HistoryLabel, UndoItem, WriteUndo};
    use metamus_core::{TagField, TrackId};
    use std::path::PathBuf;

    fn entry(count: usize) -> HistoryEntry {
        HistoryEntry::new(
            HistoryAction::Write(WriteUndo {
                items: vec![UndoItem {
                    track: TrackId::new(1),
                    path: PathBuf::from("/tmp/a.flac"),
                    field: TagField::Title,
                    previous: None,
                    next: None,
                }],
            }),
            HistoryLabel::Tags {
                count,
                fields: vec![TagField::Title],
                more: false,
            },
            None,
        )
    }

    #[test]
    fn history_menu_is_newest_first_and_marks_current() {
        let history = vec![entry(1), entry(2), entry(3)];
        let menu = history_menu(&history);
        assert_eq!(
            menu.iter().map(|item| item.index).collect::<Vec<_>>(),
            vec![2, 1, 0]
        );
        assert!(menu[0].current);
        assert_eq!(menu[0].title, "Tags · 3 · Title — current");
        assert!(!menu[1].current);
        assert!(menu.iter().all(|item| !item.title.trim().is_empty()));
    }

    #[test]
    fn history_menu_is_limited_to_the_model_history() {
        let history: Vec<HistoryEntry> = (0..25).map(|index| entry(index + 1)).collect();
        let menu = history_menu(&history);
        assert_eq!(menu.len(), HISTORY_MENU_LIMIT);
        assert_eq!(menu[0].index, 24);
        assert_eq!(menu.last().unwrap().index, 5);
    }

    fn edit_menu(menus: &[Menu]) -> &Menu {
        menus.iter().find(|menu| menu.name == "Edit").unwrap()
    }

    #[test]
    fn empty_history_has_no_submenu() {
        let menus = build(&[], &[]);
        let edit = edit_menu(&menus);
        assert!(edit
            .items
            .iter()
            .any(|item| matches!(item, MenuItem::Action { .. })));
        assert!(!edit
            .items
            .iter()
            .any(|item| matches!(item, MenuItem::Submenu(_))));
    }

    #[test]
    fn filled_history_has_submenu() {
        let menus = build(&[entry(1)], &[]);
        assert!(edit_menu(&menus)
            .items
            .iter()
            .any(|item| matches!(item, MenuItem::Submenu(_))));
    }

    #[test]
    fn edit_menu_leads_with_undo_and_redo() {
        let menus = build(&[entry(1)], &[entry(2)]);
        let names: Vec<&str> = edit_menu(&menus)
            .items
            .iter()
            .filter_map(|item| match item {
                MenuItem::Action { name, .. } => Some(name.as_ref()),
                _ => None,
            })
            .take(2)
            .collect();
        assert_eq!(names, ["Undo: Tags · 1 · Title", "Redo: Tags · 2 · Title"]);
    }

    #[test]
    fn menu_names_are_not_empty() {
        let menus = build(&[entry(1)], &[]);
        for menu in menus {
            assert!(!menu.name.is_empty());
            assert!(!menu.items.is_empty());
        }
    }
}
