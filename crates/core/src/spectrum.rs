//! Спектрограмма файла: декодирование, БПФ и сетка для отрисовки.
//!
//! Модуль ничего не знает про UI: на вход путь, на выходе [`Spectrogram`] —
//! плотная сетка значений `0..1`, которую панель просто рисует.
//!
//! Сетка сознательно считается один раз в фиксированном размере
//! ([`COLUMNS`] × [`ROWS`]), чтобы кэш не зависел от ширины панели.
//! Строка `0` — самые низкие частоты, последняя — высокие.

use metamus_i18n::t;
use std::fs::File;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use symphonia::core::audio::{AudioBufferRef, SampleBuffer, SignalSpec};
use symphonia::core::codecs::{CodecParameters, Decoder, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, SeekedTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::{Time, TimeBase};

/// Размер окна БПФ в сэмплах.
pub const WINDOW_SIZE: usize = 2048;
/// Минимальный шаг между окнами в сэмплах. Для длинных файлов шаг
/// увеличивается, чтобы окон было не больше [`MAX_WINDOWS`].
pub const HOP_SIZE: usize = 512;
/// Верхняя граница числа окон БПФ на файл: окна распределяются по всей
/// длительности. 300 окон при окне 2048 — быстрый компромисс: срез высоких
/// частот всё равно читается, а расчёт в разы короче.
pub const MAX_WINDOWS: usize = 300;
/// Сколько вертикальных колонок хранится в спектрограмме.
pub const COLUMNS: usize = 1000;
/// Сколько полос по частоте. Сетка линейная — как в Spek, чтобы срез
/// высоких частот читался прямой горизонтальной линией, а не «плыл».
pub const ROWS: usize = 256;
/// Нижняя граница сетки, Гц.
pub const MIN_FREQ_HZ: f32 = 0.0;
/// Верхняя граница сетки, Гц (фактически Найквист конкретного файла).
pub const MAX_FREQ_HZ: f32 = 96_000.0;
/// Динамический диапазон от максимума до «чёрного», дБ.
pub const DYNAMIC_RANGE_DB: f32 = 80.0;

/// Больше этого числа потоков декодирования не запускаем: спектрограмма
/// считается заметно быстрее, но ноутбук не должен «уходить в своп».
const MAX_DECODE_THREADS: usize = 6;

const AMPLITUDE_SCALE: f32 = 4.0 / WINDOW_SIZE as f32;
const POWER_SCALE: f32 = AMPLITUDE_SCALE * AMPLITUDE_SCALE;
const SILENCE_FLOOR_DB: f32 = -120.0;

/// Готовая спектрограмма: значения `0..1` по строкам и колонкам.
#[derive(Debug, Clone)]
pub struct Spectrogram {
    /// Число колонок по времени.
    pub columns: usize,
    /// Число строк по частоте.
    pub rows: usize,
    /// Значения `0..1`, индекс = `row * columns + column`.
    ///
    /// Строка `0` — низкие частоты, последняя — высокие. Внутри строки
    /// колонки идут слева направо по времени.
    pub cells: Vec<f32>,
    /// Длительность исходного файла, секунды.
    pub duration_secs: f32,
    /// Частота дискретизации исходного файла, Гц.
    pub sample_rate: u32,
    /// Нижняя частота сетки, Гц.
    pub min_freq_hz: f32,
    /// Верхняя частота сетки, Гц.
    pub max_freq_hz: f32,
}

impl Spectrogram {
    /// Границы полосы `row` в герцах: `(низ, верх)`. Сетка линейная.
    pub fn band_range(&self, row: usize) -> (f32, f32) {
        let span = (self.max_freq_hz - self.min_freq_hz).max(0.0);
        let low = self.min_freq_hz + span * row as f32 / self.rows as f32;
        let high = self.min_freq_hz + span * (row + 1) as f32 / self.rows as f32;
        (low, high)
    }

    /// Самая высокая частота, где ещё есть заметная энергия: 90-й процентиль
    /// верхней границы полосы по колонкам. Это подсказка «где срез», а не
    /// автоматическое решение: в тихой музыке и в lossless срез может быть
    /// ниже Найквиста честно.
    pub fn top_frequency_hz(&self) -> Option<f32> {
        if self.rows == 0 || self.columns == 0 {
            return None;
        }
        const CELL_THRESHOLD: f32 = 0.10;
        const RELATIVE_THRESHOLD: f32 = 0.20;
        const COLUMN_THRESHOLD: f32 = 0.25;

        let mut tops = Vec::with_capacity(self.columns);
        for column in 0..self.columns {
            let column_max = (0..self.rows)
                .map(|row| self.value(row, column))
                .fold(0.0f32, f32::max);
            if column_max < COLUMN_THRESHOLD {
                continue;
            }
            // Порог относительный: иначе боковые лепестки окна над основным
            // тоном принимаются за «энергию до частоты». Для синуса 1 кГц
            // это давало 1.2 кГц вместо 1.0.
            let threshold = (column_max * RELATIVE_THRESHOLD).max(CELL_THRESHOLD);
            let mut top_row = None;
            for row in (0..self.rows).rev() {
                if self.value(row, column) >= threshold {
                    top_row = Some(row);
                    break;
                }
            }
            if let Some(row) = top_row {
                tops.push(self.band_range(row).1);
            }
        }

        if tops.is_empty() {
            return None;
        }
        tops.sort_by(f32::total_cmp);
        let index = ((tops.len() as f32 * 0.9) as usize).min(tops.len() - 1);
        Some(tops[index])
    }

    /// Значение в ячейке; за пределами сетки — `0`.
    pub fn value(&self, row: usize, column: usize) -> f32 {
        if row >= self.rows || column >= self.columns {
            return 0.0;
        }
        self.cells[row * self.columns + column]
    }
}

/// Посчитать спектрограмму аудиофайла.
///
/// Понимает flac, mp3, m4a/alac, wav и ogg/vorbis (через `symphonia`).
/// Ошибка — человекочитаемая строка для показа в панели.
pub fn compute(path: &Path) -> Result<Spectrogram, String> {
    compute_with_cancel(path, None)
}

/// То же, что [`compute`], но с флагом отмены: панель ставит его, когда
/// выбран другой трек или панель закрыли, чтобы старый расчёт не жег ядра.
pub fn compute_with_cancel(
    path: &Path,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<Spectrogram, String> {
    // Быстрый путь: не декодируем файл целиком, а перематываемся к
    // равномерно распределённым окнам. Если формат не умеет перематываться
    // или не сообщает длительность — считаем старым последовательным путём.
    match compute_windowed(path, cancel.as_ref()) {
        Ok(Some(spectrogram)) => Ok(spectrogram),
        Ok(None) => compute_sequential(path, cancel.as_ref()),
        Err(error) => {
            if is_cancelled(cancel.as_ref()) {
                Err(error)
            } else {
                compute_sequential(path, cancel.as_ref())
            }
        }
    }
}

fn is_cancelled(cancel: Option<&Arc<AtomicBool>>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
}

/// Открытый файл: контейнер, декодер и параметры выбранной аудиодорожки.
struct Opened {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track_id: u32,
    sample_rate: u32,
    time_base: Option<TimeBase>,
    n_frames: Option<u64>,
}

/// Открыть файл и приготовить декодер для аудиодорожки.
fn open_audio(path: &Path) -> Result<Opened, String> {
    let file = File::open(path).map_err(|error| {
        metamus_i18n::fill(
            t("core.spectrum.could-not-open-file-error"),
            &[("error", &(error))],
        )
    })?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|extension| extension.to_str()) {
        hint.with_extension(extension);
    }

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            stream,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|error| {
            metamus_i18n::fill(
                t("core.spectrum.unsupported-format-flac-mp3-m4a-wav"),
                &[("error", &(error))],
            )
        })?;
    let format = probed.format;

    // В mp4 рядом с аудио может лежать видео/обложка: берём дорожку,
    // у которой есть аудиопараметры, а не просто первую.
    let (track_id, codec_params, sample_rate, time_base, n_frames) = {
        let track = format
            .tracks()
            .iter()
            .find(|track| {
                track.codec_params.sample_rate.is_some() || track.codec_params.channels.is_some()
            })
            .or_else(|| format.default_track())
            .ok_or_else(|| t("core.spectrum.the-file-has-no-audio-track").to_string())?;
        if track.codec_params.codec == CODEC_TYPE_NULL {
            return Err(t("core.spectrum.track-codec-not-recognized").to_string());
        }
        let params: CodecParameters = track.codec_params.clone();
        (
            track.id,
            params,
            track.codec_params.sample_rate.unwrap_or(0),
            track.codec_params.time_base,
            track.codec_params.n_frames,
        )
    };

    let decoder = symphonia::default::get_codecs()
        .make(&codec_params, &DecoderOptions::default())
        .map_err(|error| {
            metamus_i18n::fill(
                t("core.spectrum.unsupported-codec-error"),
                &[("error", &(error))],
            )
        })?;

    Ok(Opened {
        format,
        decoder,
        track_id,
        sample_rate,
        time_base,
        n_frames,
    })
}

/// Быстрый путь: по одному окну на точку, с перемоткой, в несколько потоков.
///
/// Возвращает `Ok(None)`, если формат не сообщает длительность или частоту
/// дискретизации — тогда нужен последовательный проход.
fn compute_windowed(
    path: &Path,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Option<Spectrogram>, String> {
    // У ogg/vorbis перемотка в symphonia заметно дороже полного декодирования,
    // поэтому для него сразу идём последовательным путём.
    if !seek_friendly(path) {
        return Ok(None);
    }
    let opened = open_audio(path)?;
    let sample_rate = opened.sample_rate;
    let Some(n_frames) = opened.n_frames else {
        return Ok(None);
    };
    let total_frames = usize::try_from(n_frames).unwrap_or(0);
    if sample_rate == 0 || total_frames == 0 {
        return Ok(None);
    }
    drop(opened);

    let (hop, window_count) = layout(total_frames);
    let (min_freq_hz, max_freq_hz) = frequency_limits(sample_rate);
    let bins = band_bins(sample_rate, min_freq_hz, max_freq_hz);
    let hann = hann_window();

    let workers = thread::available_parallelism()
        .map(|value| value.get())
        .unwrap_or(1)
        .min(MAX_DECODE_THREADS)
        .min(window_count)
        .max(1);

    let results: Vec<Vec<(usize, [f32; ROWS])>> = thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for worker in 0..workers {
            let start = worker * window_count / workers;
            let end = (worker + 1) * window_count / workers;
            let bins = &bins;
            let hann = &hann;
            handles.push(
                scope.spawn(move || -> Result<Vec<(usize, [f32; ROWS])>, String> {
                    let mut opened = open_audio(path)?;
                    let mut sample_buffer = None;
                    let mut planner = FftPlanner::<f32>::new();
                    let fft = planner.plan_fft_forward(WINDOW_SIZE);
                    let mut buffer = vec![Complex32::new(0.0, 0.0); WINDOW_SIZE];
                    let mut window_samples = vec![0.0f32; WINDOW_SIZE];
                    let mut values = Vec::with_capacity(end - start);

                    for window in start..end {
                        if is_cancelled(cancel) {
                            return Err(t("core.spectrum.computation-cancelled").to_string());
                        }
                        read_window(
                            &mut opened,
                            window * hop,
                            sample_rate,
                            &mut sample_buffer,
                            &mut window_samples,
                        )?;
                        let mut bands = [0.0f32; ROWS];
                        analyze_window(
                            &window_samples,
                            hann,
                            fft.as_ref(),
                            bins,
                            &mut buffer,
                            &mut bands,
                        );
                        values.push((window * COLUMNS / window_count, bands));
                    }
                    Ok(values)
                }),
            );
        }

        let mut results = Vec::with_capacity(workers);
        for handle in handles {
            match handle.join() {
                Ok(result) => results.push(result?),
                Err(_) => return Err(t("core.spectrum.the-spectrogram-worker-crashed").to_string()),
            }
        }
        Ok(results)
    })?;

    let mut cells = vec![f32::NEG_INFINITY; COLUMNS * ROWS];
    for values in results {
        for (column, bands) in values {
            for (row, db) in bands.iter().enumerate() {
                let cell = &mut cells[row * COLUMNS + column];
                if *db > *cell {
                    *cell = *db;
                }
            }
        }
    }
    normalize(&mut cells);

    Ok(Some(Spectrogram {
        columns: COLUMNS,
        rows: ROWS,
        cells,
        duration_secs: total_frames as f32 / sample_rate as f32,
        sample_rate,
        min_freq_hz,
        max_freq_hz,
    }))
}

/// Форматы, для которых перемотка в symphonia дешёвая.
fn seek_friendly(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|extension| extension.to_str())
            .map(|extension| extension.to_ascii_lowercase())
            .as_deref(),
        Some("flac" | "mp3" | "m4a" | "mp4" | "aac" | "wav" | "aif" | "aiff" | "caf")
    )
}

/// Запасной путь: декодировать весь файл и посчитать окна подряд.
fn compute_sequential(
    path: &Path,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Spectrogram, String> {
    let mut opened = open_audio(path)?;
    let mut sample_rate = opened.sample_rate;
    let mut samples = Vec::with_capacity(
        opened
            .n_frames
            .and_then(|frames| usize::try_from(frames).ok())
            .unwrap_or(0)
            .min(10_000_000),
    );
    let mut sample_buffer = None;

    loop {
        if is_cancelled(cancel) {
            return Err(t("core.spectrum.computation-cancelled").to_string());
        }
        let packet = match opened.format.next_packet() {
            Ok(packet) => packet,
            Err(SymphoniaError::IoError(error))
                if error.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(error) => {
                return Err(metamus_i18n::fill(
                    t("core.spectrum.file-read-error-error"),
                    &[("error", &(error))],
                ))
            }
        };
        if packet.track_id() != opened.track_id {
            continue;
        }

        match opened.decoder.decode(&packet) {
            Ok(decoded) => {
                let spec = *decoded.spec();
                if sample_rate == 0 {
                    sample_rate = spec.rate;
                }
                copy_mono(decoded, &mut sample_buffer, &mut samples);
            }
            // Битая посылка: пропускаем, файл дочитываем дальше.
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(error) => {
                return Err(metamus_i18n::fill(
                    t("core.spectrum.decode-error-error"),
                    &[("error", &(error))],
                ))
            }
        }
    }

    if samples.is_empty() {
        return Err(t("core.spectrum.the-file-has-no-audio-samples").to_string());
    }
    if sample_rate == 0 {
        return Err(t("core.spectrum.could-not-determine-the-sample-rate").to_string());
    }
    Ok(build(&samples, sample_rate))
}

/// Прочитать ровно одно окно, перемотавшись к `start_frame`.
fn read_window(
    opened: &mut Opened,
    start_frame: usize,
    sample_rate: u32,
    sample_buffer: &mut Option<(SampleBuffer<f32>, SignalSpec)>,
    target: &mut [f32],
) -> Result<(), String> {
    target.fill(0.0);
    let mut skip = 0;

    if start_frame > 0 {
        let seconds = start_frame as f64 / sample_rate as f64;
        let seeked = opened
            .format
            .seek(
                SeekMode::Accurate,
                SeekTo::Time {
                    time: Time::new(seconds.trunc() as u64, seconds.fract()),
                    track_id: Some(opened.track_id),
                },
            )
            .map_err(|error| {
                metamus_i18n::fill(
                    t("core.spectrum.the-format-does-not-support-seeking"),
                    &[("error", &(error))],
                )
            })?;
        opened.decoder.reset();
        skip = seek_skip(&seeked, opened.time_base, sample_rate);
    }

    let mut written = 0;
    while written < target.len() {
        let packet = match opened.format.next_packet() {
            Ok(packet) => packet,
            Err(SymphoniaError::IoError(error))
                if error.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(error) => {
                return Err(metamus_i18n::fill(
                    t("core.spectrum.file-read-error-error"),
                    &[("error", &(error))],
                ))
            }
        };
        if packet.track_id() != opened.track_id {
            continue;
        }

        match opened.decoder.decode(&packet) {
            Ok(decoded) => {
                let spec = *decoded.spec();
                let channels = spec.channels.count().max(1);
                let needed = decoded.capacity() * channels;
                let recreate = match sample_buffer {
                    Some((buffer, buffer_spec)) => {
                        *buffer_spec != spec || buffer.capacity() < needed
                    }
                    None => true,
                };
                if recreate {
                    *sample_buffer = Some((
                        SampleBuffer::<f32>::new(decoded.capacity() as u64, spec),
                        spec,
                    ));
                }
                let buffer = &mut sample_buffer
                    .as_mut()
                    .expect("core.spectrum.buffer-just-created")
                    .0;
                buffer.copy_interleaved_ref(decoded);
                let data = buffer.samples();

                for frame in data.chunks(channels) {
                    if skip > 0 {
                        skip -= 1;
                        continue;
                    }
                    if written >= target.len() {
                        break;
                    }
                    let sum: f32 = frame.iter().copied().sum();
                    target[written] = sum / channels as f32;
                    written += 1;
                }
            }
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(error) => {
                return Err(metamus_i18n::fill(
                    t("core.spectrum.decode-error-error"),
                    &[("error", &(error))],
                ))
            }
        }
    }

    Ok(())
}

/// Сколько сэмплов пропустить от фактической позиции перемотки до нужной.
fn seek_skip(seeked: &SeekedTo, time_base: Option<TimeBase>, sample_rate: u32) -> usize {
    let Some(time_base) = time_base else {
        return 0;
    };
    let delta = seeked.required_ts.saturating_sub(seeked.actual_ts);
    if delta == 0 {
        return 0;
    }
    let frames = u128::from(delta) * u128::from(time_base.numer) * u128::from(sample_rate)
        / u128::from(time_base.denom);
    // Ограничиваем пропуск одним окном: при неточной перемотке лучше
    // взять окно чуть раньше, чем читать полфайла впустую.
    usize::try_from(frames)
        .unwrap_or(WINDOW_SIZE)
        .min(WINDOW_SIZE)
}

/// Декодировать весь поток, сведя каналы в моно.
fn copy_mono(
    decoded: AudioBufferRef<'_>,
    sample_buffer: &mut Option<(SampleBuffer<f32>, SignalSpec)>,
    samples: &mut Vec<f32>,
) {
    let spec = *decoded.spec();
    let channels = spec.channels.count().max(1);
    let needed = decoded.capacity() * channels;
    let recreate = match sample_buffer {
        Some((buffer, buffer_spec)) => *buffer_spec != spec || buffer.capacity() < needed,
        None => true,
    };
    if recreate {
        *sample_buffer = Some((
            SampleBuffer::<f32>::new(decoded.capacity() as u64, spec),
            spec,
        ));
    }
    let buffer = &mut sample_buffer
        .as_mut()
        .expect("core.spectrum.buffer-just-created")
        .0;
    buffer.copy_interleaved_ref(decoded);
    for frame in buffer.samples().chunks(channels) {
        let sum: f32 = frame.iter().copied().sum();
        samples.push(sum / channels as f32);
    }
}

/// Посчитать сетку из полного набора моно-сэмплов.
fn build(samples: &[f32], sample_rate: u32) -> Spectrogram {
    let (hop, window_count) = layout(samples.len());
    let (min_freq_hz, max_freq_hz) = frequency_limits(sample_rate);
    let bins = band_bins(sample_rate, min_freq_hz, max_freq_hz);
    let hann = hann_window();
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(WINDOW_SIZE);
    let mut buffer = vec![Complex32::new(0.0, 0.0); WINDOW_SIZE];
    let mut window_samples = vec![0.0f32; WINDOW_SIZE];
    let mut cells = vec![f32::NEG_INFINITY; COLUMNS * ROWS];

    for window in 0..window_count {
        let start = window * hop;
        for (index, sample) in window_samples.iter_mut().enumerate() {
            *sample = samples.get(start + index).copied().unwrap_or(0.0);
        }
        let mut bands = [0.0f32; ROWS];
        analyze_window(
            &window_samples,
            &hann,
            fft.as_ref(),
            &bins,
            &mut buffer,
            &mut bands,
        );
        let column = window * COLUMNS / window_count;
        for (row, db) in bands.iter().enumerate() {
            let cell = &mut cells[row * COLUMNS + column];
            if *db > *cell {
                *cell = *db;
            }
        }
    }

    normalize(&mut cells);
    Spectrogram {
        columns: COLUMNS,
        rows: ROWS,
        cells,
        duration_secs: samples.len() as f32 / sample_rate as f32,
        sample_rate,
        min_freq_hz,
        max_freq_hz,
    }
}

/// Шаг и число окон: не больше [`MAX_WINDOWS`] на файл.
fn layout(total_frames: usize) -> (usize, usize) {
    let hop = HOP_SIZE.max(total_frames.div_ceil(MAX_WINDOWS));
    let window_count = if total_frames <= WINDOW_SIZE {
        1
    } else {
        (total_frames - WINDOW_SIZE) / hop + 1
    };
    (hop, window_count)
}

/// Окно Ханна, периодическое (для БПФ, а не симметричное).
fn hann_window() -> Vec<f32> {
    (0..WINDOW_SIZE)
        .map(|index| {
            let phase = 2.0 * std::f32::consts::PI * index as f32 / WINDOW_SIZE as f32;
            0.5 * (1.0 - phase.cos())
        })
        .collect()
}

/// Границы бинов для каждой линейной полосы: `[low, high)`.
fn band_bins(sample_rate: u32, min_freq_hz: f32, max_freq_hz: f32) -> Vec<(usize, usize)> {
    let half = WINDOW_SIZE / 2;
    let nyquist = sample_rate as f32 / 2.0;
    let span = (max_freq_hz - min_freq_hz).max(1.0);
    (0..ROWS)
        .map(|row| {
            let low = min_freq_hz + span * row as f32 / ROWS as f32;
            let high = min_freq_hz + span * (row + 1) as f32 / ROWS as f32;
            // Нулевой бин — это DC-смещение, а не музыка: пропускаем его,
            // иначе низ спектрограммы светится от постоянной составляющей.
            let low_bin = ((low * half as f32 / nyquist).floor() as usize).clamp(1, half);
            let high_bin =
                ((high * half as f32 / nyquist).ceil() as usize).clamp(low_bin + 1, half + 1);
            (low_bin, high_bin)
        })
        .collect()
}

/// Границы частотной сетки для данного sample rate: 0..Найквист.
fn frequency_limits(sample_rate: u32) -> (f32, f32) {
    let nyquist = sample_rate as f32 / 2.0;
    let max_freq_hz = MAX_FREQ_HZ.min(nyquist).max(MIN_FREQ_HZ + 1.0);
    (MIN_FREQ_HZ, max_freq_hz)
}

/// Одно окно: Ханн → БПФ → дБ по полосам.
fn analyze_window(
    window: &[f32],
    hann: &[f32],
    fft: &dyn Fft<f32>,
    bins: &[(usize, usize)],
    buffer: &mut [Complex32],
    bands: &mut [f32; ROWS],
) {
    for (index, (slot, hann_value)) in buffer.iter_mut().zip(hann.iter()).enumerate() {
        let sample = window.get(index).copied().unwrap_or(0.0);
        *slot = Complex32::new(sample * hann_value, 0.0);
    }
    fft.process(buffer);

    for (row, (low_bin, high_bin)) in bins.iter().enumerate() {
        // Максимум мощности в полосе; в дБ переводим только его, а не
        // каждый бин — так на окно приходится 128 log10 вместо 1025.
        let peak_power = buffer[*low_bin..*high_bin]
            .iter()
            .map(|bin| bin.norm_sqr())
            .fold(0.0, f32::max);
        bands[row] = 10.0 * (peak_power * POWER_SCALE).max(1e-18).log10();
    }
}

/// Заполнить пустые колонки и нормировать значения в `0..1`.
fn normalize(cells: &mut [f32]) {
    for row in 0..ROWS {
        let row_cells = &mut cells[row * COLUMNS..(row + 1) * COLUMNS];
        let mut last = f32::NEG_INFINITY;
        for cell in row_cells.iter_mut() {
            if cell.is_finite() {
                last = *cell;
            } else if last.is_finite() {
                *cell = last;
            }
        }
    }

    // Ниже этого порога считаем, что в файле тишина: иначе все бины
    // (одинаково тихие) нормировались бы в сплошной максимум.
    let max_db = cells.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    if max_db.is_finite() && max_db > SILENCE_FLOOR_DB {
        let floor_db = max_db - DYNAMIC_RANGE_DB;
        for cell in cells.iter_mut() {
            *cell = ((*cell - floor_db) / DYNAMIC_RANGE_DB).clamp(0.0, 1.0);
        }
    } else {
        cells.fill(0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    /// Путь во временной папке; файл удаляет тест.
    fn temp_wav_path() -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "metamus-spectrum-{}-{nanos}.wav",
            std::process::id()
        ))
    }

    /// WAV PCM 16-bit mono, заголовок пишется вручную.
    fn write_sine_wav(path: &Path, seconds: f32, rate: u32, frequency: f32) {
        let sample_count = (seconds * rate as f32).round() as usize;
        let mut data = Vec::with_capacity(44 + sample_count * 2);
        let data_size = (sample_count * 2) as u32;
        data.extend_from_slice(b"RIFF");
        data.extend_from_slice(&(36 + data_size).to_le_bytes());
        data.extend_from_slice(b"WAVE");
        data.extend_from_slice(b"fmt ");
        data.extend_from_slice(&16u32.to_le_bytes());
        data.extend_from_slice(&1u16.to_le_bytes());
        data.extend_from_slice(&1u16.to_le_bytes());
        data.extend_from_slice(&rate.to_le_bytes());
        data.extend_from_slice(&(rate * 2).to_le_bytes());
        data.extend_from_slice(&2u16.to_le_bytes());
        data.extend_from_slice(&16u16.to_le_bytes());
        data.extend_from_slice(b"data");
        data.extend_from_slice(&data_size.to_le_bytes());

        for index in 0..sample_count {
            let time = index as f32 / rate as f32;
            let value = (2.0 * std::f32::consts::PI * frequency * time).sin() * 0.8;
            let sample = (value * i16::MAX as f32) as i16;
            data.extend_from_slice(&sample.to_le_bytes());
        }
        std::fs::write(path, data).expect("не удалось записать тестовый WAV");
    }

    #[test]
    fn one_kilohertz_sine_lands_in_the_right_band() {
        let path = temp_wav_path();
        write_sine_wav(&path, 1.0, 44_100, 1_000.0);

        let spectrogram = compute(&path).expect("спектрограмма синтетического WAV");
        std::fs::remove_file(&path).ok();

        assert_eq!(spectrogram.columns, COLUMNS);
        assert_eq!(spectrogram.rows, ROWS);
        assert_eq!(spectrogram.cells.len(), COLUMNS * ROWS);
        assert_eq!(spectrogram.sample_rate, 44_100);
        assert!((spectrogram.duration_secs - 1.0).abs() < 0.01);
        assert!(
            spectrogram
                .cells
                .iter()
                .all(|value| value.is_finite() && (0.0..=1.0).contains(value)),
            "значения должны быть в 0..1"
        );

        let (max_index, max_value) = spectrogram.cells.iter().copied().enumerate().fold(
            (0, f32::NEG_INFINITY),
            |(best_index, best), (index, value)| {
                if value > best {
                    (index, value)
                } else {
                    (best_index, best)
                }
            },
        );
        assert!(max_value > 0.99, "максимум должен быть нормирован к 1");

        let row = max_index / spectrogram.columns;
        let (low, high) = spectrogram.band_range(row);
        assert!(
            low <= 1_000.0 && 1_000.0 <= high,
            "максимум энергии в полосе {low:.0}–{high:.0} Гц, ожидали 1 кГц"
        );

        let top = spectrogram
            .top_frequency_hz()
            .expect("у синуса есть энергия");
        // Верхняя граница — 90-й процентиль по колонкам, поэтому у чистого
        // синуса она чуть выше тона (боковые лепестки окна), это нормально.
        assert!(
            (top - 1_000.0).abs() < 300.0,
            "верхняя граница энергии {top:.0} Гц, ожидали около 1 кГц"
        );
    }
}
