//! Поиск текста песни в LRCLIB и Lyrics.ovh.
//!
//! Сеть живёт здесь, а не в UI: приложение только просит «найди текст» и
//! показывает результат. Ничего не записывается — запись делает пользователь.

use metamus_i18n::t;
use std::time::Duration;

use serde_json::Value;

const USER_AGENT: &str = "metamus/0.1 (personal music tool)";
const SEARCH_URL: &str = "https://lrclib.net/api/search";
const OVH_URL: &str = "https://api.lyrics.ovh/v1";

/// Найденный вариант текста.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LyricsHit {
    pub track: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: u32,
    pub lyrics: String,
}

/// Найти текст по названию и исполнителю. Возвращает варианты, ближайшие по
/// длительности первыми.
pub fn search(track: &str, artist: &str, expected_secs: u32) -> Result<Vec<LyricsHit>, String> {
    let track = track.trim();
    if track.is_empty() {
        return Err(t("core.lyrics.the-track-has-no-title-nothing").to_string());
    }
    let url = format!(
        "{SEARCH_URL}?track_name={}&artist_name={}",
        encode(track),
        encode(artist.trim())
    );

    let response = ureq::get(&url)
        .set("User-Agent", USER_AGENT)
        .timeout(Duration::from_secs(10))
        .call()
        .map_err(|error| format!("LRCLIB: {error}"))?;
    let body = response
        .into_string()
        .map_err(|error| format!("LRCLIB: {error}"))?;

    parse(&body, expected_secs)
}

/// Разобрать ответ LRCLIB (отдельно от сети, чтобы можно было тестировать).
pub fn parse(body: &str, expected_secs: u32) -> Result<Vec<LyricsHit>, String> {
    let value: Value = serde_json::from_str(body).map_err(|error| error.to_string())?;
    let items = value
        .as_array()
        .ok_or_else(|| t("core.lyrics.unexpected-lrclib-response").to_string())?;

    let mut hits: Vec<LyricsHit> = items
        .iter()
        .filter_map(|item| {
            let lyrics = item
                .get("plainLyrics")
                .and_then(Value::as_str)
                .filter(|text| !text.trim().is_empty())
                .map(str::to_string)
                .or_else(|| {
                    item.get("syncedLyrics")
                        .and_then(Value::as_str)
                        .map(strip_sync)
                        .filter(|text| !text.trim().is_empty())
                })?;

            Some(LyricsHit {
                track: item
                    .get("trackName")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                artist: item
                    .get("artistName")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                album: item
                    .get("albumName")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                duration_secs: item
                    .get("duration")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.)
                    .round() as u32,
                lyrics,
            })
        })
        .collect();

    hits.sort_by_key(|hit| hit.duration_secs.abs_diff(expected_secs));
    Ok(hits)
}

/// Найти текст в Lyrics.ovh. Сервис отдаёт один текст без альбома и длины,
/// поэтому результат всегда один вариант.
pub fn search_ovh(track: &str, artist: &str) -> Result<LyricsHit, String> {
    let track = track.trim();
    let artist = artist.trim();
    if track.is_empty() {
        return Err(t("core.lyrics.the-track-has-no-title-nothing").to_string());
    }
    if artist.is_empty() {
        return Err(t("core.lyrics.lyrics-ovh-searches-by-artist-title").to_string());
    }

    let url = format!("{OVH_URL}/{}/{}", encode(artist), encode(track));
    let response = match ureq::get(&url)
        .set("User-Agent", USER_AGENT)
        .timeout(Duration::from_secs(10))
        .call()
    {
        Ok(response) => response,
        // На «нет текста» сервис отвечает 404 с JSON `{"error": ...}`:
        // читаем тело, чтобы показать понятную причину.
        Err(ureq::Error::Status(_, response)) => {
            let body = response.into_string().unwrap_or_default();
            if body.trim().is_empty() {
                return Err(t("core.lyrics.lyrics-ovh-no-lyrics-found").to_string());
            }
            return parse_ovh(&body, track, artist);
        }
        Err(error) => return Err(format!("Lyrics.ovh: {error}")),
    };
    let body = response
        .into_string()
        .map_err(|error| format!("Lyrics.ovh: {error}"))?;

    parse_ovh(&body, track, artist)
}

/// Разобрать ответ Lyrics.ovh; пустой текст — ошибка, а не пустой вариант.
pub fn parse_ovh(body: &str, track: &str, artist: &str) -> Result<LyricsHit, String> {
    let value: Value =
        serde_json::from_str(body).map_err(|error| format!("Lyrics.ovh: {error}"))?;
    if let Some(error) = value.get("error").and_then(Value::as_str) {
        let message = if error.eq_ignore_ascii_case("No lyrics found") {
            t("common.no-lyrics-found")
        } else {
            error
        };
        return Err(format!("Lyrics.ovh: {message}"));
    }

    let lyrics = value
        .get("lyrics")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let lyrics = lyrics.trim();
    if lyrics.is_empty() {
        return Err(t("core.lyrics.lyrics-ovh-no-lyrics-found").to_string());
    }

    Ok(LyricsHit {
        track: track.to_string(),
        artist: artist.to_string(),
        album: String::new(),
        duration_secs: 0,
        lyrics: lyrics.to_string(),
    })
}

/// Убрать временные метки LRC: `[00:12.34] строка` → `строка`.
fn strip_sync(text: &str) -> String {
    text.lines()
        .map(|line| {
            let mut rest = line.trim_start();
            while rest.starts_with('[') {
                let Some(end) = rest.find(']') else { break };
                rest = rest[end + 1..].trim_start();
            }
            rest.trim_end().to_string()
        })
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Процентное кодирование для query-параметров.
fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char)
            }
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"[
        {"trackName":"Teardrop","artistName":"Massive Attack","albumName":"Mezzanine","duration":333.0,"instrumental":false,"plainLyrics":"Love, love, love\nLove, love, love","syncedLyrics":"[00:00.00] Love"},
        {"trackName":"Teardrop","artistName":"Other","albumName":"X","duration":500.0,"instrumental":false,"plainLyrics":"","syncedLyrics":"[00:01.00] Другой текст\n[00:05.00] Ещё строка"},
        {"trackName":"Teardrop","artistName":"Instrumental","albumName":"Y","duration":330.0,"instrumental":true,"plainLyrics":null,"syncedLyrics":null}
    ]"#;

    #[test]
    fn parses_and_sorts_by_duration() {
        let hits = parse(SAMPLE, 334).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].track, "Teardrop");
        assert!(hits[0].lyrics.starts_with("Love, love, love"));
        assert_eq!(hits[1].lyrics, "Другой текст\nЕщё строка");
    }

    #[test]
    fn skips_instrumental_without_lyrics() {
        let hits = parse(SAMPLE, 330).unwrap();
        assert!(hits.iter().all(|hit| !hit.lyrics.trim().is_empty()));
    }

    #[test]
    fn ovh_normalizes_newlines() {
        let hit = parse_ovh(
            r#"{"lyrics":"Первая строка\r\nВторая строка\r\n"}"#,
            "Песня",
            "Группа",
        )
        .unwrap();
        assert_eq!(hit.lyrics, "Первая строка\nВторая строка");
        assert_eq!(hit.track, "Песня");
        assert_eq!(hit.artist, "Группа");
        assert!(hit.album.is_empty());
    }

    #[test]
    fn ovh_empty_is_an_error() {
        assert!(parse_ovh(r#"{"lyrics":"  \r\n"}"#, "Песня", "Группа").is_err());
        assert!(parse_ovh(r#"{"lyrics":""}"#, "Песня", "Группа").is_err());
    }

    #[test]
    fn ovh_error_is_an_error() {
        let error = parse_ovh(r#"{"error":"No lyrics found"}"#, "Песня", "Группа").unwrap_err();
        assert!(error.contains("no lyrics found"));
    }

    #[test]
    fn bad_json_is_an_error() {
        assert!(parse("not json", 0).is_err());
        assert!(parse("{}", 0).is_err());
    }

    #[test]
    fn query_is_percent_encoded() {
        assert_eq!(
            encode("Группа крови"),
            "%D0%93%D1%80%D1%83%D0%BF%D0%BF%D0%B0%20%D0%BA%D1%80%D0%BE%D0%B2%D0%B8"
        );
        assert_eq!(encode("a b"), "a%20b");
    }
}
