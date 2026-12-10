//! Тексты Metamus на разных языках.
//!
//! Ключ перевода стабилен и не зависит от языка: \`t("ui.meta.save")\`.
//! Сами тексты живут в \`table.rs\` по языкам. Нет текста для языка —
//! показывается английский, нет ключа — сам ключ, поэтому интерфейс не
//! ломается, а пропажа видна.

use std::sync::atomic::{AtomicU8, Ordering};

mod table;

/// Язык интерфейса. Английский — основной и запасной.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum Lang {
    #[default]
    En = 0,
    Ru = 1,
}

impl Lang {
    /// Порядок в меню выбора языка.
    pub const ALL: [Self; 2] = [Self::En, Self::Ru];

    /// Ключ в \`settings.conf\`.
    pub fn key(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Ru => "ru",
        }
    }

    /// Неизвестное или пустое значение — английский, основной язык.
    pub fn from_key(value: &str) -> Self {
        match value.trim() {
            "ru" => Self::Ru,
            _ => Self::En,
        }
    }

    /// Название языка на нём самом: в меню язык узнаётся без перевода.
    pub fn label(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::Ru => "Русский",
        }
    }
}

static LANG: AtomicU8 = AtomicU8::new(Lang::En as u8);

/// Текущий язык интерфейса.
pub fn lang() -> Lang {
    match LANG.load(Ordering::Relaxed) {
        1 => Lang::Ru,
        _ => Lang::En,
    }
}

/// Сменить язык. Уже нарисованный интерфейс обновится при следующей
/// перерисовке окна, поэтому меню вызывает это вместе с \`refresh_windows\`.
pub fn set_lang(lang: Lang) {
    LANG.store(lang as u8, Ordering::Relaxed);
}

/// Перевод ключа на текущий язык.
pub fn t(key: &'static str) -> &'static str {
    text(lang(), key)
}

/// Перевод для явного языка: тесты не переключают глобальный язык,
/// иначе параллельные тесты видят чужое состояние.
pub fn text(lang: Lang, key: &'static str) -> &'static str {
    table::translate(lang, key)
}

/// Разделитель дробной части для текущего языка.
pub fn decimal_separator() -> &'static str {
    match lang() {
        Lang::En => ".",
        Lang::Ru => ",",
    }
}

/// Индекс формы множественного числа: 0 — единственное, 1 — «2–4»
/// (только русский), 2 — много/прочее. Английский различает лишь 1 и
/// остальное, поэтому для него 21 — это «many», а не русское «one».
pub fn plural_index(count: usize) -> usize {
    plural(lang(), count)
}

fn plural(lang: Lang, count: usize) -> usize {
    match lang {
        Lang::En => {
            if count == 1 {
                0
            } else {
                2
            }
        }
        Lang::Ru => {
            let tail = count % 100;
            let last = count % 10;
            if last == 1 && tail != 11 {
                0
            } else if (2..=4).contains(&last) && !(12..=14).contains(&tail) {
                1
            } else {
                2
            }
        }
    }
}

/// Подставить именованные аргументы в переведённый шаблон.
///
/// \`format!\` требует строковый литерал, а перевод приходит во время работы,
/// поэтому шаблон подставляется вручную: \`{name}\` заменяется значением,
/// \`{{name}}\` остаётся литералом \`{name}\`, как в \`format!\`. Порядок слов
/// в языках может отличаться — имена и решают это.
pub fn fill(template: &str, args: &[(&str, &dyn std::fmt::Display)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    // Позиционные \`{}\` подставляются по порядку из аргументов «0», «1», …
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

/// Литеральные \`}}\` вне подстановки: как \`format!\` печатает одну скобку.
fn unescape_closing(text: &str) -> String {
    text.replace("}}", "}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plural_index_follows_the_language() {
        // Английский: только 1 отличается, 21 — множественное.
        assert_eq!(plural(Lang::En, 1), 0);
        assert_eq!(plural(Lang::En, 21), 2);
        // Русский: 1, 2–4, 5+, 11–14.
        assert_eq!(plural(Lang::Ru, 1), 0);
        assert_eq!(plural(Lang::Ru, 2), 1);
        assert_eq!(plural(Lang::Ru, 11), 2);
        assert_eq!(plural(Lang::Ru, 21), 0);
    }

    #[test]
    fn fill_handles_named_positional_and_escaped_braces() {
        assert_eq!(fill("{} of {}", &[("0", &3), ("1", &12)]), "3 of 12");
        assert_eq!(fill("{0} of {1}", &[("0", &3), ("1", &12)]), "3 of 12");
        assert_eq!(fill("code {{{code}}}", &[("code", &404)]), "code {404}");
        assert_eq!(fill("{error}", &[("error", &"none")]), "none");
        assert_eq!(fill("{missing}", &[]), "{missing}");
    }

    /// Строки таблицы: ключ и тексты по языкам (английский первым).
    fn table_entries() -> Vec<(String, Vec<String>)> {
        let source = include_str!("table.rs");
        let code = &source[source.find("match key {").expect("match in table")..];
        let mut entries = Vec::new();
        for line in code.lines() {
            let line = line.trim_start();
            if !line.starts_with('"') {
                continue;
            }
            let mut literals = Vec::new();
            let mut rest = line;
            while let Some(quote) = rest.find('"') {
                let after = &rest[quote + 1..];
                let Some((literal, used)) = literal_body(after) else {
                    break;
                };
                literals.push(literal);
                rest = &after[used..];
            }
            if literals.len() >= 2 {
                entries.push((literals[0].clone(), literals[1..].to_vec()));
            }
        }
        entries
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

    /// Имена мест подстановки; \`{{}}\` — литеральные скобки, не место.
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
        for (key, texts) in table_entries() {
            let english = &texts[0];
            assert!(!english.is_empty(), "empty English text for {key}");
            for translated in &texts[1..] {
                assert_eq!(
                    placeholders(english).len(),
                    placeholders(translated).len(),
                    "placeholder count differs for {key}: {english:?} -> {translated:?}"
                );
            }
        }
    }

    #[test]
    fn every_t_call_has_a_translation() {
        use std::path::Path;

        let known: std::collections::HashSet<String> =
            table_entries().into_iter().map(|(key, _)| key).collect();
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

    /// Ключи из \`t("…")\` в исходнике; литерал читается с сохранением escaping.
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
        assert_eq!(Lang::from_key(""), Lang::En);
        assert_eq!(Lang::from_key("de"), Lang::En);
    }

    #[test]
    fn english_is_the_default_and_russian_is_a_variant() {
        assert_eq!(Lang::default(), Lang::En);
        assert_eq!(text(Lang::En, "ui.menus.settings"), "Settings…");
        assert_eq!(text(Lang::Ru, "ui.menus.settings"), "Настройки…");
        // Нет ключа — возвращается ключ, а не пустая строка.
        assert_eq!(text(Lang::En, "no.such.key"), "no.such.key");
    }
}
