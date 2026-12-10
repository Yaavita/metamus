//! Тексты Metamus на русском и английском.
//!
//! Ключ перевода — русская строка ровно в том виде, как она написана в коде:
//! `t("Сохранить")`. Нет перевода — возвращается русский оригинал, поэтому
//! непереведённая строка не ломает интерфейс, а просто остаётся русской.
//! Язык глобальный и меняется из меню; переводы живут одной таблицей.

use std::sync::atomic::{AtomicU8, Ordering};

mod table;

/// Язык интерфейса.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum Lang {
    #[default]
    Ru = 0,
    En = 1,
}

impl Lang {
    /// Порядок в меню выбора языка.
    pub const ALL: [Self; 2] = [Self::Ru, Self::En];

    /// Ключ в `settings.conf`.
    pub fn key(self) -> &'static str {
        match self {
            Self::Ru => "ru",
            Self::En => "en",
        }
    }

    /// Неизвестное или пустое значение — русский, как было по умолчанию.
    pub fn from_key(value: &str) -> Self {
        match value.trim() {
            "en" => Self::En,
            _ => Self::Ru,
        }
    }

    /// Название языка на нём самом: в меню язык узнаётся без перевода.
    pub fn label(self) -> &'static str {
        match self {
            Self::Ru => "Русский",
            Self::En => "English",
        }
    }
}

static LANG: AtomicU8 = AtomicU8::new(Lang::Ru as u8);

/// Текущий язык интерфейса.
pub fn lang() -> Lang {
    match LANG.load(Ordering::Relaxed) {
        1 => Lang::En,
        _ => Lang::Ru,
    }
}

/// Сменить язык. Уже нарисованный интерфейс обновится при следующей
/// перерисовке окна, поэтому меню вызывает это вместе с `refresh_windows`.
pub fn set_lang(lang: Lang) {
    LANG.store(lang as u8, Ordering::Relaxed);
}

/// Перевод русской строки на текущий язык.
pub fn t(ru: &'static str) -> &'static str {
    text(lang(), ru)
}

/// Перевод для явного языка: тесты не переключают глобальный язык,
/// иначе параллельные тесты видят чужое состояние.
pub fn text(lang: Lang, ru: &'static str) -> &'static str {
    match lang {
        Lang::Ru => ru,
        _ => table::translate(lang, ru),
    }
}

/// Разделитель дробной части для текущего языка: в русском запятая.
pub fn decimal_separator() -> &'static str {
    match lang() {
        Lang::Ru => ",",
        Lang::En => ".",
    }
}

/// Подставить именованные аргументы в переведённый шаблон.
///
/// `format!` требует строковый литерал, а перевод приходит во время работы,
/// поэтому шаблон подставляется вручную: `{name}` заменяется значением,
/// `{{name}}` остаётся литералом `{name}`, как в `format!`. Порядок слов
/// в английском может отличаться от русского — имена и решают это.
pub fn fill(template: &str, args: &[(&str, &dyn std::fmt::Display)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    // Позиционные `{}` подставляются по порядку из аргументов «0», «1», …
    let mut positional = 0usize;
    while !rest.is_empty() {
        let Some(open) = rest.find('{') else {
            out.push_str(&unescape_closing(rest));
            break;
        };
        out.push_str(&unescape_closing(&rest[..open]));
        let tail = &rest[open..];
        if let Some(escaped) = tail.strip_prefix("{{") {
            out.push('{');
            rest = escaped;
            continue;
        }
        let Some(close) = tail.find('}') else {
            out.push_str(tail);
            break;
        };
        let name = &tail[1..close];
        let value = if name.is_empty() {
            // Позиционные аргументы нумерованы по порядку появления, но
            // между ними могут стоять именованные: берём следующий числовой.
            let mut seen = 0;
            let mut found = None;
            for (candidate, value) in args {
                if candidate.chars().all(|ch| ch.is_ascii_digit()) {
                    if seen == positional {
                        found = Some((*candidate, *value));
                        break;
                    }
                    seen += 1;
                }
            }
            positional += 1;
            found
        } else {
            args.iter()
                .find(|(candidate, _)| *candidate == name)
                .map(|(candidate, value)| (*candidate, *value))
        };
        match value {
            Some((_, value)) => out.push_str(&value.to_string()),
            None => out.push_str(&tail[..=close]),
        }
        rest = &tail[close + 1..];
    }
    out
}

/// Литеральные `}}` вне подстановки: как `format!` печатает одну скобку.
fn unescape_closing(text: &str) -> String {
    text.replace("}}", "}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_handles_named_positional_and_escaped_braces() {
        assert_eq!(fill("{} из {}", &[("0", &3), ("1", &12)]), "3 из 12");
        assert_eq!(fill("{0} of {1}", &[("0", &3), ("1", &12)]), "3 of 12");
        assert_eq!(fill("код {{{code}}}", &[("code", &404)]), "код {404}");
        assert_eq!(fill("{error}", &[("error", &"нет")]), "нет");
        assert_eq!(fill("{missing}", &[]), "{missing}");
    }

    /// Пары из таблицы: читаем исходник, чтобы не дублировать список ради
    /// тестов. После `match ru {` каждый литерал идёт парой «ключ, перевод».
    fn table_entries() -> Vec<(String, String)> {
        let source = include_str!("table.rs");
        let code = &source[source.find("match ru {").expect("match in table")..];
        let mut literals = Vec::new();
        let mut rest = code;
        while let Some(quote) = rest.find('"') {
            let after = &rest[quote + 1..];
            let Some((literal, used)) = literal_body(after) else {
                break;
            };
            literals.push(literal);
            rest = &after[used..];
        }
        literals
            .chunks(2)
            .filter(|pair| pair.len() == 2)
            .map(|pair| (pair[0].clone(), pair[1].clone()))
            .collect()
    }

    /// Содержимое строкового литерала после открывающей кавычки: текст как он
    /// написан в исходнике (экранирование сохраняется) и число съеденных байт.
    fn literal_body(text: &str) -> Option<(String, usize)> {
        let mut value = String::new();
        let mut escaped = false;
        for (index, ch) in text.char_indices() {
            if escaped {
                value.push(ch);
                escaped = false;
            } else if ch == '\\' {
                value.push(ch);
                escaped = true;
            } else if ch == '"' {
                return Some((value, index + 1));
            } else {
                value.push(ch);
            }
        }
        None
    }

    /// Имена мест подстановки; `{{}}` — литеральные скобки, не место.
    fn placeholders(text: &str) -> Vec<String> {
        let mut result = Vec::new();
        let mut rest = text;
        while let Some(open) = rest.find('{') {
            let tail = &rest[open..];
            if let Some(escaped) = tail.strip_prefix("{{") {
                rest = escaped;
                continue;
            }
            let Some(close) = tail.find('}') else {
                break;
            };
            result.push(tail[1..close].to_string());
            rest = &tail[close + 1..];
        }
        result
    }

    #[test]
    fn translations_keep_every_placeholder() {
        for (ru, en) in table_entries() {
            assert_eq!(
                placeholders(&ru).len(),
                placeholders(&en).len(),
                "placeholder count differs: {ru:?} -> {en:?}"
            );
            assert!(!en.is_empty(), "empty translation for {ru:?}");
        }
    }

    #[test]
    fn every_t_call_has_a_translation() {
        use std::path::Path;

        let known: std::collections::HashSet<String> =
            table_entries().into_iter().map(|(ru, _)| ru).collect();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates");
        let mut missing = Vec::new();
        for crate_dir in ["app/src", "core/src"] {
            let dir = root.join(crate_dir);
            let mut stack = vec![dir];
            while let Some(dir) = stack.pop() {
                let Ok(entries) = std::fs::read_dir(&dir) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        stack.push(path);
                    } else if path.extension().is_some_and(|ext| ext == "rs") {
                        let source = std::fs::read_to_string(&path).unwrap_or_default();
                        for key in call_site_keys(&source) {
                            if !known.contains(&key) {
                                missing.push(format!("{}: {key:?}", path.display()));
                            }
                        }
                    }
                }
            }
        }
        assert!(
            missing.is_empty(),
            "no translation for:\n{}",
            missing.join("\n")
        );
    }

    /// Ключи из `t("…")` в исходнике; литерал читается с сохранением escaping.
    fn call_site_keys(source: &str) -> Vec<String> {
        let mut keys = Vec::new();
        let mut rest = source;
        while let Some(pos) = rest.find("t(\"") {
            let prefix = &rest[..pos];
            let identifier = prefix
                .chars()
                .last()
                .is_some_and(|ch| ch.is_alphanumeric() || ch == '_');
            let after = &rest[pos + 3..];
            let Some((key, used)) = literal_body(after) else {
                rest = after;
                continue;
            };
            if !identifier {
                keys.push(key);
            }
            rest = &after[used..];
        }
        keys
    }

    #[test]
    fn language_keys_round_trip() {
        for lang in Lang::ALL {
            assert_eq!(Lang::from_key(lang.key()), lang);
        }
        assert_eq!(Lang::from_key(""), Lang::Ru);
        assert_eq!(Lang::from_key("de"), Lang::Ru);
    }

    #[test]
    fn russian_keeps_the_original_and_english_translates() {
        assert_eq!(text(Lang::Ru, "Сохранить"), "Сохранить");
        assert_eq!(text(Lang::En, "Сохранить"), "Save");
        // Неизвестная строка остаётся русской, а не превращается в пустую.
        assert_eq!(
            text(Lang::En, "Такого текста нет в таблице"),
            "Такого текста нет в таблице"
        );
    }
}
