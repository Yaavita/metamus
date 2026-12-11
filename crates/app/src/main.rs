//! metamus — одно окно вместо четырёх приложений.
//!
//! Этап 1: оболочка окна. Слева список треков, справа панель выбранного
//! модуля. Данные фейковые, ничего не читается и не пишется.

mod actions;
mod assets;
mod icons;
mod menus;
mod model;
mod panels;
mod selection;
mod settings;
mod shell;
mod tag_write;
mod theme;

use gpui::prelude::*;
use gpui::{px, size, App, Application, Bounds, WeakEntity, WindowBounds, WindowOptions};
use gpui_component::{v_flex, Root, Theme, ThemeMode, TitleBar, WindowExt};

use std::path::PathBuf;
use std::sync::OnceLock;

use metamus_core::Module;
use metamus_i18n::t;

use shell::Shell;
use theme::{MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH, WINDOW_HEIGHT, WINDOW_WIDTH};

static SHELL: OnceLock<WeakEntity<Shell>> = OnceLock::new();
/// Главное окно: из нативного меню `active_window()` может быть None.
static MAIN_WINDOW: OnceLock<gpui::AnyWindowHandle> = OnceLock::new();

fn shell_entity(_cx: &App) -> Option<gpui::Entity<Shell>> {
    SHELL.get().and_then(|weak| weak.upgrade())
}

fn with_window(cx: &mut App, f: impl FnOnce(&mut gpui::Window, &mut App) + 'static) {
    // Из нативного меню окно занято обработкой события, поэтому window.update
    // здесь может вернуть ошибку/занять окно повторно. Откладываем на потом.
    if let Some(handle) = MAIN_WINDOW.get().copied() {
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| f(window, cx));
        });
        return;
    }

    if let Some(handle) = cx.active_window() {
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| f(window, cx));
        });
    }
}
/// Применить лимит истории к уже открытому списку.
pub fn apply_history_limit(cx: &mut App, limit: usize) {
    if let Some(shell) = shell_entity(cx) {
        shell.update(cx, |shell, cx| shell.set_history_limit(limit, cx));
    }
}

/// Применить язык на месте: пересобрать меню, обновить заголовки и
/// перерисовать окна. Сохранение настройки делает вызывающий.
pub fn apply_language(cx: &mut App, lang: metamus_i18n::Lang) {
    metamus_i18n::set_lang(lang);
    // Меню может быть занято обработкой события: меняем его и окна после.
    cx.defer(move |cx| {
        if let Some(shell) = shell_entity(cx) {
            shell.update(cx, |shell, cx| {
                shell.rebuild_menus(cx);
                shell.clear_status(cx);
            });
        } else {
            cx.set_menus(menus::build(&[], &[]));
        }
        crate::settings::refresh_window_title(cx);
        cx.refresh_windows();
    });
}

fn register_menu_actions(cx: &mut App) {
    use crate::actions::*;
    cx.on_action(|_: &ShowMeta, cx| {
        if let Some(shell) = shell_entity(cx) {
            shell.update(cx, |shell, cx| shell.show_module(Module::Meta, cx));
        }
    });
    cx.on_action(|_: &ShowLyrics, cx| {
        if let Some(shell) = shell_entity(cx) {
            shell.update(cx, |shell, cx| shell.show_module(Module::Lyrics, cx));
        }
    });
    cx.on_action(|_: &ShowSpectrum, cx| {
        if let Some(shell) = shell_entity(cx) {
            shell.update(cx, |shell, cx| shell.show_module(Module::Spectrum, cx));
        }
    });
    cx.on_action(|_: &ShowRipping, cx| {
        if let Some(shell) = shell_entity(cx) {
            shell.update(cx, |shell, cx| shell.show_module(Module::Ripping, cx));
        }
    });
    cx.on_action(|_: &UndoLast, cx| {
        with_window(cx, |window, cx| {
            if let Some(shell) = shell_entity(cx) {
                shell.update(cx, |shell, cx| shell.undo_last(window, cx));
            }
        });
    });
    cx.on_action(|_: &RedoLast, cx| {
        with_window(cx, |window, cx| {
            if let Some(shell) = shell_entity(cx) {
                shell.update(cx, |shell, cx| shell.redo_last(window, cx));
            }
        });
    });
    cx.on_action(|_: &AboutMetamus, cx| {
        with_window(cx, |window, cx| {
            window.open_dialog(cx, |dialog, _, _| {
                dialog.title("Metamus").child(
                    v_flex()
                        .gap_1()
                        .text_size(px(12.))
                        .child(format!("Metamus {}", env!("CARGO_PKG_VERSION")))
                        .child(t("ui.app.about-description")),
                )
            });
        });
    });
    cx.on_action(|_: &HideApp, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ToggleFullscreen, cx| {
        with_window(cx, |window, _| window.toggle_fullscreen());
    });
    cx.on_action(|_: &MinimizeWindow, cx| {
        with_window(cx, |window, _| window.minimize_window());
    });
    cx.on_action(|_: &ZoomWindow, cx| {
        with_window(cx, |window, _| window.zoom_window());
    });
    cx.on_action(|_: &OpenHelp, _| {
        let _ = std::process::Command::new("open")
            .arg("https://github.com/Yaavita/metamus#readme")
            .spawn();
    });
    cx.on_action(|action: &UndoHistoryAt, cx| {
        let index = action.index;
        with_window(cx, move |window, cx| {
            if let Some(shell) = shell_entity(cx) {
                shell.update(cx, |shell, cx| shell.undo_history(index, window, cx));
            }
        });
    });
    cx.on_action(|_: &ClosePanel, cx| {
        if let Some(shell) = shell_entity(cx) {
            shell.update(cx, |shell, cx| {
                shell.shown = None;
                cx.notify();
            });
        }
    });
    cx.on_action(|_: &FindReplace, cx| {
        with_window(cx, |window, cx| {
            if let Some(shell) = shell_entity(cx) {
                shell.update(cx, |shell, cx| {
                    shell
                        .files
                        .update(cx, |files, cx| files.open_replace(window, cx))
                });
            }
        });
    });
    cx.on_action(|_: &RenameFiles, cx| {
        with_window(cx, |window, cx| {
            if let Some(shell) = shell_entity(cx) {
                shell.update(cx, |shell, cx| {
                    shell
                        .files
                        .update(cx, |files, cx| files.open_rename(window, cx))
                });
            }
        });
    });
    cx.on_action(|_: &NumberTracks, cx| {
        if let Some(shell) = shell_entity(cx) {
            shell.update(cx, |shell, cx| {
                shell.files.update(cx, |files, cx| files.open_numbering(cx))
            });
        }
    });
    cx.on_action(|_: &ExportCsv, cx| {
        if let Some(shell) = shell_entity(cx) {
            shell.update(cx, |shell, cx| {
                shell.files.update(cx, |files, cx| files.open_export(cx))
            });
        }
    });
    cx.on_action(|_: &ImportCsv, cx| {
        with_window(cx, |window, cx| {
            if let Some(shell) = shell_entity(cx) {
                shell.update(cx, |shell, cx| {
                    shell
                        .files
                        .update(cx, |files, cx| files.open_import(window, cx))
                });
            }
        });
    });
    cx.on_action(|_: &OpenSettings, cx| {
        // Меню занято обработкой события — новое окно открываем после неё.
        cx.defer(crate::settings::open_window);
    });
    cx.on_action(|_: &OpenFolder, cx| {
        // Системный диалог и последующее сканирование — не на UI-потоке.
        with_window(cx, |window, cx| {
            if let Some(shell) = shell_entity(cx) {
                shell.update(cx, |shell, cx| {
                    shell
                        .files
                        .update(cx, |files, cx| files.choose_folder(window, cx))
                });
            }
        });
    });
    // Cmd+W: закрывает окно, которое сейчас в фокусе, — настройки,
    // Discogs или главное. Последнее окно завершает приложение.
    cx.on_action(|_: &CloseWindow, cx| {
        let handle = cx.active_window().or_else(|| {
            cx.window_stack()
                .and_then(|windows| windows.first().copied())
        });
        let Some(handle) = handle else {
            return;
        };
        // Действие приходит изнутри update этого же окна: закрываем после
        // него, иначе повторный update занятого окна не пройдёт.
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        });
    });
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.bind_keys([
        gpui::KeyBinding::new("cmd-,", OpenSettings, None),
        gpui::KeyBinding::new("cmd-o", OpenFolder, None),
        gpui::KeyBinding::new("cmd-w", CloseWindow, None),
        gpui::KeyBinding::new("cmd-q", Quit, None),
        gpui::KeyBinding::new("cmd-z", UndoLast, None),
        gpui::KeyBinding::new("cmd-shift-z", RedoLast, None),
        // История живёт в нативном меню «История действий»: macOS не умеет назначать
        // клавишу подменю, поэтому отдельного ⌘Y больше нет.
        gpui::KeyBinding::new("cmd-1", ShowMeta, None),
        gpui::KeyBinding::new("cmd-2", ShowLyrics, None),
        gpui::KeyBinding::new("cmd-3", ShowSpectrum, None),
        gpui::KeyBinding::new("cmd-4", ShowRipping, None),
        gpui::KeyBinding::new("cmd-0", ClosePanel, None),
        gpui::KeyBinding::new("cmd-f", FindReplace, None),
        gpui::KeyBinding::new("cmd-shift-r", RenameFiles, None),
        gpui::KeyBinding::new("cmd-shift-n", NumberTracks, None),
        gpui::KeyBinding::new("cmd-shift-e", ExportCsv, None),
        gpui::KeyBinding::new("cmd-shift-i", ImportCsv, None),
    ]);
}

fn main() {
    Application::new()
        .with_assets(assets::Assets)
        .run(|cx: &mut App| {
            // Язык нужен до первого окна: все подписи идут через t().
            metamus_i18n::set_lang(crate::settings::language());
            // Тема и контролы gpui-component. Тёмная тема — требование продукта,
            // поэтому не полагаемся на системную.
            gpui_component::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);
            {
                let theme = Theme::global_mut(cx);
                let foreground = theme.foreground;
                // Дефолтный muted (#737373) на #0a0a0a даёт ~4.1:1 — мелкие
                // подписи тонут. 0.62 от foreground — около 7.5:1, при этом
                // иерархия «значение ярче подписи» сохраняется.
                theme.muted_foreground = foreground.opacity(0.62);
                // Hover строки не должен быть громче выделения: делаем его
                // почти незаметным фоном, а не #262626.
                theme.list_hover = foreground.opacity(0.05);
                theme.scrollbar_thumb = foreground.opacity(0.34);
                theme.scrollbar_thumb_hover = foreground.opacity(0.52);
            }
            Theme::global_mut(cx).font_size = px(13.);

            // Закрыли последнее окно — выходим, как обычное macOS-приложение.
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let bounds = Bounds::centered(None, size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), cx);
            let mut titlebar = TitleBar::title_bar_options();
            titlebar.title = Some("Metamus".into());

            let main_window = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        // Заголовок рисуем сами (Zed-стиль), «светофор» остаётся системным.
                        titlebar: Some(titlebar),
                        window_min_size: Some(size(px(MIN_WINDOW_WIDTH), px(MIN_WINDOW_HEIGHT))),
                        ..Default::default()
                    },
                    |window, cx| {
                        window.set_window_title("Metamus");
                        let shell = cx.new(Shell::new);
                        let _ = SHELL.set(shell.downgrade());
                        register_menu_actions(cx);
                        let menus = menus::build(&[], &[]);

                        // Пути из командной строки: `metamus-app ~/Music/альбом`.
                        let paths: Vec<PathBuf> =
                            std::env::args_os().skip(1).map(PathBuf::from).collect();
                        if !paths.is_empty() {
                            shell.update(cx, |shell, cx| shell.open_paths(paths, cx));
                        }

                        let root = cx.new(|cx| Root::new(shell.clone(), window, cx));

                        // Меню ставим после создания окна: до окна macOS проверяет
                        // доступность действий и падает на пустом dispatch tree.
                        window.defer(cx, move |_, cx| cx.set_menus(menus));
                        root
                    },
                )
                .expect("ui.app.could-not-open-the-metamus-window");
            let _ = MAIN_WINDOW.set(main_window.into());

            cx.activate(true);
        });
}
