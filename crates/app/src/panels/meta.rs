//! Панель «Мета»: обложка (клик — предпросмотр), теги и файл.
//!
//! Значение тега правится на месте: клик → поле ввода, Enter или уход из
//! поля — запись. Если выделено несколько треков, показывается общее значение
//! («Смешанный», если оно разное), а запись идёт во все выделенные файлы.

use metamus_i18n::t;
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;

use gpui::{
    canvas, div, img, prelude::*, px, size, AnyElement, Bounds, Context, Corner, ElementId, Entity,
    ExternalPaths, FontWeight, ObjectFit, Pixels, Render, ScrollHandle, TitlebarOptions,
    WeakEntity, Window, WindowBounds, WindowOptions,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::popover::Popover;
use gpui_component::scroll::{Scrollbar, ScrollbarShow, ScrollbarState};
use gpui_component::slider::{Slider, SliderEvent, SliderState};
use gpui_component::tooltip::Tooltip;
use gpui_component::{
    h_flex, v_flex, ActiveTheme, IconName, Root, Sizable, Theme, TitleBar, WindowExt,
};
use metamus_core::{
    cover_from_file, download_cover, position_number, read_cover, read_field,
    release as discogs_release, search_releases, set_id3v23, set_remove_other_tags,
    transform_cover, Cover, CoverFormat, CoverOptions, DiscogsImage, DiscogsRelease,
    DiscogsReleaseDetails, TagField, Track, TrackId,
};

use crate::icons::{
    DOWNLOAD_ICON, EYE_ICON, IMAGE_PLUS_ICON, SEARCH_ICON, SLIDERS_ICON, TRASH_ICON,
};

use crate::model::{CoverUndo, Library, WriteUndo};
use crate::panels::{
    chip, detail_row, dialog_footer, ghost_button, primary_button, secondary_button,
    section_heading, section_title, tag_row,
};
use crate::settings;
use crate::tag_write::{self, CoverOutcome, TagOutcome};
use crate::theme;

/// Крупная обложка в панели: квадрат без обрезки.
const COVER_LARGE: f32 = 360.;
/// Потолок большой обложки по высоте: на широкой панели ширина обложки
/// упирается сюда, иначе квадрат выше окна.
const COVER_LARGE_MAX: f32 = 440.;
/// Колонка подписи в тегах: на панели 300 px длинные названия не режутся.
const META_LABEL_WIDTH: f32 = 104.;
/// Кэш поиска Discogs на сессию: ключ — нормализованные artist|title|album.
type SearchCache = Rc<RefCell<HashMap<String, Vec<DiscogsRelease>>>>;

/// Поля, которые настройки оставили видимыми всегда.
fn visible_fields(hidden: u128) -> Vec<TagField> {
    TagField::scanned()
        .enumerate()
        .filter(|(index, _)| hidden & (1u128 << *index) == 0)
        .map(|(_, field)| field)
        .collect()
}

/// Поля, скрытые настройками: они раскрываются кнопкой «Ещё» внизу списка.
fn hidden_fields(hidden: u128) -> Vec<TagField> {
    TagField::scanned()
        .enumerate()
        .filter(|(index, _)| hidden & (1u128 << *index) != 0)
        .map(|(_, field)| field)
        .collect()
}

/// Строки панели для текущего состояния «Ещё»: скрытые — строго после
/// видимых, в порядке `TagField::scanned()`, без дублей.
#[cfg(test)]
fn displayed_fields(hidden: u128, expanded: bool) -> Vec<TagField> {
    let mut fields = visible_fields(hidden);
    if expanded {
        fields.extend(hidden_fields(hidden));
    }
    fields
}

/// Что показывать в строке тега при текущем выделении.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Shown {
    /// Одинаковое значение у всех выделенных треков.
    Value(String),
    /// Значения различаются.
    Mixed,
    /// Поля нет ни у одного трека.
    Empty,
}

impl Shown {
    /// Текст, с которого начинается правка: у «Смешанного» — пусто.
    fn edit_value(&self) -> String {
        match self {
            Self::Value(value) => value.clone(),
            Self::Mixed | Self::Empty => String::new(),
        }
    }
}

/// Текущая правка поля тега.
struct Editing {
    field: TagField,
    state: Entity<InputState>,
    /// Текст поля до правки: если его не изменили, файлы не трогаем.
    original: String,
    /// Файлы, выбранные в момент начала правки. Если выделение успело
    /// смениться, пишем всё равно в них, а не в новый случайный набор.
    targets: Vec<(TrackId, PathBuf)>,
    /// Время из исходного значения EncodingTime/TaggingTime: UI правит дату,
    /// а время сохраняем, чтобы не терять данные.
    time_suffix: Option<String>,
}

/// Панель тегов выделенных треков.
pub struct MetaPanel {
    model: Entity<Library>,
    editing: Option<Editing>,
    /// Результат последней операции с обложкой — строкой под кнопками.
    cover_status: Option<String>,
    /// Поиск в Discogs кэшируем на время сессии.
    discogs_cache: SearchCache,
    /// Измеренная ширина контента — из неё считаем квадрат обложки.
    cover_side: Option<Pixels>,
    /// Прокрутка правой панели: обложка, теги и файл.
    panel_scroll: ScrollHandle,
    panel_bar: ScrollbarState,
    /// Маска скрытых полей из настроек на момент последнего кадра.
    settings_hidden: u128,
    /// Показаны ли скрытые настройками поля под кнопкой «Ещё».
    show_hidden: bool,
    /// Ошибка формата даты у открытого редактора (не пишет файл).
    edit_error: Option<String>,
    /// Месяц открытого календаря даты.
    date_calendar: Option<DateCalendar>,
    /// Номер сессии календаря: новый Popover открывается при каждом входе.
    date_popover_seq: u64,
}

impl MetaPanel {
    pub fn new(model: Entity<Library>, cx: &mut Context<Self>) -> Self {
        apply_tag_config();
        // Один scrim и один скроллбар на все диалоги Меты.
        let foreground = cx.theme().foreground;
        let theme = Theme::global_mut(cx);
        theme.overlay = gpui::hsla(0.0, 0.0, 0.0, 0.55);
        theme.scrollbar_thumb = foreground.opacity(0.30);
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        Self {
            model,
            editing: None,
            cover_status: None,
            discogs_cache: Rc::new(RefCell::new(HashMap::new())),
            cover_side: None,
            panel_scroll: ScrollHandle::new(),
            panel_bar: ScrollbarState::default(),
            settings_hidden: settings::current_settings().hidden_tags,
            show_hidden: false,
            edit_error: None,
            date_calendar: None,
            date_popover_seq: 0,
        }
    }

    /// Файлы выделенных треков — цели записи.
    fn targets(&self, cx: &Context<Self>) -> Vec<(TrackId, PathBuf)> {
        let model = self.model.read(cx);
        model
            .selected_ids()
            .into_iter()
            .filter_map(|id| model.track_path(id).map(|path| (id, path)))
            .collect()
    }

    fn start_edit(&mut self, field: TagField, window: &mut Window, cx: &mut Context<Self>) {
        // Пока идёт запись, не открываем вторую правку: иначе её нечем
        // записать — первый клик уже заблокирован.
        if self.model.read(cx).is_writing() {
            return;
        }
        // Переход к другому полю: начатую правку сначала записываем.
        if self.editing.is_some() {
            self.commit(window, cx);
        }
        if self.model.read(cx).is_writing() {
            return;
        }

        let mut time_suffix = None;
        let initial_date = {
            let model = self.model.read(cx);
            let tracks: Vec<&Track> = model.selected_tracks().collect();
            let first_raw = tracks.first().map(|track| track.tag_value(field));
            if is_date_field(field) && field != TagField::Year {
                let raw = first_raw.clone().unwrap_or_default();
                let (_, time) = split_date_time(&raw);
                time_suffix = if matches!(field, TagField::EncodingTime | TagField::TaggingTime) {
                    time.map(str::to_string)
                } else {
                    None
                };
                parse_tag_date(&raw).map(|(date, _)| date)
            } else {
                None
            }
        };
        let value = {
            let model = self.model.read(cx);
            let tracks: Vec<&Track> = model.selected_tracks().collect();
            if field == TagField::TrackNumber {
                // В строке показываем «1 из 12», но правим только номер.
                tracks
                    .first()
                    .and_then(|track| track.track_number)
                    .map(|number| number.to_string())
                    .unwrap_or_default()
            } else if is_date_field(field) && field != TagField::Year {
                edit_date_value(
                    &tracks
                        .first()
                        .map(|track| track.tag_value(field))
                        .unwrap_or_default(),
                )
            } else {
                shown_value(&tracks, field).edit_value()
            }
        };
        let date_format = settings::current_settings().date_format;
        let state = cx.new(|cx| {
            let state = InputState::new(window, cx).default_value(value.clone());
            if is_date_field(field) && field != TagField::Year {
                state.mask_pattern(date_format.mask())
            } else if field == TagField::Year {
                state.placeholder(t("ui.meta.yyyy"))
            } else {
                state
            }
        });
        self.edit_error = None;
        self.date_calendar = None;
        self.date_popover_seq = self.date_popover_seq.wrapping_add(1);

        if is_date_field(field) && field != TagField::Year {
            self.date_calendar = Some(
                initial_date
                    .map(DateCalendar::from_date)
                    .unwrap_or_else(DateCalendar::today),
            );
        }

        self.editing = Some(Editing {
            field,
            state: state.clone(),
            original: value,
            targets: self.targets(cx),
            time_suffix,
        });
        window.defer(cx, move |window, cx| {
            // Ставим каретку в конец, затем выделяем всё: печатать можно
            // поверх, а стрелками — сразу продолжить с конца.
            let text = state.read(cx).value().to_string();
            state.update(cx, |input, cx| {
                input.set_value(text, window, cx);
                input.focus(window, cx);
            });
            window.defer(cx, move |window, cx| {
                window.dispatch_keystroke(gpui::Keystroke::parse("cmd-a").unwrap(), cx);
            });
        });
        cx.notify();
    }

    /// Записать поле во все выделенные файлы.
    fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.read(cx).is_writing() {
            cx.notify();
            return;
        }
        let Some(editing) = self.editing.take() else {
            return;
        };
        let value = editing.state.read(cx).value().to_string();

        let write_value = if is_date_field(editing.field) {
            match date_input_to_iso(
                editing.field,
                &value,
                settings::current_settings().date_format,
            ) {
                Ok(date) if date.is_empty() => String::new(),
                Ok(date) => match editing.time_suffix.as_ref() {
                    Some(time)
                        if matches!(
                            editing.field,
                            TagField::EncodingTime | TagField::TaggingTime
                        ) =>
                    {
                        format!("{date} {time}")
                    }
                    _ => date,
                },
                Err(error) => {
                    self.edit_error = Some(error.clone());
                    self.editing = Some(editing);
                    window.push_notification(error, cx);
                    cx.notify();
                    return;
                }
            }
        } else {
            value.clone()
        };
        self.edit_error = None;
        self.date_calendar = None;

        // Ничего не набрали — файлы не трогаем (это же спасает от случайной
        // записи пустого значения в «Смешанное» поле).
        if value.trim() == editing.original.trim() {
            cx.notify();
            return;
        }

        self.write_all(
            editing.field,
            Some(&write_value),
            &editing.targets,
            window,
            cx,
        );
        cx.notify();
    }

    /// Удалить поле у всех выделенных файлов.
    fn delete_field(&mut self, field: TagField, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.read(cx).is_writing() {
            return;
        }
        let targets = self.targets(cx);
        // Если это поле как раз правилось, правку отменяем: иначе уход из
        // поля записал бы старое значение обратно.
        if self.editing.as_ref().map(|editing| editing.field) == Some(field) {
            self.editing = None;
            self.edit_error = None;
            self.date_calendar = None;
        }
        self.write_all(field, None, &targets, window, cx);
        cx.notify();
    }

    /// Открыть настройки обработки обложек (кроп/размер/качество).
    fn open_cover_options(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (path, selected) = {
            let model = self.model.read(cx);
            let path = model
                .selected_tracks()
                .next()
                .and_then(|track| track.file.as_ref())
                .map(|file| PathBuf::from(&file.path));
            (path, model.selected_tracks().count())
        };
        let Some(path) = path else {
            return;
        };
        let model = self.model.clone();
        let view = cx.new(move |cx| CoverOptionsDialog::new(model, path, selected, cx));
        view.update(cx, |dialog, cx| dialog.load(cx));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(t("ui.meta.adjust-cover")),
                )
                .w(px(520.))
                .child(view.clone())
        });
    }

    /// Открыть окно поиска Discogs по первому выделенному треку.
    ///
    /// Это отдельное окно приложения, а не модалка главного: поиск и
    /// применение живут независимо, главное окно не блокируется.
    fn open_discogs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(track) = self.model.read(cx).selected_tracks().next().cloned() else {
            return;
        };
        let model = self.model.clone();
        let cache = self.discogs_cache.clone();
        let bounds = Bounds::centered(None, size(px(1100.), px(720.)), cx);
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Discogs — Metamus".into()),
                    ..TitleBar::title_bar_options()
                }),
                window_min_size: Some(size(px(960.), px(640.))),
                ..Default::default()
            },
            move |window, cx| {
                // Диалог создаём уже в своём окне: поле запроса — тот же
                // контрол, что и в остальных окнах, и ему нужен этот `window`.
                let view = cx.new(|cx| DiscogsDialog::new(model, cache, track, window, cx));
                view.update(cx, |dialog, cx| dialog.start(cx));
                cx.new(|cx| Root::new(view, window, cx))
            },
        );
        if let Err(error) = opened {
            window.push_notification(
                metamus_i18n::fill(
                    t("ui.meta.could-not-open-discogs-error"),
                    &[("error", &(error))],
                ),
                cx,
            );
        }
    }

    /// Записать значение поля в каждый файл пачки и запомнить отмену.
    ///
    /// Сама запись и перечитывание идут в `background_executor`: панель не
    /// должна замирать на большом выделении. Повторный вызов во время записи
    /// отсекает общий флаг в модели.
    fn write_all(
        &mut self,
        field: TagField,
        value: Option<&str>,
        targets: &[(TrackId, PathBuf)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if targets.is_empty() || !self.begin_write(cx) {
            return;
        }
        let targets = targets.to_vec();
        let value = value.map(str::to_string);
        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { tag_write::write_tag_value(&targets, field, value) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.finish_tag_write(outcome, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Начать фоновую запись; `false` — уже идёт другая.
    fn begin_write(&mut self, cx: &mut Context<Self>) -> bool {
        self.model.update(cx, |model, cx| {
            let started = model.begin_write(t("common.saving"));
            if started {
                cx.notify();
            }
            started
        })
    }

    /// Применить результат фоновой записи тегов: обновить модель, записать
    /// журнал «было/стало» и показать итог в статусе.
    fn finish_tag_write(
        &mut self,
        outcome: TagOutcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let message = outcome.report.message();
        let detail = message.render();
        let failed = outcome.report.failed();
        self.model.update(cx, |model, cx| {
            for track in outcome.tracks {
                model.replace_track(track);
            }
            if !outcome.items.is_empty() {
                model.record_write_with_detail(
                    WriteUndo {
                        items: outcome.items,
                    },
                    Some(message.clone()),
                );
            }
            model.finish_write(Some(detail.clone()));
            cx.notify();
        });
        if failed > 0 {
            window.push_notification(
                metamus_i18n::fill(t("common.writing-detail"), &[("detail", &(detail))]),
                cx,
            );
        }
        cx.notify();
    }

    /// Применить результат фоновой записи/удаления обложек.
    fn finish_cover_write(
        &mut self,
        outcome: CoverOutcome,
        action: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let message = outcome.report.message();
        let detail = message.render();
        self.model.update(cx, |model, cx| {
            for track in outcome.tracks {
                model.replace_track(track);
            }
            if !outcome.items.is_empty() {
                model.record_cover_write_with_detail(
                    CoverUndo {
                        items: outcome.items,
                    },
                    Some(message.clone()),
                );
            }
            model.finish_write(Some(detail.clone()));
            cx.notify();
        });
        self.cover_status = Some(detail.clone());
        window.push_notification(format!("{action}: {detail}"), cx);
        cx.notify();
    }

    /// Удалить обложки у всех выделенных файлов.
    fn remove_covers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.begin_write(cx) {
            return;
        }
        self.cover_status = Some(t("common.saving").to_string());
        let targets = self.targets(cx);
        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { tag_write::remove_covers(&targets) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.finish_cover_write(outcome, t("ui.meta.remove-cover"), window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Выбрать картинку и поставить её обложкой всем выделенным трекам.
    /// Системный диалог запускается отдельным процессом: GPUI-диалог
    /// `prompt_for_paths` на macOS в этой сборке роняет приложение.
    fn pick_cover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.read(cx).selected_tracks().next().is_none() {
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            let output = cx
                .background_executor()
                .spawn(async {
                    Command::new("osascript")
                        .arg("-e")
                        .arg(t("ui.meta.posix-path-of-choose-file-with"))
                        .output()
                })
                .await;
            let path = match output {
                Ok(output) if output.status.success() => {
                    String::from_utf8_lossy(&output.stdout).trim().to_string()
                }
                _ => return,
            };
            if path.is_empty() {
                return;
            }
            let cover = cx
                .background_executor()
                .spawn(async move { cover_from_file(Path::new(&path)) })
                .await;
            match cover {
                Ok(cover) => {
                    this.update_in(cx, |this, window, cx| {
                        this.apply_cover(cover, window, cx);
                    })
                    .ok();
                }
                Err(error) => {
                    this.update_in(cx, |this, window, cx| {
                        window.push_notification(
                            metamus_i18n::fill(t("ui.meta.cover-error"), &[("error", &(error))]),
                            cx,
                        );
                        this.cover_status = Some(metamus_i18n::fill(
                            t("ui.meta.cover-error"),
                            &[("error", &(error))],
                        ));
                        cx.notify();
                    })
                    .ok();
                }
            }
        })
        .detach();
    }

    /// Поставить обложку из перетащенного файла (png/jpg/webp).
    fn apply_cover_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let cover = cx
                .background_executor()
                .spawn(async move { cover_from_file(&path) })
                .await;
            match cover {
                Ok(cover) => {
                    this.update_in(cx, |this, window, cx| {
                        this.apply_cover(cover, window, cx);
                    })
                    .ok();
                }
                Err(error) => {
                    this.update_in(cx, |this, window, cx| {
                        window.push_notification(
                            metamus_i18n::fill(t("ui.meta.cover-error"), &[("error", &(error))]),
                            cx,
                        );
                        this.cover_status = Some(metamus_i18n::fill(
                            t("ui.meta.cover-error"),
                            &[("error", &(error))],
                        ));
                        cx.notify();
                    })
                    .ok();
                }
            }
        })
        .detach();
    }

    /// Записать уже прочитанную картинку во все выделенные файлы.
    fn apply_cover(&mut self, cover: Cover, window: &mut Window, cx: &mut Context<Self>) {
        if !self.begin_write(cx) {
            return;
        }
        self.cover_status = Some(t("common.saving").to_string());
        let targets = self.targets(cx);
        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { tag_write::apply_cover(&targets, &cover) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.finish_cover_write(outcome, t("ui.meta.cover"), window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Сохранить текущую обложку (первого выделенного) в выбранный файл.
    ///
    /// Путь спрашиваем тем же системным диалогом, что и для добавления:
    /// отмена закрывает диалог молча.
    fn export_cover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(track) = self.model.read(cx).selected_tracks().next().cloned() else {
            return;
        };
        let Some(source) = track.file.as_ref().map(|file| PathBuf::from(&file.path)) else {
            return;
        };
        if !track_has_cover(&track) {
            return;
        }

        cx.spawn_in(window, async move |this, cx| {
            let cover = cx
                .background_executor()
                .spawn(async move { read_cover(&source) })
                .await;
            let Ok(Some(cover)) = cover else {
                return;
            };
            let extension = match cover.format {
                Some(CoverFormat::Jpeg) => "jpg",
                Some(CoverFormat::Png) => "png",
                Some(CoverFormat::Webp) => "webp",
                None => "img",
            };
            let script = metamus_i18n::fill(
                t("ui.meta.posix-path-of-choose-file-name"),
                &[("extension", &(extension))],
            );
            let output = cx
                .background_executor()
                .spawn(async move { Command::new("osascript").arg("-e").arg(script).output() })
                .await;
            let path = match output {
                Ok(output) if output.status.success() => {
                    String::from_utf8_lossy(&output.stdout).trim().to_string()
                }
                // Отмена в системном диалоге — тихо.
                _ => return,
            };
            if path.is_empty() {
                return;
            }

            let result = std::fs::write(&path, &cover.data);
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(()) => {
                        this.cover_status = Some(t("ui.meta.cover-saved").to_string());
                        window.push_notification(
                            metamus_i18n::fill(t("ui.meta.cover-saved-path"), &[("path", &(path))]),
                            cx,
                        );
                    }
                    Err(error) => {
                        this.cover_status = Some(metamus_i18n::fill(
                            t("ui.meta.export-error"),
                            &[("error", &(error))],
                        ));
                        window.push_notification(
                            metamus_i18n::fill(
                                t("ui.meta.could-not-save-the-cover-error"),
                                &[("error", &(error))],
                            ),
                            cx,
                        );
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Вернуть обложки, которые были до последней операции.
    fn undo_cover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_cover = self.model.read(cx).last_cover_write().is_some();
        if !is_cover {
            return;
        }
        let index = self.model.read(cx).history_len().saturating_sub(1);
        let plan = match self.model.update(cx, |model, cx| {
            let plan = model.prepare_undo(index, true);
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
        self.cover_status = Some(t("common.saving").to_string());

        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { tag_write::restore_actions(&plan.entries) })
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
                this.cover_status = Some(report.summary());
                window.push_notification(
                    metamus_i18n::fill(t("ui.meta.covers"), &[("0", &(report.summary()))]),
                    cx,
                );
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn tag_field_row(
        &self,
        field: TagField,
        tracks: &[&Track],
        theme: &Theme,
        cx: &Context<Self>,
    ) -> AnyElement {
        if field == TagField::Compilation {
            return self.compilation_row(tracks, theme, cx);
        }
        let shown = shown_value(tracks, field);
        let editing = self
            .editing
            .as_ref()
            .filter(|editing| editing.field == field)
            .map(|editing| editing.state.clone());
        let group = format!("tag-row-{}", field as usize);

        let row = h_flex()
            .id(gpui::ElementId::named_usize("tag-edit", field as usize))
            .group(group.clone())
            .h(theme::DETAIL_ROW_HEIGHT)
            .gap_2()
            .px_2()
            .border_0()
            .text_decoration_none()
            .rounded(px(4.))
            .child({
                let short = label_for(field);
                let full = field.label();
                div()
                    .id(gpui::ElementId::named_usize("tag-label", field as usize))
                    .w(px(META_LABEL_WIDTH))
                    .flex()
                    .flex_none()
                    .justify_end()
                    .whitespace_nowrap()
                    .text_size(px(11.))
                    .text_color(theme.muted_foreground)
                    .when(short != full, |cell| {
                        cell.tooltip(move |window, cx| Tooltip::new(full).build(window, cx))
                    })
                    .child(short)
            });

        let (text, muted) = match &shown {
            Shown::Value(value) => (value.clone(), value.is_empty()),
            Shown::Mixed => (t("ui.meta.mixed").to_string(), true),
            Shown::Empty => ("—".to_string(), true),
        };

        let value_box = div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .relative()
            .h(theme::DETAIL_ROW_HEIGHT)
            .border_0()
            .text_decoration_none()
            .text_size(px(12.))
            .text_color(if muted {
                theme.muted_foreground
            } else {
                theme.foreground
            });

        let row = match editing {
            Some(state) => row
                .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        this.editing = None;
                        this.edit_error = None;
                        this.date_calendar = None;
                        cx.notify();
                    }
                }))
                .child(
                    value_box.child(
                        div()
                            .absolute()
                            .top(px(-3.))
                            .left_0()
                            .right_0()
                            .h(theme::DETAIL_ROW_HEIGHT)
                            .on_mouse_down(
                                gpui::MouseButton::Left,
                                cx.listener(|_this, _event: &gpui::MouseDownEvent, _window, cx| {
                                    // Клик по самому полю не закрывает правку.
                                    cx.stop_propagation();
                                }),
                            )
                            .child({
                                let calendar = self.date_calendar.as_ref().map(|calendar| {
                                    self.date_calendar_button(field, *calendar, cx)
                                });
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div().flex_1().min_w_0().child(
                                            Input::new(&state)
                                                .h(theme::DETAIL_ROW_HEIGHT)
                                                .appearance(false)
                                                .bordered(false)
                                                .focus_bordered(false)
                                                .bg(gpui::transparent_black())
                                                .border_0()
                                                .text_decoration_none()
                                                .px_0()
                                                .py_0()
                                                .text_size(px(12.))
                                                .text_color(theme.foreground),
                                        ),
                                    )
                                    .children(calendar)
                            }),
                    ),
                )
                // Место под кружок-минус: ширина строки при входе в правку не меняется.
                .child(div().flex_none().size(px(20.))),
            None => row
                .cursor_pointer()
                .hover(|style| style.bg(theme.list_hover))
                .on_click(
                    cx.listener(move |this, _event: &gpui::ClickEvent, window, cx| {
                        this.start_edit(field, window, cx);
                    }),
                )
                .child(
                    value_box.child(
                        div()
                            .id(gpui::ElementId::named_usize("tag-value", field as usize))
                            .w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .tooltip({
                                let text = text.clone();
                                move |window, cx| Tooltip::new(text.clone()).build(window, cx)
                            })
                            .child(ellipsize(&text, 44)),
                    ),
                )
                .child(if matches!(shown, Shown::Empty) {
                    // У пустого поля удалять нечего — место под минус оставляем,
                    // чтобы ширина строки не прыгала.
                    div().flex_none().size(px(20.)).into_any_element()
                } else {
                    self.delete_button(field, theme, cx)
                }),
        };

        let note = self
            .editing
            .as_ref()
            .filter(|editing| editing.field == field)
            .and_then(|_| {
                if let Some(error) = self.edit_error.as_ref() {
                    Some((error.clone(), true))
                } else if is_date_field(field) {
                    Some((
                        metamus_i18n::fill(
                            t("ui.meta.format"),
                            &[("0", &(settings::current_settings().date_format.label()))],
                        ),
                        false,
                    ))
                } else {
                    None
                }
            });

        match note {
            Some((text, danger)) => v_flex()
                .child(row)
                .child(
                    div()
                        .pl(px(META_LABEL_WIDTH + 8.))
                        .pr_2()
                        .pb_1()
                        .min_w_0()
                        .whitespace_normal()
                        .text_size(px(10.5))
                        .line_height(px(14.))
                        .text_color(if danger {
                            theme.danger
                        } else {
                            theme.muted_foreground
                        })
                        .child(text),
                )
                .into_any_element(),
            None => row.into_any_element(),
        }
    }

    /// Номер и total в одной строке: «Трек [1] из [9]».
    fn number_pair_row(
        &self,
        label: &'static str,
        number_field: TagField,
        total_field: TagField,
        tracks: &[&Track],
        theme: &Theme,
        cx: &Context<Self>,
    ) -> AnyElement {
        let number = tracks
            .first()
            .map(|track| field_value(track, number_field))
            .unwrap_or_default();
        let total = tracks
            .first()
            .map(|track| field_value(track, total_field))
            .unwrap_or_default();
        let part = |field: TagField, value: String, width: f32| -> AnyElement {
            if let Some(editing) = self
                .editing
                .as_ref()
                .filter(|editing| editing.field == field)
            {
                div()
                    .w(px(width))
                    .flex_none()
                    .child(
                        Input::new(&editing.state)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .px_0()
                            .py_0()
                            .text_size(px(12.))
                            .text_color(theme.foreground),
                    )
                    .into_any_element()
            } else {
                div()
                    .id(gpui::ElementId::named_usize("number-part", field as usize))
                    .w(px(width))
                    .flex_none()
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(if value.is_empty() {
                        theme.muted_foreground
                    } else {
                        theme.foreground
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.start_edit(field, window, cx);
                    }))
                    .child(if value.is_empty() {
                        "—".to_string()
                    } else {
                        value
                    })
                    .into_any_element()
            }
        };
        h_flex()
            .h(theme::DETAIL_ROW_HEIGHT)
            .gap_2()
            .px_2()
            .border_0()
            .text_decoration_none()
            .rounded(px(4.))
            .items_center()
            .hover(|style| style.bg(theme.list_hover))
            .child(
                div()
                    .w(px(META_LABEL_WIDTH))
                    .flex_none()
                    .flex()
                    .justify_end()
                    .whitespace_nowrap()
                    .text_size(px(11.))
                    .text_color(theme.muted_foreground)
                    .child(label),
            )
            .child(part(number_field, number, 20.))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(theme.muted_foreground)
                    .child(t("ui.meta.of")),
            )
            .child(part(total_field, total, 20.))
            .into_any_element()
    }

    /// «Сборник» — не текст, а галочка: клик пишет 1/0 во все выделенные.
    fn compilation_row(&self, tracks: &[&Track], theme: &Theme, cx: &Context<Self>) -> AnyElement {
        let all_true = !tracks.is_empty() && tracks.iter().all(|t| t.compilation == Some(true));
        let all_false = tracks.iter().all(|t| t.compilation != Some(true));
        let caption = if all_false {
            t("ui.meta.no")
        } else {
            t("ui.meta.yes")
        };
        h_flex()
            .id("meta-compilation")
            .h(theme::DETAIL_ROW_HEIGHT)
            .gap_2()
            .px_2()
            .border_0()
            .text_decoration_none()
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|style| style.bg(theme.list_hover))
            .on_click(cx.listener(move |this, _, window, cx| {
                let targets = this.targets(cx);
                this.write_all(
                    TagField::Compilation,
                    Some(if all_true { "0" } else { "1" }),
                    &targets,
                    window,
                    cx,
                );
                cx.notify();
            }))
            .child(
                div()
                    .w(px(META_LABEL_WIDTH))
                    .flex_none()
                    .flex()
                    .justify_end()
                    .whitespace_nowrap()
                    .text_size(px(11.))
                    .text_color(theme.muted_foreground)
                    .child(t("common.compilation")),
            )
            .child(choice_mark(all_true, false, theme))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(if all_false {
                        theme.muted_foreground
                    } else {
                        theme.foreground
                    })
                    .child(caption),
            )
            .into_any_element()
    }

    fn tag_rows(
        &self,
        fields: &[TagField],
        tracks: &[&Track],
        theme: &Theme,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        fields
            .iter()
            .copied()
            .map(|field| match field {
                TagField::TrackNumber => self.number_pair_row(
                    t("common.track-2"),
                    TagField::TrackNumber,
                    TagField::TrackTotal,
                    tracks,
                    theme,
                    cx,
                ),
                TagField::DiscNumber => self.number_pair_row(
                    t("common.disc"),
                    TagField::DiscNumber,
                    TagField::DiscTotal,
                    tracks,
                    theme,
                    cx,
                ),
                _ => self.tag_field_row(field, tracks, theme, cx),
            })
            .collect()
    }

    /// Кнопка-collapse: раскрывает скрытые поля прямо под списком.
    /// Повторное нажатие прячет их; меню и отдельной панели нет.
    fn hidden_toggle_button(&self, cx: &Context<Self>) -> AnyElement {
        let (label, _) = collapse_label(self.show_hidden);
        ghost_button(
            "meta-hidden-toggle",
            label,
            true,
            cx.listener(|this, _, _, cx| {
                this.show_hidden = !this.show_hidden;
                cx.notify();
            }),
            cx,
        )
        // Стрелка после слова и крупнее текста: закрыто ▾, открыто ▴.
        .child(
            div()
                .flex_none()
                .text_size(px(14.))
                .line_height(px(14.))
                .child(collapse_label(self.show_hidden).1),
        )
        .mt_1()
        .into_any_element()
    }

    /// Календарь рядом с полем даты: Popover не влияет на сетку строки.
    fn date_calendar_button(
        &self,
        field: TagField,
        calendar: DateCalendar,
        cx: &Context<Self>,
    ) -> AnyElement {
        let view = cx.entity().downgrade();
        let id = ElementId::Name(
            format!("date-calendar-{}-{}", field as usize, self.date_popover_seq).into(),
        );
        Popover::new(id.clone())
            .anchor(Corner::BottomLeft)
            .default_open(true)
            .trigger(Button::new(id).ghost().icon(IconName::Calendar).xsmall())
            .content(move |_, _, cx| calendar_grid(calendar, view.clone(), cx))
            .into_any_element()
    }

    fn shift_calendar(&mut self, delta: i32, cx: &mut Context<Self>) {
        if let Some(mut calendar) = self.date_calendar {
            calendar.shift(delta);
            self.date_calendar = Some(calendar);
            cx.notify();
        }
    }

    fn pick_calendar_day(
        &mut self,
        year: u32,
        month: u32,
        day: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let date = settings::DateParts { year, month, day };
        let format = settings::current_settings().date_format;
        if let Some(editing) = self.editing.as_ref() {
            editing.state.update(cx, |input, cx| {
                input.set_value(format.format(date), window, cx);
            });
        }
        self.commit(window, cx);
    }

    /// Кружок с минусом справа: появляется при ховере строки и удаляет поле
    /// у всех выделенных треков.
    fn delete_button(&self, field: TagField, theme: &Theme, cx: &Context<Self>) -> AnyElement {
        let group = format!("tag-row-{}", field as usize);
        let count = self.model.read(cx).selected_tracks().count();
        let tooltip = if count > 1 {
            metamus_i18n::fill(
                t("ui.meta.remove-field-from-count"),
                &[("count", &(count)), ("1", &(tracks_word(count)))],
            )
        } else {
            t("ui.meta.remove-field").to_string()
        };
        div()
            .id(gpui::ElementId::named_usize("tag-delete", field as usize))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .size(px(20.))
            .rounded_full()
            .border_1()
            .border_color(theme.muted_foreground.opacity(0.45))
            .text_color(theme.muted_foreground)
            .cursor_pointer()
            .invisible()
            .group_hover(group, |style| style.visible())
            .hover(|style| {
                style
                    .bg(theme.danger.opacity(0.12))
                    .border_color(theme.danger)
                    .text_color(theme.danger)
            })
            .on_click(
                cx.listener(move |this, _event: &gpui::ClickEvent, window, cx| {
                    // Клик по кружку не должен открывать правку строки.
                    cx.stop_propagation();
                    this.delete_field(field, window, cx);
                }),
            )
            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .child(div().w(px(9.)).h(px(1.)).bg(theme.muted_foreground))
            .into_any_element()
    }
}

/// Заголовок секции тегов: при мультивыделении показывает, сколько выбрано.
fn tags_title(count: usize, theme: &Theme) -> AnyElement {
    let text = if count > 1 {
        metamus_i18n::fill(t("ui.meta.tags-count-selected"), &[("count", &(count))])
    } else {
        t("common.tags-2").to_string()
    };
    section_heading(text, theme).into_any_element()
}

/// Склонение «трек/трека/треков» по правилам текущего языка.
fn tracks_word(count: usize) -> &'static str {
    match metamus_i18n::plural_index(count) {
        0 => t("common.track"),
        1 => t("common.tracks-2"),
        _ => t("common.tracks"),
    }
}

/// Картинка обложки или заглушка.
fn cover_art(track: &Track, theme: &Theme) -> AnyElement {
    match track.file.as_ref().and_then(|file| file.cover_path.clone()) {
        Some(path) => div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(
                img(PathBuf::from(path))
                    .object_fit(ObjectFit::Contain)
                    .size_full(),
            )
            .into_any_element(),
        None => div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .child(crate::icons::icon(
                IMAGE_PLUS_ICON,
                theme.muted_foreground,
                px(28.),
            ))
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.muted_foreground)
                    .child(t("ui.meta.no-cover")),
            )
            .into_any_element(),
    }
}

/// Полупрозрачный чип поверх обложки: размер, формат и вес картинки.
fn cover_chip(track: &Track, theme: &Theme) -> AnyElement {
    div()
        .absolute()
        .top(px(8.))
        .left(px(8.))
        .px(px(6.))
        .py(px(2.))
        .rounded(px(4.))
        .bg(gpui::hsla(0., 0., 0., 0.55))
        .text_size(px(11.))
        .text_color(theme.foreground.opacity(0.92))
        .child(cover_chip_label(track))
        .into_any_element()
}

/// `500 × 500 px · JPEG · 76 КБ`; всё уже лежит в Track/FileInfo, без чтения в render.
fn cover_chip_label(track: &Track) -> String {
    let Some(file) = track.file.as_ref() else {
        return t("ui.meta.without-cover").to_string();
    };
    let Some(path) = file.cover_path.as_deref() else {
        return t("ui.meta.without-cover").to_string();
    };
    let dimensions = match (file.cover_width, file.cover_height) {
        (Some(width), Some(height)) => format!("{width} × {height} px"),
        _ => t("common.unknown-size").to_string(),
    };
    let format = cover_format_label(path);
    match file.cover_bytes {
        Some(bytes) => format!("{dimensions} · {format} · {}", cover_kb_label(bytes)),
        None => format!("{dimensions} · {format}"),
    }
}

/// `600 × 600 px · JPEG · 117 КБ` для плашки на большой обложке Discogs.
fn cover_meta_label(cover: &Cover) -> String {
    let format = match cover.format {
        Some(CoverFormat::Jpeg) => "JPEG",
        Some(CoverFormat::Png) => "PNG",
        Some(CoverFormat::Webp) => "WEBP",
        None => "IMG",
    };
    format!(
        "{} · {format} · {}",
        cover.size_label(),
        cover_kb_label(cover.data.len() as u64)
    )
}

/// Формат по расширению временного файла обложки.
fn cover_format_label(path: &str) -> &'static str {
    match path
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "jpg" | "jpeg" => "JPEG",
        "png" => "PNG",
        "webp" => "WEBP",
        _ => "IMG",
    }
}

fn cover_kb_label(bytes: u64) -> String {
    let kb = (bytes as f64 / 1024.).round().max(1.) as u64;
    metamus_i18n::fill(t("ui.meta.kb-kb"), &[("kb", &(kb))])
}

/// Иконка-кнопка на плавающем тулбаре обложки: 28 × 28, тёмная подложка
/// у родителя, hover — акцент (или danger у удаления).
fn cover_tool_button(
    id: &'static str,
    icon: &'static str,
    tooltip: String,
    theme: &Theme,
    danger: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let base = theme.foreground.opacity(0.9);
    let hover_bg = if danger {
        theme.danger.opacity(0.14)
    } else {
        theme.list_hover
    };
    div()
        .id(id)
        .size(px(28.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .cursor_pointer()
        .text_color(base)
        .hover(move |style| style.bg(hover_bg))
        .on_click(on_click)
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        .child(
            gpui::svg()
                .path(icon)
                .w(px(16.))
                .h(px(16.))
                .text_color(base),
        )
        .into_any_element()
}

impl Render for MetaPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        // Настройки могли измениться в отдельном окне: маска — источник
        // правды. При её смене сворачиваем сессионный «Ещё», чтобы после
        // сброса к стандартному не показывать снова все скрытые строки.
        let hidden = settings::current_settings().hidden_tags;
        if self.settings_hidden != hidden {
            // Настройки изменились — сворачиваем сессионный «Ещё», чтобы
            // после сброса к стандартному не показывать снова весь список.
            self.settings_hidden = hidden;
            self.show_hidden = false;
        }
        let selected: Vec<Track> = self.model.read(cx).selected_tracks().cloned().collect();

        let Some(track) = selected.first().cloned() else {
            return v_flex()
                .id("meta-empty")
                .size_full()
                .items_center()
                .justify_center()
                .bg(theme.background)
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme.muted_foreground)
                        .child(t("common.select-a-track")),
                );
        };

        let tracks: Vec<&Track> = selected.iter().collect();
        let has_cover = track_has_cover(&track);
        let cover_count = selected
            .iter()
            .filter(|track| track_has_cover(track))
            .count();
        let busy = self.model.read(cx).is_writing();
        let can_adjust = cover_count > 0 && !busy;
        let can_undo_cover = self.model.read(cx).last_cover_write().is_some() && !busy;

        let preview_button = track.clone();
        let art = cover_art(&track, &theme);
        let chip = has_cover.then(|| cover_chip(&track, &theme));

        let mut tools: Vec<AnyElement> = Vec::new();
        tools.push(cover_tool_button(
            "meta-cover-replace",
            IMAGE_PLUS_ICON,
            if has_cover {
                t("ui.meta.replace-cover")
            } else {
                t("ui.meta.add-cover")
            }
            .to_string(),
            &theme,
            false,
            cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.pick_cover(window, cx);
            }),
        ));

        if can_adjust {
            tools.push(cover_tool_button(
                "meta-cover-adjust",
                SLIDERS_ICON,
                t("ui.meta.adjust").to_string(),
                &theme,
                false,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_cover_options(window, cx);
                }),
            ));
        }

        if has_cover {
            tools.push(cover_tool_button(
                "meta-cover-export",
                DOWNLOAD_ICON,
                t("ui.meta.export-cover").to_string(),
                &theme,
                false,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.export_cover(window, cx);
                }),
            ));
            let tooltip = if cover_count > 1 {
                metamus_i18n::fill(
                    t("ui.meta.remove-from-cover-count-tracks"),
                    &[("cover_count", &(cover_count))],
                )
            } else {
                t("ui.meta.remove-cover-2").to_string()
            };
            tools.push(cover_tool_button(
                "meta-cover-remove",
                TRASH_ICON,
                tooltip,
                &theme,
                true,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.remove_covers(window, cx);
                }),
            ));
        }

        if has_cover {
            tools.push(cover_tool_button(
                "meta-cover-preview",
                EYE_ICON,
                t("ui.meta.preview").to_string(),
                &theme,
                false,
                cx.listener(move |_this, _, window, cx| {
                    cx.stop_propagation();
                    open_cover_in_preview(preview_button.clone(), window, cx);
                }),
            ));
        }

        let toolbar = h_flex()
            .absolute()
            .bottom(px(8.))
            .left_0()
            .right_0()
            .justify_center()
            .child(
                h_flex()
                    .id("meta-cover-toolbar")
                    .gap(px(4.))
                    .p(px(2.))
                    .rounded(px(8.))
                    .bg(gpui::hsla(0., 0., 0., 0.55))
                    .on_click(cx.listener(|_this, _, _, cx| cx.stop_propagation()))
                    .children(tools),
            );

        let side = self
            .cover_side
            .unwrap_or(px(COVER_LARGE))
            .min(px(COVER_LARGE_MAX));
        let measure = {
            let view = cx.entity().downgrade();
            canvas(
                move |bounds, _window, cx| {
                    let width = bounds.size.width;
                    view.update(cx, |this, cx| {
                        if this.cover_side != Some(width) {
                            this.cover_side = Some(width);
                            cx.notify();
                        }
                    })
                    .ok();
                },
                |_, _, _, _| {},
            )
            .w_full()
            .h(px(0.))
        };
        let cover = div()
            .id("cover")
            .relative()
            .w(side)
            .max_w_full()
            .h(side)
            .overflow_hidden()
            // До первого замера ширины не показываем кадр, чтобы не мигал 360.
            .opacity(if self.cover_side.is_some() { 1.0 } else { 0.0 })
            .rounded(px(8.))
            .border_1()
            .border_color(theme.border)
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                cx.stop_propagation();
                if let Some(path) = paths.paths().first() {
                    this.apply_cover_file(path.clone(), window, cx);
                }
            }))
            .child(art)
            .children(chip)
            .child(toolbar);

        let visible = visible_fields(self.settings_hidden);
        let hidden = hidden_fields(self.settings_hidden);
        let hidden_toggle = (!hidden.is_empty()).then(|| self.hidden_toggle_button(cx));

        v_flex()
            .id("meta-panel")
            .size_full()
            .overflow_hidden()
            .bg(theme.background)
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _event: &gpui::MouseDownEvent, window, cx| {
                    // Клик мимо поля завершает правку.
                    if this.editing.is_some() {
                        this.commit(window, cx);
                    }
                }),
            )
            .child(
                h_flex()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .child(
                        v_flex()
                            .id("meta-panel-scroll")
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .h_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.panel_scroll)
                            .child(
                                v_flex()
                                    .flex_none()
                                    .w_full()
                                    .px(theme::PADDING)
                                    .pt(theme::PADDING)
                                    .pb(px(32.))
                                    .child(measure)
                                    .child(div().w_full().flex().justify_center().child(cover))
                                    .when(
                                        self.cover_status.is_some() || can_undo_cover,
                                        |column| {
                                            let mut row = h_flex().mt_2().items_center().gap_2();
                                            if let Some(status) = self.cover_status.clone() {
                                                row = row.child(
                                                    div()
                                                        .text_size(px(10.5))
                                                        .line_height(px(14.))
                                                        .text_color(theme.muted_foreground)
                                                        .child(status),
                                                );
                                            }
                                            if can_undo_cover {
                                                row = row.child(
                                                    div()
                                                        .id("meta-cover-undo")
                                                        .h(px(24.))
                                                        .px_1()
                                                        .flex()
                                                        .items_center()
                                                        .text_size(px(11.))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(theme.accent)
                                                        .cursor_pointer()
                                                        .hover(|style| {
                                                            style.text_color(theme.foreground)
                                                        })
                                                        .on_click(cx.listener(
                                                            |this, _, window, cx| {
                                                                this.undo_cover(window, cx)
                                                            },
                                                        ))
                                                        .child(t("ui.meta.undo")),
                                                );
                                            }
                                            column.child(row)
                                        },
                                    ),
                            )
                            .child(div().h(px(1.)).bg(theme.border))
                            .child(
                                v_flex()
                                    .px(theme::PADDING)
                                    .py_3()
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .justify_between()
                                            .child(tags_title(selected.len(), &theme))
                                            .child(
                                                h_flex()
                                                    .id("meta-discogs")
                                                    .h(px(24.))
                                                    .items_center()
                                                    .gap_2()
                                                    .px_1()
                                                    .rounded(px(4.))
                                                    .text_size(px(11.))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(theme.blue)
                                                    .cursor_pointer()
                                                    .hover(|style| {
                                                        style
                                                            .bg(theme.list_hover)
                                                            .text_color(theme.foreground)
                                                    })
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.open_discogs(window, cx);
                                                    }))
                                                    .child(crate::icons::icon(
                                                        SEARCH_ICON,
                                                        theme.blue,
                                                        px(12.),
                                                    ))
                                                    .child(t("ui.meta.find-in-discogs")),
                                            ),
                                    )
                                    .when(selected.len() > 1, |column| {
                                        column.child(
                                            div()
                                                .mt_1()
                                                .text_size(px(10.5))
                                                .text_color(theme.muted_foreground)
                                                .child(metamus_i18n::fill(
                                                    t("ui.meta.edits-go-to-all-showing-the"),
                                                    &[
                                                        ("0", &(selected.len())),
                                                        ("1", &(tracks_word(selected.len()))),
                                                    ],
                                                )),
                                        )
                                    })
                                    .child(div().h(px(4.)))
                                    .children(self.tag_rows(&visible, &tracks, &theme, cx))
                                    .when_some(hidden_toggle, |column, button| column.child(button))
                                    .when(self.show_hidden, |column| {
                                        column.children(self.tag_rows(&hidden, &tracks, &theme, cx))
                                    })
                                    .child(div().mt_3().mb_2().h(px(1.)).bg(theme.border))
                                    .child(section_title(
                                        if selected.len() > 1 {
                                            t("ui.meta.first-file")
                                        } else {
                                            t("common.file")
                                        },
                                        &theme,
                                    ))
                                    .child(div().h(px(4.)))
                                    .children(file_rows(&track, &theme))
                                    .child(div().h(px(24.))),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(px(12.))
                            .h_full()
                            .rounded_full()
                            .bg(theme.foreground.opacity(0.06))
                            .child(
                                Scrollbar::vertical(&self.panel_bar, &self.panel_scroll)
                                    .scrollbar_show(ScrollbarShow::Always),
                            ),
                    ),
            )
    }
}

/// Есть ли у трека картинка в теге.
fn track_has_cover(track: &Track) -> bool {
    track
        .file
        .as_ref()
        .map(|file| file.cover_path.is_some())
        .unwrap_or(false)
}

/// Путь: общая строка деталей + tooltip с полным значением.
fn path_row(path: String, theme: &Theme) -> AnyElement {
    let empty = path.trim().is_empty();
    let shown = if empty {
        "—".to_string()
    } else {
        ellipsize(&path, 56)
    };
    let mut row = div().id("meta-path-row");
    if !empty {
        let full = path.clone();
        row = row.tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx));
    }
    row.child(detail_row(t("common.path"), shown, theme))
        .into_any_element()
}

/// Одинаковое значение у всех треков, «Смешанный» или пусто.
fn shown_value(tracks: &[&Track], field: TagField) -> Shown {
    shown_from(tracks.iter().map(|track| display_value(track, field)))
}

/// Ручное «…»: гарантирует, что длинное значение не вылезет за край.
fn ellipsize(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut shortened: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    shortened.push('…');
    shortened
}

/// Отображение поля: номер трека показываем как «1 из 12».
fn display_value(track: &Track, field: TagField) -> String {
    if field == TagField::TrackNumber {
        let Some(number) = track.track_number else {
            return String::new();
        };
        return match track.total_tracks {
            Some(total) if total > 0 => metamus_i18n::fill(
                t("ui.meta.number-of-total"),
                &[("number", &(number)), ("total", &(total))],
            ),
            _ => number.to_string(),
        };
    }
    field_value(track, field)
}

/// Свести значения поля у нескольких треков к одному показанию.
fn shown_from(values: impl IntoIterator<Item = String>) -> Shown {
    let values: Vec<String> = values
        .into_iter()
        .map(|value| value.trim().to_string())
        .collect();
    let Some(first) = values.first() else {
        return Shown::Empty;
    };
    if values.iter().all(|value| value.is_empty()) {
        return Shown::Empty;
    }
    if values.iter().all(|value| value == first) {
        return Shown::Value(first.clone());
    }
    Shown::Mixed
}

/// Короткая подпись строки «Меты». Полная — в тултипе, если они различаются:
/// на панели 300 px 96 px не вмещали «Оригинальный автор текста» и сортировку.
fn label_for(field: TagField) -> &'static str {
    match field {
        TagField::TrackNumber => t("common.track-2"),
        TagField::DiscNumber => t("common.disc"),
        TagField::SetSubtitle => t("ui.meta.set-subtitle"),
        TagField::CatalogNumber => t("common.catalog-number"),
        TagField::OriginalReleaseDate => t("ui.meta.original-date"),
        TagField::OriginalAlbum => t("ui.meta.orig-album"),
        TagField::OriginalArtist => t("ui.meta.orig-artist"),
        TagField::OriginalLyricist => t("ui.meta.orig-lyricist"),
        TagField::OriginalFileName => t("ui.meta.source-file"),
        TagField::SortAlbum => t("ui.meta.sort-album"),
        TagField::SortAlbumArtist => t("ui.meta.sort-album-artist"),
        TagField::SortArtist => t("ui.meta.sort-artist"),
        TagField::SortComposer => t("ui.meta.sort-composer"),
        TagField::SortTitle => t("ui.meta.sort-title"),
        TagField::PodcastDescription => t("ui.meta.podcast-desc"),
        TagField::PodcastKeywords => t("ui.meta.podcast-keywords"),
        TagField::RadioOwner => t("ui.meta.radio-owner"),
        TagField::EncodingInfo => t("ui.meta.settings"),
        TagField::EncodedBy => t("common.encoded-by"),
        TagField::MediaType => t("common.media-type"),
        TagField::ProducerNotice => t("ui.meta.producer-note"),
        TagField::InvolvedPeople => t("common.performers"),
        TagField::PlaylistDelay => t("common.playlist-delay"),
        other => other.label(),
    }
}

/// Подпись и стрелка collapse-кнопки. Вынесено чисто для теста.
fn collapse_label(expanded: bool) -> (&'static str, &'static str) {
    if expanded {
        (t("ui.meta.collapse"), "▴")
    } else {
        (t("ui.meta.more"), "▾")
    }
}

/// Календарь-поповер: месяц, стрелки и сетка дней. Popover — overlay,
/// на layout строки он не влияет.
fn calendar_grid(
    calendar: DateCalendar,
    view: WeakEntity<MetaPanel>,
    cx: &mut gpui::App,
) -> AnyElement {
    let theme = cx.theme().clone();
    let nav_hover = theme.list_hover;
    let nav_foreground = theme.foreground;
    let nav = |label: &'static str, delta: i32| {
        let view = view.clone();
        div()
            .id(ElementId::Name(format!("cal-nav-{label}").into()))
            .size(px(24.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .cursor_pointer()
            .text_size(px(14.))
            .text_color(theme.muted_foreground)
            .hover(move |style| style.bg(nav_hover).text_color(nav_foreground))
            .on_click(move |_, _, cx| {
                view.update(cx, |this, cx| this.shift_calendar(delta, cx))
                    .ok();
            })
            .child(label)
            .into_any_element()
    };

    let mut rows = Vec::new();
    let offset = calendar.first_weekday();
    let days = calendar.days();
    for row in 0..6 {
        let mut cells = Vec::new();
        for col in 0..7 {
            let index = row * 7 + col;
            let day = index + 1 - offset as i32;
            if day < 1 || day > days as i32 {
                cells.push(div().w(px(24.)).h(px(24.)).into_any_element());
                continue;
            }
            let day = day as u32;
            let selected = calendar.selected == Some(day);
            let view = view.clone();
            let year = calendar.year;
            let month = calendar.month;
            cells.push(
                div()
                    .id(ElementId::Name(
                        format!("cal-day-{year}-{month}-{day}").into(),
                    ))
                    .w(px(24.))
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(px(11.))
                    .text_color(if selected {
                        theme.accent_foreground
                    } else {
                        theme.foreground
                    })
                    .when(selected, |cell| cell.bg(theme.blue))
                    .when(!selected, |cell| {
                        cell.hover(|style| style.bg(theme.list_hover))
                    })
                    .on_click(move |_, window, cx| {
                        let view = view.clone();
                        window.defer(cx, move |window, cx| {
                            view.update(cx, |this, cx| {
                                this.pick_calendar_day(year, month, day, window, cx);
                            })
                            .ok();
                        });
                    })
                    .child(day.to_string())
                    .into_any_element(),
            );
        }
        rows.push(h_flex().gap(px(4.)).children(cells).into_any_element());
    }

    let weekdays = [
        t("ui.meta.mon"),
        t("ui.meta.tue"),
        t("ui.meta.wed"),
        t("ui.meta.thu"),
        t("ui.meta.fri"),
        t("ui.meta.sat"),
        t("ui.meta.sun"),
    ];
    v_flex()
        .w(px(196.))
        .gap(px(4.))
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .child(nav("‹", -1))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(theme.foreground)
                        .child(format!("{} {}", month_name(calendar.month), calendar.year)),
                )
                .child(nav("›", 1)),
        )
        .child(h_flex().gap(px(4.)).children(weekdays.map(|day| {
            div()
                .w(px(24.))
                .text_center()
                .text_size(px(10.))
                .text_color(theme.muted_foreground)
                .child(day)
                .into_any_element()
        })))
        .children(rows)
        .into_any_element()
}

/// Поля-даты: для них есть формат, валидация и календарь.
fn is_date_field(field: TagField) -> bool {
    matches!(
        field,
        TagField::Year
            | TagField::ReleaseDate
            | TagField::OriginalReleaseDate
            | TagField::EncodingTime
            | TagField::TaggingTime
    )
}

/// Состояние календаря: месяц и выбранный день (без дат-зависимостей).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DateCalendar {
    year: u32,
    month: u32,
    selected: Option<u32>,
}

impl DateCalendar {
    fn from_date(date: settings::DateParts) -> Self {
        Self {
            year: date.year,
            month: date.month,
            selected: Some(date.day),
        }
    }

    fn today() -> Self {
        let (year, month, day) = today_parts();
        Self {
            year,
            month,
            selected: Some(day),
        }
    }

    fn days(self) -> u32 {
        settings::days_in_month(self.year, self.month)
    }

    fn first_weekday(self) -> u32 {
        // 0 — понедельник.
        weekday_monday(self.year, self.month, 1)
    }

    fn shift(&mut self, delta: i32) {
        let mut month = self.month as i32 + delta;
        let mut year = self.year as i32;
        while month < 1 {
            month += 12;
            year -= 1;
        }
        while month > 12 {
            month -= 12;
            year += 1;
        }
        self.year = year.clamp(1000, 9999) as u32;
        self.month = month as u32;
        if self.selected.is_some_and(|day| day > self.days()) {
            self.selected = None;
        }
    }
}

fn month_name(month: u32) -> &'static str {
    // Массив не `const`: подписи зависят от выбранного языка.
    let months = [
        t("ui.meta.january"),
        t("ui.meta.february"),
        t("ui.meta.march"),
        t("ui.meta.april"),
        t("ui.meta.may"),
        t("ui.meta.june"),
        t("ui.meta.july"),
        t("ui.meta.august"),
        t("ui.meta.september"),
        t("ui.meta.october"),
        t("ui.meta.november"),
        t("ui.meta.december"),
    ];
    months
        .get(month.saturating_sub(1) as usize)
        .copied()
        .unwrap_or("")
}

/// День недели: 0 — понедельник (формула Sakamoto).
fn weekday_monday(year: u32, month: u32, day: u32) -> u32 {
    const T: [u32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let y = if month < 3 { year - 1 } else { year };
    let sunday = (y + y / 4 - y / 100 + y / 400 + T[month as usize - 1] + day) % 7;
    (sunday + 6) % 7
}

fn today_parts() -> (u32, u32, u32) {
    let days = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64 / 86_400)
        .unwrap_or_default();
    civil_from_days(days)
}

/// Дни от 1970-01-01 → гражданская дата (Howard Hinnant).
fn civil_from_days(days: i64) -> (u32, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);
    (year as u32, month as u32, day as u32)
}

fn split_date_time(value: &str) -> (&str, Option<&str>) {
    match value.split_once('T').or_else(|| value.split_once(' ')) {
        Some((date, time)) => (
            date.trim(),
            Some(time.trim()).filter(|time| !time.is_empty()),
        ),
        None => (value.trim(), None),
    }
}

/// Разобрать значение из файла: ISO, либо один из выбранных форматов.
fn parse_tag_date(value: &str) -> Option<(settings::DateParts, Option<String>)> {
    let (date, time) = split_date_time(value);
    if date.is_empty() {
        return None;
    }
    let parsed = settings::DateFormat::Iso.parse(date).or_else(|| {
        settings::DateFormat::ALL
            .into_iter()
            .find_map(|format| format.parse(date))
    })?;
    Some((parsed, time.map(str::to_string)))
}

/// Как дата показывается в строке «Меты»: в выбранном формате; для
/// EncodingTime/TaggingTime время сохраняем после даты.
fn display_date(field: TagField, value: &str) -> String {
    if !is_date_field(field) || field == TagField::Year {
        return value.to_string();
    }
    let Some((date, time)) = parse_tag_date(value) else {
        return value.to_string();
    };
    let format = settings::current_settings().date_format;
    let mut shown = format.format(date);
    if matches!(field, TagField::EncodingTime | TagField::TaggingTime) {
        if let Some(time) = time {
            shown.push(' ');
            shown.push_str(&time);
        }
    }
    shown
}

/// Что подставить в редактор: дата в выбранном формате, без времени.
fn edit_date_value(value: &str) -> String {
    let Some((date, _)) = parse_tag_date(value) else {
        return value.to_string();
    };
    settings::current_settings().date_format.format(date)
}

/// Проверить ввод и вернуть ISO `YYYY-MM-DD` для записи в файл.
fn date_input_to_iso(
    field: TagField,
    value: &str,
    format: settings::DateFormat,
) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(String::new());
    }
    if field == TagField::Year {
        if value.len() != 4 || !value.chars().all(|c| c.is_ascii_digit()) {
            return Err(t("ui.meta.yyyy-the-year-is-four-digits").to_string());
        }
        let year = value
            .parse::<u32>()
            .map_err(|_| t("ui.meta.yyyy-the-year-is-four-digits"))?;
        if !(1000..=9999).contains(&year) {
            return Err(t("ui.meta.yyyy-year-1000-9999").to_string());
        }
        return Ok(value.to_string());
    }

    let date = format
        .parse(value)
        .or_else(|| settings::DateFormat::Iso.parse(value));
    let Some(date) = date else {
        return Err(metamus_i18n::fill(
            t("ui.meta.expected-for-example"),
            &[
                ("0", &(t("ui.meta.date"))),
                ("1", &(format.label())),
                (
                    "2",
                    &(format.format(settings::DateParts {
                        year: 2024,
                        month: 1,
                        day: 31,
                    })),
                ),
            ],
        ));
    };
    Ok(date.iso())
}

/// Открыть обложку в системном Preview, без внутреннего прямоугольника.
fn open_cover_in_preview(track: Track, window: &mut Window, cx: &mut Context<MetaPanel>) {
    let Some(path) = track
        .file
        .as_ref()
        .and_then(|file| file.cover_path.as_deref())
    else {
        return;
    };
    // LaunchServices открывает картинку в Preview, как двойной клик в Finder:
    // без qlmanage и без дополнительных разрешений.
    if let Err(error) = Command::new("open").arg(path).spawn() {
        window.push_notification(
            metamus_i18n::fill(
                t("ui.meta.could-not-open-file-error"),
                &[("error", &(error))],
            ),
            cx,
        );
    }
}

fn file_rows(track: &Track, theme: &Theme) -> Vec<AnyElement> {
    let file = track.file.as_ref();
    vec![
        tag_row(
            t("common.format"),
            file.and_then(|file| file.path.rsplit('.').next())
                .map(|extension| extension.to_uppercase())
                .unwrap_or_default(),
            theme,
        )
        .into_any_element(),
        tag_row(
            t("common.bitrate"),
            file.map(|file| metamus_i18n::fill(t("common.kbps"), &[("0", &(file.bitrate_kbps))]))
                .unwrap_or_default(),
            theme,
        )
        .into_any_element(),
        tag_row(
            t("common.sample-rate"),
            file.map(|file| file.sample_rate_label())
                .unwrap_or_default(),
            theme,
        )
        .into_any_element(),
        tag_row(
            t("ui.meta.channels"),
            file.map(|file| file.channels_label().to_string())
                .unwrap_or_default(),
            theme,
        )
        .into_any_element(),
        tag_row(
            t("common.size"),
            file.map(|file| file.size_label()).unwrap_or_default(),
            theme,
        )
        .into_any_element(),
        path_row(
            file.map(|file| file.path.clone()).unwrap_or_default(),
            theme,
        ),
    ]
}

fn field_value(track: &Track, field: TagField) -> String {
    // Типизированные поля и `extra` — один путь: так новые поля из
    // TagField::ALL читаются без отдельной ветки на каждое.
    let raw = track.tag_value(field);
    if is_date_field(field) {
        display_date(field, &raw)
    } else {
        raw
    }
}

// ---------------------------------------------------------------------------
// Discogs: поиск релиза, показ и явное применение выбранных данных.
// ---------------------------------------------------------------------------

struct ReleaseRow {
    release: DiscogsRelease,
    /// Локальная копия thumb, скачанная в фоне (gpui не умеет сетевые картинки).
    thumb: Option<PathBuf>,
}

#[derive(Clone)]
struct DialogImage {
    cover: Cover,
    path: PathBuf,
}

#[derive(Clone)]
struct FieldChoice {
    field: TagField,
    label: &'static str,
    value: String,
    current: String,
    checked: bool,
}

/// Окно поиска Discogs (отдельное окно приложения). Ничего не пишет без
/// нажатия кнопки.
pub struct DiscogsDialog {
    model: Entity<Library>,
    cache: SearchCache,
    artist: String,
    title: String,
    album: String,
    key: String,
    loading: bool,
    error: Option<String>,
    results: Vec<ReleaseRow>,
    selected: Option<u64>,
    details: Option<DiscogsReleaseDetails>,
    details_loading: bool,
    images: Vec<DialogImage>,
    images_loading: bool,
    selected_image: Option<usize>,
    /// Выбранная строка треклиста Discogs (индекс в details.tracklist).
    selected_track: Option<usize>,
    fields: Vec<FieldChoice>,
    format_filter: Option<String>,
    status: Option<String>,
    gallery_scroll: ScrollHandle,
    gallery_bar: ScrollbarState,
    center_scroll: ScrollHandle,
    center_bar: ScrollbarState,
    results_scroll: ScrollHandle,
    results_bar: ScrollbarState,
    fields_scroll: ScrollHandle,
    fields_bar: ScrollbarState,
    /// Строка запроса: «исполнитель — название», её можно поправить и найти.
    query_input: Entity<InputState>,
}

impl DiscogsDialog {
    fn new(
        model: Entity<Library>,
        cache: SearchCache,
        track: Track,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        let artist = track.artist.clone();
        let title = track.title.clone();
        let album = track.album.clone();
        let key = search_key(&artist, &title, &album);
        let query_input =
            cx.new(|cx| InputState::new(window, cx).default_value(query_label(&artist, &title)));
        cx.subscribe_in(&query_input, window, |this, _input, event, _window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.submit_query(cx);
            }
        })
        .detach();
        Self {
            model,
            cache,
            artist,
            title,
            album,
            key,
            loading: false,
            error: None,
            results: Vec::new(),
            selected: None,
            details: None,
            details_loading: false,
            images: Vec::new(),
            images_loading: false,
            selected_image: None,
            selected_track: None,
            fields: Vec::new(),
            format_filter: None,
            status: None,
            gallery_scroll: ScrollHandle::new(),
            gallery_bar: ScrollbarState::default(),
            center_scroll: ScrollHandle::new(),
            center_bar: ScrollbarState::default(),
            results_scroll: ScrollHandle::new(),
            results_bar: ScrollbarState::default(),
            fields_scroll: ScrollHandle::new(),
            fields_bar: ScrollbarState::default(),
            query_input,
        }
    }

    /// Текущий запрос строкой: «исполнитель — название».
    fn query_label(&self) -> String {
        query_label(&self.artist, &self.title)
    }

    /// Найти по отредактированной строке запроса.
    ///
    /// Альбом — подсказка из файла; пока строку не меняли, он остаётся в
    /// запросе, а после ручной правки ищем только по видимым словам.
    fn submit_query(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            self.status = Some(t("ui.meta.searching-discogs-wait-for-the-response").to_string());
            cx.notify();
            return;
        }
        let text = self.query_input.read(cx).value().to_string();
        let (artist, title) = parse_query(&text);
        if artist.is_empty() && title.is_empty() {
            self.status = Some(t("ui.meta.enter-a-query-artist-or-title").to_string());
            cx.notify();
            return;
        }
        let album = if query_label(&artist, &title) == self.query_label() {
            self.album.clone()
        } else {
            String::new()
        };
        self.artist = artist;
        self.title = title;
        self.album = album;
        self.key = search_key(&self.artist, &self.title, &self.album);
        self.start(cx);
    }

    /// Поставить курсор в поле запроса (кнопка «Изменить запрос»).
    fn focus_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.query_input
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        self.error = None;
        self.details = None;
        self.selected = None;
        self.images.clear();
        self.selected_image = None;
        self.selected_track = None;
        self.fields.clear();
        self.status = None;
        self.gallery_scroll.set_offset(gpui::point(px(0.), px(0.)));
        self.images_loading = false;
        self.details_loading = false;
        self.format_filter = None;

        let cached = self.cache.borrow().get(&self.key).cloned();
        if let Some(cached) = cached {
            self.set_results(cached, cx);
            return;
        }

        self.loading = true;
        self.results.clear();
        cx.notify();

        let artist = self.artist.clone();
        let title = self.title.clone();
        let album = self.album.clone();
        let key = self.key.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { search_releases(&artist, &title, &album) })
                .await;
            this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(releases) => {
                        this.cache
                            .borrow_mut()
                            .insert(key.clone(), releases.clone());
                        this.set_results(releases, cx);
                    }
                    Err(error) => {
                        this.error = Some(error);
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn set_results(&mut self, releases: Vec<DiscogsRelease>, cx: &mut Context<Self>) {
        self.results = releases
            .into_iter()
            .map(|release| ReleaseRow {
                release,
                thumb: None,
            })
            .collect();
        self.loading = false;
        self.error = None;
        self.details = None;
        self.selected = None;
        if self.results.is_empty() {
            self.status = Some(metamus_i18n::fill(
                t("ui.meta.nothing-found-for"),
                &[("0", &(self.query_label()))],
            ));
            cx.notify();
            return;
        }
        self.status = None;
        self.format_filter = None;
        self.load_thumbs(cx);
        // Релиз не выбираем сами: широкий запрос часто даёт чужие группы
        // первыми, и подготовленные к записи поля были бы чужими. Пока
        // пользователь не кликнул по релизу, применять нечего.
        cx.notify();
    }

    fn load_thumbs(&self, cx: &mut Context<Self>) {
        let jobs: Vec<(usize, u64, String)> = self
            .results
            .iter()
            .take(12)
            .enumerate()
            .filter_map(|(index, row)| {
                row.release
                    .thumb
                    .clone()
                    .map(|url| (index, row.release.id, url))
            })
            .collect();
        // У поиска Discogs thumb часто пустой. Для первых строк дотягиваем
        // картинку из самого релиза (primary image), иначе список — одни
        // плейсхолдеры.
        let missing: Vec<(usize, u64)> = self
            .results
            .iter()
            .take(8)
            .enumerate()
            .filter(|(_, row)| row.release.thumb.is_none())
            .map(|(index, row)| (index, row.release.id))
            .collect();
        if jobs.is_empty() && missing.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            for (index, id, url) in jobs {
                let path = cx
                    .background_executor()
                    .spawn(async move {
                        let cover = download_cover(&url).ok()?;
                        save_cover_temp(format!("thumb-{id}"), &cover)
                    })
                    .await;
                let Some(path) = path else {
                    continue;
                };
                this.update(cx, |this, cx| {
                    if let Some(row) = this.results.get_mut(index) {
                        row.thumb = Some(path);
                        cx.notify();
                    }
                })
                .ok();
            }

            for (index, id) in missing {
                let path = cx
                    .background_executor()
                    .spawn(async move {
                        let details = discogs_release(id).ok()?;
                        let uri = details.primary_image()?.uri.clone();
                        let cover = download_cover(&uri).ok()?;
                        save_cover_temp(format!("thumb-{id}"), &cover)
                    })
                    .await;
                let Some(path) = path else {
                    continue;
                };
                this.update(cx, |this, cx| {
                    if let Some(row) = this.results.get_mut(index) {
                        row.thumb = Some(path);
                        cx.notify();
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    fn select(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.selected == Some(id) && (self.details.is_some() || self.details_loading) {
            return;
        }
        self.selected = Some(id);
        self.center_scroll.set_offset(gpui::point(px(0.), px(0.)));
        self.details = None;
        self.details_loading = true;
        self.images.clear();
        self.selected_image = None;
        self.selected_track = None;
        self.fields.clear();
        self.images_loading = false;
        self.status = None;
        self.gallery_scroll.set_offset(gpui::point(px(0.), px(0.)));
        cx.notify();

        let first_track = self.model.read(cx).selected_tracks().next().cloned();
        let first_path = first_track
            .as_ref()
            .and_then(|track| track.file.as_ref())
            .map(|file| PathBuf::from(&file.path));

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { discogs_release(id) })
                .await;
            let details = match result {
                Ok(details) => details,
                Err(error) => {
                    this.update(cx, |this, cx| {
                        this.details_loading = false;
                        this.status = Some(error);
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            let current_label = if let Some(path) = first_path {
                cx.background_executor()
                    .spawn(async move { read_field(&path, TagField::Label) })
                    .await
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let mut fields = build_fields(&details, first_track.as_ref(), current_label);
            let selected_track = details
                .tracklist
                .iter()
                .position(|track| position_number(track.position.as_deref()).is_some());
            if let Some(index) = selected_track {
                sync_selected_track(&mut fields, &details, index);
            }
            let images = details.images.clone();
            this.update(cx, |this, cx| {
                this.details = Some(details);
                this.selected_track = selected_track;
                this.fields = fields;
                this.details_loading = false;
                cx.notify();
                this.load_images(images, id, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Клик по треклисту: выбранный трек показывает свои Number/Total справа.
    fn select_track(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected_track = Some(index);
        if let Some(details) = self.details.as_ref() {
            sync_selected_track(&mut self.fields, details, index);
        }
        cx.notify();
    }

    fn load_images(
        &mut self,
        mut images: Vec<DiscogsImage>,
        release_id: u64,
        cx: &mut Context<Self>,
    ) {
        images.sort_by_key(|image| {
            if image.image_type.eq_ignore_ascii_case("primary") {
                0
            } else {
                1
            }
        });
        let jobs: Vec<(usize, String)> = images
            .into_iter()
            .take(6)
            .enumerate()
            .map(|(index, image)| (index, image.uri))
            .collect();
        if jobs.is_empty() {
            self.images_loading = false;
            cx.notify();
            return;
        }
        self.images_loading = true;
        cx.notify();
        // Качаем по одной и сразу показываем: primary обычно первый.
        cx.spawn(async move |this, cx| {
            for (index, url) in jobs {
                let pair = cx
                    .background_executor()
                    .spawn(async move {
                        let cover = download_cover(&url).ok()?;
                        let path =
                            save_cover_temp(format!("discogs-{release_id}-{index}"), &cover)?;
                        Some((cover, path))
                    })
                    .await;
                let Some((cover, path)) = pair else {
                    continue;
                };
                this.update(cx, |this, cx| {
                    this.images.push(DialogImage { cover, path });
                    if this.selected_image.is_none() {
                        this.selected_image = Some(0);
                    }
                    // Первая (primary) картинка уже есть — кнопку можно включать,
                    // остальные догружаются в галерею.
                    this.images_loading = false;
                    cx.notify();
                })
                .ok();
            }
            this.update(cx, |this, cx| {
                this.images_loading = false;
                if this.images.is_empty() {
                    this.status =
                        Some(t("ui.meta.could-not-download-the-release-covers").to_string());
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn targets(&self, cx: &Context<Self>) -> Vec<(TrackId, PathBuf)> {
        let model = self.model.read(cx);
        model
            .selected_ids()
            .into_iter()
            .filter_map(|id| model.track_path(id).map(|path| (id, path)))
            .collect()
    }

    /// Записать только отмеченные поля релиза во все выделенные файлы.
    fn apply_tags(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.read(cx).is_writing() {
            self.status = Some(t("common.saving").to_string());
            cx.notify();
            return;
        }
        if self.details.is_none() {
            self.status = Some(t("ui.meta.select-a-release-first").to_string());
            cx.notify();
            return;
        }
        let fields = discogs_values_to_write(&self.fields);
        if fields.is_empty() {
            self.status = Some(t("ui.meta.no-fields-selected").to_string());
            cx.notify();
            return;
        }
        let targets = self.targets(cx);
        if targets.is_empty() {
            self.status = Some(t("ui.meta.no-files-selected").to_string());
            cx.notify();
            return;
        }
        let started = self.model.update(cx, |model, cx| {
            let started = model.begin_write(t("common.saving"));
            if started {
                cx.notify();
            }
            started
        });
        if !started {
            self.status = Some(t("common.saving").to_string());
            cx.notify();
            return;
        }
        self.status = Some(t("common.saving").to_string());

        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { tag_write::write_tag_fields(&targets, &fields) })
                .await;
            this.update_in(cx, |this, window, cx| {
                let message = outcome.report.message();
                let detail = message.render();
                let written = outcome.items.len();
                this.model.update(cx, |model, cx| {
                    for track in outcome.tracks {
                        model.replace_track(track);
                    }
                    if !outcome.items.is_empty() {
                        model.record_write_with_detail(
                            WriteUndo {
                                items: outcome.items,
                            },
                            Some(message.clone()),
                        );
                    }
                    model.finish_write(Some(detail.clone()));
                    cx.notify();
                });
                this.status = Some(metamus_i18n::fill(
                    t("ui.meta.tags-detail"),
                    &[("detail", &(detail))],
                ));
                window.push_notification(
                    metamus_i18n::fill(t("ui.meta.discogs-tags-detail"), &[("detail", &(detail))]),
                    cx,
                );
                cx.notify();
                if close_dialog_after_apply(settings::close_discogs_after_apply(), written) {
                    window.remove_window();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Поставить выбранную пользователем обложку всем выделенным файлам.
    fn apply_cover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.read(cx).is_writing() {
            self.status = Some(t("common.saving").to_string());
            cx.notify();
            return;
        }
        let Some(image) = self
            .selected_image
            .and_then(|index| self.images.get(index))
            .cloned()
        else {
            self.status = Some(t("ui.meta.select-a-cover-first").to_string());
            cx.notify();
            return;
        };
        let cover = image.cover;
        let targets = self.targets(cx);
        if targets.is_empty() {
            self.status = Some(t("ui.meta.no-files-selected").to_string());
            cx.notify();
            return;
        }
        let started = self.model.update(cx, |model, cx| {
            let started = model.begin_write(t("common.saving"));
            if started {
                cx.notify();
            }
            started
        });
        if !started {
            self.status = Some(t("common.saving").to_string());
            cx.notify();
            return;
        }
        self.status = Some(t("common.saving").to_string());

        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { tag_write::apply_cover(&targets, &cover) })
                .await;
            this.update_in(cx, |this, window, cx| {
                let message = outcome.report.message();
                let detail = message.render();
                let written = outcome.items.len();
                this.model.update(cx, |model, cx| {
                    for track in outcome.tracks {
                        model.replace_track(track);
                    }
                    if !outcome.items.is_empty() {
                        model.record_cover_write_with_detail(
                            CoverUndo {
                                items: outcome.items,
                            },
                            Some(message.clone()),
                        );
                    }
                    model.finish_write(Some(detail.clone()));
                    cx.notify();
                });
                this.status = Some(metamus_i18n::fill(
                    t("ui.meta.cover-detail"),
                    &[("detail", &(detail))],
                ));
                window.push_notification(
                    metamus_i18n::fill(t("ui.meta.discogs-cover-detail"), &[("detail", &(detail))]),
                    cx,
                );
                cx.notify();
                if close_dialog_after_apply(settings::close_discogs_after_apply(), written) {
                    window.remove_window();
                }
            })
            .ok();
        })
        .detach();
    }

    fn format_options(&self) -> Vec<String> {
        let mut formats: Vec<String> = Vec::new();
        for row in &self.results {
            let Some(format) = row.release.formats.first() else {
                continue;
            };
            let format = format.trim();
            if format.is_empty() {
                continue;
            }
            if !formats
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(format))
            {
                formats.push(format.to_string());
            }
        }
        formats.truncate(6);
        formats
    }

    fn visible_releases(&self) -> Vec<&ReleaseRow> {
        match &self.format_filter {
            None => self.results.iter().collect(),
            Some(filter) => self
                .results
                .iter()
                .filter(|row| {
                    row.release
                        .formats
                        .iter()
                        .any(|format| format.eq_ignore_ascii_case(filter))
                })
                .collect(),
        }
    }

    fn set_format_filter(&mut self, filter: Option<String>, cx: &mut Context<Self>) {
        self.format_filter = filter;
        let visible: Vec<u64> = self
            .visible_releases()
            .iter()
            .map(|row| row.release.id)
            .collect();
        if let Some(first) = visible.first().copied() {
            if !visible.contains(&self.selected.unwrap_or_default()) {
                self.select(first, cx);
            }
        }
        cx.notify();
    }

    fn open_in_preview(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(image) = self.selected_image.and_then(|index| self.images.get(index)) else {
            return;
        };
        if let Err(error) = Command::new("open").arg(&image.path).spawn() {
            window.push_notification(
                metamus_i18n::fill(
                    t("ui.meta.could-not-open-file-error"),
                    &[("error", &(error))],
                ),
                cx,
            );
        }
    }

    fn results_view(&self, theme: &Theme, cx: &Context<Self>) -> AnyElement {
        let visible = self.visible_releases();
        let mut filters = h_flex().gap_1().flex_wrap().items_center();
        filters = filters.child(chip(
            gpui::ElementId::Name("discogs-filter-all".into()),
            t("ui.meta.all").to_string(),
            self.format_filter.is_none(),
            cx.listener(|this, _, _, cx| this.set_format_filter(None, cx)),
            cx,
        ));
        for (index, format) in self.format_options().into_iter().enumerate() {
            let active = self.format_filter.as_deref() == Some(format.as_str());
            let value = format.clone();
            filters = filters.child(chip(
                gpui::ElementId::named_usize("discogs-filter", index),
                format,
                active,
                cx.listener(move |this, _, _, cx| this.set_format_filter(Some(value.clone()), cx)),
                cx,
            ));
        }

        let count = if self.format_filter.is_some() {
            metamus_i18n::fill(
                t("ui.meta.found-of"),
                &[("0", &(visible.len())), ("1", &(self.results.len()))],
            )
        } else {
            metamus_i18n::fill(t("ui.meta.found"), &[("0", &(visible.len()))])
        };

        let mut rows = v_flex().gap_1();
        if visible.is_empty() {
            if self.results.is_empty() {
                // Пусто по запросу: показываем, что именно искали, и даём
                // сразу поправить строку — чаще всего дело в имени файла.
                rows = rows.child(
                    v_flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .py_8()
                        .child(
                            div()
                                .w_full()
                                .text_center()
                                .whitespace_normal()
                                .text_size(px(11.))
                                .text_color(theme.muted_foreground)
                                .child(metamus_i18n::fill(
                                    t("ui.meta.nothing-found-for-2"),
                                    &[("0", &(self.query_label()))],
                                )),
                        )
                        .child(secondary_button(
                            "discogs-edit-query",
                            t("ui.meta.change-query"),
                            true,
                            cx.listener(|this, _, window, cx| this.focus_query(window, cx)),
                            cx,
                        )),
                );
            } else {
                rows = rows.child(
                    div()
                        .py_8()
                        .text_center()
                        .text_size(px(11.))
                        .text_color(theme.muted_foreground)
                        .child(t("ui.meta.nothing-matches-the-format-filter")),
                );
            }
        }
        for (index, row) in visible.iter().enumerate() {
            let id = row.release.id;
            let selected = self.selected == Some(id);
            let thumb: AnyElement = match &row.thumb {
                Some(path) => div()
                    .flex_none()
                    .size(px(52.))
                    .overflow_hidden()
                    .rounded(px(4.))
                    .child(
                        img(PathBuf::from(path))
                            .object_fit(ObjectFit::Contain)
                            .size_full(),
                    )
                    .into_any_element(),
                None => div()
                    .flex_none()
                    .size(px(52.))
                    .rounded(px(4.))
                    .into_any_element(),
            };
            let meta = [
                row.release.year.map(|year| year.to_string()),
                row.release.formats.first().cloned(),
                row.release.labels.first().cloned(),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");

            rows = rows.child(
                div()
                    .id(gpui::ElementId::named_usize("discogs-row", index))
                    .flex()
                    .items_center()
                    .gap_2()
                    .p_1()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(selected, |row| row.bg(theme.list_active))
                    .hover(|style| style.bg(theme.list_hover))
                    .on_click(cx.listener(move |this, _, _, cx| this.select(id, cx)))
                    .child(thumb)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                div()
                                    .id(gpui::ElementId::named_usize("discogs-row-title", index))
                                    .w_full()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_size(px(11.))
                                    .text_color(theme.foreground)
                                    .tooltip({
                                        let full = row.release.title.clone();
                                        move |window, cx| {
                                            Tooltip::new(full.clone()).build(window, cx)
                                        }
                                    })
                                    .child(ellipsize(&row.release.title, 30)),
                            )
                            .child(
                                div()
                                    .id(gpui::ElementId::named_usize("discogs-row-artist", index))
                                    .w_full()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_size(px(10.5))
                                    .text_color(theme.muted_foreground)
                                    .tooltip({
                                        let full = row.release.artist.clone();
                                        move |window, cx| {
                                            Tooltip::new(full.clone()).build(window, cx)
                                        }
                                    })
                                    .child(ellipsize(&row.release.artist, 28)),
                            )
                            .child(
                                div()
                                    .id(gpui::ElementId::named_usize("discogs-row-meta", index))
                                    .w_full()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_size(px(10.))
                                    .text_color(theme.muted_foreground)
                                    .tooltip({
                                        let full = meta.clone();
                                        move |window, cx| {
                                            Tooltip::new(full.clone()).build(window, cx)
                                        }
                                    })
                                    .child(ellipsize(&meta, 36)),
                            ),
                    ),
            );
        }

        v_flex()
            .w(px(280.))
            .flex_none()
            .h_full()
            .min_h_0()
            .gap_2()
            .child(filters)
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.muted_foreground)
                    .child(count),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("discogs-results")
                            .flex_1()
                            .h_full()
                            .min_w_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.results_scroll)
                            .child(rows),
                    )
                    .child(
                        div().flex_none().w(px(12.)).h_full().child(
                            Scrollbar::vertical(&self.results_bar, &self.results_scroll)
                                .scrollbar_show(ScrollbarShow::Scrolling),
                        ),
                    ),
            )
            .into_any_element()
    }

    fn release_view(&self, theme: &Theme, cx: &Context<Self>) -> AnyElement {
        if self.details_loading {
            return div()
                .flex_1()
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .text_center()
                .text_size(px(11.))
                .text_color(theme.muted_foreground)
                .child(t("ui.meta.reading-release"))
                .into_any_element();
        }
        let Some(details) = self.details.as_ref() else {
            return div()
                .flex_1()
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .text_center()
                .text_size(px(11.))
                .text_color(theme.muted_foreground)
                .child(t("ui.meta.select-a-release-on-the-left"))
                .into_any_element();
        };

        // Большая обложка: 240, по клику — быстрый просмотр. Размер, формат
        // и вес картинки — плашкой внизу, данные уже лежат в Cover.
        let large: AnyElement = match self.selected_image.and_then(|index| self.images.get(index)) {
            Some(image) => {
                let meta = cover_meta_label(&image.cover);
                div()
                    .id("discogs-cover")
                    .relative()
                    .flex_none()
                    .w(px(240.))
                    .h(px(240.))
                    .rounded(px(6.))
                    .overflow_hidden()
                    .cursor_pointer()
                    .hover(|style| style.opacity(0.92))
                    .tooltip(|window, cx| {
                        Tooltip::new(t("ui.meta.open-in-quick-look")).build(window, cx)
                    })
                    .on_click(cx.listener(|this, _, window, cx| this.open_in_preview(window, cx)))
                    .child(
                        img(image.path.clone())
                            .object_fit(ObjectFit::Contain)
                            .size_full(),
                    )
                    .child(
                        div()
                            .absolute()
                            .bottom(px(8.))
                            .left(px(8.))
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .bg(gpui::hsla(0., 0., 0., 0.55))
                            .text_size(px(10.5))
                            .text_color(theme.foreground.opacity(0.92))
                            .child(meta),
                    )
                    .into_any_element()
            }
            None if self.images_loading => div()
                .flex_none()
                .w(px(240.))
                .h(px(240.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.5))
                .text_color(theme.muted_foreground)
                .child(t("ui.meta.loading-covers"))
                .into_any_element(),
            None => div()
                .flex_none()
                .w(px(240.))
                .h(px(240.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.5))
                .text_color(theme.muted_foreground)
                .child(t("ui.meta.no-cover"))
                .into_any_element(),
        };

        // Миниатюры: один горизонтальный ряд 52, без подложки и рамки;
        // активная — только синяя рамка.
        let mut thumbs = h_flex().flex_none().gap_1();
        for (index, image) in self.images.iter().enumerate() {
            let active = self.selected_image == Some(index);
            let meta = cover_meta_label(&image.cover);
            thumbs = thumbs.child(
                div()
                    .id(gpui::ElementId::named_usize("discogs-image", index))
                    .flex_none()
                    .size(px(52.))
                    .overflow_hidden()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(if active {
                        theme.blue
                    } else {
                        gpui::transparent_black()
                    })
                    .cursor_pointer()
                    .tooltip(move |window, cx| Tooltip::new(meta.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_image = Some(index);
                        cx.notify();
                    }))
                    .child(
                        img(image.path.clone())
                            .object_fit(ObjectFit::Contain)
                            .size_full(),
                    ),
            );
        }
        let has_images = !self.images.is_empty();

        let mut tracklist = v_flex().id("discogs-tracklist").gap_1();
        for (index, track) in details.tracklist.iter().enumerate() {
            let selectable = position_number(track.position.as_deref()).is_some();
            let selected = self.selected_track == Some(index);
            let mut row = h_flex()
                .id(gpui::ElementId::named_usize("discogs-track-row", index))
                .w_full()
                .min_h(px(24.))
                .items_center()
                .gap_2()
                .px_2()
                .rounded(px(4.))
                .when(selected, |row| row.bg(theme.list_active))
                .when(selectable, |row| {
                    row.cursor_pointer()
                        .hover(|style| style.bg(theme.list_hover))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select_track(index, cx);
                        }))
                });
            row = row
                .child(
                    div()
                        .w(px(34.))
                        .flex_none()
                        .text_size(px(10.5))
                        .text_color(theme.muted_foreground)
                        .child(track.position.clone().unwrap_or_else(|| "—".to_string())),
                )
                .child(
                    div()
                        .id(gpui::ElementId::named_usize("discogs-track", index))
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_size(px(11.))
                        .text_color(theme.foreground)
                        .tooltip({
                            let full = track.title.clone();
                            move |window, cx| Tooltip::new(full.clone()).build(window, cx)
                        })
                        .child(ellipsize(&track.title, 44)),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(10.5))
                        .text_color(theme.muted_foreground)
                        .child(track.duration.clone().unwrap_or_default()),
                );
            tracklist = tracklist.child(row);
        }

        let mut center = v_flex()
            .w_full()
            .min_w_0()
            .gap_2()
            .child(div().w_full().flex().justify_center().child(large));
        if has_images {
            center = center
                .child(
                    h_flex()
                        .id("discogs-gallery")
                        .w_full()
                        .h(px(52.))
                        .flex_none()
                        .overflow_x_scroll()
                        .track_scroll(&self.gallery_scroll)
                        .child(thumbs),
                )
                .child(
                    div().w_full().h(px(12.)).flex_none().child(
                        Scrollbar::horizontal(&self.gallery_bar, &self.gallery_scroll)
                            .scrollbar_show(ScrollbarShow::Scrolling),
                    ),
                );
        }
        center = center
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.muted_foreground)
                    .child(metamus_i18n::fill(
                        t("ui.meta.tracklist"),
                        &[
                            ("0", &(details.track_total())),
                            ("1", &(tracks_word(details.track_total() as usize))),
                        ],
                    )),
            )
            .child(tracklist);

        // Вся центральная колонка скроллится одним вертикальным скроллом;
        // gutter 12 без фоновой дорожки, сам бар — только при прокрутке.
        h_flex()
            .flex_1()
            .h_full()
            .min_w_0()
            .min_h_0()
            .child(
                div()
                    .id("discogs-center-scroll")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.center_scroll)
                    .child(center),
            )
            .child(
                div().flex_none().w(px(12.)).h_full().child(
                    Scrollbar::vertical(&self.center_bar, &self.center_scroll)
                        .scrollbar_show(ScrollbarShow::Scrolling),
                ),
            )
            .into_any_element()
    }

    fn fields_view(&self, theme: &Theme, cx: &Context<Self>) -> AnyElement {
        let checked = self
            .fields
            .iter()
            .filter(|field| field.checked && !field.value.trim().is_empty())
            .count();

        let mut list = v_flex().gap_1();
        for (index, choice) in self.fields.iter().enumerate() {
            let disabled = choice.value.trim().is_empty();
            list = list.child(
                h_flex()
                    .id(gpui::ElementId::named_usize("discogs-field-row", index))
                    .items_start()
                    .pt(px(2.))
                    .min_h(px(28.))
                    .gap_2()
                    .when(!disabled, |row| row.cursor_pointer())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(field) = this.fields.get_mut(index) {
                            if !field.value.trim().is_empty() {
                                field.checked = !field.checked;
                            }
                        }
                        cx.notify();
                    }))
                    .child(choice_mark(choice.checked, disabled, theme))
                    .child(
                        div()
                            .w(px(96.))
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(theme.foreground)
                            .child(choice.label),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                div()
                                    .whitespace_normal()
                                    .text_size(px(11.))
                                    .text_color(if disabled {
                                        theme.muted_foreground
                                    } else {
                                        theme.foreground
                                    })
                                    .child(if disabled {
                                        "—".to_string()
                                    } else {
                                        choice.value.clone()
                                    }),
                            )
                            .child(
                                div()
                                    .whitespace_normal()
                                    .text_size(px(10.5))
                                    .text_color(theme.muted_foreground)
                                    .child(metamus_i18n::fill(
                                        t("ui.meta.now"),
                                        &[(
                                            "0",
                                            &(if choice.current.trim().is_empty() {
                                                "—"
                                            } else {
                                                choice.current.as_str()
                                            }),
                                        )],
                                    )),
                            ),
                    ),
            );
        }

        v_flex()
            .w(px(280.))
            .min_w(px(260.))
            .flex_none()
            .h_full()
            .min_h_0()
            .gap_2()
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.muted_foreground)
                    .child(metamus_i18n::fill(
                        t("ui.meta.discogs-fields-checked-selected"),
                        &[("checked", &(checked))],
                    )),
            )
            .child(
                div()
                    .text_size(px(10.))
                    .text_color(theme.muted_foreground)
                    .child(t("ui.meta.current-values-are-from-the-first")),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("discogs-fields")
                            .flex_1()
                            .h_full()
                            .min_w_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.fields_scroll)
                            .child(list),
                    )
                    .child(
                        div().flex_none().w(px(12.)).h_full().child(
                            Scrollbar::vertical(&self.fields_bar, &self.fields_scroll)
                                .scrollbar_show(ScrollbarShow::Scrolling),
                        ),
                    ),
            )
            .into_any_element()
    }
}

impl Render for DiscogsDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        // Отдельное окно: заголовок — в нативной полосе, здесь только тело.
        let mut body = v_flex().w_full().flex_1().min_h_0().gap_2().p(px(16.));

        // Строка запроса на всю ширину: видно, что ищем, и можно поправить.
        body = body.child(
            h_flex()
                .w_full()
                .flex_none()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .text_color(theme.muted_foreground)
                        .child(t("common.search")),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(px(28.))
                        .px_2()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.input)
                        .child(
                            Input::new(&self.query_input)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .h_full()
                                .w_full()
                                .text_size(px(12.))
                                .text_color(theme.foreground),
                        ),
                )
                .child(secondary_button(
                    "discogs-search",
                    t("common.find"),
                    !self.loading,
                    cx.listener(|this, _, _window, cx| this.submit_query(cx)),
                    cx,
                )),
        );

        if let Some(error) = self.error.clone() {
            body = body.child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(11.))
                            .text_color(theme.danger)
                            .child(error),
                    )
                    .child(secondary_button(
                        "discogs-retry",
                        t("ui.meta.retry"),
                        true,
                        cx.listener(|this, _, _, cx| this.start(cx)),
                        cx,
                    )),
            );
        } else if self.loading {
            body = body.child(
                div()
                    .w_full()
                    .py_8()
                    .text_center()
                    .text_size(px(11.))
                    .text_color(theme.muted_foreground)
                    .child(t("ui.meta.searching-discogs")),
            );
        } else {
            body = body.child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .overflow_hidden()
                    .gap_3()
                    .child(self.results_view(&theme, cx))
                    .child(div().flex_none().w(px(1.)).h_full().bg(theme.border))
                    .child(self.release_view(&theme, cx))
                    .child(div().flex_none().w(px(1.)).h_full().bg(theme.border))
                    .child(self.fields_view(&theme, cx)),
            );
        }

        let checked = self
            .fields
            .iter()
            .filter(|field| field.checked && !field.value.trim().is_empty())
            .count();
        let busy = self.model.read(cx).is_writing();
        let can_tags = self.details.is_some() && checked > 0 && !busy;
        let can_cover = self.selected_image.is_some() && !self.images_loading && !busy;
        v_flex()
            .id("discogs-window")
            .size_full()
            .overflow_hidden()
            .bg(theme.background)
            // Свой заголовок, как в главном окне: тёмная полоса кита и
            // системный «светофор»; окно живёт независимо от главного.
            .child(
                TitleBar::new().child(
                    h_flex().items_center().child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.foreground.opacity(0.82))
                            .child("Discogs — Metamus"),
                    ),
                ),
            )
            .child(body)
            .child(dialog_footer(
                &theme,
                self.status.clone().unwrap_or_default(),
                [
                    secondary_button(
                        "discogs-apply-cover",
                        t("ui.meta.set-cover"),
                        can_cover,
                        cx.listener(|this, _, window, cx| this.apply_cover(window, cx)),
                        cx,
                    ),
                    primary_button(
                        "discogs-apply-tags",
                        metamus_i18n::fill(
                            t("ui.meta.apply-selected-checked"),
                            &[("checked", &(checked))],
                        ),
                        can_tags,
                        cx.listener(|this, _, window, cx| this.apply_tags(window, cx)),
                        cx,
                    ),
                ],
            ))
    }
}

// ---------------------------------------------------------------------------
// Формат тегов при старте: ID3v2.3/2.4 и удаление старых ID3v1/APE.
// ---------------------------------------------------------------------------

fn tags_config_path() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|home| home.join(".config/metamus/tags.conf"))
}

fn load_tag_config() -> (bool, bool) {
    let Some(path) = tags_config_path() else {
        return (false, false);
    };
    let Ok(text) = fs::read_to_string(path) else {
        return (false, false);
    };
    let mut id3v23 = false;
    let mut remove_other = false;
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "id3v23" => id3v23 = value.trim() == "1",
            "remove_other" => remove_other = value.trim() == "1",
            _ => {}
        }
    }
    (id3v23, remove_other)
}

fn apply_tag_config() {
    let (id3v23, remove_other) = load_tag_config();
    set_id3v23(id3v23);
    set_remove_other_tags(remove_other);
}

/// Видимая галочка: 14×14, синяя с белым «✓» или пустая рамка.
fn choice_mark(checked: bool, disabled: bool, theme: &Theme) -> gpui::Div {
    let border = if disabled {
        theme.border.opacity(0.5)
    } else if checked {
        theme.blue
    } else {
        theme.border
    };
    div()
        .flex_none()
        .size(px(14.))
        .rounded(px(3.))
        .border_1()
        .border_color(border)
        .bg(if checked && !disabled {
            theme.blue
        } else if disabled {
            theme.input.opacity(0.5)
        } else {
            theme.background
        })
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(10.))
        .text_color(theme.foreground)
        .child(if checked && !disabled { "✓" } else { "" })
}

/// Перенести выбранную строку треклиста в поля Номер трека/Всего.
fn sync_selected_track(fields: &mut [FieldChoice], details: &DiscogsReleaseDetails, index: usize) {
    let Some(track) = details.tracklist.get(index) else {
        return;
    };
    let number = position_number(track.position.as_deref());
    let total = details.track_total();
    for choice in fields.iter_mut() {
        match choice.field {
            TagField::TrackNumber => {
                choice.value = number.map(|number| number.to_string()).unwrap_or_default();
                choice.checked = number.is_some();
            }
            TagField::TrackTotal => {
                choice.value = if total > 0 {
                    total.to_string()
                } else {
                    String::new()
                };
                choice.checked = total > 0;
            }
            _ => {}
        }
    }
}

/// Отмеченные поля релиза → пары для записи в файл.
///
/// Номер трека и «всего» берутся из `choice.value`, то есть из выбранной
/// строки треклиста Discogs, а не из номера, который уже стоит в файле
/// библиотеки. Неотмеченные и пустые поля не пишутся.
fn discogs_values_to_write(choices: &[FieldChoice]) -> Vec<(TagField, String)> {
    choices
        .iter()
        .filter(|choice| choice.checked)
        .filter_map(|choice| {
            let value = choice.value.trim();
            if value.is_empty() {
                return None;
            }
            Some((choice.field, value.to_string()))
        })
        .collect()
}

fn build_fields(
    details: &DiscogsReleaseDetails,
    track: Option<&Track>,
    current_label: String,
) -> Vec<FieldChoice> {
    let number = track.and_then(|track| track.track_number);
    let current_label = current_label.trim().to_string();

    // Список полей — из ядра: `tag_values` знает, что реально есть в релизе,
    // и склеивает мультизначения (лейблы, коды, участников). Здесь только
    // «текущее значение» файла и галочка по умолчанию.
    let mut fields: Vec<FieldChoice> = details
        .tag_values(number)
        .into_iter()
        .map(|(field, value)| FieldChoice {
            field,
            label: field.label(),
            checked: !value.trim().is_empty(),
            current: if field == TagField::Label {
                current_label.clone()
            } else {
                track
                    .map(|track| track.tag_value(field))
                    .unwrap_or_default()
            },
            value,
        })
        .collect();

    // Номер и «всего» показываем всегда: строку треклиста можно переключить
    // вручную, а в файле номера может не быть.
    for field in [TagField::TrackNumber, TagField::TrackTotal] {
        if fields.iter().any(|choice| choice.field == field) {
            continue;
        }
        fields.push(FieldChoice {
            field,
            label: field.label(),
            value: String::new(),
            current: track
                .map(|track| track.tag_value(field))
                .unwrap_or_default(),
            checked: false,
        });
    }

    fields
}

fn normalize_query_part(value: &str) -> String {
    value.trim().to_lowercase()
}

/// Ключ кэша поиска: нормализованные artist|title|album.
fn search_key(artist: &str, title: &str, album: &str) -> String {
    format!(
        "{}|{}|{}",
        normalize_query_part(artist),
        normalize_query_part(title),
        normalize_query_part(album)
    )
}

/// Что показать в строке поиска: «исполнитель — название».
///
/// Пустые части опускаем, чтобы при кривом теге не висело « — ».
fn query_label(artist: &str, title: &str) -> String {
    let artist = artist.trim();
    let title = title.trim();
    match (artist.is_empty(), title.is_empty()) {
        (false, false) => format!("{artist} — {title}"),
        (false, true) => artist.to_string(),
        (true, false) => title.to_string(),
        (true, true) => String::new(),
    }
}

/// Разобрать строку поиска обратно на исполнителя и название.
///
/// Разделитель — тире с пробелами (`—`, `–`, `-`); без него вся строка
/// считается названием. Так поле можно править руками, не думая о формате.
fn parse_query(text: &str) -> (String, String) {
    let text = text.trim();
    for separator in [" — ", " – ", " - "] {
        if let Some((artist, title)) = text.split_once(separator) {
            return (artist.trim().to_string(), title.trim().to_string());
        }
    }
    (String::new(), text.to_string())
}

/// Закрывать ли окно Discogs после применения.
///
/// Только когда настройка включена и запись реально была: при нуле
/// записанных файлов окно остаётся, иначе ошибку не увидеть.
fn close_dialog_after_apply(close_setting: bool, written: usize) -> bool {
    close_setting && written > 0
}

fn save_cover_temp(name: impl Into<String>, cover: &Cover) -> Option<PathBuf> {
    let directory = std::env::temp_dir().join("metamus-discogs");
    std::fs::create_dir_all(&directory).ok()?;
    let extension = match cover.format {
        Some(CoverFormat::Jpeg) => "jpg",
        Some(CoverFormat::Png) => "png",
        Some(CoverFormat::Webp) => "webp",
        None => "img",
    };
    let path = directory.join(format!("{}.{}", name.into(), extension));
    std::fs::write(&path, &cover.data).ok()?;
    Some(path)
}

// ---------------------------------------------------------------------------
// Настройка обложек: кроп по центру, максимальная сторона, качество JPEG.
// ---------------------------------------------------------------------------

struct CoverOptionsDialog {
    model: Entity<Library>,
    path: PathBuf,
    selected: usize,
    max_side: u32,
    quality: u8,
    square: bool,
    source: Option<Cover>,
    after: Option<Cover>,
    loading: bool,
    estimating: bool,
    preview_error: Option<String>,
    status: Option<String>,
    generation: u64,
    quality_slider: Option<Entity<SliderState>>,
}

impl CoverOptionsDialog {
    fn new(model: Entity<Library>, path: PathBuf, selected: usize, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        // Параметры относятся только к этой обложке: глобальных настроек нет,
        // поэтому диалог всегда стартует с локальных значений по умолчанию.
        Self {
            model,
            path,
            selected,
            max_side: 600,
            quality: 90,
            square: false,
            source: None,
            after: None,
            loading: false,
            estimating: false,
            preview_error: None,
            status: None,
            generation: 0,
            quality_slider: None,
        }
    }

    fn options(&self) -> CoverOptions {
        CoverOptions {
            max_side: self.max_side,
            jpeg_quality: self.quality,
            square: self.square,
        }
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        if self.quality_slider.is_none() {
            let state = cx.new(|_| {
                SliderState::new()
                    .min(80.)
                    .max(95.)
                    .step(1.)
                    .default_value(self.quality as f32)
            });
            cx.subscribe(&state, |this, _, event: &SliderEvent, cx| {
                let SliderEvent::Change(value) = event;
                let quality = value.end().round().clamp(80., 95.) as u8;
                this.set_quality(quality, cx);
            })
            .detach();
            self.quality_slider = Some(state);
        }
        self.loading = true;
        self.preview_error = None;
        cx.notify();
        let path = self.path.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { read_cover(&path) })
                .await;
            this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(Some(cover)) => {
                        this.source = Some(cover);
                        this.recompute(cx);
                    }
                    Ok(None) => {}
                    Err(error) => this.preview_error = Some(error),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn recompute(&mut self, cx: &mut Context<Self>) {
        let Some(source) = self.source.clone() else {
            return;
        };
        let options = self.options();
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.estimating = true;
        self.after = None;
        self.preview_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { transform_cover(&source, &options) })
                .await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.estimating = false;
                match result {
                    Ok(after) => this.after = after,
                    Err(error) => this.preview_error = Some(error),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn set_side(&mut self, side: u32, cx: &mut Context<Self>) {
        if self.max_side == side {
            return;
        }
        self.max_side = side;
        self.recompute(cx);
    }

    fn set_quality(&mut self, quality: u8, cx: &mut Context<Self>) {
        if self.quality == quality {
            return;
        }
        self.quality = quality;
        self.recompute(cx);
    }

    fn set_square(&mut self, square: bool, cx: &mut Context<Self>) {
        self.square = square;
        self.recompute(cx);
    }

    fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.read(cx).is_writing() {
            self.status = Some(t("common.saving").to_string());
            cx.notify();
            return;
        }
        let options = self.options();
        let targets = {
            let model = self.model.read(cx);
            model
                .selected_ids()
                .into_iter()
                .filter_map(|id| model.track_path(id).map(|path| (id, path)))
                .collect::<Vec<_>>()
        };
        if targets.is_empty() {
            self.status = Some(t("ui.meta.no-files-selected").to_string());
            cx.notify();
            return;
        }
        let started = self.model.update(cx, |model, cx| {
            let started = model.begin_write(t("common.saving"));
            if started {
                cx.notify();
            }
            started
        });
        if !started {
            self.status = Some(t("common.saving").to_string());
            cx.notify();
            return;
        }
        self.status = Some(t("common.saving").to_string());

        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { tag_write::resize_covers(&targets, &options) })
                .await;
            this.update_in(cx, |this, window, cx| {
                let message = outcome.report.message();
                let detail = message.render();
                let done = outcome.report.written;
                this.model.update(cx, |model, cx| {
                    for track in outcome.tracks {
                        model.replace_track(track);
                    }
                    if !outcome.items.is_empty() {
                        model.record_cover_write_with_detail(
                            CoverUndo {
                                items: outcome.items,
                            },
                            Some(message.clone()),
                        );
                    }
                    model.finish_write(Some(detail.clone()));
                    cx.notify();
                });
                this.status = Some(detail.clone());
                window.push_notification(
                    metamus_i18n::fill(t("ui.meta.cover-detail"), &[("detail", &(detail))]),
                    cx,
                );
                if done > 0 {
                    // Перечитываем первую обложку: предпросмотр показывает уже новое.
                    this.load(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn preview_text(&self, theme: &Theme) -> AnyElement {
        let mut block = v_flex()
            .gap_1()
            .text_size(px(10.5))
            .text_color(theme.muted_foreground);

        if self.loading {
            return block
                .child(t("ui.meta.reading-the-current-cover"))
                .into_any_element();
        }
        if let Some(error) = &self.preview_error {
            return block
                .text_color(theme.danger)
                .child(error.clone())
                .into_any_element();
        }
        let Some(source) = self.source.as_ref() else {
            return block
                .child(t("ui.meta.the-first-selected-track-has-no"))
                .into_any_element();
        };

        let current = format!(
            "{}×{} · {}",
            source.width,
            source.height,
            cover_weight_label(source.data.len())
        );
        let after = if self.estimating {
            t("ui.meta.after-computing").to_string()
        } else if let Some(after) = self.after.as_ref() {
            metamus_i18n::fill(
                t("ui.meta.after"),
                &[
                    ("0", &(after.width)),
                    ("1", &(after.height)),
                    ("2", &(cover_weight_label(after.data.len()))),
                ],
            )
        } else {
            t("ui.meta.after-unchanged").to_string()
        };
        block = block.child(metamus_i18n::fill(
            t("ui.meta.now-current-to-after"),
            &[("current", &(current)), ("after", &(after))],
        ));
        block
            .when(self.selected > 1, |column| {
                column.child(t("ui.meta.estimated-from-the-first-selected-applied"))
            })
            .into_any_element()
    }
}

impl Render for CoverOptionsDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let mut sides = h_flex().gap_1().items_center();
        for side in [600u32, 1000, 1200] {
            sides = sides.child(chip(
                gpui::ElementId::named_usize("cover-side", side as usize),
                format!("{side} × {side}"),
                self.max_side == side,
                cx.listener(move |this, _, _, cx| this.set_side(side, cx)),
                cx,
            ));
        }

        let quality_row = self.quality_slider.as_ref().map(|state| {
            h_flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Slider::new(state).horizontal()),
                )
                .child(
                    div()
                        .w(px(24.))
                        .text_size(px(11.))
                        .text_color(theme.foreground)
                        .child(format!("{}", self.quality)),
                )
        });

        v_flex()
            .w_full()
            .gap_3()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.muted_foreground)
                            .child(metamus_i18n::fill(
                                t("ui.meta.selected"),
                                &[
                                    ("0", &(self.selected)),
                                    ("1", &(tracks_word(self.selected))),
                                ],
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.muted_foreground)
                            .child(t("ui.meta.estimate-from-the-first-selected")),
                    ),
            )
            .child(sides)
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.muted_foreground)
                            .child(t("ui.meta.jpeg-quality")),
                    )
                    .children(quality_row)
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.muted_foreground)
                            .child(t("ui.meta.quality-affects-jpeg-only")),
                    ),
            )
            .child(
                h_flex()
                    .id("cover-square")
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_square(!this.square, cx);
                    }))
                    .child(choice_mark(self.square, false, &theme))
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(theme.foreground)
                                    .child(t("ui.meta.crop-center-to-square")),
                            )
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(theme.muted_foreground)
                                    .child(t("ui.meta.if-the-image-is-not-square")),
                            ),
                    ),
            )
            .child(
                div()
                    .p_2()
                    .rounded(px(4.))
                    .bg(theme.input)
                    .child(self.preview_text(&theme)),
            )
            .child(dialog_footer(
                &theme,
                self.status.clone().unwrap_or_default(),
                [
                    secondary_button(
                        "cover-options-cancel",
                        t("common.cancel"),
                        true,
                        cx.listener(|_this, _, window, cx| window.close_dialog(cx)),
                        cx,
                    ),
                    primary_button(
                        "cover-options-apply",
                        t("common.apply"),
                        self.selected > 0 && !self.model.read(cx).is_writing(),
                        cx.listener(|this, _, window, cx| this.apply(window, cx)),
                        cx,
                    ),
                ],
            ))
    }
}

fn cover_weight_label(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} {}", bytes as f64 / (1024. * 1024.), t("common.mb"))
            .replace('.', metamus_i18n::decimal_separator())
    } else {
        metamus_i18n::fill(
            t("ui.meta.kb"),
            &[("0", &((bytes as f64 / 1024.).round().max(1.) as u64))],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(values: &[&str]) -> Shown {
        shown_from(values.iter().map(|value| value.to_string()))
    }

    #[test]
    fn same_value_is_shown() {
        assert_eq!(shown(&["Rock", "Rock"]), Shown::Value("Rock".to_string()));
    }

    #[test]
    fn different_values_are_mixed() {
        assert_eq!(shown(&["Rock", "Jazz"]), Shown::Mixed);
    }

    #[test]
    fn empty_values_are_dash() {
        assert_eq!(shown(&["", ""]), Shown::Empty);
        assert_eq!(shown(&["  ", ""]), Shown::Empty);
    }

    #[test]
    fn empty_and_value_is_mixed() {
        assert_eq!(shown(&["", "Rock"]), Shown::Mixed);
    }

    #[test]
    fn mixed_edit_starts_empty() {
        assert_eq!(Shown::Mixed.edit_value(), "");
        assert_eq!(Shown::Empty.edit_value(), "");
        assert_eq!(Shown::Value("12".to_string()).edit_value(), "12");
    }

    #[test]
    fn cover_chip_format_and_kb() {
        assert_eq!(cover_format_label("/tmp/a.jpg"), "JPEG");
        assert_eq!(cover_format_label("/tmp/a.PNG"), "PNG");
        assert_eq!(cover_format_label("/tmp/a.webp"), "WEBP");
        assert_eq!(cover_format_label("/tmp/a.bin"), "IMG");
        assert_eq!(cover_kb_label(76 * 1024), "76 KB");
        assert_eq!(cover_kb_label(1), "1 KB");
    }

    #[test]
    fn track_word_pluralizes() {
        assert_eq!(tracks_word(1), "track");
        assert_eq!(tracks_word(2), "tracks");
        assert_eq!(tracks_word(4), "tracks");
        assert_eq!(tracks_word(5), "tracks");
        assert_eq!(tracks_word(11), "tracks");
        assert_eq!(tracks_word(21), "tracks");
    }

    fn field_bit(field: TagField) -> u128 {
        1u128
            << TagField::scanned()
                .position(|candidate| candidate == field)
                .unwrap()
    }

    #[test]
    fn visible_fields_follow_scanned_order_and_skip_lyrics() {
        let visible = visible_fields(0);
        assert_eq!(visible, TagField::scanned().collect::<Vec<_>>());
        // «Текст» живёт в своей панели, а не в списке полей «Меты».
        assert!(!visible.contains(&TagField::Lyrics));
        assert!(!visible.contains(&TagField::TrackTotal));
        // Семь CUSTOM-полей идут в конце и тоже видны.
        assert!(visible.contains(&TagField::MediaType));
    }

    #[test]
    fn collapse_appends_hidden_fields_to_the_end_without_duplicates() {
        let hidden = field_bit(TagField::Mood) | field_bit(TagField::Conductor);
        assert_eq!(
            hidden_fields(hidden),
            vec![TagField::Mood, TagField::Conductor]
        );
        assert!(hidden_fields(0).is_empty());

        let collapsed = displayed_fields(hidden, false);
        assert_eq!(collapsed.len(), TagField::scanned().count() - 2);
        assert!(!collapsed.contains(&TagField::Mood));
        assert!(!collapsed.contains(&TagField::Conductor));

        let expanded = displayed_fields(hidden, true);
        assert_eq!(expanded.len(), TagField::scanned().count());
        assert_eq!(
            &expanded[expanded.len() - 2..],
            &[TagField::Mood, TagField::Conductor]
        );
        // Ни одного дубля: каждое поле встречается ровно один раз.
        for field in TagField::scanned() {
            assert_eq!(
                expanded
                    .iter()
                    .filter(|candidate| **candidate == field)
                    .count(),
                1,
                "{field:?}"
            );
        }
    }

    #[test]
    fn collapse_button_label_and_arrow_point_correctly() {
        assert_eq!(collapse_label(false), ("More", "▾"));
        assert_eq!(collapse_label(true), ("Collapse", "▴"));
    }

    #[test]
    fn date_formats_parse_and_write_iso() {
        use settings::DateFormat;

        let date = settings::DateParts {
            year: 2024,
            month: 1,
            day: 31,
        };
        assert_eq!(DateFormat::Dmy.format(date), "31.01.2024");
        assert_eq!(DateFormat::Iso.format(date), "2024-01-31");
        assert_eq!(DateFormat::Mdy.format(date), "01/31/2024");
        assert_eq!(DateFormat::Dmy.parse("31.01.2024"), Some(date));
        assert_eq!(DateFormat::Mdy.parse("01/31/2024"), Some(date));
        assert_eq!(DateFormat::Dmy.mask(), "99.99.9999");
        assert_eq!(DateFormat::Iso.mask(), "9999-99-99");
        assert_eq!(DateFormat::Mdy.mask(), "99/99/9999");

        // Цифры без разделителей: маска сама ставит точки/дефисы и
        // переводит ввод к следующему сегменту.
        use gpui_component::input::MaskPattern;
        assert_eq!(
            MaskPattern::new(DateFormat::Dmy.mask())
                .mask("31012024")
                .to_string(),
            "31.01.2024"
        );
        assert_eq!(
            MaskPattern::new(DateFormat::Iso.mask())
                .mask("20240131")
                .to_string(),
            "2024-01-31"
        );

        assert_eq!(
            date_input_to_iso(TagField::ReleaseDate, "31.01.2024", DateFormat::Dmy),
            Ok("2024-01-31".to_string())
        );
        assert_eq!(
            date_input_to_iso(TagField::ReleaseDate, "2024-01-31", DateFormat::Iso),
            Ok("2024-01-31".to_string())
        );
        assert_eq!(
            date_input_to_iso(TagField::OriginalReleaseDate, "01/31/2024", DateFormat::Mdy),
            Ok("2024-01-31".to_string())
        );
        assert!(date_input_to_iso(TagField::ReleaseDate, "31.02.2024", DateFormat::Dmy).is_err());
        assert!(date_input_to_iso(TagField::ReleaseDate, "2024-13-01", DateFormat::Iso).is_err());
        assert!(
            date_input_to_iso(TagField::ReleaseDate, "2024-01-01 12:00", DateFormat::Iso).is_err()
        );

        assert_eq!(
            date_input_to_iso(TagField::Year, "1988", DateFormat::Dmy),
            Ok("1988".to_string())
        );
        assert!(date_input_to_iso(TagField::Year, "88", DateFormat::Dmy).is_err());
        assert!(date_input_to_iso(TagField::Year, "0999", DateFormat::Dmy).is_err());
        assert_eq!(
            date_input_to_iso(TagField::EncodingTime, "", DateFormat::Dmy),
            Ok(String::new())
        );
    }

    #[test]
    fn meta_labels_are_non_empty_and_fit_the_column() {
        for field in TagField::scanned() {
            let short = label_for(field);
            assert!(!short.trim().is_empty(), "{field:?}");
            assert!(
                short.chars().count() <= 18,
                "длинная подпись {short:?} для {field:?}"
            );
            assert!(!field.label().trim().is_empty(), "{field:?}");
        }
    }

    #[test]
    fn tag_bits_are_unique_and_fit_the_u128_mask() {
        let mut mask = 0u128;
        for field in TagField::scanned() {
            let bit = field_bit(field);
            assert_ne!(bit, 0, "{field:?}");
            assert_eq!(mask & bit, 0, "повторный бит: {field:?}");
            mask |= bit;
        }
        assert_eq!(mask.count_ones() as usize, TagField::scanned().count());
        assert!(mask != u128::MAX);
    }

    #[test]
    fn new_fields_round_trip_on_a_temp_copy() {
        // Работаем только с копией: /tmp/rep/full.m4a — вне репозитория.
        let source = Path::new("/tmp/rep/full.m4a");
        if !source.exists() {
            eprintln!("нет /tmp/rep/full.m4a — тест новых полей пропущен");
            return;
        }
        let directory =
            std::env::temp_dir().join(format!("metamus-meta-fields-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();
        let target = directory.join("fields.m4a");
        fs::copy(source, &target).unwrap();

        for (field, value) in [
            (TagField::Mood, "Спокойное"),
            (TagField::Conductor, "Дирижёр"),
        ] {
            let previous = metamus_core::read_field(&target, field);
            metamus_core::write_field(&target, field, Some(value)).unwrap();
            assert_eq!(
                metamus_core::read_field(&target, field).as_deref(),
                Some(value)
            );

            let track = metamus_core::read_track(&target, 1).unwrap();
            assert_eq!(track.tag_value(field), value);
            assert_eq!(track.extra_value(field), Some(value));

            // Возвращаем тег в исходное состояние: копия остаётся чистой.
            metamus_core::write_field(&target, field, previous.as_deref()).unwrap();
        }

        let _ = fs::remove_dir_all(&directory);
    }

    fn release_fixture(tracks: u16) -> DiscogsReleaseDetails {
        DiscogsReleaseDetails {
            id: 1,
            title: "Альбом".to_string(),
            artists: Vec::new(),
            year: Some(1988),
            genres: Vec::new(),
            styles: Vec::new(),
            labels: Vec::new(),
            formats: Vec::new(),
            tracklist: (1..=tracks)
                .map(|number| metamus_core::DiscogsTrack {
                    position: Some(number.to_string()),
                    title: format!("Трек {number}"),
                    duration: None,
                })
                .collect(),
            images: Vec::new(),
            released: None,
            country: None,
            notes: None,
            uri: None,
            catalog_numbers: Vec::new(),
            barcodes: Vec::new(),
            media_types: Vec::new(),
            format_descriptions: Vec::new(),
            publishers: Vec::new(),
            copyrights: Vec::new(),
            extra_artists: Vec::new(),
        }
    }

    #[test]
    fn discogs_writes_selected_track_number() {
        let details = release_fixture(12);
        let mut fields = build_fields(&details, None, String::new());
        // Пользователь выбрал седьмую строку треклиста.
        sync_selected_track(&mut fields, &details, 6);

        let values = discogs_values_to_write(&fields);
        assert!(values.contains(&(TagField::TrackNumber, "7".to_string())));
        assert!(values.contains(&(TagField::TrackTotal, "12".to_string())));
    }

    #[test]
    fn discogs_dialog_offers_every_mapped_field() {
        let mut details = release_fixture(3);
        details.labels = vec!["Moroz Records".to_string()];
        details.styles = vec!["Post-Punk".to_string()];
        details.country = Some("USSR".to_string());
        details.catalog_numbers = vec!["MR 001".to_string()];

        let fields = build_fields(&details, None, String::new());
        let choice = |field: TagField| fields.iter().find(|choice| choice.field == field);
        for field in [
            TagField::Album,
            TagField::Year,
            TagField::Genre,
            TagField::Label,
            TagField::ReleaseCountry,
            TagField::CatalogNumber,
            TagField::TrackNumber,
            TagField::TrackTotal,
        ] {
            assert!(choice(field).is_some(), "нет строки {field:?}");
        }
        assert_eq!(choice(TagField::Label).unwrap().value, "Moroz Records");
        assert!(choice(TagField::Label).unwrap().checked);
        // Номер и «всего» показываем всегда, даже если в файле номера нет.
        assert_eq!(choice(TagField::TrackNumber).unwrap().value, "");
        assert!(!choice(TagField::TrackNumber).unwrap().checked);
        // Чего в релизе нет — того и в списке нет.
        assert!(choice(TagField::Barcode).is_none());
        assert!(choice(TagField::Producer).is_none());
    }

    #[test]
    fn discogs_query_label_shows_what_is_searched() {
        assert_eq!(query_label("Кино", "Группа крови"), "Кино — Группа крови");
        assert_eq!(
            query_label("  Кино ", " Группа крови "),
            "Кино — Группа крови"
        );
        assert_eq!(query_label("", "Группа крови"), "Группа крови");
        assert_eq!(query_label("Кино", ""), "Кино");
        assert_eq!(query_label("  ", "  "), "");
    }

    #[test]
    fn discogs_query_text_round_trips() {
        // Что показали, то и разобрали обратно без потери частей.
        let shown = query_label("Кино", "Группа крови");
        assert_eq!(
            parse_query(&shown),
            ("Кино".to_string(), "Группа крови".to_string())
        );
        assert_eq!(
            parse_query("Кино - Группа крови"),
            ("Кино".to_string(), "Группа крови".to_string())
        );
        // Без разделителя вся строка — название.
        assert_eq!(
            parse_query("Группа крови"),
            (String::new(), "Группа крови".to_string())
        );
    }

    #[test]
    fn discogs_closes_only_after_a_real_write_when_enabled() {
        // Настройка включена и что-то записано — окно закрывается.
        assert!(close_dialog_after_apply(true, 3));
        // Настройка выключена — окно остаётся открытым.
        assert!(!close_dialog_after_apply(false, 3));
        // Ничего не записали (ошибка/пусто) — окно остаётся, ошибку видно.
        assert!(!close_dialog_after_apply(true, 0));
    }

    #[test]
    fn discogs_unchecked_or_empty_fields_are_not_written() {
        let fields = vec![
            FieldChoice {
                field: TagField::TrackNumber,
                label: "Номер трека",
                value: "7".to_string(),
                current: "2".to_string(),
                checked: true,
            },
            FieldChoice {
                field: TagField::TrackTotal,
                label: "Всего",
                value: "12".to_string(),
                current: "10".to_string(),
                checked: false,
            },
            FieldChoice {
                field: TagField::Album,
                label: "Альбом",
                value: "  ".to_string(),
                current: String::new(),
                checked: true,
            },
        ];

        assert_eq!(
            discogs_values_to_write(&fields),
            vec![(TagField::TrackNumber, "7".to_string())]
        );
    }
}
