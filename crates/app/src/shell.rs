//! Окно: таблица слева, открытая панель модуля — колонкой справа,
//! переключатель панелей — иконками в нижней строке, как в Zed.

use metamus_i18n::t;
use std::path::PathBuf;

use gpui::{div, prelude::*, px, Context, Entity, ExternalPaths, Render, Window};
use gpui_component::resizable::{h_resizable, resizable_panel};
use gpui_component::tooltip::Tooltip;
use gpui_component::{h_flex, v_flex, ActiveTheme, Root, TitleBar, WindowExt};
use metamus_core::{format_duration, format_size, Module};

use crate::model::Library;
use crate::panels::{
    close_button, FilesPanel, LyricsPanel, MetaPanel, RippingPanel, SpectrumPanel,
};
use crate::settings;
use crate::tag_write::{redo_actions, restore_actions};
use crate::theme;

/// Единый вид поповеров статус-бара.
const POPOVER_HEADER_HEIGHT: f32 = 28.;
const POPOVER_ROW_HEIGHT: f32 = 28.;
const POPOVER_BUTTON_RADIUS: f32 = 6.;

/// Корневое представление окна.
pub struct Shell {
    model: Entity<Library>,
    pub files: Entity<FilesPanel>,
    pub meta: Entity<MetaPanel>,
    text: Entity<LyricsPanel>,
    spectrum: Entity<SpectrumPanel>,
    ripping: Entity<RippingPanel>,
    /// Открытая панель: одновременно только одна.
    pub shown: Option<Module>,
    /// Открыт список ошибок чтения файлов.
    errors_open: bool,
    /// Версия истории, для которой уже пересобрано меню.
    menu_history_revision: u64,
}

impl Shell {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let model = cx.new(|_| {
            let mut model = Library::new();
            model.set_history_limit(crate::settings::history_limit());
            model
        });
        let files = cx.new(|cx| FilesPanel::new(model.clone(), cx));
        let meta = cx.new(|cx| MetaPanel::new(model.clone(), cx));
        let text = cx.new(|cx| LyricsPanel::new(model.clone(), cx));
        let spectrum = cx.new(|cx| SpectrumPanel::new(model.clone(), cx));
        let ripping = cx.new(|cx| RippingPanel::new(model.clone(), cx));
        let model_history_revision = model.read(cx).history_revision();
        // Спектр дорогой: считаем только когда панель открыта.
        spectrum.update(cx, |panel, cx| panel.set_active(false, cx));

        cx.observe(&model, |this, _, cx| {
            let revision = this.model.read(cx).history_revision();
            if revision != this.menu_history_revision {
                this.menu_history_revision = revision;
                let menus = {
                    let model = this.model.read(cx);
                    crate::menus::build(model.history(), model.redo())
                };
                cx.set_menus(menus);
            }
            cx.notify();
        })
        .detach();
        // Инструменты рисуются на уровне Shell — перерисовываем окно,
        // когда FilesPanel сообщает об их открытии или закрытии.
        cx.observe(&files, |_, _, cx| cx.notify()).detach();

        Self {
            model,
            files,
            meta,
            text,
            spectrum,
            ripping,
            shown: Some(Module::Meta),
            errors_open: false,
            menu_history_revision: model_history_revision,
        }
    }

    fn content(&self, module: Module) -> gpui::AnyElement {
        match module {
            Module::Meta => self.meta.clone().into_any_element(),
            Module::Lyrics => self.text.clone().into_any_element(),
            Module::Spectrum => self.spectrum.clone().into_any_element(),
            Module::Ripping => self.ripping.clone().into_any_element(),
        }
    }

    /// Открыть панель (закрыв текущую) или закрыть, если она уже открыта.
    fn toggle_module(&mut self, module: Module, cx: &mut Context<Self>) {
        let next = if self.shown == Some(module) {
            None
        } else {
            Some(module)
        };
        self.shown = next;
        self.spectrum.update(cx, |panel, cx| {
            panel.set_active(next == Some(Module::Spectrum), cx)
        });
        cx.notify();
    }

    /// Смена языка: готовый статус написан на старом языке, убираем его.
    pub fn clear_status(&mut self, cx: &mut Context<Self>) {
        self.model.update(cx, |model, cx| {
            model.clear_status();
            cx.notify();
        });
    }

    /// Новый лимит истории: отрезать лишнее и пересобрать меню.
    pub fn set_history_limit(&mut self, limit: usize, cx: &mut Context<Self>) {
        self.model.update(cx, |model, cx| {
            model.set_history_limit(limit);
            cx.notify();
        });
        self.rebuild_menus(cx);
    }

    /// Пересобрать строку меню (смена языка или истории действий).
    pub fn rebuild_menus(&mut self, cx: &mut Context<Self>) {
        let menus = {
            let model = self.model.read(cx);
            crate::menus::build(model.history(), model.redo())
        };
        self.menu_history_revision = self.model.read(cx).history_revision();
        cx.set_menus(menus);
    }

    /// Открыть панель по номеру (⌘1…⌘4).
    pub fn show_module(&mut self, module: Module, cx: &mut Context<Self>) {
        self.shown = Some(module);
        self.spectrum.update(cx, |panel, cx| {
            panel.set_active(module == Module::Spectrum, cx)
        });
        cx.notify();
    }

    /// Прочитать перетащенные пути в фоне и добавить к списку.
    pub fn open_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.model
            .update(cx, |model, cx| model.open_paths(paths, cx));
    }

    /// Перетащенные пути добавляются к открытому списку.
    pub fn add_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.model
            .update(cx, |model, cx| model.add_paths(paths, cx));
    }

    /// Отменить шаг истории. Сам откат пишет файлы в фоне, история обрезается
    /// только после его окончания — панель не подвисает на большом списке.
    pub fn undo_history(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let is_last = index + 1 == self.model.read(cx).history_len();
        let plan = match self.model.update(cx, |model, cx| {
            let plan = model.prepare_undo(index, is_last);
            if plan.is_ok() {
                cx.notify();
            }
            plan
        }) {
            Ok(plan) => plan,
            Err(error) => {
                window.push_notification(error, cx);
                return;
            }
        };
        let plan_index = plan.index;

        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { restore_actions(&plan.entries) })
                .await;
            this.update_in(cx, |this, window, cx| {
                let report = this.model.update(cx, |model, cx| {
                    let report = model.finish_undo(
                        plan_index,
                        outcome.tracks,
                        outcome.report,
                        outcome.remaining,
                    );
                    cx.notify();
                    report
                });

                let mut message = report.summary();
                if let Some(error) = report.errors.first() {
                    message.push_str(&format!(" — {error}"));
                }
                window.push_notification(message, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// «Отменить последнее действие» из меню: индекс берём на момент клика.
    pub fn undo_last(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.model.read(cx).history_len().checked_sub(1) else {
            window.push_notification(t("ui.shell.history-is-empty"), cx);
            return;
        };
        self.undo_history(index, window, cx);
    }

    /// Повторить последнее отменённое действие (⇧⌘Z).
    pub fn redo_last(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let plan = match self.model.update(cx, |model, cx| {
            let plan = model.prepare_redo();
            if plan.is_ok() {
                cx.notify();
            }
            plan
        }) {
            Ok(plan) => plan,
            Err(error) => {
                window.push_notification(error, cx);
                return;
            }
        };
        let (label, action) = plan;

        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { redo_actions(&label, &action) })
                .await;
            this.update_in(cx, |this, window, cx| {
                let report = this.model.update(cx, |model, cx| {
                    let report =
                        model.finish_redo(outcome.remaining, outcome.tracks, outcome.report);
                    cx.notify();
                    report
                });
                let mut message = report.summary();
                if let Some(error) = report.errors.first() {
                    message.push_str(&format!(" — {error}"));
                }
                window.push_notification(message, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Иконки-переключатели панелей в нижней строке (как в Zed).
    fn panel_buttons(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let buttons = [
            Module::Meta,
            Module::Lyrics,
            Module::Spectrum,
            Module::Ripping,
        ]
        .into_iter()
        .map(|module| {
            let active = self.shown == Some(module);
            div()
                .id(gpui::ElementId::named_usize(
                    "panel-button",
                    module as usize,
                ))
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .cursor_pointer()
                .when(!active, |button| {
                    button.hover(|style| style.bg(theme.list_hover))
                })
                .tooltip(move |window, cx| Tooltip::new(module.label()).build(window, cx))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_module(module, cx);
                }))
                .child(crate::icons::module_icon(
                    module,
                    if active {
                        theme.blue
                    } else {
                        theme.muted_foreground
                    },
                ))
        });

        h_flex().gap_1().items_center().children(buttons)
    }

    fn status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (count, seconds, bytes) = self.model.read(cx).totals();
        let process = self.model.read(cx).process().cloned();
        let total = self.model.read(cx).tracks().len();
        let loading = self.model.read(cx).is_loading();
        let write_status = self.model.read(cx).write_status().map(str::to_string);
        let writing = self.model.read(cx).is_writing();
        let errors = self.model.read(cx).errors().len();
        let buttons = self.panel_buttons(cx);
        let error_tip = if errors > 0 {
            let mut lines = Vec::new();
            for error in self.model.read(cx).errors().iter().take(6) {
                lines.push(format!("{} — {}", error.path.display(), error.message));
            }
            if errors > 6 {
                lines.push(metamus_i18n::fill(
                    t("common.and-more"),
                    &[("0", &(errors - 6))],
                ));
            }
            Some(lines.join("\n"))
        } else {
            None
        };

        let left = if loading {
            let (done, total) = self.model.read(cx).scan_progress();
            if total > 0 {
                metamus_i18n::fill(
                    t("ui.shell.reading-files-count"),
                    &[("done", &(done)), ("total", &(total))],
                )
            } else {
                t("common.reading-files").to_string()
            }
        } else if total == 0 {
            t("ui.shell.no-files").to_string()
        } else {
            metamus_i18n::fill(
                t("ui.shell.count-of-total-selected"),
                &[("count", &(count)), ("total", &(total))],
            )
        };

        let stats = if count > 0 {
            Some(format!(
                "{} · {}",
                format_duration(seconds),
                format_size(bytes)
            ))
        } else {
            None
        };

        let info = h_flex()
            .gap_3()
            .items_center()
            .when_some(stats, |bar, stats| bar.child(div().child(stats)))
            .when_some(write_status, |bar, status| {
                let color = if writing {
                    theme.blue
                } else {
                    theme.muted_foreground
                };
                let tip = status.clone();
                let shown = clip_status_text(&status, 60);
                bar.child(
                    div()
                        .id("write-status")
                        .max_w(px(360.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(10.5))
                        .text_color(color)
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        .child(shown),
                )
            })
            .when_some(process, |bar, process| {
                let mut row = h_flex().gap_2().items_center().child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.blue)
                        .child(process.status_text()),
                );
                if process.total > 0 {
                    let fraction = process.current as f32 / process.total as f32;
                    row = row.child(
                        div()
                            .w(px(72.))
                            .h(px(3.))
                            .rounded_full()
                            .bg(theme.foreground.opacity(0.14))
                            .child(
                                div()
                                    .h_full()
                                    .rounded_full()
                                    .bg(theme.blue)
                                    .w(px(72. * fraction.clamp(0., 1.))),
                            ),
                    );
                }
                bar.child(row)
            })
            .when(errors > 0, |bar| {
                bar.child(
                    div()
                        .id("scan-errors")
                        .cursor_pointer()
                        .text_color(theme.warning)
                        .hover(|style| style.text_color(theme.foreground))
                        .when_some(error_tip, |div, tip| {
                            div.tooltip(move |window, cx| {
                                Tooltip::new(tip.clone()).build(window, cx)
                            })
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.errors_open = !this.errors_open;
                            cx.notify();
                        }))
                        .child(metamus_i18n::fill(
                            t("ui.shell.unreadable-errors"),
                            &[("errors", &(errors))],
                        )),
                )
            })
            .into_any_element();

        let left_row = h_flex().items_center().gap_4().child(left);
        let right_row = h_flex().items_center().gap_3().child(info).child(buttons);

        h_flex()
            .flex_none()
            .h(theme::STATUS_BAR_HEIGHT + px(4.))
            .px_2()
            .items_center()
            .justify_between()
            .border_t_1()
            .border_color(theme.border)
            .text_size(px(10.5))
            .text_color(theme.muted_foreground)
            .child(left_row)
            .child(right_row)
    }
}

/// Обрезать строку статуса по символам: GPUI может резать кириллицу
/// посреди UTF-8, поэтому «…» ставим сами.
fn clip_status_text(label: &str, max: usize) -> String {
    if label.chars().count() <= max {
        return label.to_string();
    }
    let mut result: String = label.chars().take(max.saturating_sub(1)).collect();
    result.push('…');
    result
}

/// «1 трек», «2 трека», «5 треков».
fn tracks_word(count: usize) -> &'static str {
    match metamus_i18n::plural_index(count) {
        0 => t("common.track"),
        1 => t("common.tracks-2"),
        _ => t("common.tracks"),
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        // Сторону списка задаёт настройка; после её смены окно перерисовывается
        // по refresh_windows из окна настроек.
        let list_on_right = settings::current_settings().list_on_right;
        let dialog_layer = Root::render_dialog_layer(window, cx);
        let notification_layer = Root::render_notification_layer(window, cx);
        let files = self.files.clone();
        let tools_open = files.read(cx).tools_is_open(cx);
        // Модалка перекрывает весь Shell: поповер ошибок за ней не только
        // не виден, но и не должен оставаться открытым.
        if window.has_active_dialog(cx) {
            self.errors_open = false;
        }

        let total = self.model.read(cx).tracks().len();
        let scan_errors: Vec<String> = self
            .model
            .read(cx)
            .errors()
            .iter()
            .map(|error| format!("{} — {}", error.path.display(), error.message))
            .collect();
        let mut formats: Vec<&str> = Vec::new();
        for track in self.model.read(cx).tracks() {
            let label = track.format.label();
            if !formats.contains(&label) {
                formats.push(label);
            }
        }
        let context = if total == 0 {
            t("ui.shell.no-list").to_string()
        } else {
            let shown = formats.into_iter().take(3).collect::<Vec<_>>().join(", ");
            format!("{total} {} · {shown}", tracks_word(total))
        };
        v_flex()
            .relative()
            .size_full()
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if !event.keystroke.modifiers.platform {
                    return;
                }
                let module = match event.keystroke.key.as_str() {
                    "1" => Some(Module::Meta),
                    "2" => Some(Module::Lyrics),
                    "3" => Some(Module::Spectrum),
                    "4" => Some(Module::Ripping),
                    _ => None,
                };
                if let Some(module) = module {
                    this.show_module(module, cx);
                    cx.stop_propagation();
                }
            }))
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                TitleBar::new().child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme.foreground.opacity(0.82))
                                .child("Metamus"),
                        )
                        .child(div().w(px(1.)).h(px(12.)).bg(theme.border))
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(theme.muted_foreground)
                                .child(context),
                        ),
                ),
            )
            .child(div().flex_1().min_h_0().flex().overflow_hidden().child(
                div().flex_1().min_w_0().h_full().overflow_hidden().child(
                    // Ширину панели меняем перетаскиванием разделителя
                    // (1 px линия, 9 px зона захвата), в разумных пределах.
                    {
                        let files_panel = resizable_panel()
                            .size_range(px(560.)..px(4000.))
                            .child(self.files.clone());
                        let content_panel = resizable_panel()
                            .visible(self.shown.is_some())
                            .size(px(460.))
                            .size_range(px(300.)..px(900.))
                            .when_some(self.shown, |panel, module| {
                                panel.child(self.content(module))
                            });
                        if list_on_right {
                            h_resizable("main-split-right")
                                .child(content_panel)
                                .child(files_panel)
                        } else {
                            h_resizable("main-split-left")
                                .child(files_panel)
                                .child(content_panel)
                        }
                    },
                ),
            ))
            .child(self.status_bar(cx))
            .when(self.errors_open && !scan_errors.is_empty(), |this| {
                this.child(
                    v_flex()
                        .id("scan-errors-popover")
                        .absolute()
                        .bottom(px(36.))
                        .right(px(12.))
                        .w(px(420.))
                        .max_h(px(260.))
                        .p_1()
                        .bg(theme.popover)
                        .border_1()
                        .border_color(theme.border)
                        .rounded(px(8.))
                        .shadow_md()
                        .child(
                            h_flex()
                                .flex_none()
                                .h(px(POPOVER_HEADER_HEIGHT))
                                .px_2()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .child(t("ui.shell.unreadable")),
                                )
                                .child(close_button(
                                    "errors-close",
                                    cx.listener(|this, _, _, cx| {
                                        this.errors_open = false;
                                        cx.notify();
                                    }),
                                    cx,
                                )),
                        )
                        .child(
                            v_flex()
                                .id("scan-errors-list")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .children(scan_errors.iter().map(|error| {
                                    h_flex()
                                        .min_h(px(POPOVER_ROW_HEIGHT))
                                        .px_2()
                                        .items_center()
                                        .rounded(px(POPOVER_BUTTON_RADIUS))
                                        .hover(|style| style.bg(theme.list_hover))
                                        .child(
                                            div()
                                                .text_size(px(10.5))
                                                .text_color(theme.muted_foreground)
                                                .child(error.clone()),
                                        )
                                        .into_any_element()
                                })),
                        ),
                )
            })
            // Инструменты — наложение на всё окно: затемняет и блокирует
            // таблицу, правую панель и строку состояния. Модалки Root
            // остаются выше, поэтому слой идёт перед dialog_layer.
            .when(tools_open, |this| {
                this.child(
                    div()
                        .absolute()
                        .inset_0()
                        .child(files.read(cx).tools_view()),
                )
            })
            // Слои Root — последними: поповер ошибок остаётся под модалкой
            // и её уведомлениями.
            .when_some(dialog_layer, |this, layer| {
                this.child(div().absolute().inset_0().child(layer))
            })
            .when_some(notification_layer, |this, layer| {
                this.child(div().absolute().inset_0().child(layer))
            })
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _window, cx| {
                this.add_paths(paths.paths().to_vec(), cx);
            }))
    }
}
