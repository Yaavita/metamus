//! Размеры окна и деталей — в одном месте, чтобы менять вид осознанно.
//!
//! Цвета берутся из темы `gpui-component` (`theme.colors`), здесь только
//! метрики и цвет бейджа формата.

use gpui::{px, Hsla, Pixels};
use gpui_component::Theme;
use metamus_core::AudioFormat;

// Окно.
pub const WINDOW_WIDTH: f32 = 1280.;
pub const WINDOW_HEIGHT: f32 = 820.;
pub const MIN_WINDOW_WIDTH: f32 = 1080.;
pub const MIN_WINDOW_HEIGHT: f32 = 720.;

// Панели дока: ширина списка и высоты панелей модулей.

// Контролы и панели: единая сетка для всех модулей.
/// Высота иконок, чипов и сегментов.
pub const CONTROL_HEIGHT: Pixels = px(24.);
/// Высота secondary/dialog-кнопок.
pub const BUTTON_HEIGHT: Pixels = px(28.);
/// Высота единственного full-width CTA на экран.
#[allow(dead_code)] // токен для панелей, пока не подключён ни одним вызовом
pub const CTA_HEIGHT: Pixels = px(32.);
/// Радиус кнопок.
pub const BUTTON_RADIUS: Pixels = px(6.);
/// Padding панелей; у спектра 8 — осознанное исключение.
pub const PANEL_PADDING: Pixels = px(16.);
/// Ширина подписи в строке «подпись — значение».
pub const LABEL_WIDTH: Pixels = px(96.);
/// Высота строки «подпись — значение».
pub const ROW_HEIGHT: Pixels = px(24.);
/// Расстояние между секциями.
pub const SECTION_GAP: Pixels = px(12.);

// Элементы.
pub const DETAIL_ROW_HEIGHT: Pixels = ROW_HEIGHT;
pub const TABLE_HEADER_HEIGHT: Pixels = px(30.);
pub const TABLE_ROW_HEIGHT: Pixels = px(28.);
pub const STATUS_BAR_HEIGHT: Pixels = px(24.);
/// Старое имя PANEL_PADDING: оставлено, чтобы не ломать существующие вызовы.
pub const PADDING: Pixels = PANEL_PADDING;

/// Цвета бейджа формата: (фон, текст).
pub fn badge_colors(theme: &Theme, format: AudioFormat) -> (Hsla, Hsla) {
    let color = match format {
        AudioFormat::Flac => theme.green,
        AudioFormat::Mp3 => theme.yellow,
        AudioFormat::Alac => theme.magenta,
        AudioFormat::M4a => theme.blue,
        AudioFormat::Aac => theme.blue,
        AudioFormat::Wav => theme.cyan,
        AudioFormat::Aiff => theme.cyan,
        AudioFormat::Ogg => theme.blue,
        AudioFormat::Other => theme.muted_foreground,
    };
    (color.opacity(0.16), color)
}
