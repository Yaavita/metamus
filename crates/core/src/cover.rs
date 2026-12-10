//! Обложки: чтение, уменьшение до 600×600 и атомарная запись.
//!
//! Уменьшение — только вниз: картинка вписывается в квадрат с сохранением
//! пропорций, меньшая обложка не растягивается.

use metamus_i18n::t;
use std::io::Cursor;
use std::path::Path;

use image::{DynamicImage, ImageFormat};
use lofty::file::TaggedFileExt;
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::probe::Probe;
use lofty::tag::Tag;

use crate::write::edit_tag;

/// Максимальная сторона обложки после уменьшения.
pub const COVER_MAX_SIDE: u32 = 600;

/// Форматы, которые умеем пережимать. Остальные можно показать и удалить.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverFormat {
    Jpeg,
    Png,
    Webp,
}

impl CoverFormat {
    fn from_image(format: ImageFormat) -> Option<Self> {
        match format {
            ImageFormat::Jpeg => Some(Self::Jpeg),
            ImageFormat::Png => Some(Self::Png),
            ImageFormat::WebP => Some(Self::Webp),
            _ => None,
        }
    }

    fn mime(self) -> MimeType {
        match self {
            Self::Jpeg => MimeType::Jpeg,
            Self::Png => MimeType::Png,
            // В lofty нет варианта для WebP, но формат можно указать строкой.
            Self::Webp => MimeType::Unknown("image/webp".to_string()),
        }
    }

    /// Сохранить картинку в том же формате, что была.
    ///
    /// `quality` действует только на JPEG: PNG и WebP сжимаются без потерь
    /// (у WebP наш энкодер умеет только lossless).
    fn encode(self, image: &DynamicImage, quality: u8) -> Result<Vec<u8>, String> {
        let mut bytes = Vec::new();
        match self {
            Self::Jpeg => {
                let rgb = image.to_rgb8();
                image::codecs::jpeg::JpegEncoder::new_with_quality(
                    &mut bytes,
                    quality.clamp(1, 100),
                )
                .encode_image(&rgb)
                .map_err(|error| error.to_string())?;
            }
            Self::Png => {
                image
                    .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
                    .map_err(|error| error.to_string())?;
            }
            Self::Webp => {
                image::codecs::webp::WebPEncoder::new_lossless(&mut bytes)
                    .encode(
                        image.as_bytes(),
                        image.width(),
                        image.height(),
                        image.color().into(),
                    )
                    .map_err(|error| error.to_string())?;
            }
        }
        Ok(bytes)
    }
}

/// Обложка из тега.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cover {
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// `None` — формат незнакомый: такую обложку не уменьшаем.
    pub format: Option<CoverFormat>,
}

impl Cover {
    /// Больше ли обложка, чем `max`, хотя бы по одной стороне.
    pub fn oversized(&self, max: u32) -> bool {
        self.width.max(self.height) > max
    }

    /// Подпись размера для панели.
    pub fn size_label(&self) -> String {
        if self.width == 0 || self.height == 0 {
            t("common.unknown-size").to_string()
        } else {
            format!("{} × {} px", self.width, self.height)
        }
    }

    /// Вписать в квадрат `max`, сохранив пропорции. `None` — уменьшать нечего.
    fn fit_within(&self, max: u32) -> Result<Option<Self>, String> {
        if !self.oversized(max) {
            return Ok(None);
        }
        let Some(format) = self.format else {
            return Ok(None);
        };

        let image = image::load_from_memory(&self.data).map_err(|error| {
            metamus_i18n::fill(
                t("core.cover.could-not-read-cover-error"),
                &[("error", &(error))],
            )
        })?;
        let (width, height) = fit_dimensions(image.width(), image.height(), max);
        let image = image.resize_exact(width, height, image::imageops::FilterType::Lanczos3);
        let data = format.encode(&image, 90)?;
        Ok(Some(Self {
            data,
            width,
            height,
            format: Some(format),
        }))
    }
}

/// Размеры после вписывания в `max` без растягивания меньшей стороны.
fn fit_dimensions(width: u32, height: u32, max: u32) -> (u32, u32) {
    let longest = width.max(height);
    if longest <= max {
        return (width, height);
    }
    let scale = max as f64 / longest as f64;
    let width = ((width as f64 * scale).round() as u32).clamp(1, max);
    let height = ((height as f64 * scale).round() as u32).clamp(1, max);
    (width, height)
}

/// Прочитать обложку из файла. `Ok(None)` — обложки нет.
pub fn read_cover(path: &Path) -> Result<Option<Cover>, String> {
    let tagged = Probe::open(path)
        .map_err(|error| error.to_string())?
        .read()
        .map_err(|error| error.to_string())?;
    let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) else {
        return Ok(None);
    };
    let Some(picture) = tag.pictures().first() else {
        return Ok(None);
    };
    Ok(Some(cover_from_raw(picture.data().to_vec())))
}

/// Записать обложку атомарно. `None` — удалить все картинки из тега.
pub fn write_cover(path: &Path, cover: Option<&Cover>) -> Result<(), String> {
    edit_tag(path, |tag| {
        match cover {
            Some(cover) => {
                let picture = picture_for(tag, cover);
                if tag.pictures().is_empty() {
                    tag.push_picture(picture);
                } else {
                    tag.set_picture(0, picture);
                }
            }
            None => {
                while !tag.pictures().is_empty() {
                    tag.remove_picture(0);
                }
            }
        }
        Ok(())
    })
}

/// Что изменилось после уменьшения обложки.
#[derive(Debug, Clone)]
pub struct CoverChange {
    /// Обложка до операции — для отмены.
    pub previous: Cover,
    pub width: u32,
    pub height: u32,
}

/// Настройки пакетной обработки обложки.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoverOptions {
    /// Максимальная сторона после обработки (без растягивания).
    pub max_side: u32,
    /// Качество JPEG; для PNG/WebP игнорируется.
    pub jpeg_quality: u8,
    /// Обрезать по центру до квадрата перед масштабированием.
    pub square: bool,
}

impl Default for CoverOptions {
    fn default() -> Self {
        Self {
            max_side: COVER_MAX_SIDE,
            jpeg_quality: 90,
            square: false,
        }
    }
}

/// Обработать обложку по настройкам, не трогая файл.
///
/// `Ok(None)` — обложка уже в нужном виде (или формат не умеем пережимать).
/// Кроп — по центру до квадрата, затем вписывание в `max_side` без растягивания.
pub fn transform_cover(cover: &Cover, options: &CoverOptions) -> Result<Option<Cover>, String> {
    let Some(format) = cover.format else {
        return Ok(None);
    };
    let image = image::load_from_memory(&cover.data).map_err(|error| {
        metamus_i18n::fill(
            t("core.cover.could-not-read-cover-error"),
            &[("error", &(error))],
        )
    })?;

    let mut cropped = false;
    let image = if options.square {
        let side = image.width().min(image.height());
        if side == 0 {
            return Ok(None);
        }
        if image.width() != image.height() {
            cropped = true;
            let x = (image.width() - side) / 2;
            let y = (image.height() - side) / 2;
            image.crop_imm(x, y, side, side)
        } else {
            image
        }
    } else {
        image
    };

    let (width, height) = fit_dimensions(image.width(), image.height(), options.max_side.max(1));
    let resized = width != image.width() || height != image.height();

    // PNG/WebP без изменения геометрии пережимать бессмысленно.
    if !cropped && !resized && format != CoverFormat::Jpeg {
        return Ok(None);
    }

    let image = if resized {
        image.resize_exact(width, height, image::imageops::FilterType::Lanczos3)
    } else {
        image
    };
    let data = format.encode(&image, options.jpeg_quality)?;

    // JPEG без кропа/ресайза не раздуваем: если качество дало файл больше, не
    // трогаем исходник.
    if !cropped && !resized && data.len() >= cover.data.len() {
        return Ok(None);
    }

    Ok(Some(Cover {
        data,
        width,
        height,
        format: Some(format),
    }))
}

/// Применить настройки к обложке файла. `Ok(None)` — обрабатывать нечего.
pub fn adjust_cover(path: &Path, options: &CoverOptions) -> Result<Option<CoverChange>, String> {
    let Some(previous) = read_cover(path)? else {
        return Ok(None);
    };
    let Some(adjusted) = transform_cover(&previous, options)? else {
        return Ok(None);
    };
    write_cover(path, Some(&adjusted))?;
    Ok(Some(CoverChange {
        previous,
        width: adjusted.width,
        height: adjusted.height,
    }))
}

/// Загрузить картинку с диска как обложку. Понимаем JPEG/PNG/WebP,
/// остальные форматы честно отклоняем: их нельзя записать в тег предсказуемо.
pub fn cover_from_file(path: &Path) -> Result<Cover, String> {
    let data = std::fs::read(path).map_err(|error| {
        metamus_i18n::fill(
            t("core.cover.could-not-read-file-error"),
            &[("error", &(error))],
        )
    })?;
    cover_from_bytes(data)
}

/// Разобрать картинку из байтов (например, скачанную из сети).
pub fn cover_from_bytes(data: Vec<u8>) -> Result<Cover, String> {
    let format = image::guess_format(&data).map_err(|error| error.to_string())?;
    let Some(format) = CoverFormat::from_image(format) else {
        return Err(t("core.cover.jpeg-png-and-webp-are-supported").to_string());
    };
    let image = image::load_from_memory(&data).map_err(|error| {
        metamus_i18n::fill(
            t("core.cover.could-not-decode-image-error"),
            &[("error", &(error))],
        )
    })?;
    Ok(Cover {
        data,
        width: image.width(),
        height: image.height(),
        format: Some(format),
    })
}

/// Уменьшить обложку файла до `max`.
///
/// `Ok(None)` — обложки нет, она уже вписана или формат не умеем пережимать.
pub fn shrink_cover(path: &Path, max: u32) -> Result<Option<CoverChange>, String> {
    let Some(previous) = read_cover(path)? else {
        return Ok(None);
    };
    let Some(shrunken) = previous.fit_within(max)? else {
        return Ok(None);
    };
    write_cover(path, Some(&shrunken))?;
    Ok(Some(CoverChange {
        previous,
        width: shrunken.width,
        height: shrunken.height,
    }))
}

/// Удалить обложку файла. `Ok(None)` — удалять было нечего.
pub fn remove_cover(path: &Path) -> Result<Option<Cover>, String> {
    let Some(previous) = read_cover(path)? else {
        return Ok(None);
    };
    write_cover(path, None)?;
    Ok(Some(previous))
}

/// Размер картинки по её заголовку (без полного декодирования).
pub(crate) fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()
        .and_then(|reader| reader.into_dimensions().ok())
}

fn cover_from_raw(data: Vec<u8>) -> Cover {
    let format = image::guess_format(&data)
        .ok()
        .and_then(CoverFormat::from_image);
    let (width, height) = dimensions(&data).unwrap_or((0, 0));
    Cover {
        data,
        width,
        height,
        format,
    }
}

/// Новая картинка в том же типе и с тем же описанием, что прежняя.
fn picture_for(tag: &Tag, cover: &Cover) -> Picture {
    let existing = tag.pictures().first();
    let mut builder = Picture::unchecked(cover.data.clone()).pic_type(
        existing
            .map(Picture::pic_type)
            .unwrap_or(PictureType::CoverFront),
    );
    if let Some(format) = cover.format {
        builder = builder.mime_type(format.mime());
    }
    if let Some(description) = existing.and_then(|picture| picture.description()) {
        builder = builder.description(description.to_string());
    }
    builder.build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn jpeg(width: u32, height: u32) -> Vec<u8> {
        CoverFormat::Jpeg
            .encode(&DynamicImage::new_rgb8(width, height), 90)
            .unwrap()
    }

    /// Картинка с шумом, чтобы качество JPEG реально влияло на размер.
    fn noisy(width: u32, height: u32) -> DynamicImage {
        let mut image = image::RgbImage::new(width, height);
        for (x, y, pixel) in image.enumerate_pixels_mut() {
            let value = ((x * 13 + y * 7) % 255) as u8;
            *pixel = image::Rgb([value, value / 2, 255 - value]);
        }
        DynamicImage::ImageRgb8(image)
    }

    fn noisy_cover(width: u32, height: u32, format: CoverFormat) -> Cover {
        let image = noisy(width, height);
        let mut data = Vec::new();
        match format {
            CoverFormat::Jpeg => {
                // Исходник в максимальном качестве: тогда 80/95 точно меньше.
                data = CoverFormat::Jpeg.encode(&image, 100).unwrap();
            }
            CoverFormat::Png => {
                image
                    .write_to(&mut Cursor::new(&mut data), ImageFormat::Png)
                    .unwrap();
            }
            CoverFormat::Webp => {
                data = CoverFormat::Webp.encode(&image, 90).unwrap();
            }
        }
        Cover {
            data,
            width,
            height,
            format: Some(format),
        }
    }

    fn cover(width: u32, height: u32) -> Cover {
        Cover {
            data: jpeg(width, height),
            width,
            height,
            format: Some(CoverFormat::Jpeg),
        }
    }

    #[test]
    fn fits_without_upscaling() {
        assert_eq!(fit_dimensions(1200, 900, 600), (600, 450));
        assert_eq!(fit_dimensions(900, 1200, 600), (450, 600));
        assert_eq!(fit_dimensions(1200, 1200, 600), (600, 600));
        assert_eq!(fit_dimensions(601, 1000, 600), (361, 600));
        assert_eq!(fit_dimensions(500, 300, 600), (500, 300));
    }

    #[test]
    fn small_cover_is_not_touched() {
        assert!(!cover(600, 600).oversized(COVER_MAX_SIDE));
        assert!(cover(601, 600).oversized(COVER_MAX_SIDE));
        assert!(cover(300, 900).oversized(COVER_MAX_SIDE));
    }

    #[test]
    fn transform_crops_center_square_then_fits() {
        let source = noisy_cover(1200, 900, CoverFormat::Jpeg);
        let square = transform_cover(
            &source,
            &CoverOptions {
                max_side: 600,
                jpeg_quality: 90,
                square: true,
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!((square.width, square.height), (600, 600));
        assert_eq!(dimensions(&square.data), Some((600, 600)));

        let wide = transform_cover(
            &source,
            &CoverOptions {
                max_side: 600,
                jpeg_quality: 90,
                square: false,
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!((wide.width, wide.height), (600, 450));
    }

    #[test]
    fn jpeg_quality_changes_size_and_png_ignores_it() {
        let source = noisy_cover(800, 800, CoverFormat::Jpeg);
        let low = transform_cover(
            &source,
            &CoverOptions {
                max_side: 800,
                jpeg_quality: 80,
                square: false,
            },
        )
        .unwrap()
        .unwrap();
        let high = transform_cover(
            &source,
            &CoverOptions {
                max_side: 800,
                jpeg_quality: 95,
                square: false,
            },
        )
        .unwrap()
        .unwrap();
        assert!(
            low.data.len() < high.data.len(),
            "качество 80 должно быть меньше 95"
        );

        let png = noisy_cover(1200, 900, CoverFormat::Png);
        let png_low = transform_cover(
            &png,
            &CoverOptions {
                max_side: 600,
                jpeg_quality: 80,
                square: false,
            },
        )
        .unwrap()
        .unwrap();
        let png_high = transform_cover(
            &png,
            &CoverOptions {
                max_side: 600,
                jpeg_quality: 95,
                square: false,
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(png_low.data, png_high.data, "PNG качество не применяется");
    }

    #[test]
    fn png_without_geometry_change_is_skipped() {
        let png = noisy_cover(500, 500, CoverFormat::Png);
        assert!(transform_cover(
            &png,
            &CoverOptions {
                max_side: 600,
                jpeg_quality: 80,
                square: false,
            },
        )
        .unwrap()
        .is_none());
    }

    #[test]
    fn shrink_keeps_proportions_and_format() {
        let small = cover(1200, 900)
            .fit_within(COVER_MAX_SIDE)
            .unwrap()
            .unwrap();
        assert_eq!((small.width, small.height), (600, 450));
        assert_eq!(small.format, Some(CoverFormat::Jpeg));
        assert_eq!(dimensions(&small.data), Some((600, 450)));
    }

    /// Проверка на реальных контейнерах, если в окружении лежат копии
    /// `/tmp/edit-test/edit.flac` и `edit.mp3`. Без них тест просто пропускается:
    /// репозиторий не должен зависеть от внешних файлов.
    #[test]
    fn shrinks_and_removes_cover_on_real_files_when_available() {
        let sources = ["/tmp/edit-test/edit.flac", "/tmp/edit-test/edit.mp3"];
        let directory = std::env::temp_dir().join(format!("metamus-cover-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();

        let mut checked = 0;
        for source in sources {
            let source = PathBuf::from(source);
            if !source.exists() {
                continue;
            }
            let target = directory.join(source.file_name().unwrap());
            fs::copy(&source, &target).unwrap();

            // Кладём в копию заведомо большую обложку.
            let big = cover(1200, 900);
            write_cover(&target, Some(&big)).unwrap();
            let written = read_cover(&target).unwrap().unwrap();
            assert_eq!((written.width, written.height), (1200, 900));

            let change = shrink_cover(&target, COVER_MAX_SIDE).unwrap().unwrap();
            assert_eq!((change.width, change.height), (600, 450));
            assert_eq!(
                picture_size(&target),
                (600, 450),
                "lofty должен видеть уменьшенную картинку"
            );
            assert_eq!((change.previous.width, change.previous.height), (1200, 900));

            let removed = remove_cover(&target).unwrap().unwrap();
            assert_eq!(removed.width, 600);
            assert!(read_cover(&target).unwrap().is_none());
            assert!(
                pictures(&target).is_empty(),
                "после удаления lofty не должен видеть картинок"
            );

            // Отмена удаления возвращает прежнюю картинку.
            write_cover(&target, Some(&change.previous)).unwrap();
            assert_eq!(picture_size(&target), (1200, 900));
            checked += 1;
        }

        let _ = fs::remove_dir_all(&directory);
        if checked > 0 {
            eprintln!("проверено файлов: {checked}");
        }
    }

    /// Кроп/качество на реальных контейнерах (копии в temp).
    #[test]
    fn adjusts_cover_options_on_real_files_when_available() {
        let directory =
            std::env::temp_dir().join(format!("metamus-cover-opts-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();
        let mut checked = 0;
        for source in ["/tmp/edit-test/edit.flac", "/tmp/edit-test/edit.mp3"] {
            let source = PathBuf::from(source);
            if !source.exists() {
                continue;
            }
            let target = directory.join(source.file_name().unwrap());
            fs::copy(&source, &target).unwrap();
            let big = noisy_cover(1200, 900, CoverFormat::Jpeg);
            write_cover(&target, Some(&big)).unwrap();

            let change = adjust_cover(
                &target,
                &CoverOptions {
                    max_side: 600,
                    jpeg_quality: 80,
                    square: true,
                },
            )
            .unwrap()
            .unwrap();
            assert_eq!((change.width, change.height), (600, 600));
            assert_eq!((change.previous.width, change.previous.height), (1200, 900));
            assert_eq!(picture_size(&target), (600, 600), "{target:?}");
            let after = read_cover(&target).unwrap().unwrap();
            assert!(after.data.len() < big.data.len(), "{target:?}");

            // Возврат к прежней обложке — как undo.
            write_cover(&target, Some(&change.previous)).unwrap();
            assert_eq!(picture_size(&target), (1200, 900));
            checked += 1;
        }
        let _ = fs::remove_dir_all(&directory);
        if checked > 0 {
            eprintln!("настройки обложки проверены на файлах: {checked}");
        }
    }

    /// Размер первой картинки так, как его видит lofty.
    fn picture_size(path: &Path) -> (u32, u32) {
        let tagged = Probe::open(path).unwrap().read().unwrap();
        let tag = tagged.primary_tag().or_else(|| tagged.first_tag()).unwrap();
        let picture = tag.pictures().first().unwrap();
        dimensions(picture.data()).unwrap()
    }

    fn pictures(path: &Path) -> Vec<Picture> {
        let tagged = Probe::open(path).unwrap().read().unwrap();
        tagged
            .primary_tag()
            .or_else(|| tagged.first_tag())
            .map(|tag| tag.pictures().to_vec())
            .unwrap_or_default()
    }
    #[test]
    fn reads_external_image_file() {
        let path =
            std::env::temp_dir().join(format!("metamus-cover-source-{}.png", std::process::id()));
        image::save_buffer(&path, &[200, 80, 40, 255], 1, 1, image::ColorType::Rgba8)
            .expect("записать тестовую картинку");
        let cover = cover_from_file(&path).expect("прочитать картинку");
        std::fs::remove_file(&path).ok();
        assert_eq!((cover.width, cover.height), (1, 1));
        assert_eq!(cover.format, Some(CoverFormat::Png));
    }
}
