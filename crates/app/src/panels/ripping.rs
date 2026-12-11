//! Панель «Риппинг»: конвертация выделенных треков через ffmpeg.
//!
//! Ничего не перезаписывает: результат ложится рядом с исходником (или в
//! подпапку «Конвертировано») под именем `<stem>.<ext>`, а если такой файл уже
//! есть — трек пропускается. Пока идёт конвертация, панель показывает
//! «конвертирую i из M…», после — итог в уведомлении. Исходные файлы не
//! трогаются.
//!
//! Файлы кодируются параллельно: число потоков задаётся в настройках (1..=8),
//! каждый поток берёт свою пачку, «Остановить» запрещает брать новые файлы и
//! прерывает текущий. Проверка результата включается там же.
//!
//! AAC кодирует Apple AudioToolbox (`aac_at`, True VBR), а не собственный AAC ffmpeg. Перед публикацией готовый файл
//! целиком декодируется и сверяется по длительности с исходником — если в
//! настройках не отключена проверка.

use metamus_i18n::t;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{
    div, prelude::*, px, relative, Context, Div, Entity, FontWeight, Pixels, Render, SharedString,
    Window,
};
use gpui_component::switch::Switch;
use gpui_component::{h_flex, v_flex, ActiveTheme, Disableable, Theme, WindowExt};

use metamus_core::{read_numbers, TrackNumbers};

use crate::model::Library;
use crate::panels::{chip, ghost_button, primary_button, secondary_button, section_heading};
use crate::settings;
use crate::theme;

/// Формат, в который конвертируем.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum TargetFormat {
    #[default]
    Aac,
    Flac,
    Alac,
    Mp3,
}

impl TargetFormat {
    const ALL: [Self; 4] = [Self::Aac, Self::Flac, Self::Alac, Self::Mp3];

    fn label(self) -> &'static str {
        match self {
            Self::Aac => "AAC (m4a)",
            Self::Flac => "FLAC",
            Self::Alac => "ALAC",
            Self::Mp3 => "MP3",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Aac | Self::Alac => "m4a",
            Self::Flac => "flac",
            Self::Mp3 => "mp3",
        }
    }

    /// В m4a номера трека и диска — атомы `trkn`/`disk`, то есть один
    /// контейнер на оба значения.
    fn uses_mp4_numbers(self) -> bool {
        matches!(self, Self::Aac | Self::Alac)
    }

    fn button_id(self) -> &'static str {
        match self {
            Self::Aac => "rip-format-aac",
            Self::Flac => "rip-format-flac",
            Self::Alac => "rip-format-alac",
            Self::Mp3 => "rip-format-mp3",
        }
    }

    /// Аргументы кодека и частоты. Контейнер выбирается по расширению,
    /// поэтому здесь только кодек и его настройки.
    fn codec_args(self, options: ConversionOptions) -> Vec<String> {
        let mut args: Vec<String> = match self {
            Self::Aac => vec!["-c:a".into(), "aac_at".into()],
            Self::Flac => vec!["-c:a".into(), "flac".into()],
            Self::Alac => vec!["-c:a".into(), "alac".into()],
            Self::Mp3 => vec!["-c:a".into(), "libmp3lame".into()],
        };

        match self {
            Self::Aac => {
                // True VBR у Apple: битрейт не задаётся, качество 0..127.
                args.push("-aac_at_mode".into());
                args.push("vbr".into());
                args.push("-q:a".into());
                args.push(aac_qscale(options.aac_quality).to_string());
            }
            Self::Flac => {
                args.push("-compression_level".into());
                args.push(options.flac_compression.to_string());
            }
            Self::Mp3 => {
                args.push("-b:a".into());
                args.push(format!("{}k", options.mp3_bitrate));
            }
            Self::Alac => {}
        }

        if let Some(rate) = options.sample_rate.hz() {
            args.push("-ar".into());
            args.push(rate.to_string());
        }
        args
    }
}

/// ffmpeg переводит `-q:a` в качество Apple как `127 - 9*q` (q = 0..14).
/// Считаем обратно тем же выражением, чтобы 127 давало максимум.
fn aac_qscale(quality: u8) -> u8 {
    ((127u16 - quality.min(127) as u16) / 9) as u8
}

/// Куда складывать результат.
///
/// Суффикс `Folder` у всех вариантов — часть контракта: имена совпадают
/// с подписями в конфиге, поэтому переименовывать их только ради линта
/// не будем.
#[allow(clippy::enum_variant_names)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Destination {
    /// Рядом с исходным файлом (поведение по умолчанию).
    #[default]
    Source,
    /// В подпапку «Конвертировано» рядом с исходником.
    Converted,
    /// В выбранную пользователем папку.
    Custom,
}

impl Destination {
    const ALL: [Self; 3] = [Self::Source, Self::Converted, Self::Custom];

    fn label(self) -> &'static str {
        match self {
            Self::Source => t("ui.ripping.next-to-source"),
            Self::Converted => t("ui.ripping.converted"),
            Self::Custom => t("ui.ripping.chosen-folder"),
        }
    }

    fn button_id(self) -> &'static str {
        match self {
            Self::Source => "rip-dest-source",
            Self::Converted => "rip-dest-converted",
            Self::Custom => "rip-dest-custom",
        }
    }

    fn directory(self, source: &Path, custom_folder: Option<&Path>) -> Option<PathBuf> {
        let parent = source.parent().unwrap_or_else(|| Path::new(""));
        match self {
            Self::Source => Some(parent.to_path_buf()),
            Self::Converted => Some(parent.join(converted_dir())),
            Self::Custom => custom_folder
                .filter(|folder| !folder.as_os_str().is_empty())
                .map(Path::to_path_buf),
        }
    }

    fn target_path(
        self,
        source: &Path,
        format: TargetFormat,
        custom_folder: Option<&Path>,
    ) -> Option<PathBuf> {
        let file_name = source.file_name().unwrap_or_default();
        let name = Path::new(file_name).with_extension(format.extension());
        self.directory(source, custom_folder)
            .map(|dir| dir.join(name))
    }
}

/// Частота дискретизации результата.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum SampleRate {
    #[default]
    Source,
    Hz44100,
    Hz48000,
}

impl SampleRate {
    const ALL: [Self; 3] = [Self::Source, Self::Hz44100, Self::Hz48000];

    fn label(self) -> &'static str {
        match self {
            Self::Source => t("ui.ripping.same-as-source"),
            Self::Hz44100 => t("ui.ripping.44-1-khz"),
            Self::Hz48000 => t("ui.ripping.48-khz"),
        }
    }

    fn button_id(self) -> &'static str {
        match self {
            Self::Source => "rip-rate-source",
            Self::Hz44100 => "rip-rate-44100",
            Self::Hz48000 => "rip-rate-48000",
        }
    }

    fn hz(self) -> Option<u32> {
        match self {
            Self::Source => None,
            Self::Hz44100 => Some(44_100),
            Self::Hz48000 => Some(48_000),
        }
    }
}

/// Все настройки одного запуска конвертации — чтобы не тащить их по одной.
#[derive(Debug, Clone, Copy)]
struct ConversionOptions {
    format: TargetFormat,
    destination: Destination,
    keep_metadata: bool,
    flac_compression: u8,
    mp3_bitrate: u16,
    aac_quality: u8,
    sample_rate: SampleRate,
    /// Проверять готовый файл перед публикацией (настройка «Проверять после
    /// конвертации»). Выключено — публикуем сразу после кодирования.
    verify: bool,
}

/// Секции панели в порядке показа (docs/UI.md, «Риппинг»).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PanelSection {
    Format,
    Destination,
    Quality,
    Metadata,
    Music,
}

impl PanelSection {
    fn title(self) -> &'static str {
        match self {
            Self::Format => t("common.format"),
            Self::Destination => t("ui.ripping.save-to"),
            Self::Quality => t("ui.ripping.quality"),
            Self::Metadata => t("ui.ripping.tags-and-cover"),
            Self::Music => "Apple Music",
        }
    }
}

/// Состояние проверки ffmpeg: проверяем в фоне, чтобы не тормозить старт.
enum Ffmpeg {
    Checking,
    Ready(PathBuf),
    Missing,
}

/// Чем закончилась попытка конвертации одного трека.
enum Outcome {
    Converted,
    Skipped,
    /// Остановили во время текущего файла: ffmpeg убит, временный файл убран.
    Stopped,
    Failed(String),
}

/// Битрейты MP3 на выбор (кбит/с).
const BITRATES: [u16; 4] = [320, 256, 192, 128];
const DEFAULT_MP3_BITRATE: u16 = 320;

/// Качество Apple True VBR (0..127). 127 — максимум.
const AAC_QUALITIES: [u8; 3] = [127, 109, 91];
const DEFAULT_AAC_QUALITY: u8 = 127;

/// Уровни сжатия FLAC: быстрее — больше, медленнее — компактнее.
const FLAC_COMPRESSION_LEVELS: [u8; 3] = [0, 5, 8];
const DEFAULT_FLAC_COMPRESSION: u8 = 5;

/// Имя подпапки для режима «в Конвертировано»; переводится вместе с UI,
/// чтобы предпросмотр пути совпадал с реальной папкой.
fn converted_dir() -> &'static str {
    t("ui.ripping.converted")
}

/// Простой конфиг панели; ключи пишутся как `key=value`.
const CONFIG_RELATIVE_PATH: &str = ".config/metamus/ripping.conf";

/// Префикс временной папки для импорта в Apple Music.
const MUSIC_TEMP_PREFIX: &str = "metamus-music";

/// Сколько символов stderr показываем в ошибке.
const ERROR_TAIL_CHARS: usize = 200;

/// Допустимое расхождение длительности после конвертации, с: AAC добавляет
/// кадры-заполнители, но обрезка или склейка видна сразу.
const DURATION_TOLERANCE: f64 = 0.5;

/// Как часто обновляем общий прогресс, пока потоки конвертируют.
const PROGRESS_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Что помним между запусками: режим назначения и выбранную папку.
#[derive(Debug, Default, Clone)]
struct RippingConfig {
    destination: Option<Destination>,
    custom_folder: Option<PathBuf>,
}

/// Панель конвертации выделенных треков.
pub struct RippingPanel {
    model: Entity<Library>,
    format: TargetFormat,
    destination: Destination,
    /// Папка, выбранная через системный диалог (и сохранённая в конфиге).
    custom_folder: Option<PathBuf>,
    choosing_folder: bool,
    mp3_bitrate: u16,
    aac_quality: u8,
    flac_compression: u8,
    sample_rate: SampleRate,
    keep_metadata: bool,
    ffmpeg: Ffmpeg,
    running: bool,
    /// Что делает текущий запуск — для подписи прогресса.
    run_note: Option<&'static str>,
    /// Сколько файлов готово (0..=всего) и всего — только пока идёт конвертация.
    progress: Option<(usize, usize)>,
    /// Итог последнего запуска.
    last_status: Option<String>,
    /// Первая ошибка последнего запуска — для разбора, что пошло не так.
    last_error: Option<String>,
    /// Флаг остановки: текущие файлы доезжают, следующие не начинаем.
    stop: Option<Arc<AtomicBool>>,
}

/// Что потоки успели сделать за запуск. Пишут воркеры, читает панель.
#[derive(Debug, Default)]
struct RunStats {
    /// Сколько файлов уже обработано (конвертировано, пропущено или с ошибкой).
    processed: usize,
    converted: usize,
    skipped: usize,
    failed: usize,
    /// Первая ошибка по времени завершения — её и показываем.
    first_error: Option<String>,
    /// Хотя бы один поток не взял следующий файл из-за «Остановить».
    stopped: bool,
    /// Сколько потоков уже закончили — по нему панель понимает, что пора
    /// собирать итог.
    finished_workers: usize,
}

fn lock_stats(stats: &Mutex<RunStats>) -> std::sync::MutexGuard<'_, RunStats> {
    stats
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Разложить файлы по потокам: i-й файл уходит потоку `i % threads`.
/// Потоков не больше, чем файлов; пустой список — ни одного потока.
fn split_sources(sources: Vec<PathBuf>, threads: usize) -> Vec<Vec<PathBuf>> {
    if sources.is_empty() {
        return Vec::new();
    }
    let threads = threads.clamp(1, sources.len());
    let mut buckets: Vec<Vec<PathBuf>> = (0..threads).map(|_| Vec::new()).collect();
    for (index, source) in sources.into_iter().enumerate() {
        buckets[index % threads].push(source);
    }
    buckets
}

/// Работа одного потока: конвертирует свою пачку. «Остановить» проверяется
/// перед файлом и во время него: текущий ffmpeg убивается, а не доезжает.
fn convert_worker(
    ffmpeg: &Path,
    sources: &[PathBuf],
    options: ConversionOptions,
    custom_folder: Option<&Path>,
    stop: &AtomicBool,
    stats: &Mutex<RunStats>,
) {
    for source in sources {
        if stop.load(Ordering::Relaxed) {
            lock_stats(stats).stopped = true;
            return;
        }
        let outcome = convert_one_with_stop(ffmpeg, source, options, custom_folder, Some(stop));
        let mut stats = lock_stats(stats);
        match outcome {
            Outcome::Stopped => {
                stats.stopped = true;
                return;
            }
            Outcome::Converted => stats.converted += 1,
            Outcome::Skipped => stats.skipped += 1,
            Outcome::Failed(error) => {
                stats.failed += 1;
                if stats.first_error.is_none() {
                    stats.first_error = Some(error);
                }
            }
        }
        stats.processed += 1;
    }
}

/// Итог запуска. «(проверено)» пишем, только когда проверка включена и хоть
/// один файл действительно сконвертирован.
fn run_summary(
    stopped: bool,
    converted: usize,
    skipped: usize,
    failed: usize,
    verify: bool,
) -> String {
    let verified = if verify && converted > 0 {
        t("ui.ripping.verified")
    } else {
        ""
    };
    if stopped {
        metamus_i18n::fill(
            t("ui.ripping.stopped-done-converted-verified-skipped-skipped"),
            &[
                ("converted", &(converted)),
                ("verified", &(verified)),
                ("skipped", &(skipped)),
                ("failed", &(failed)),
            ],
        )
    } else {
        metamus_i18n::fill(
            t("ui.ripping.done-converted-verified-skipped-skipped-errors"),
            &[
                ("converted", &(converted)),
                ("verified", &(verified)),
                ("skipped", &(skipped)),
                ("failed", &(failed)),
            ],
        )
    }
}

impl RippingPanel {
    pub fn new(model: Entity<Library>, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();

        // Наличие ffmpeg проверяем в фоне: запуск процесса не должен
        // задерживать открытие окна.
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async { find_ffmpeg() })
                .await;
            this.update(cx, |this, cx| {
                this.ffmpeg = match found {
                    Some(path) => Ffmpeg::Ready(path),
                    None => Ffmpeg::Missing,
                };
                cx.notify();
            })
            .ok();
        })
        .detach();

        let config = load_config();
        let custom_folder = config.custom_folder.clone();
        let destination = resolved_destination(&config);

        Self {
            model,
            format: TargetFormat::default(),
            destination,
            custom_folder,
            choosing_folder: false,
            mp3_bitrate: DEFAULT_MP3_BITRATE,
            aac_quality: DEFAULT_AAC_QUALITY,
            flac_compression: DEFAULT_FLAC_COMPRESSION,
            sample_rate: SampleRate::default(),
            keep_metadata: true,
            ffmpeg: Ffmpeg::Checking,
            running: false,
            run_note: None,
            progress: None,
            last_status: None,
            last_error: None,
            stop: None,
        }
    }

    fn ffmpeg_path(&self) -> Option<&Path> {
        match &self.ffmpeg {
            Ffmpeg::Ready(path) => Some(path),
            Ffmpeg::Checking | Ffmpeg::Missing => None,
        }
    }

    /// Запустить конвертацию выделенных треков: N потоков (из настроек), общий
    /// прогресс по числу готовых файлов.
    fn start_conversion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.running || self.choosing_folder {
            return;
        }
        if self.destination == Destination::Custom && self.custom_folder.is_none() {
            return;
        }
        let Some(ffmpeg) = self.ffmpeg_path().map(Path::to_path_buf) else {
            return;
        };

        let sources = self.selected_sources(cx);
        if sources.is_empty() {
            return;
        }

        let total = sources.len();
        let threads = settings::conversion_threads();
        let options = ConversionOptions {
            format: self.format,
            destination: self.destination,
            keep_metadata: self.keep_metadata,
            flac_compression: self.flac_compression,
            mp3_bitrate: self.mp3_bitrate,
            aac_quality: self.aac_quality,
            sample_rate: self.sample_rate,
            verify: settings::verify_after_conversion(),
        };
        let custom_folder = self.custom_folder.clone();
        let stop = self.begin_run("ui.ripping.converting", total, cx);

        cx.spawn_in(window, async move |this, cx| {
            let stats = Arc::new(Mutex::new(RunStats::default()));
            let mut workers = Vec::new();
            let chunks = split_sources(sources, threads);
            let worker_count = chunks.len();
            for chunk in chunks {
                let ffmpeg = ffmpeg.clone();
                let custom_folder = custom_folder.clone();
                let stop = stop.clone();
                let stats = stats.clone();
                workers.push(cx.background_executor().spawn(async move {
                    convert_worker(
                        &ffmpeg,
                        &chunk,
                        options,
                        custom_folder.as_deref(),
                        &stop,
                        &stats,
                    );
                    lock_stats(&stats).finished_workers += 1;
                }));
            }

            // Пока потоки работают, показываем, сколько файлов уже готово.
            // Счётчик только растёт, поэтому прогресс не прыгает назад.
            let mut last_processed = usize::MAX;
            loop {
                let (processed, finished) = {
                    let stats = lock_stats(&stats);
                    (stats.processed, stats.finished_workers)
                };
                if processed != last_processed {
                    last_processed = processed;
                    this.update_in(cx, |this, _, cx| this.set_progress(processed, total, cx))
                        .ok();
                }
                if finished >= worker_count {
                    break;
                }
                cx.background_executor().timer(PROGRESS_POLL_INTERVAL).await;
            }

            for worker in workers {
                worker.await;
            }

            let (converted, skipped, failed, stopped, first_error) = {
                let stats = lock_stats(&stats);
                (
                    stats.converted,
                    stats.skipped,
                    stats.failed,
                    stats.stopped,
                    stats.first_error.clone(),
                )
            };
            let summary = run_summary(stopped, converted, skipped, failed, options.verify);
            this.update_in(cx, |this, window, cx| {
                this.finish_run(summary, first_error, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Отправить выделенные треки в Apple Music: AAC выбранного битрейта во временную папку,
    /// импорт в Music, удаление временных файлов только после успешного импорта.
    fn start_music(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.running || self.choosing_folder {
            return;
        }
        let Some(ffmpeg) = self.ffmpeg_path().map(Path::to_path_buf) else {
            return;
        };
        let sources = self.selected_sources(cx);
        if sources.is_empty() {
            return;
        }

        let total = sources.len();
        let options = ConversionOptions {
            format: TargetFormat::Aac,
            destination: Destination::Custom,
            keep_metadata: true,
            flac_compression: DEFAULT_FLAC_COMPRESSION,
            mp3_bitrate: DEFAULT_MP3_BITRATE,
            aac_quality: self.aac_quality,
            sample_rate: SampleRate::Source,
            verify: settings::verify_after_conversion(),
        };
        let stop = self.begin_run("ui.ripping.preparing-for-music", total, cx);

        cx.spawn_in(window, async move |this, cx| {
            if let Err(error) = cx
                .background_executor()
                .spawn(async { music_available() })
                .await
            {
                this.update_in(cx, |this, window, cx| {
                    this.finish_run(
                        t("ui.ripping.music-is-unavailable").to_string(),
                        Some(error),
                        window,
                        cx,
                    );
                })
                .ok();
                return;
            }

            let temp = music_temp_dir();
            if let Err(error) = fs::create_dir_all(&temp) {
                let message = metamus_i18n::fill(
                    t("ui.ripping.could-not-create-the-temporary-folder"),
                    &[("0", &(temp.display())), ("error", &(error))],
                );
                this.update_in(cx, |this, window, cx| {
                    this.finish_run(
                        t("ui.ripping.could-not-prepare-music").to_string(),
                        Some(message),
                        window,
                        cx,
                    );
                })
                .ok();
                return;
            }

            let mut converted_paths = Vec::new();
            let mut skipped = 0usize;
            let mut failed = 0usize;
            let mut stopped = false;
            let mut first_error: Option<String> = None;

            for (index, source) in sources.into_iter().enumerate() {
                if stop.load(Ordering::Relaxed) {
                    stopped = true;
                    break;
                }
                this.update_in(cx, |this, _, cx| {
                    this.progress = Some((index + 1, total));
                    this.model.update(cx, |model, cx| {
                        model.set_process(Some(crate::model::ProcessStatus {
                            label: crate::model::Message::key(
                                this.run_note.unwrap_or("ui.ripping.converting"),
                            ),
                            current: index + 1,
                            total,
                        }));
                        cx.notify();
                    });
                    cx.notify();
                })
                .ok();

                let file_dir = temp.join(format!("{:03}", index + 1));
                let target =
                    Destination::Custom.target_path(&source, TargetFormat::Aac, Some(&file_dir));
                let ffmpeg = ffmpeg.clone();
                let stop_convert = stop.clone();
                let outcome = cx
                    .background_executor()
                    .spawn(async move {
                        convert_one_with_stop(
                            &ffmpeg,
                            &source,
                            options,
                            Some(&file_dir),
                            Some(&stop_convert),
                        )
                    })
                    .await;

                match outcome {
                    Outcome::Converted => {
                        if let Some(target) = target {
                            converted_paths.push(target);
                        }
                    }
                    Outcome::Stopped => {
                        stopped = true;
                        break;
                    }
                    Outcome::Skipped => skipped += 1,
                    Outcome::Failed(error) => {
                        failed += 1;
                        if first_error.is_none() {
                            first_error = Some(error);
                        }
                    }
                }
            }

            if stopped {
                let summary = if converted_paths.is_empty() {
                    let _ = fs::remove_dir_all(&temp);
                    t("ui.ripping.stopped-nothing-was-sent-to-music").to_string()
                } else {
                    metamus_i18n::fill(
                        t("ui.ripping.stopped-nothing-was-sent-to-music-2"),
                        &[("0", &(temp.display()))],
                    )
                };
                let error = converted_paths
                    .is_empty()
                    .then_some(first_error)
                    .flatten()
                    .or_else(|| {
                        (!converted_paths.is_empty()).then(|| {
                            metamus_i18n::fill(
                                t("ui.ripping.temporary-files-kept"),
                                &[("0", &(temp.display()))],
                            )
                        })
                    });
                this.update_in(cx, |this, window, cx| {
                    this.finish_run(summary, error, window, cx);
                })
                .ok();
                return;
            }

            if converted_paths.is_empty() {
                let _ = fs::remove_dir_all(&temp);
                let summary = t("ui.ripping.nothing-to-send-to-music").to_string();
                let error = first_error.or_else(|| {
                    Some(if failed > 0 {
                        t("ui.ripping.could-not-convert-the-files").to_string()
                    } else {
                        t("ui.ripping.files-not-found").to_string()
                    })
                });
                this.update_in(cx, |this, window, cx| {
                    this.finish_run(summary, error, window, cx);
                })
                .ok();
                return;
            }

            let import_total = converted_paths.len();
            this.update_in(cx, |this, _, cx| {
                this.run_note = Some("ui.ripping.importing-into-music");
                this.progress = Some((1, import_total));
                cx.notify();
            })
            .ok();

            let mut imported = 0usize;
            let mut import_stopped = false;
            let mut import_error: Option<String> = None;
            for (index, path) in converted_paths.iter().enumerate() {
                if stop.load(Ordering::Relaxed) {
                    import_stopped = true;
                    break;
                }
                this.update_in(cx, |this, _, cx| {
                    this.progress = Some((index + 1, import_total));
                    cx.notify();
                })
                .ok();

                let path = path.clone();
                match cx
                    .background_executor()
                    .spawn(async move { add_to_music(&path) })
                    .await
                {
                    Ok(()) => imported += 1,
                    Err(error) => {
                        import_error = Some(error);
                        break;
                    }
                }
            }

            let complete = !import_stopped
                && import_error.is_none()
                && imported == import_total
                && failed == 0
                && skipped == 0;

            if complete {
                let remove_error = fs::remove_dir_all(&temp).err().map(|error| {
                    metamus_i18n::fill(
                        t("ui.ripping.could-not-remove-the-temporary-folder"),
                        &[("0", &(temp.display())), ("error", &(error))],
                    )
                });
                this.update_in(cx, |this, window, cx| {
                    this.finish_run(
                        metamus_i18n::fill(
                            t("ui.ripping.in-music-imported"),
                            &[("imported", &(imported))],
                        ),
                        remove_error,
                        window,
                        cx,
                    );
                })
                .ok();
            } else {
                let summary = if import_stopped {
                    metamus_i18n::fill(
                        t("ui.ripping.stopped-in-music-imported-temporary-files"),
                        &[("imported", &(imported)), ("1", &(temp.display()))],
                    )
                } else if import_error.is_some() {
                    metamus_i18n::fill(
                        t("ui.ripping.in-music-imported-imported-temporary-files"),
                        &[("imported", &(imported)), ("1", &(temp.display()))],
                    )
                } else {
                    metamus_i18n::fill(
                        t("ui.ripping.in-music-imported-imported-conversion-errors"),
                        &[
                            ("imported", &(imported)),
                            ("failed", &(failed)),
                            ("2", &(temp.display())),
                        ],
                    )
                };
                let error = import_error
                    .map(|error| {
                        metamus_i18n::fill(
                            t("ui.ripping.error-files-kept"),
                            &[("error", &(error)), ("1", &(temp.display()))],
                        )
                    })
                    .or(first_error)
                    .or_else(|| {
                        Some(metamus_i18n::fill(
                            t("ui.ripping.temporary-files-kept"),
                            &[("0", &(temp.display()))],
                        ))
                    });
                this.update_in(cx, |this, window, cx| {
                    this.finish_run(summary, error, window, cx);
                })
                .ok();
            }
        })
        .detach();
    }

    /// Выбрать папку системным диалогом и запомнить её в конфиге.
    fn choose_custom_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.choosing_folder || self.running {
            return;
        }
        self.choosing_folder = true;
        self.last_error = None;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async { choose_folder() })
                .await;
            this.update_in(cx, |this, _, cx| {
                this.choosing_folder = false;
                match result {
                    Ok(Some(folder)) => {
                        this.custom_folder = Some(folder);
                        this.destination = Destination::Custom;
                        this.clear_result();
                        if let Err(error) =
                            save_config(this.destination, this.custom_folder.as_deref())
                        {
                            this.last_error = Some(metamus_i18n::fill(
                                t("ui.ripping.could-not-save-settings-error"),
                                &[("error", &(error))],
                            ));
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        this.last_status = None;
                        this.last_error = Some(error);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn selected_sources(&self, cx: &mut Context<Self>) -> Vec<PathBuf> {
        self.model
            .read(cx)
            .selected_tracks()
            .filter_map(|track| track.file.as_ref())
            .map(|file| PathBuf::from(&file.path))
            .collect()
    }

    fn begin_run(
        &mut self,
        note: &'static str,
        total: usize,
        cx: &mut Context<Self>,
    ) -> Arc<AtomicBool> {
        self.running = true;
        self.run_note = Some(note);
        self.progress = Some((0, total));
        self.model.update(cx, |model, cx| {
            model.set_process(Some(crate::model::ProcessStatus {
                label: crate::model::Message::key(note),
                current: 0,
                total,
            }));
            cx.notify();
        });
        self.last_status = None;
        self.last_error = None;
        let stop = Arc::new(AtomicBool::new(false));
        self.stop = Some(stop.clone());
        cx.notify();
        stop
    }

    /// Общий прогресс: сколько файлов готово и сколько всего. Пишется и в
    /// панель, и в строку состояния.
    fn set_progress(&mut self, current: usize, total: usize, cx: &mut Context<Self>) {
        self.progress = Some((current, total));
        let label = crate::model::Message::key(self.run_note.unwrap_or("ui.ripping.converting"));
        self.model.update(cx, |model, cx| {
            model.set_process(Some(crate::model::ProcessStatus {
                label,
                current,
                total,
            }));
            cx.notify();
        });
        cx.notify();
    }

    fn finish_run(
        &mut self,
        summary: String,
        error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.running = false;
        self.run_note = None;
        self.progress = None;
        self.stop = None;
        self.model.update(cx, |model, cx| {
            model.set_process(None);
            cx.notify();
        });
        self.last_status = Some(summary.clone());
        self.last_error = error;
        window.push_notification(summary, cx);
        cx.notify();
    }

    /// Попросить остановиться после текущего файла.
    fn stop_conversion(&mut self, cx: &mut Context<Self>) {
        if let Some(stop) = &self.stop {
            stop.store(true, Ordering::Relaxed);
        }
        cx.notify();
    }

    /// Любая смена опций делает старый итог неактуальным.
    fn clear_result(&mut self) {
        self.last_status = None;
        self.last_error = None;
    }
}

impl Render for RippingPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let selected = self.model.read(cx).selected_tracks().count();
        let files_word = match metamus_i18n::plural_index(selected) {
            0 => t("common.file-2"),
            1 => t("common.files-2"),
            _ => t("common.files"),
        };
        let selected_paths: Vec<PathBuf> = self
            .model
            .read(cx)
            .selected_tracks()
            .filter_map(|track| track.file.as_ref())
            .map(|file| PathBuf::from(&file.path))
            .collect();
        let mut parents: Vec<PathBuf> = selected_paths
            .iter()
            .filter_map(|path| path.parent())
            .map(Path::to_path_buf)
            .collect();
        parents.sort();
        parents.dedup();
        let parent_names: Vec<String> = parents
            .iter()
            .map(|parent| {
                parent
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| parent.display().to_string())
            })
            .collect();

        let ffmpeg_ready = self.ffmpeg_path().is_some();
        let running = self.running;
        let choosing_folder = self.choosing_folder;
        let destination = self.destination;
        let custom_folder = self.custom_folder.clone();
        let can_convert = ffmpeg_ready
            && selected > 0
            && !running
            && !choosing_folder
            && !(destination == Destination::Custom && custom_folder.is_none());
        let can_music = ffmpeg_ready && selected > 0 && !running && !choosing_folder;
        let progress = self.progress;
        let progress_fraction = progress
            .map(|(current, total)| (current as f32 / total.max(1) as f32).clamp(0., 1.))
            .unwrap_or(0.);
        let format = self.format;
        let mp3_bitrate = self.mp3_bitrate;
        let aac_quality = self.aac_quality;
        let flac_compression = self.flac_compression;
        let sample_rate = self.sample_rate;
        let keep_metadata = self.keep_metadata;
        let run_note = t(self.run_note.unwrap_or("ui.ripping.converting"));
        let verify = settings::verify_after_conversion();
        let last_status = self.last_status.clone();
        let last_error = self.last_error.clone();
        let ffmpeg_missing = matches!(self.ffmpeg, Ffmpeg::Missing);
        let ffmpeg_checking = matches!(self.ffmpeg, Ffmpeg::Checking);

        let mut format_row = h_flex().w_full().gap_1().flex_wrap();
        for choice in TargetFormat::ALL {
            format_row = format_row.child(segment(
                choice.button_id(),
                choice.label(),
                format == choice,
                running,
                px(96.),
                cx,
                move |this| this.format = choice,
            ));
        }

        let mut destination_row = h_flex().w_full().gap_1().flex_wrap();
        for choice in Destination::ALL {
            destination_row = destination_row.child(segment(
                choice.button_id(),
                choice.label(),
                destination == choice,
                running,
                px(120.),
                cx,
                move |this| {
                    this.destination = choice;
                    if let Err(error) = save_config(this.destination, this.custom_folder.as_deref())
                    {
                        this.last_error = Some(metamus_i18n::fill(
                            t("ui.ripping.could-not-save-settings-error"),
                            &[("error", &(error))],
                        ));
                    }
                },
            ));
        }

        let destination_line = destination_summary(
            selected,
            files_word,
            destination,
            format.extension(),
            &parent_names,
            custom_folder.as_deref(),
        );

        let mut quality_section = section(PanelSection::Quality.title(), &theme);
        match format {
            TargetFormat::Flac => {
                let mut row = h_flex().w_full().gap_1().flex_wrap();
                for level in FLAC_COMPRESSION_LEVELS {
                    row = row.child(flac_segment(level, flac_compression == level, running, cx));
                }
                quality_section = quality_section.child(option_row(
                    t("ui.ripping.flac-compression"),
                    row,
                    &theme,
                ));
            }
            TargetFormat::Aac => {
                let mut row = h_flex().w_full().gap_1().flex_wrap();
                for quality in AAC_QUALITIES {
                    row = row.child(aac_quality_segment(
                        quality,
                        aac_quality == quality,
                        running,
                        cx,
                    ));
                }
                // Заголовок секции уже говорит «Качество»: второй такой
                // подписи не нужно, а True VBR назван в примечании.
                quality_section = quality_section.child(row).child(
                    div()
                        .w_full()
                        .whitespace_normal()
                        .text_size(px(10.5))
                        .text_color(theme.muted_foreground)
                        .child(aac_quality_note(aac_quality, verify)),
                );
            }
            TargetFormat::Mp3 => {
                let mut row = h_flex().w_full().gap_1().flex_wrap();
                for rate in BITRATES {
                    row = row.child(segment(
                        bitrate_button_id(rate),
                        rate.to_string(),
                        mp3_bitrate == rate,
                        running,
                        px(44.),
                        cx,
                        move |this| this.mp3_bitrate = rate,
                    ));
                }
                quality_section =
                    quality_section.child(option_row(t("ui.ripping.bitrate-kbps"), row, &theme));
            }
            TargetFormat::Alac => {
                let note = h_flex().h(px(28.)).items_center().child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.muted_foreground)
                        .child(t("ui.ripping.lossless-not-configurable")),
                );
                quality_section =
                    quality_section.child(option_row(t("ui.ripping.compression"), note, &theme));
            }
        }

        let mut sample_row = h_flex().w_full().gap_1().flex_wrap();
        for choice in SampleRate::ALL {
            sample_row = sample_row.child(segment(
                choice.button_id(),
                choice.label(),
                sample_rate == choice,
                running,
                px(96.),
                cx,
                move |this| this.sample_rate = choice,
            ));
        }
        quality_section =
            quality_section.child(option_row(t("common.sample-rate"), sample_row, &theme));

        let metadata_switch = Switch::new("rip-keep-metadata")
            .checked(keep_metadata)
            .disabled(running)
            .on_click(cx.listener(|this, checked, _, cx| {
                this.keep_metadata = *checked;
                this.clear_result();
                cx.notify();
            }));

        let metadata_section = section(PanelSection::Metadata.title(), &theme).child(
            h_flex()
                .w_full()
                .items_center()
                .gap_4()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme.foreground)
                                .child(t("ui.ripping.copy-tags-and-cover")),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(theme.muted_foreground)
                                .child(t("ui.ripping.metadata-and-embedded-cover-from-the")),
                        ),
                )
                .child(metadata_switch),
        );

        let mut destination_section = section(PanelSection::Destination.title(), &theme)
            .child(destination_row)
            .child(
                div()
                    .w_full()
                    .whitespace_normal()
                    .text_size(px(10.5))
                    .text_color(theme.muted_foreground)
                    .child(destination_line),
            );
        if destination == Destination::Custom {
            let choose_label = if choosing_folder {
                t("common.choosing-a-folder")
            } else {
                t("ui.ripping.choose-folder")
            };
            let choose = secondary_button(
                "rip-choose-folder",
                choose_label,
                !running && !choosing_folder,
                cx.listener(|this, _, window, cx| {
                    this.choose_custom_folder(window, cx);
                }),
                cx,
            )
            .w_full();
            destination_section = destination_section.child(choose);
        }

        let music_section = section(PanelSection::Music.title(), &theme)
            .child(
                div()
                    .w_full()
                    .whitespace_normal()
                    .text_size(px(10.5))
                    .text_color(theme.muted_foreground)
                    .child(music_description(aac_quality)),
            )
            .child(
                secondary_button(
                    "rip-music",
                    t("ui.ripping.send-to-apple-music"),
                    can_music,
                    cx.listener(move |this, _, window, cx| {
                        this.start_music(window, cx);
                    }),
                    cx,
                )
                .w_full(),
            );

        let sections = v_flex()
            .w_full()
            .gap(theme::SECTION_GAP)
            .child(section(PanelSection::Format.title(), &theme).child(format_row))
            .child(destination_section)
            .child(quality_section)
            .child(metadata_section)
            .child(music_section);

        let hint = footer_hint(
            choosing_folder,
            ffmpeg_missing,
            ffmpeg_checking,
            destination == Destination::Custom && custom_folder.is_none(),
            selected,
        );

        let mut footer_status = v_flex().flex_1().min_w_0().gap_1();
        if running {
            let progress_label = progress
                .map(|(current, total)| {
                    metamus_i18n::fill(
                        t("ui.ripping.run-note-current-of-total"),
                        &[
                            ("run_note", &(run_note)),
                            ("current", &(current)),
                            ("total", &(total)),
                        ],
                    )
                })
                .unwrap_or_else(|| format!("{run_note}…"));
            footer_status = footer_status.child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.muted_foreground)
                    .child(progress_label),
            );
        }
        if let Some(status) = last_status {
            footer_status = footer_status.child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.muted_foreground)
                    .child(status),
            );
        }
        if let Some(error) = last_error {
            footer_status = footer_status.child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.danger)
                    .child(error),
            );
        }
        if let Some(hint) = hint {
            footer_status = footer_status.child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.muted_foreground)
                    .child(hint),
            );
        }

        let action = if running {
            ghost_button(
                "rip-stop",
                t("ui.ripping.stop"),
                true,
                cx.listener(|this, _, _, cx| {
                    this.stop_conversion(cx);
                }),
                cx,
            )
            .text_color(theme.danger)
        } else {
            primary_button(
                "rip-convert",
                t("ui.ripping.convert"),
                can_convert,
                cx.listener(move |this, _, window, cx| {
                    this.start_conversion(window, cx);
                }),
                cx,
            )
        };

        let footer_row = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(theme::SECTION_GAP)
            .child(footer_status)
            .child(action);

        let mut footer = v_flex().w_full().gap(theme::SECTION_GAP).child(footer_row);
        if running {
            footer = footer.child(
                div()
                    .h(px(3.))
                    .w_full()
                    .rounded_full()
                    .bg(theme.foreground.opacity(0.14))
                    .child(
                        div()
                            .h_full()
                            .w(relative(progress_fraction))
                            .rounded_full()
                            .bg(theme.blue),
                    ),
            );
        }

        v_flex()
            .size_full()
            .bg(theme.background)
            .child(
                v_flex()
                    .id("ripping-options")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .px(theme::PANEL_PADDING)
                    .pt(theme::PANEL_PADDING)
                    .pb(theme::SECTION_GAP)
                    .overflow_y_scroll()
                    .child(sections),
            )
            .child(
                v_flex()
                    .w_full()
                    .border_t_1()
                    .border_color(theme.border)
                    .px(theme::PANEL_PADDING)
                    .py(theme::PANEL_PADDING)
                    .child(footer),
            )
    }
}

/// Подсказка в футере: почему конвертация сейчас недоступна. Первое
/// подходящее состояние важнее следующего, чтобы не показывать две причины.
fn footer_hint(
    choosing_folder: bool,
    ffmpeg_missing: bool,
    ffmpeg_checking: bool,
    needs_folder: bool,
    selected: usize,
) -> Option<&'static str> {
    if choosing_folder {
        Some(t("ui.ripping.choosing-a-folder"))
    } else if ffmpeg_missing {
        Some(t("ui.ripping.ffmpeg-is-required"))
    } else if ffmpeg_checking {
        Some(t("ui.ripping.checking-ffmpeg"))
    } else if needs_folder {
        Some(t("ui.ripping.choose-a-folder"))
    } else if selected == 0 {
        Some(t("ui.ripping.select-tracks"))
    } else {
        None
    }
}

/// Секция страницы: заголовок и строки под ним, без подложки, рамки и
/// боковых отступов — левый край задаёт padding панели (16).
fn section(title: &'static str, theme: &Theme) -> Div {
    v_flex()
        .w_full()
        .gap_2()
        .child(section_heading(title, theme))
}

/// Строка «подпись — сегментный контрол» внутри секции качества.
fn option_row(label: &'static str, control: impl IntoElement, theme: &Theme) -> Div {
    h_flex()
        .w_full()
        .items_center()
        .gap_2()
        .min_h(px(28.))
        .child(
            div()
                .w(theme::LABEL_WIDTH)
                .flex_none()
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.muted_foreground)
                .child(label),
        )
        .child(div().flex_1().min_w_0().child(control))
}

/// Ячейка сегмент-контрола: базовая ширина провоцирует перенос на узкой панели.
fn segment(
    id: &'static str,
    label: impl Into<SharedString>,
    active: bool,
    disabled: bool,
    basis: Pixels,
    cx: &mut Context<RippingPanel>,
    on_click: impl Fn(&mut RippingPanel) + 'static,
) -> Div {
    let chip = chip(
        id,
        label,
        active,
        cx.listener(move |this, _, _, cx| {
            this.clear_result();
            on_click(this);
            cx.notify();
        }),
        cx,
    )
    .disabled(disabled)
    .w_full();

    div()
        .flex_grow()
        .flex_basis(basis)
        .flex_shrink_0()
        .min_w_0()
        .child(chip)
}

/// FLAC-чип с пояснением уровня.
fn flac_segment(level: u8, active: bool, disabled: bool, cx: &mut Context<RippingPanel>) -> Div {
    let chip = chip(
        flac_button_id(level),
        flac_level_label(level),
        active,
        cx.listener(move |this, _, _, cx| {
            this.flac_compression = level;
            this.clear_result();
            cx.notify();
        }),
        cx,
    )
    .disabled(disabled)
    .w_full()
    .tooltip(flac_level_tooltip(level));

    div()
        .flex_grow()
        .flex_basis(px(68.))
        .flex_shrink_0()
        .min_w_0()
        .child(chip)
}

fn bitrate_button_id(rate: u16) -> &'static str {
    match rate {
        320 => "rip-bitrate-320",
        256 => "rip-bitrate-256",
        192 => "rip-bitrate-192",
        128 => "rip-bitrate-128",
        _ => "rip-bitrate-other",
    }
}

/// Чип качества AAC с пояснением режима.
fn aac_quality_segment(
    quality: u8,
    active: bool,
    disabled: bool,
    cx: &mut Context<RippingPanel>,
) -> Div {
    let chip = chip(
        aac_quality_button_id(quality),
        aac_quality_label(quality),
        active,
        cx.listener(move |this, _, _, cx| {
            this.aac_quality = quality;
            this.clear_result();
            cx.notify();
        }),
        cx,
    )
    .disabled(disabled)
    .w_full()
    .tooltip(aac_quality_tooltip(quality));

    div()
        .flex_grow()
        .flex_basis(px(76.))
        .flex_shrink_0()
        .min_w_0()
        .child(chip)
}

fn aac_quality_button_id(quality: u8) -> &'static str {
    match quality {
        127 => "rip-aac-quality-127",
        109 => "rip-aac-quality-109",
        91 => "rip-aac-quality-91",
        _ => "rip-aac-quality-other",
    }
}

fn aac_quality_label(quality: u8) -> &'static str {
    match quality {
        127 => t("ui.ripping.maximum"),
        109 => t("ui.ripping.high"),
        91 => t("ui.ripping.medium"),
        _ => t("ui.ripping.quality-2"),
    }
}

fn aac_quality_tooltip(quality: u8) -> &'static str {
    match quality {
        127 => t("ui.ripping.true-vbr-127-best-quality-larger"),
        109 => t("ui.ripping.true-vbr-109-smaller-file"),
        91 => t("ui.ripping.true-vbr-91-much-smaller"),
        _ => t("ui.ripping.apple-true-vbr-quality"),
    }
}

fn flac_button_id(level: u8) -> &'static str {
    match level {
        0 => "rip-flac-0",
        5 => "rip-flac-5",
        8 => "rip-flac-8",
        _ => "rip-flac-other",
    }
}

fn flac_level_label(level: u8) -> &'static str {
    match level {
        0 => t("ui.ripping.fast"),
        5 => t("ui.ripping.balanced"),
        8 => t("ui.ripping.maximum"),
        _ => t("ui.ripping.level"),
    }
}

fn flac_level_tooltip(level: u8) -> &'static str {
    match level {
        0 => t("ui.ripping.0-faster-and-larger"),
        5 => t("ui.ripping.5-balanced-speed-and-size"),
        8 => t("ui.ripping.8-slower-and-smaller"),
        _ => t("ui.ripping.flac-compression-level"),
    }
}

/// Описание Apple Music: качество берётся из выбранного AAC, не хардкодится.
fn music_description(aac_quality: u8) -> String {
    metamus_i18n::fill(
        t("ui.ripping.convert-to-aac-apple-true-vbr"),
        &[("aac_quality", &(aac_quality))],
    )
}

/// Пояснение под выбором качества: тот же кодек, что у Apple Music, и честно
/// про проверку — включена она сейчас в настройках или нет.
fn aac_quality_note(aac_quality: u8, verify: bool) -> String {
    let check = if verify {
        t("ui.ripping.the-finished-file-is-fully-decoded")
    } else {
        t("ui.ripping.post-conversion-verification-is-off-in")
    };
    metamus_i18n::fill(
        t("ui.ripping.apple-audiotoolbox-true-vbr-aac-quality"),
        &[("aac_quality", &(aac_quality)), ("check", &(check))],
    )
}

/// Строка назначения: сколько файлов, куда и с каким расширением.
fn destination_summary(
    count: usize,
    files_word: &str,
    destination: Destination,
    extension: &str,
    parent_names: &[String],
    custom_folder: Option<&Path>,
) -> String {
    match destination {
        Destination::Source => metamus_i18n::fill(
            t("ui.ripping.count-files-word-to-next-to"),
            &[
                ("count", &(count)),
                ("files_word", &(files_word)),
                ("extension", &(extension)),
            ],
        ),
        Destination::Converted if parent_names.len() == 1 => metamus_i18n::fill(
            t("ui.ripping.count-files-word-to-converted-extension"),
            &[
                ("count", &(count)),
                ("files_word", &(files_word)),
                ("2", &(parent_names[0])),
                ("extension", &(extension)),
            ],
        ),
        Destination::Converted if parent_names.is_empty() => metamus_i18n::fill(
            t("ui.ripping.count-files-word-to-converted-extension-2"),
            &[
                ("count", &(count)),
                ("files_word", &(files_word)),
                ("extension", &(extension)),
            ],
        ),
        Destination::Converted => metamus_i18n::fill(
            t("ui.ripping.count-files-word-to-converted-in"),
            &[
                ("count", &(count)),
                ("files_word", &(files_word)),
                ("2", &(parent_names.len())),
                ("3", &(folders_word(parent_names.len()))),
                ("extension", &(extension)),
            ],
        ),
        Destination::Custom => {
            match custom_folder.filter(|folder| !folder.as_os_str().is_empty()) {
                Some(folder) => format!(
                    "{count} {files_word} → {} · *.{extension}",
                    folder.display()
                ),
                None => metamus_i18n::fill(
                    t("ui.ripping.count-files-word-to-no-folder"),
                    &[
                        ("count", &(count)),
                        ("files_word", &(files_word)),
                        ("extension", &(extension)),
                    ],
                ),
            }
        }
    }
}

/// «в 2 папках», «в 21 папке».
fn folders_word(count: usize) -> &'static str {
    match metamus_i18n::plural_index(count) {
        0 => t("ui.ripping.folder"),
        _ => t("ui.ripping.folders"),
    }
}

/// Путь конфига: `~/.config/metamus/ripping.conf`.
fn config_path() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(CONFIG_RELATIVE_PATH))
}

fn load_config() -> RippingConfig {
    config_path()
        .map(|path| load_config_from(&path))
        .unwrap_or_default()
}

fn load_config_from(path: &Path) -> RippingConfig {
    fs::read_to_string(path)
        .map(|text| parse_config(&text))
        .unwrap_or_default()
}

fn parse_config(text: &str) -> RippingConfig {
    let mut config = RippingConfig::default();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "destination" => {
                config.destination = match value.trim() {
                    "source" => Some(Destination::Source),
                    "converted" => Some(Destination::Converted),
                    "custom" => Some(Destination::Custom),
                    _ => config.destination,
                };
            }
            "custom_folder" => {
                let value = value.trim();
                config.custom_folder = if value.is_empty() {
                    None
                } else {
                    Some(PathBuf::from(value))
                };
            }
            _ => {}
        }
    }
    config
}

fn render_config(destination: Destination, custom_folder: Option<&Path>) -> String {
    let destination = match destination {
        Destination::Source => "source",
        Destination::Converted => "converted",
        Destination::Custom => "custom",
    };
    let mut text = format!("destination={destination}\n");
    if let Some(folder) = custom_folder.filter(|folder| !folder.as_os_str().is_empty()) {
        text.push_str("custom_folder=");
        text.push_str(&folder.to_string_lossy());
        text.push('\n');
    }
    text
}

fn save_config(destination: Destination, custom_folder: Option<&Path>) -> io::Result<()> {
    let Some(path) = config_path() else {
        return Ok(());
    };
    save_config_to(&path, destination, custom_folder)
}

fn save_config_to(
    path: &Path,
    destination: Destination,
    custom_folder: Option<&Path>,
) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, render_config(destination, custom_folder))
}

fn resolved_destination(config: &RippingConfig) -> Destination {
    match config.destination {
        Some(Destination::Custom) if config.custom_folder.is_none() => Destination::Source,
        Some(destination) => destination,
        None => Destination::default(),
    }
}

/// Системный диалог выбора папки через `osascript`.
fn choose_folder() -> Result<Option<PathBuf>, String> {
    choose_folder_with_prompt(t("ui.ripping.choose-a-folder-for-conversion"))
}

/// Строка для AppleScript: обратный слэш и кавычки экранируются, иначе
/// перевод с `"` ломает скрипт.
fn applescript_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Системный выбор папки с произвольной подсказкой: тем же диалогом
/// пользуется «Открыть папку…» из таблицы.
pub(crate) fn choose_folder_with_prompt(prompt: &str) -> Result<Option<PathBuf>, String> {
    let script = format!(
        "POSIX path of (choose folder with prompt \"{}\")",
        applescript_string(prompt)
    );
    let output = Command::new("osascript")
        .arg("-e")
        .arg(script)
        .output()
        .map_err(|error| {
            metamus_i18n::fill(
                t("ui.ripping.could-not-open-the-folder-picker"),
                &[("error", &(error))],
            )
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.contains("User canceled") || stderr.contains("-128") {
            return Ok(None);
        }
        return Err(metamus_i18n::fill(
            t("ui.ripping.folder-selection-failed"),
            &[("0", &(last_error_line(&output.stderr)))],
        ));
    }

    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if text.is_empty() {
        return Err(t("ui.ripping.osascript-returned-no-folder").to_string());
    }
    let trimmed = text.trim_end_matches('/');
    let folder = if trimmed.is_empty() {
        PathBuf::from("/")
    } else {
        PathBuf::from(trimmed)
    };
    Ok(Some(folder))
}

fn music_temp_dir() -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "{MUSIC_TEMP_PREFIX}-{}-{stamp}",
        std::process::id()
    ))
}

/// Проверить, что Music отвечает на AppleScript (и заодно запустить его).
fn music_available() -> Result<(), String> {
    let output = Command::new("osascript")
        .arg("-e")
        .arg("tell application \"Music\" to get name")
        .output()
        .map_err(|error| {
            metamus_i18n::fill(
                t("ui.ripping.osascript-failed-to-start-error"),
                &[("error", &(error))],
            )
        })?;
    if output.status.success() {
        Ok(())
    } else {
        Err(metamus_i18n::fill(
            t("ui.ripping.music-is-unavailable-2"),
            &[("0", &(last_error_line(&output.stderr)))],
        ))
    }
}

fn applescript_escape(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

fn music_add_script(path: &Path) -> String {
    format!(
        "tell application \"Music\" to add (POSIX file \"{}\")",
        applescript_escape(&path.to_string_lossy())
    )
}

/// Добавить файл в Music и дождаться ответа AppleScript.
fn add_to_music(path: &Path) -> Result<(), String> {
    let output = Command::new("osascript")
        .arg("-e")
        .arg(music_add_script(path))
        .output()
        .map_err(|error| {
            metamus_i18n::fill(
                t("ui.ripping.osascript-failed-to-start-error"),
                &[("error", &(error))],
            )
        })?;
    if output.status.success() {
        Ok(())
    } else {
        Err(metamus_i18n::fill(
            t("ui.ripping.music-rejected"),
            &[
                ("0", &(path.display())),
                ("1", &(last_error_line(&output.stderr))),
            ],
        ))
    }
}

/// Найти ffmpeg: сначала PATH (обычный запуск из терминала), затем типовые
/// пути Homebrew — приложение из Finder видит урезанный PATH.
fn find_ffmpeg() -> Option<PathBuf> {
    const CANDIDATES: [&str; 3] = [
        "ffmpeg",
        "/opt/homebrew/bin/ffmpeg",
        "/usr/local/bin/ffmpeg",
    ];

    CANDIDATES.iter().find_map(|candidate| {
        let found = Command::new(candidate)
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        found.then(|| PathBuf::from(*candidate))
    })
}

/// Конвертировать один файл: временный файл рядом с целью, затем публикация
/// без перезаписи.
/// То же, но с проверкой «Остановить»: флаг прерывает и текущий файл.
fn convert_one_with_stop(
    ffmpeg: &Path,
    source: &Path,
    options: ConversionOptions,
    custom_folder: Option<&Path>,
    stop: Option<&AtomicBool>,
) -> Outcome {
    if stop.is_some_and(|stop| stop.load(Ordering::Relaxed)) {
        return Outcome::Stopped;
    }
    let Some(directory) = options.destination.directory(source, custom_folder) else {
        return Outcome::Failed(t("ui.ripping.no-folder-selected").to_string());
    };
    if options.destination != Destination::Source {
        if let Err(error) = fs::create_dir_all(&directory) {
            return Outcome::Failed(metamus_i18n::fill(
                t("ui.ripping.could-not-create-error"),
                &[("0", &(directory.display())), ("error", &(error))],
            ));
        }
    }

    // Файл с таким именем уже есть (в том числе это может быть сам исходник
    // в целевом формате) — не перезаписываем, пропускаем.
    let Some(target) = options
        .destination
        .target_path(source, options.format, custom_folder)
    else {
        return Outcome::Failed(t("ui.ripping.no-folder-selected").to_string());
    };
    if target.exists() {
        return Outcome::Skipped;
    }
    let temp = temp_path(&target);

    // Сначала пробуем перенести обложку. Если контейнер её не принял,
    // повторяем без видео-потока: теги при этом остаются.
    let attempts = if options.keep_metadata { 2 } else { 1 };
    let mut converted = false;
    let mut last_error = String::new();
    for attempt in 0..attempts {
        if attempt > 0 {
            let _ = fs::remove_file(&temp);
        }
        let outcome = run_ffmpeg(ffmpeg, source, &temp, options, attempt == 0, stop);
        // Остановили — второй попытки с обложкой без обложки уже не нужно.
        if stop.is_some_and(|stop| stop.load(Ordering::Relaxed)) {
            break;
        }
        match outcome {
            Ok(output) if output.status.success() && temp.exists() => {
                converted = true;
                break;
            }
            Ok(output) => {
                last_error = if output.status.success() {
                    metamus_i18n::fill(
                        t("ui.ripping.ffmpeg-did-not-create"),
                        &[("0", &(temp.display()))],
                    )
                } else {
                    last_error_line(&output.stderr)
                };
            }
            Err(error) => {
                let _ = fs::remove_file(&temp);
                return Outcome::Failed(metamus_i18n::fill(
                    t("ui.ripping.ffmpeg-failed-to-start-error"),
                    &[("error", &(error))],
                ));
            }
        }
    }

    if stop.is_some_and(|stop| stop.load(Ordering::Relaxed)) {
        let _ = fs::remove_file(&temp);
        return Outcome::Stopped;
    }

    if !converted {
        let _ = fs::remove_file(&temp);
        return Outcome::Failed(last_error);
    }

    if options.verify {
        let verified = verify_output(ffmpeg, source, &temp, stop);
        // Остановка во время проверки важнее её результата: не публикуем файл.
        if stop.is_some_and(|stop| stop.load(Ordering::Relaxed)) {
            let _ = fs::remove_file(&temp);
            return Outcome::Stopped;
        }
        if let Err(error) = verified {
            let _ = fs::remove_file(&temp);
            return Outcome::Failed(metamus_i18n::fill(
                t("ui.ripping.verification-failed-error"),
                &[("error", &(error))],
            ));
        }
    }

    match publish(&temp, &target) {
        Ok(true) => Outcome::Converted,
        Ok(false) => Outcome::Skipped,
        Err(error) => Outcome::Failed(error),
    }
}

/// Подпись энкодера в теге `©too`. сторонние кодировщики пишут туда свою версию и параметры,
/// ffmpeg — «Lavf<версия>»; пишем честно инструмент и настоящий режим.
/// Значение для `-metadata`: ffmpeg ждёт `ключ=значение`; без `=` он падает
/// на открытии выходного файла («No '=' character in metadata string»).
fn encoder_metadata(aac_quality: u8) -> String {
    format!("encoding_tool={}", encoder_tag(aac_quality))
}

fn encoder_tag(aac_quality: u8) -> String {
    format!(
        "metamus {}, Apple AAC (AudioToolbox), True VBR Quality {aac_quality}",
        env!("CARGO_PKG_VERSION")
    )
}

/// Проверить готовый файл до публикации: он целиком декодируется без ошибок и
/// совпадает по длительности с исходником. Так битый или обрезанный файл не
/// попадёт в библиотеку.
fn verify_output(
    ffmpeg: &Path,
    source: &Path,
    output: &Path,
    stop: Option<&AtomicBool>,
) -> Result<(), String> {
    let mut command = Command::new(ffmpeg);
    command
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(output)
        .args(["-f", "null", "-"])
        .stdin(Stdio::null());
    let decoded = run_interruptible(&mut command, stop).map_err(|error| {
        metamus_i18n::fill(
            t("ui.ripping.could-not-start-verification-error"),
            &[("error", &(error))],
        )
    })?;
    if !decoded.status.success() || !decoded.stderr.is_empty() {
        return Err(metamus_i18n::fill(
            t("ui.ripping.does-not-decode"),
            &[("0", &(last_error_line(&decoded.stderr)))],
        ));
    }

    if stop.is_some_and(|stop| stop.load(Ordering::Relaxed)) {
        return Ok(());
    }
    // ffprobe рядом с ffmpeg есть не всегда: без него сверяем только декод.
    let Some(ffprobe) = ffprobe_beside(ffmpeg) else {
        return Ok(());
    };
    let Some(expected) = probe_duration(&ffprobe, source) else {
        return Ok(());
    };
    if stop.is_some_and(|stop| stop.load(Ordering::Relaxed)) {
        return Ok(());
    }
    let Some(actual) = probe_duration(&ffprobe, output) else {
        return Ok(());
    };
    if (expected - actual).abs() > DURATION_TOLERANCE {
        return Err(metamus_i18n::fill(
            t("ui.ripping.duration-actual-s-instead-of-expected"),
            &[
                ("actual", &(format!("{actual:.1}"))),
                ("expected", &(format!("{expected:.1}"))),
            ],
        ));
    }
    Ok(())
}

/// ffprobe лежит в той же папке, что ffmpeg (Homebrew кладёт их вместе).
fn ffprobe_beside(ffmpeg: &Path) -> Option<PathBuf> {
    let candidate = ffmpeg.parent()?.join("ffprobe");
    candidate.is_file().then_some(candidate)
}

fn probe_duration(ffprobe: &Path, path: &Path) -> Option<f64> {
    let output = Command::new(ffprobe)
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout).trim().parse().ok()
}

/// Склеить номер и максимум для m4a: ffmpeg берёт из тегов только «track»,
/// а «tracktotal»/«disctotal» теряет, и Apple Music показывает «1 из 0».
fn mp4_number_args(numbers: TrackNumbers) -> Vec<String> {
    let mut arguments = Vec::new();
    if let (Some(number), Some(total)) = (numbers.track, numbers.total_tracks) {
        if total > 0 {
            arguments.push(format!("track={number}/{total}"));
        }
    }
    if let (Some(number), Some(total)) = (numbers.disc, numbers.total_discs) {
        if total > 0 {
            arguments.push(format!("disc={number}/{total}"));
        }
    }
    arguments
}

/// Собрать и выполнить команду ffmpeg. `with_cover` — переносить ли
/// встроенную обложку (видео-поток).
fn run_ffmpeg(
    ffmpeg: &Path,
    source: &Path,
    temp: &Path,
    options: ConversionOptions,
    with_cover: bool,
    stop: Option<&AtomicBool>,
) -> io::Result<Output> {
    let mut command = Command::new(ffmpeg);
    command
        .arg("-y")
        .arg("-i")
        .arg(source)
        .args(["-map", "0:a"]);

    if options.keep_metadata {
        command.args(["-map_metadata", "0"]);
        if with_cover {
            command.args(["-map", "0:v:0?"]);
            command.args(["-c:v", "copy"]);
            command.args(["-disposition:v", "attached_pic"]);
        }
    } else {
        command.args(["-map_metadata", "-1"]).arg("-vn");
    }

    command.args(options.format.codec_args(options));
    if options.format == TargetFormat::Aac {
        command
            .arg("-metadata")
            .arg(encoder_metadata(options.aac_quality));
    }
    if options.keep_metadata && options.format.uses_mp4_numbers() {
        let numbers = read_numbers(source).unwrap_or_default();
        for argument in mp4_number_args(numbers) {
            command.arg("-metadata").arg(argument);
        }
    }
    command.arg(temp);
    run_interruptible(&mut command, stop)
}

/// Запустить процесс и дождаться конца, но с отзывчивой остановкой: раз в
/// 50 мс проверяем флаг и убиваем процесс. stderr читается отдельным потоком,
/// иначе его буфер может переполниться и процесс зависнет.
fn run_interruptible(command: &mut Command, stop: Option<&AtomicBool>) -> io::Result<Output> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = command.spawn()?;
    let stderr_reader = child.stderr.take().map(|mut stderr| {
        std::thread::spawn(move || {
            let mut buffer = Vec::new();
            let _ = std::io::Read::read_to_end(&mut stderr, &mut buffer);
            buffer
        })
    });
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        }
        if stop.is_some_and(|stop| stop.load(Ordering::Relaxed)) {
            let _ = child.kill();
            break child.wait()?;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let stderr = stderr_reader
        .map(|reader| reader.join().unwrap_or_default())
        .unwrap_or_default();
    Ok(Output {
        status,
        stdout: Vec::new(),
        stderr,
    })
}

fn temp_path(target: &Path) -> PathBuf {
    // Счётчик делает имя временного файла уникальным: два потока могут
    // конвертировать разные исходники в одно и то же имя (например, song.flac
    // и song.mp3 → song.m4a). Один выиграет публикацию, второй получит
    // «пропущено» — но общий temp-файл они не затирают.
    static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let directory = target.parent().unwrap_or_else(|| Path::new(""));
    let mut name = target
        .file_stem()
        .map(|stem| stem.to_os_string())
        .unwrap_or_default();
    let extension = target
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("tmp");
    name.push(format!(
        ".metamus-{}-{sequence}.{}",
        std::process::id(),
        extension
    ));
    directory.join(name)
}

/// Опубликовать готовый temp-файл, не перезаписывая существующий.
/// `Ok(true)` — файл занял место, `Ok(false)` — цель уже была.
fn publish(temp: &Path, target: &Path) -> Result<bool, String> {
    // Жёсткая ссылка атомарно занимает имя и падает, если файл уже есть.
    // Это надёжнее проверки `exists()` + `rename`, которая оставляет гонку.
    match fs::hard_link(temp, target) {
        Ok(()) => {
            let _ = fs::remove_file(temp);
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let _ = fs::remove_file(temp);
            Ok(false)
        }
        Err(error) => {
            let _ = fs::remove_file(temp);
            Err(metamus_i18n::fill(
                t("ui.ripping.could-not-save-error"),
                &[("0", &(target.display())), ("error", &(error))],
            ))
        }
    }
}

/// Последняя непустая строка stderr ffmpeg — обычно там суть ошибки.
fn last_error_line(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let line = text
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map(str::trim)
        .unwrap_or(t("ui.ripping.ffmpeg-exited-with-an-error"));
    if line.chars().count() > ERROR_TAIL_CHARS {
        format!(
            "{}…",
            line.chars().take(ERROR_TAIL_CHARS).collect::<String>()
        )
    } else {
        line.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(format: TargetFormat) -> ConversionOptions {
        ConversionOptions {
            format,
            destination: Destination::Source,
            keep_metadata: true,
            flac_compression: 8,
            mp3_bitrate: 128,
            aac_quality: DEFAULT_AAC_QUALITY,
            sample_rate: SampleRate::Hz44100,
            verify: true,
        }
    }

    #[test]
    fn default_format_is_aac() {
        assert_eq!(TargetFormat::default(), TargetFormat::Aac);
    }

    #[test]
    fn panel_sections_use_ui_titles() {
        assert_eq!(PanelSection::Format.title(), "Format");
        assert_eq!(PanelSection::Destination.title(), "Save To");
        assert_eq!(PanelSection::Quality.title(), "Quality");
        assert_eq!(PanelSection::Metadata.title(), "Tags & Cover");
        assert_eq!(PanelSection::Music.title(), "Apple Music");
    }

    #[test]
    fn footer_hints_name_the_first_blocking_reason() {
        assert_eq!(
            footer_hint(false, false, false, false, 0),
            Some("Select tracks")
        );
        assert_eq!(
            footer_hint(false, false, false, true, 3),
            Some("choose a folder")
        );
        assert_eq!(
            footer_hint(false, true, false, false, 3),
            Some("ffmpeg is required")
        );
        assert_eq!(
            footer_hint(false, false, true, false, 3),
            Some("checking ffmpeg…")
        );
        assert_eq!(
            footer_hint(true, false, false, false, 0),
            Some("choosing a folder…")
        );
        assert_eq!(footer_hint(false, false, false, false, 2), None);
        // Приоритет: выбор папки важнее ffmpeg, ffmpeg важнее выделения.
        assert_eq!(
            footer_hint(true, true, true, true, 0),
            Some("choosing a folder…")
        );
        assert_eq!(
            footer_hint(false, true, true, true, 0),
            Some("ffmpeg is required")
        );
        assert_eq!(
            footer_hint(false, false, true, true, 0),
            Some("checking ffmpeg…")
        );
    }

    #[test]
    fn music_description_uses_current_aac_quality() {
        assert_eq!(DEFAULT_AAC_QUALITY, 127);
        assert!(music_description(127).contains("True VBR 127"));
        assert!(music_description(91).contains("True VBR 91"));
        assert!(!music_description(127).contains("kbps"));
    }

    #[test]
    fn converted_destination_adds_subfolder() {
        let source = Path::new("/music/album/song.flac");
        assert_eq!(
            Destination::Converted.target_path(source, TargetFormat::Mp3, None),
            Some(PathBuf::from("/music/album/Converted/song.mp3"))
        );
    }

    #[test]
    fn custom_destination_uses_chosen_folder() {
        let source = Path::new("/music/album/song.flac");
        let chosen = Path::new("/Volumes/out");
        assert_eq!(
            Destination::Custom.target_path(source, TargetFormat::Aac, Some(chosen)),
            Some(PathBuf::from("/Volumes/out/song.m4a"))
        );
        assert_eq!(
            Destination::Custom.target_path(source, TargetFormat::Aac, None),
            None
        );
    }

    #[test]
    fn summary_shows_folder_and_extension() {
        let parents = vec!["album".to_string()];
        assert_eq!(
            destination_summary(3, "файла", Destination::Converted, "mp3", &parents, None),
            "3 файла → album/Converted/ · *.mp3"
        );
        assert_eq!(
            destination_summary(1, "файл", Destination::Source, "flac", &parents, None),
            "1 файл → Next to source · *.flac"
        );
    }

    #[test]
    fn summary_shows_custom_folder() {
        let parents = vec!["album".to_string()];
        assert_eq!(
            destination_summary(
                2,
                "файла",
                Destination::Custom,
                "m4a",
                &parents,
                Some(Path::new("/Volumes/out"))
            ),
            "2 файла → /Volumes/out · *.m4a"
        );
        assert_eq!(
            destination_summary(1, "файл", Destination::Custom, "m4a", &parents, None),
            "1 файл → No folder selected · *.m4a"
        );
    }

    #[test]
    fn summary_for_multiple_folders_has_no_ellipsis() {
        let parents = vec!["one".to_string(), "two".to_string()];
        let line = destination_summary(2, "файла", Destination::Converted, "flac", &parents, None);
        assert_eq!(line, "2 файла → Converted/ in 2 folders · *.flac");
        assert!(!line.contains('…'));

        let line = destination_summary(1, "файл", Destination::Converted, "mp3", &[], None);
        assert_eq!(line, "1 файл → Converted/ · *.mp3");
        assert!(!line.contains('…'));

        assert_eq!(folders_word(21), "folders");
        assert_eq!(folders_word(11), "folders");
        assert_eq!(folders_word(1), "folder");
    }

    #[test]
    fn flac_args_carry_compression_and_rate() {
        let args = TargetFormat::Flac.codec_args(options(TargetFormat::Flac));
        assert_eq!(
            args,
            vec!["-c:a", "flac", "-compression_level", "8", "-ar", "44100"]
        );
    }

    #[test]
    fn mp3_args_carry_bitrate() {
        let args = TargetFormat::Mp3.codec_args(options(TargetFormat::Mp3));
        assert_eq!(
            args,
            vec!["-c:a", "libmp3lame", "-b:a", "128k", "-ar", "44100"]
        );
    }

    #[test]
    fn aac_args_use_apple_true_vbr() {
        let args = TargetFormat::Aac.codec_args(options(TargetFormat::Aac));
        assert_eq!(
            args,
            vec![
                "-c:a",
                "aac_at",
                "-aac_at_mode",
                "vbr",
                "-q:a",
                "0",
                "-ar",
                "44100"
            ]
        );
    }

    #[test]
    fn aac_quality_maps_to_ffmpeg_qscale() {
        // ffmpeg: качество Apple = 127 - 9*q, поэтому 127 — это q=0.
        assert_eq!(aac_qscale(127), 0);
        assert_eq!(aac_qscale(118), 1);
        assert_eq!(aac_qscale(109), 2);
        assert_eq!(aac_qscale(91), 4);
        assert_eq!(aac_qscale(0), 14);
        // Верхняя граница не уезжает за пределы Apple.
        assert_eq!(aac_qscale(200), 0);
    }

    #[test]
    fn mp4_track_numbers_keep_totals() {
        let numbers = TrackNumbers {
            track: Some(3),
            total_tracks: Some(12),
            disc: Some(1),
            total_discs: Some(2),
        };
        assert_eq!(
            mp4_number_args(numbers),
            vec!["track=3/12".to_string(), "disc=1/2".to_string()]
        );
    }

    #[test]
    fn mp4_track_numbers_skip_missing_or_zero_totals() {
        let numbers = TrackNumbers {
            track: Some(3),
            total_tracks: Some(0),
            disc: None,
            total_discs: None,
        };
        assert!(mp4_number_args(numbers).is_empty());

        let numbers = TrackNumbers {
            track: Some(3),
            total_tracks: None,
            disc: Some(1),
            total_discs: None,
        };
        assert!(mp4_number_args(numbers).is_empty());
    }

    #[test]
    fn only_aac_and_alac_use_mp4_numbers() {
        assert!(TargetFormat::Aac.uses_mp4_numbers());
        assert!(TargetFormat::Alac.uses_mp4_numbers());
        assert!(!TargetFormat::Flac.uses_mp4_numbers());
        assert!(!TargetFormat::Mp3.uses_mp4_numbers());
    }

    #[test]
    fn encoder_metadata_is_key_value_for_ffmpeg() {
        let metadata = encoder_metadata(127);
        assert!(metadata.starts_with("encoding_tool="));
        assert_eq!(metadata, format!("encoding_tool={}", encoder_tag(127)));
    }

    #[test]
    fn encoder_tag_names_metamus_and_mode() {
        let tag = encoder_tag(127);
        assert!(tag.starts_with("metamus "));
        assert!(tag.contains("AudioToolbox"));
        assert!(tag.contains("True VBR Quality 127"));
        assert!(!tag.contains("Lavf"));
    }

    #[test]
    fn aac_quality_presets_have_labels_and_hints() {
        assert_eq!(aac_quality_label(127), "Maximum");
        assert_eq!(aac_quality_label(91), "Medium");
        assert!(aac_quality_tooltip(127).contains("best quality"));
        assert!(aac_quality_note(127, true).contains("True VBR 127"));
        assert!(aac_quality_note(127, true).contains("decoded"));
        assert!(aac_quality_note(127, false).contains("off"));
        assert!(!aac_quality_note(127, false).contains("decoded"));
    }

    #[test]
    fn split_sources_round_robins_files() {
        let chunks = split_sources(
            vec![
                PathBuf::from("/m/a.flac"),
                PathBuf::from("/m/b.flac"),
                PathBuf::from("/m/c.flac"),
                PathBuf::from("/m/d.flac"),
                PathBuf::from("/m/e.flac"),
            ],
            2,
        );
        assert_eq!(chunks.len(), 2);
        assert_eq!(
            chunks[0],
            vec![
                PathBuf::from("/m/a.flac"),
                PathBuf::from("/m/c.flac"),
                PathBuf::from("/m/e.flac"),
            ]
        );
        assert_eq!(
            chunks[1],
            vec![PathBuf::from("/m/b.flac"), PathBuf::from("/m/d.flac")]
        );
    }

    #[test]
    fn split_sources_never_makes_more_threads_than_files() {
        let chunks = split_sources(vec![PathBuf::from("/m/a"), PathBuf::from("/m/b")], 8);
        assert_eq!(chunks.len(), 2);
        assert!(chunks.iter().all(|chunk| chunk.len() == 1));

        let chunks = split_sources(vec![PathBuf::from("/m/a")], 8);
        assert_eq!(chunks, vec![vec![PathBuf::from("/m/a")]]);

        assert!(split_sources(Vec::new(), 4).is_empty());
        // Ноль потоков недопустим: оставляем хотя бы один.
        assert_eq!(split_sources(vec![PathBuf::from("/m/a")], 0).len(), 1);
        // Один поток — вся пачка по порядку, как было раньше.
        let chunks = split_sources(vec![PathBuf::from("/m/a"), PathBuf::from("/m/b")], 1);
        assert_eq!(
            chunks,
            vec![vec![PathBuf::from("/m/a"), PathBuf::from("/m/b")]]
        );
    }

    #[test]
    fn summary_marks_verified_only_when_enabled() {
        assert!(run_summary(false, 3, 1, 0, true).contains("done: 3 (verified)"));
        assert!(!run_summary(false, 3, 1, 0, false).contains("verified"));
        assert!(!run_summary(false, 0, 2, 0, true).contains("verified"));
        assert!(run_summary(true, 1, 2, 1, true).starts_with("stopped:"));
        assert_eq!(
            run_summary(false, 2, 1, 1, false),
            "done: 2, skipped: 1, errors: 1"
        );
    }

    #[test]
    fn applescript_prompt_escapes_quotes_and_backslashes() {
        assert_eq!(applescript_string("Папка"), "Папка");
        assert_eq!(applescript_string("a\"b"), "a\\\"b");
        assert_eq!(applescript_string("a\\b"), "a\\\\b");
    }

    #[test]
    fn convert_one_with_stop_returns_stopped_before_spawning() {
        let stop = AtomicBool::new(true);
        let outcome = convert_one_with_stop(
            Path::new("/nonexistent/ffmpeg"),
            Path::new("/tmp/song.flac"),
            options(TargetFormat::Aac),
            None,
            Some(&stop),
        );
        assert!(matches!(outcome, Outcome::Stopped));
    }

    #[test]
    fn interruptible_run_kills_the_child_on_stop() {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            flag.store(true, Ordering::Relaxed);
        });
        let started = std::time::Instant::now();
        let mut command = Command::new("/bin/sleep");
        command.arg("5");
        let output = run_interruptible(&mut command, Some(&stop)).expect("shell started");
        assert!(!output.status.success());
        // Не ждём все пять секунд: процесс убит по флагу.
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn convert_one_skips_when_target_already_exists() {
        let directory =
            std::env::temp_dir().join(format!("metamus-rip-existing-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();

        let source = directory.join("song.flac");
        fs::write(&source, b"source").unwrap();
        let target = directory.join("song.m4a");
        fs::write(&target, b"old").unwrap();

        // ffmpeg даже не запускается: файл с таким именем уже есть.
        let outcome = convert_one_with_stop(
            Path::new("/nonexistent/ffmpeg"),
            &source,
            options(TargetFormat::Aac),
            None,
            None,
        );
        assert!(matches!(outcome, Outcome::Skipped));
        assert_eq!(fs::read(&target).unwrap(), b"old");
        assert_eq!(fs::read(&source).unwrap(), b"source");

        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn flac_levels_have_human_labels_and_hints() {
        assert_eq!(flac_level_label(0), "Fast");
        assert_eq!(flac_level_label(5), "Balanced");
        assert_eq!(flac_level_label(8), "Maximum");
        assert!(flac_level_tooltip(0).contains("faster and larger"));
        assert!(flac_level_tooltip(8).contains("slower and smaller"));
    }

    #[test]
    fn config_round_trips_destination_and_folder() {
        let directory =
            std::env::temp_dir().join(format!("metamus-rip-config-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("ripping.conf");

        save_config_to(
            &path,
            Destination::Custom,
            Some(Path::new("/Volumes/music out")),
        )
        .unwrap();
        let config = load_config_from(&path);
        assert_eq!(config.destination, Some(Destination::Custom));
        assert_eq!(
            config.custom_folder.as_deref(),
            Some(Path::new("/Volumes/music out"))
        );
        assert_eq!(resolved_destination(&config), Destination::Custom);

        let parsed = parse_config("destination=source\ncustom_folder=/tmp/a=b\n");
        assert_eq!(parsed.destination, Some(Destination::Source));
        assert_eq!(parsed.custom_folder.as_deref(), Some(Path::new("/tmp/a=b")));

        let custom_without_folder = parse_config("destination=custom\n");
        assert_eq!(
            resolved_destination(&custom_without_folder),
            Destination::Source
        );

        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn music_script_escapes_paths() {
        assert_eq!(applescript_escape("a\"b\\c"), "a\\\"b\\\\c");
        let script = music_add_script(Path::new("/tmp/a \"b\" \\c.m4a"));
        assert!(script.starts_with("tell application \"Music\" to add (POSIX file \""));
        assert!(script.contains("a \\\"b\\\" \\\\c.m4a"));
        assert!(script.ends_with("\")"));
    }

    #[test]
    fn source_rate_adds_no_ar_argument() {
        let mut options = options(TargetFormat::Alac);
        options.sample_rate = SampleRate::Source;
        assert_eq!(TargetFormat::Alac.codec_args(options), vec!["-c:a", "alac"]);
    }

    #[test]
    fn temp_paths_are_unique_for_the_same_target() {
        let target = Path::new("/music/song.m4a");
        let first = temp_path(target);
        let second = temp_path(target);
        assert_ne!(first, second);
        assert_eq!(first.parent(), Some(Path::new("/music")));
        assert_eq!(
            first.extension().and_then(|value| value.to_str()),
            Some("m4a")
        );
        assert_eq!(
            second.extension().and_then(|value| value.to_str()),
            Some("m4a")
        );
    }

    #[test]
    fn publish_moves_temp_into_place() {
        let directory =
            std::env::temp_dir().join(format!("metamus-rip-publish-ok-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();

        let temp = directory.join("new.tmp");
        let target = directory.join("fresh.flac");
        fs::write(&temp, b"new").unwrap();

        assert_eq!(publish(&temp, &target), Ok(true));
        assert_eq!(fs::read(&target).unwrap(), b"new");
        assert!(!temp.exists());

        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn publish_never_overwrites_existing_file() {
        let directory =
            std::env::temp_dir().join(format!("metamus-rip-publish-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();

        let temp = directory.join("new.tmp");
        let target = directory.join("existing.flac");
        fs::write(&temp, b"new").unwrap();
        fs::write(&target, b"old").unwrap();

        assert_eq!(publish(&temp, &target), Ok(false));
        assert_eq!(fs::read(&target).unwrap(), b"old");
        assert!(!temp.exists());

        let _ = fs::remove_dir_all(&directory);
    }
}
