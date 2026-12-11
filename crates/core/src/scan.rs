//! Чтение аудиофайлов: теги и параметры через `lofty`.
//!
//! Здесь нет ни UI, ни записи: только «прочитать файл/папку и отдать треки».

use std::fs;
use std::path::{Path, PathBuf};

use lofty::file::{AudioFile, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::ItemKey;

use crate::cover;
use crate::write::CustomTag;
use crate::{AudioFormat, FileInfo, TagField, Track, TrackId};

/// Расширения, которые считаем аудио при сканировании папки.
pub const AUDIO_EXTENSIONS: &[&str] = &[
    "flac", "mp3", "m4a", "mp4", "aac", "wav", "aiff", "aif", "ogg", "opus", "wv", "ape",
];

/// Файл, который не удалось прочитать.
#[derive(Debug, Clone)]
pub struct ScanError {
    pub path: PathBuf,
    pub message: String,
}

/// Что получилось из перетащенных путей или папки.
#[derive(Debug, Default)]
pub struct ScanResult {
    pub tracks: Vec<Track>,
    pub errors: Vec<ScanError>,
}

impl ScanResult {
    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty() && self.errors.is_empty()
    }
}

/// Прочитать пути: папки обходятся рекурсивно, аудиофайлы читаются по одному.
pub fn scan_paths(paths: &[PathBuf]) -> ScanResult {
    scan_paths_with_progress(paths, &mut |_, _| {})
}

/// То же, но после каждого файла зовёт `progress(готово, всего)`: панель
/// показывает, сколько ещё читать, и не выглядит зависшей на большой папке.
pub fn scan_paths_with_progress(
    paths: &[PathBuf],
    progress: &mut dyn FnMut(usize, usize),
) -> ScanResult {
    let mut files = Vec::new();
    for path in paths {
        // Абсолютные пути: их же показываем в панели «Файл» и будем писать теги.
        let path = fs::canonicalize(path).unwrap_or_else(|_| path.clone());
        // Обход сетевой папки тоже долгий: показываем число найденных файлов
        // ещё до чтения тегов, иначе окно выглядит зависшим.
        collect_files(&path, &mut files, 0, progress);
    }
    files.sort();
    files.dedup();

    let mut result = ScanResult::default();
    let total = files.len();
    progress(0, total);
    for (index, path) in files.iter().enumerate() {
        match read_track(path, index as u64 + 1) {
            Ok(track) => result.tracks.push(track),
            Err(message) => result.errors.push(ScanError {
                path: path.clone(),
                message,
            }),
        }
        progress(index + 1, total);
    }
    result
}

/// Прочитать один файл: теги + параметры + размер.
pub fn read_track(path: &Path, id: u64) -> Result<Track, String> {
    let tagged = Probe::open(path)
        .map_err(|error| error.to_string())?
        .read()
        .map_err(|error| error.to_string())?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag());
    let text = |key: ItemKey| {
        tag.and_then(|tag| tag.get_string(key))
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    let number = |key: ItemKey| {
        text(key).and_then(|value| value.split('/').next()?.trim().parse::<u16>().ok())
    };

    let lyrics = text(ItemKey::Lyrics).or_else(|| text(ItemKey::UnsyncLyrics));
    // Поля без отдельного типизированного места в `Track`: читаем их тем же
    // ключом, что и пишем, и складываем в `extra`. Пустые не добавляем.
    // Кастомные поля (TXXX/freeform/Vorbis) читаются из конкретного тега.
    let custom = tag.map(CustomTag::from_tag);
    let extra = tag
        .map(|tag| {
            let tag_type = tag.tag_type();
            TagField::scanned()
                .filter(|field| !field.is_typed())
                .filter_map(|field| {
                    let value = if field.is_custom() {
                        custom.as_ref().and_then(|custom| custom.get(field))
                    } else {
                        field
                            .item_key_in(tag_type)
                            .and_then(|key| tag.get_string(key))
                            .map(str::to_string)
                    }?;
                    let value = value.trim();
                    (!value.is_empty()).then(|| (field, value.to_string()))
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let cover = tag.and_then(|tag| extract_cover(tag, path));
    let cover_path = cover.as_ref().map(|(path, _)| path.clone());
    let cover_bytes = cover.as_ref().map(|(_, bytes)| *bytes);
    let cover_size = cover_path
        .as_deref()
        .and_then(|file| fs::read(file).ok())
        .and_then(|bytes| cover::dimensions(&bytes));

    let properties = tagged.properties();
    let metadata = fs::metadata(path).map_err(|error| error.to_string())?;
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default();

    // Без фолбэка на имя файла: пустой тег должен остаться пустым,
    // иначе «удалить название» выглядит как запись имени файла.
    let title = text(ItemKey::TrackTitle).unwrap_or_default();

    let year = text(ItemKey::RecordingDate).and_then(|value| {
        let digits: String = value.chars().take(4).collect();
        digits.parse::<u16>().ok().filter(|year| *year > 999)
    });

    Ok(Track {
        id: TrackId::new(id),
        title,
        artist: text(ItemKey::TrackArtist).unwrap_or_default(),
        album: text(ItemKey::AlbumTitle).unwrap_or_default(),
        album_artist: text(ItemKey::AlbumArtist),
        grouping: text(ItemKey::ContentGroup),
        year,
        track_number: number(ItemKey::TrackNumber),
        total_tracks: number(ItemKey::TrackTotal),
        disc_number: number(ItemKey::DiscNumber),
        total_discs: number(ItemKey::DiscTotal),
        compilation: text(ItemKey::FlagCompilation).and_then(|value| {
            let value = value.trim().to_ascii_lowercase();
            if value == "1" || value == "true" {
                Some(true)
            } else if value == "0" || value == "false" {
                Some(false)
            } else {
                None
            }
        }),
        genre: text(ItemKey::Genre),
        composer: text(ItemKey::Composer),
        comment: text(ItemKey::Comment),
        bpm: number(ItemKey::IntegerBpm).or_else(|| number(ItemKey::Bpm)),
        key: text(ItemKey::InitialKey),
        copyright: text(ItemKey::CopyrightMessage),
        isrc: text(ItemKey::Isrc),
        lyrics,
        extra,
        duration_secs: properties.duration().as_secs() as u32,
        format: AudioFormat::from_extension(extension),
        file: Some(FileInfo {
            path: path.display().to_string(),
            cover_path,
            cover_width: cover_size.map(|(width, _)| width),
            cover_height: cover_size.map(|(_, height)| height),
            cover_bytes,
            size_bytes: metadata.len(),
            bitrate_kbps: properties
                .audio_bitrate()
                .or_else(|| properties.overall_bitrate())
                .unwrap_or(0),
            sample_rate_hz: properties.sample_rate().unwrap_or(0),
            channels: properties.channels().unwrap_or(0),
        }),
    })
}

/// Достать встроенную обложку во временный файл (gpui умеет рисовать с диска).
/// Возвращает путь и размер картинки в байтах.
fn extract_cover(tag: &lofty::tag::Tag, path: &Path) -> Option<(String, u64)> {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let picture = tag.pictures().first()?;
    let bytes = picture.data();
    if bytes.is_empty() {
        return None;
    }
    let extension = match picture.mime_type().map(|mime| mime.as_str()) {
        Some("image/png") => "png",
        Some("image/webp") => "webp",
        _ => "jpg",
    };

    let mut hasher = DefaultHasher::new();
    path.hash(&mut hasher);
    fs::metadata(path)
        .ok()
        .and_then(|metadata| metadata.modified().ok())
        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
        .hash(&mut hasher);

    let directory = std::env::temp_dir().join("metamus-covers");
    fs::create_dir_all(&directory).ok()?;
    let out = directory.join(format!("{:016x}.{extension}", hasher.finish()));
    fs::write(&out, bytes).ok()?;
    Some((out.display().to_string(), bytes.len() as u64))
}

fn collect_files(
    path: &Path,
    out: &mut Vec<PathBuf>,
    depth: usize,
    progress: &mut dyn FnMut(usize, usize),
) {
    // Глубже восьми уровней не лезем: это музыка, а не файловая система.
    if depth > 8 {
        return;
    }
    let Ok(metadata) = fs::metadata(path) else {
        return;
    };
    if metadata.is_dir() {
        let Ok(entries) = fs::read_dir(path) else {
            return;
        };
        let mut children: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|child| {
                child
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(|name| !name.starts_with('.'))
                    .unwrap_or(false)
            })
            .collect();
        children.sort();
        for child in children {
            collect_files(&child, out, depth + 1, progress);
        }
    } else if metadata.is_file() && is_audio(path) {
        out.push(path.to_path_buf());
        progress(0, out.len());
    }
}

fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| {
            let extension = extension.to_ascii_lowercase();
            AUDIO_EXTENSIONS.contains(&extension.as_str())
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_bytes_are_cached_when_fixture_available() {
        let path = Path::new("/tmp/edit-test/edit.flac");
        if !path.exists() {
            return;
        }
        let track = read_track(path, 1).unwrap();
        let file = track.file.unwrap();
        let cover_path = file.cover_path.expect("у фикстуры есть обложка");
        let bytes = std::fs::read(&cover_path).unwrap().len() as u64;
        assert_eq!(file.cover_bytes, Some(bytes));
        assert!(file.cover_width.unwrap() > 0);
    }

    #[test]
    fn new_fields_are_read_into_extra_on_real_file() {
        let source = Path::new("/tmp/rep/full.m4a");
        if !source.exists() {
            eprintln!("нет /tmp/rep/full.m4a — тест extra пропущен");
            return;
        }
        let directory = std::env::temp_dir().join(format!("metamus-extra-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let target = directory.join("extra.m4a");
        std::fs::copy(source, &target).unwrap();

        crate::write_field(&target, TagField::Mood, Some("Спокойное")).unwrap();
        let track = read_track(&target, 1).unwrap();
        assert_eq!(track.extra_value(TagField::Mood), Some("Спокойное"));
        assert!(
            track
                .extra
                .iter()
                .all(|(_, value)| !value.trim().is_empty()),
            "в extra не должно быть пустых значений"
        );
        // Типизированное поле не дублируется в extra.
        assert!(track.extra.iter().all(|(field, _)| !field.is_typed()));

        let _ = std::fs::remove_dir_all(&directory);
    }
}
