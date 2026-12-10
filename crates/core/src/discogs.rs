//! Discogs: поиск релизов, детали и обложки, авторизация по токену.
//!
//! Слой ничего не знает про UI: только HTTP, разбор JSON и байты картинок.
//! Ошибки возвращаем текстом, чтобы панель могла показать их человеку.
//!
//! Токен Discogs лежит в macOS Keychain (сервис `metamus-discogs`, аккаунт
//! `discogs`) и уходит заголовком `Authorization: Discogs token=…`, а не
//! параметром `?token=`: URL с токеном попадает в историю, логи и сообщения
//! об ошибках. Без токена работаем как раньше — анонимные запросы, Discogs
//! отвечает на них с меньшим лимитом.

use metamus_i18n::t;
use std::io::Read;
use std::process::Command;
use std::sync::{OnceLock, RwLock};
use std::time::Duration;

use serde_json::Value;

use crate::cover::{cover_from_bytes, Cover};
use crate::write::TagField;

const USER_AGENT: &str = "metamus/0.1 (personal music tag editor)";
const API: &str = "https://api.discogs.com";
const TIMEOUT: Duration = Duration::from_secs(15);
const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;

/// Сервис и аккаунт ключа в Keychain: `security … -s metamus-discogs -a discogs`.
const KEYCHAIN_SERVICE: &str = "metamus-discogs";
const KEYCHAIN_ACCOUNT: &str = "discogs";
/// `security` из системной поставки: Finder-запуск даёт урезанный PATH.
const SECURITY: &str = "/usr/bin/security";
/// Код `security`, когда ключа нет: это не ошибка, а «токена нет».
const KEYCHAIN_ITEM_NOT_FOUND: i32 = 44;

/// Токен, прочитанный из Keychain в этом процессе. Кэш на процесс: `security`
/// не дёргаем на каждый запрос. `None` внутри — токена нет, работаем анонимно.
static TOKEN: OnceLock<RwLock<Option<String>>> = OnceLock::new();

fn token_slot() -> &'static RwLock<Option<String>> {
    TOKEN.get_or_init(|| RwLock::new(read_keychain_token()))
}

fn with_token<T>(apply: impl FnOnce(Option<&str>) -> T) -> T {
    let slot = token_slot()
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    apply(slot.as_deref())
}

/// Токен Discogs: сначала из кэша процесса, при первом обращении — из Keychain.
///
/// `None` — ключа нет; это нормальный режим, а не ошибка.
pub fn token() -> Option<String> {
    with_token(|token| token.map(str::to_string))
}

/// Есть ли токен в Keychain (для настроек: «токен есть / нет»).
pub fn has_token() -> bool {
    with_token(|token| token.is_some())
}

/// Прочитать токен из Keychain, минуя кэш (например, после правки вручную).
pub fn load_token() -> Option<String> {
    let token = read_keychain_token();
    *token_slot()
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = token.clone();
    token
}

/// Сохранить токен в Keychain и обновить кэш процесса.
///
/// `add-generic-password -U` перезаписывает существующий ключ. Токен идёт
/// аргументом `-w`: другого неинтерактивного пути у `security` нет. В ответах
/// и логах он не появляется — текст ошибки состоит только из кода возврата.
pub fn set_token(value: &str) -> Result<(), String> {
    let token = value.trim();
    if token.is_empty() {
        return Err(t("core.discogs.empty-token-paste-a-discogs-token").to_string());
    }

    #[cfg(target_os = "macos")]
    {
        let output = Command::new(SECURITY)
            .args([
                "add-generic-password",
                "-U",
                "-s",
                KEYCHAIN_SERVICE,
                "-a",
                KEYCHAIN_ACCOUNT,
                "-w",
                token,
            ])
            .output()
            .map_err(|error| {
                metamus_i18n::fill(
                    t("core.discogs.keychain-could-not-run-security-error"),
                    &[("error", &(error))],
                )
            })?;
        if !output.status.success() {
            // stderr `security` не показываем: туда теоретически может попасть
            // аргумент команды, а это токен.
            return Err(match output.status.code() {
                Some(code) => metamus_i18n::fill(
                    t("core.discogs.keychain-security-did-not-save-the"),
                    &[("code", &(code))],
                ),
                None => t("core.discogs.keychain-security-did-not-save-the-2").to_string(),
            });
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        return Err(t("core.discogs.the-discogs-token-is-stored-in").to_string());
    }

    *token_slot()
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(token.to_string());
    Ok(())
}

/// Удалить токен из Keychain. Отсутствие ключа — не ошибка.
pub fn clear_token() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let output = Command::new(SECURITY)
            .args([
                "delete-generic-password",
                "-s",
                KEYCHAIN_SERVICE,
                "-a",
                KEYCHAIN_ACCOUNT,
            ])
            .output()
            .map_err(|error| {
                metamus_i18n::fill(
                    t("core.discogs.keychain-could-not-run-security-error"),
                    &[("error", &(error))],
                )
            })?;
        if !output.status.success() && output.status.code() != Some(KEYCHAIN_ITEM_NOT_FOUND) {
            return Err(match output.status.code() {
                Some(code) => metamus_i18n::fill(
                    t("core.discogs.keychain-security-did-not-delete-the"),
                    &[("code", &(code))],
                ),
                None => t("core.discogs.keychain-security-did-not-delete-the-2").to_string(),
            });
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        return Err(t("core.discogs.the-discogs-token-is-stored-in").to_string());
    }

    *token_slot()
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    Ok(())
}

fn read_keychain_token() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let output = Command::new(SECURITY)
            .args([
                "find-generic-password",
                "-s",
                KEYCHAIN_SERVICE,
                "-a",
                KEYCHAIN_ACCOUNT,
                "-w",
            ])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let token = String::from_utf8(output.stdout).ok()?.trim().to_string();
        (!token.is_empty()).then_some(token)
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// Заголовок авторизации для токена: пара «имя — значение».
///
/// Чистая функция, без сети и Keychain: по ней видно, что без токена заголовка
/// нет вообще, а с токеном он собирается как `Discogs token=…`.
fn auth_header(token: Option<&str>) -> Option<(&'static str, String)> {
    let token = token.map(str::trim).filter(|token| !token.is_empty())?;
    Some(("Authorization", format!("Discogs token={token}")))
}

/// Запрос к API с заголовком авторизации, если токен есть.
fn authorize(request: ureq::Request) -> ureq::Request {
    match with_token(auth_header) {
        Some((name, value)) => request.set(name, &value),
        None => request,
    }
}

/// Краткая карточка релиза из поиска.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscogsRelease {
    pub id: u64,
    pub title: String,
    pub artist: String,
    pub year: Option<u16>,
    pub formats: Vec<String>,
    pub labels: Vec<String>,
    pub thumb: Option<String>,
}

/// Строка треклиста релиза.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscogsTrack {
    pub position: Option<String>,
    pub title: String,
    pub duration: Option<String>,
}

/// Картинка релиза (обложка и дополнительные фото).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscogsImage {
    pub uri: String,
    pub width: u32,
    pub height: u32,
    /// `primary` или `secondary`.
    pub image_type: String,
}

/// Участник записи из `extraartists`: имя и роль так, как их пишет Discogs.
///
/// Роль может быть составной (`Producer, Mixed By`), поэтому разбираем её по
/// запятой при поиске нужной группы.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscogsCredit {
    pub name: String,
    pub role: String,
}

/// Полные данные релиза.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscogsReleaseDetails {
    pub id: u64,
    pub title: String,
    pub artists: Vec<String>,
    pub year: Option<u16>,
    pub genres: Vec<String>,
    pub styles: Vec<String>,
    pub labels: Vec<String>,
    pub formats: Vec<String>,
    pub tracklist: Vec<DiscogsTrack>,
    pub images: Vec<DiscogsImage>,
    /// `released`: бывает неполной (`1988`) или полной датой (`1988-06-01`).
    pub released: Option<String>,
    /// `country` выпуска: `US`, `Europe`, `USSR`.
    pub country: Option<String>,
    /// `notes` — свободный текст релиза (аннотация, «℗ …», «Made in …»).
    pub notes: Option<String>,
    /// `uri` — страница релиза на discogs.com (не API-URL).
    pub uri: Option<String>,
    /// Каталожные номера из `labels[].catno` без пустых и `none`.
    pub catalog_numbers: Vec<String>,
    /// Штрихкоды из `identifiers` с типом `Barcode`.
    pub barcodes: Vec<String>,
    /// Тип носителя из `formats[].name`: `Vinyl`, `CD`, `File`.
    pub media_types: Vec<String>,
    /// Все `formats[].descriptions`: `LP`, `Album`, `Compilation`, `Reissue`.
    pub format_descriptions: Vec<String>,
    /// `companies` с типом `Published By`.
    pub publishers: Vec<String>,
    /// `companies` с типом `Phonographic Copyright (p)` / `Copyright (c)`.
    pub copyrights: Vec<String>,
    /// `extraartists` релиза: продюсеры, инженеры, ремиксеры и т.д.
    pub extra_artists: Vec<DiscogsCredit>,
}

impl DiscogsReleaseDetails {
    /// Первая (primary) картинка — её и предлагаем поставить обложкой.
    pub fn primary_image(&self) -> Option<&DiscogsImage> {
        self.images
            .iter()
            .find(|image| image.image_type.eq_ignore_ascii_case("primary"))
            .or_else(|| self.images.first())
    }

    /// Жанр для тега: сначала стили (узкие, как в Spek-тегах), потом широкий жанр.
    ///
    /// Несколько значений склеиваем через запятую — так же, как их читает
    /// и пишет «Мета».
    pub fn genre_label(&self) -> String {
        if !self.styles.is_empty() {
            self.styles.join(", ")
        } else {
            self.genres.join(", ")
        }
    }

    /// Лейбл для тега: все лейблы релиза через запятую.
    pub fn label_label(&self) -> String {
        self.labels.join(", ")
    }

    /// «Сборник» для тега: Discogs пишет это в описаниях формата.
    fn compilation_flag(&self) -> String {
        let compilation = self
            .format_descriptions
            .iter()
            .any(|description| description.eq_ignore_ascii_case("compilation"));
        if compilation {
            "1".to_string()
        } else {
            String::new()
        }
    }

    /// Имена участников, чья роль содержит одну из подстрок (`producer`,
    /// `engineer`, `remix` …). Роль может быть составной: `Producer, Mixed By`
    /// разбираем по запятой, поэтому продюсер попадёт в «Продюсера», а микс —
    /// никуда.
    fn credit_names(&self, needles: &[&str]) -> String {
        let mut names: Vec<String> = Vec::new();
        for credit in &self.extra_artists {
            let matched = credit.role.split(',').any(|role| {
                let role = role.trim().to_lowercase();
                needles.iter().any(|needle| role.contains(needle))
            });
            if matched && !names.iter().any(|name| name == &credit.name) {
                names.push(credit.name.clone());
            }
        }
        names.join(", ")
    }

    /// Поля, которые предлагаем записать в тег файла с этим номером трека.
    ///
    /// Соответствие взято из полей, которые реально отдаёт
    /// `GET /releases/{id}`: основные данные, издание, коды, даты, участники
    /// записи. Мультизначения (стили, лейблы, каталожные номера, участники)
    /// склеиваются через запятую в один тег. Чего в ответе нет (ISRC, BPM,
    /// тональность, язык, ℗ для каждого трека) — не выдумываем.
    ///
    /// Номер и «всего треков» добавляются только при совпадении позиции;
    /// пустые значения отбрасываются.
    pub fn tag_values(&self, track_number: Option<u16>) -> Vec<(TagField, String)> {
        // Порядок — как в диалоге: основное, номера трека, издание, участники,
        // затем «справочные» текст и ссылка.
        let mut fields = vec![
            (TagField::Album, self.title.clone()),
            (TagField::AlbumArtist, self.artists.join(", ")),
            (TagField::Artist, self.artists.join(", ")),
            (
                TagField::Year,
                self.year.map(|year| year.to_string()).unwrap_or_default(),
            ),
            (TagField::Genre, self.genre_label()),
            (TagField::Label, self.label_label()),
        ];
        if let Some(number) = track_number {
            if self.track_for_number(number).is_some() {
                fields.push((TagField::TrackNumber, number.to_string()));
                fields.push((TagField::TrackTotal, self.track_total().to_string()));
            }
        }
        fields.extend([
            (
                TagField::ReleaseDate,
                self.released.clone().unwrap_or_default(),
            ),
            (
                TagField::ReleaseCountry,
                self.country.clone().unwrap_or_default(),
            ),
            (TagField::CatalogNumber, self.catalog_numbers.join(", ")),
            (TagField::Barcode, self.barcodes.join(", ")),
            (TagField::MediaType, self.media_types.join(", ")),
            (TagField::Compilation, self.compilation_flag()),
            (TagField::Copyright, self.copyrights.join(", ")),
            (TagField::Publisher, self.publishers.join(", ")),
            (TagField::Producer, self.credit_names(&["producer"])),
            (TagField::Engineer, self.credit_names(&["engineer"])),
            (TagField::Remixer, self.credit_names(&["remix"])),
            (TagField::Arranger, self.credit_names(&["arrang"])),
            (TagField::Conductor, self.credit_names(&["conductor"])),
            (
                TagField::Composer,
                self.credit_names(&["compos", "written"]),
            ),
            (TagField::Lyricist, self.credit_names(&["lyric", "words"])),
            (TagField::Comment, self.notes.clone().unwrap_or_default()),
            (TagField::Website, self.uri.clone().unwrap_or_default()),
        ]);
        fields.retain(|(_, value)| !value.trim().is_empty());
        fields
    }

    /// Сколько в релизе настоящих треков (без заголовков сторон).
    pub fn track_total(&self) -> u16 {
        self.tracklist
            .iter()
            .filter(|track| {
                track
                    .position
                    .as_deref()
                    .map(|position| !position.trim().is_empty())
                    .unwrap_or(false)
            })
            .count() as u16
    }

    /// Трек релиза для номера трека в файле.
    ///
    /// Сначала пробуем позицию (`A1` → 1, `1-03` → 3), а если стороны/диски
    /// сбрасывают счёт — берём трек по порядку в релизе.
    pub fn track_for_number(&self, number: u16) -> Option<&DiscogsTrack> {
        self.tracklist
            .iter()
            .find(|track| position_number(track.position.as_deref()) == Some(number))
            .or_else(|| {
                self.tracklist
                    .get(number.saturating_sub(1) as usize)
                    .filter(|_| number > 0)
            })
    }
}

/// Искать релизы по артисту, названию трека и альбому.
pub fn search_releases(
    artist: &str,
    title: &str,
    album: &str,
) -> Result<Vec<DiscogsRelease>, String> {
    let query = [artist, title, album]
        .iter()
        .map(|part| part.trim())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if query.is_empty() {
        return Err(t("core.discogs.nothing-to-search-the-track-has").to_string());
    }

    let url = format!(
        "{API}/database/search?q={}&type=release&per_page=25",
        encode_query(&query)
    );
    let value = get_json(&url)?;
    parse_search(&value)
}

/// Полные данные релиза по id.
pub fn release(id: u64) -> Result<DiscogsReleaseDetails, String> {
    let value = get_json(&format!("{API}/releases/{id}"))?;
    parse_release(&value)
}

/// Скачать картинку по URL и разобрать её как обложку.
pub fn download_cover(url: &str) -> Result<Cover, String> {
    let bytes = download_bytes(url)?;
    cover_from_bytes(bytes).map_err(|error| {
        metamus_i18n::fill(
            t("core.discogs.image-rejected-error"),
            &[("error", &(error))],
        )
    })
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(TIMEOUT)
        .user_agent(USER_AGENT)
        .build()
}

fn get_json(url: &str) -> Result<Value, String> {
    // Только запросы к api.discogs.com: картинки лежат на другом хосте,
    // и токен туда не отправляем.
    let response = authorize(agent().get(url)).call().map_err(http_error)?;
    let text = response.into_string().map_err(|error| {
        metamus_i18n::fill(
            t("core.discogs.discogs-could-not-read-the-response"),
            &[("error", &(error))],
        )
    })?;
    serde_json::from_str(&text).map_err(|error| {
        metamus_i18n::fill(
            t("core.discogs.discogs-malformed-json-error"),
            &[("error", &(error))],
        )
    })
}

fn download_bytes(url: &str) -> Result<Vec<u8>, String> {
    let response = agent().get(url).call().map_err(http_error)?;
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(MAX_IMAGE_BYTES)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            metamus_i18n::fill(
                t("core.discogs.discogs-could-not-download-the-image"),
                &[("error", &(error))],
            )
        })?;
    if bytes.is_empty() {
        return Err(t("core.discogs.discogs-empty-image").to_string());
    }
    Ok(bytes)
}

/// Текст ошибки по HTTP-статусу.
///
/// Чистая функция: одни и те же формулировки для поиска, релиза и картинок,
/// и их можно проверить в тестах без сети. Тело ответа подставляем только для
/// незнакомых кодов — токена в нём нет.
fn status_error(code: u16, body: &str) -> String {
    match code {
        401 | 403 => t("core.discogs.discogs-token-missing-or-invalid-save").to_string(),
        429 => t("core.discogs.discogs-too-many-requests-wait-a").to_string(),
        _ => {
            let hint: String = body.trim().chars().take(160).collect();
            if hint.is_empty() {
                metamus_i18n::fill(
                    t("core.discogs.discogs-returned-error-code"),
                    &[("code", &(code))],
                )
            } else {
                metamus_i18n::fill(
                    t("core.discogs.discogs-returned-error-code-hint"),
                    &[("code", &(code)), ("hint", &(hint))],
                )
            }
        }
    }
}

fn http_error(error: ureq::Error) -> String {
    match error {
        ureq::Error::Status(code, response) => {
            // Тело 401/403/429 не читаем: оно не нужно, а лишний текст в
            // сообщении только мешает.
            let body = if matches!(code, 401 | 403 | 429) {
                String::new()
            } else {
                response.into_string().unwrap_or_default()
            };
            status_error(code, &body)
        }
        ureq::Error::Transport(error) => metamus_i18n::fill(
            t("core.discogs.cannot-reach-discogs-error"),
            &[("error", &(error))],
        ),
    }
}

/// Процентное кодирование для query: достаточно для UTF-8 и символов вроде `&`.
fn encode_query(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len() * 3);
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(*byte as char);
            }
            b' ' => encoded.push_str("%20"),
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

fn parse_search(value: &Value) -> Result<Vec<DiscogsRelease>, String> {
    let results = value
        .get("results")
        .and_then(Value::as_array)
        .ok_or_else(|| t("core.discogs.discogs-the-response-has-no-release").to_string())?;
    Ok(results.iter().filter_map(parse_search_release).collect())
}

fn parse_search_release(value: &Value) -> Option<DiscogsRelease> {
    let id = value.get("id").and_then(Value::as_u64)?;
    let full_title = text(value, "title").unwrap_or_default();
    let (fallback_artist, fallback_title) = match full_title.split_once(" - ") {
        Some((artist, title)) => (artist.trim().to_string(), title.trim().to_string()),
        None => (String::new(), full_title.clone()),
    };
    let artist = text(value, "artist").unwrap_or(fallback_artist);
    let title = if fallback_title.is_empty() {
        full_title
    } else {
        fallback_title
    };
    Some(DiscogsRelease {
        id,
        title,
        artist,
        year: year(value),
        formats: string_list(value, "format"),
        labels: string_list(value, "label"),
        thumb: text(value, "thumb").or_else(|| text(value, "cover_image")),
    })
}

fn parse_release(value: &Value) -> Result<DiscogsReleaseDetails, String> {
    let id = value
        .get("id")
        .and_then(Value::as_u64)
        .ok_or_else(|| t("core.discogs.discogs-the-release-has-no-id").to_string())?;
    Ok(DiscogsReleaseDetails {
        id,
        title: text(value, "title").unwrap_or_default(),
        artists: named_list(value, "artists"),
        year: year(value),
        genres: string_list(value, "genres"),
        styles: string_list(value, "styles"),
        labels: named_list(value, "labels"),
        formats: formats(value),
        tracklist: tracklist(value),
        images: images(value),
        released: text(value, "released").filter(|released| released != "0"),
        country: text(value, "country"),
        notes: text(value, "notes"),
        uri: text(value, "uri"),
        catalog_numbers: catalog_numbers(value),
        barcodes: identifier_values(value, "Barcode"),
        media_types: format_names(value),
        format_descriptions: format_descriptions(value),
        publishers: company_names(value, &["Published By"]),
        copyrights: company_names(value, &["Phonographic Copyright (p)", "Copyright (c)"]),
        extra_artists: credits(value, "extraartists"),
    })
}

/// Каталожные номера: `labels[].catno` плюс `identifiers` с типом
/// `Catalog Number`, без пустых и заглушки `none`.
fn catalog_numbers(value: &Value) -> Vec<String> {
    let mut numbers: Vec<String> = Vec::new();
    let labels = value
        .get("labels")
        .and_then(Value::as_array)
        .map(|labels| {
            labels
                .iter()
                .filter_map(|label| text(label, "catno"))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    for catno in labels
        .into_iter()
        .chain(identifier_values(value, "Catalog Number"))
    {
        if catno.eq_ignore_ascii_case("none") || numbers.contains(&catno) {
            continue;
        }
        numbers.push(catno);
    }
    numbers
}

/// Значения `identifiers` нужного типа (`Barcode`, `Matrix / Runout`, …).
fn identifier_values(value: &Value, kind: &str) -> Vec<String> {
    let mut values: Vec<String> = Vec::new();
    let Some(identifiers) = value.get("identifiers").and_then(Value::as_array) else {
        return values;
    };
    for identifier in identifiers {
        let Some(identifier_type) = text(identifier, "type") else {
            continue;
        };
        if !identifier_type.eq_ignore_ascii_case(kind) {
            continue;
        }
        if let Some(value) = text(identifier, "value") {
            if !values.contains(&value) {
                values.push(value);
            }
        }
    }
    values
}

/// Уникальные `formats[].name` в порядке ответа.
fn format_names(value: &Value) -> Vec<String> {
    unique(
        value
            .get("formats")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(|item| text(item, "name")).collect())
            .unwrap_or_default(),
    )
}

/// Все `formats[].descriptions` (LP, Album, Compilation, Reissue …).
fn format_descriptions(value: &Value) -> Vec<String> {
    let mut descriptions: Vec<String> = Vec::new();
    let Some(formats) = value.get("formats").and_then(Value::as_array) else {
        return descriptions;
    };
    for format in formats {
        for description in string_list(format, "descriptions") {
            if !descriptions.contains(&description) {
                descriptions.push(description);
            }
        }
    }
    descriptions
}

/// Имена компаний с нужным `entity_type_name` (`Published By`, `Copyright (c)`).
fn company_names(value: &Value, kinds: &[&str]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let Some(companies) = value.get("companies").and_then(Value::as_array) else {
        return names;
    };
    for company in companies {
        let Some(kind) = text(company, "entity_type_name") else {
            continue;
        };
        if !kinds
            .iter()
            .any(|candidate| kind.eq_ignore_ascii_case(candidate))
        {
            continue;
        }
        if let Some(name) = text(company, "name") {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

/// Участники записи и их роли из `extraartists` (или `tracklist[].extraartists`).
fn credits(value: &Value, key: &str) -> Vec<DiscogsCredit> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let name = text(item, "name")?;
                    let role = text(item, "role")?;
                    Some(DiscogsCredit { name, role })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn unique(values: Vec<String>) -> Vec<String> {
    let mut unique: Vec<String> = Vec::new();
    for value in values {
        if !unique.contains(&value) {
            unique.push(value);
        }
    }
    unique
}

fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn year(value: &Value) -> Option<u16> {
    let year = value.get("year")?;
    let parsed = year
        .as_u64()
        .map(|year| year as u16)
        .or_else(|| year.as_str()?.trim().parse::<u16>().ok())?;
    (parsed > 0).then_some(parsed)
}

fn string_list(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn named_list(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(|item| text(item, "name")).collect())
        .unwrap_or_default()
}

fn formats(value: &Value) -> Vec<String> {
    value
        .get("formats")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let name = text(item, "name")?;
                    let descriptions = string_list(item, "descriptions");
                    if descriptions.is_empty() {
                        Some(name)
                    } else {
                        Some(format!("{name} · {}", descriptions.join(", ")))
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

fn tracklist(value: &Value) -> Vec<DiscogsTrack> {
    value
        .get("tracklist")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    if item.get("type_").and_then(Value::as_str) == Some("heading") {
                        return None;
                    }
                    let title = text(item, "title")?;
                    Some(DiscogsTrack {
                        position: text(item, "position"),
                        title,
                        duration: text(item, "duration"),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn images(value: &Value) -> Vec<DiscogsImage> {
    value
        .get("images")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let uri = text(item, "uri")?;
                    Some(DiscogsImage {
                        uri,
                        width: number(item, "width").unwrap_or(0) as u32,
                        height: number(item, "height").unwrap_or(0) as u32,
                        image_type: text(item, "type").unwrap_or_else(|| "secondary".to_string()),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn number(value: &Value, key: &str) -> Option<u64> {
    value.get(key).and_then(|value| {
        value
            .as_u64()
            .or_else(|| value.as_str()?.trim().parse::<u64>().ok())
    })
}

/// Число из позиции треклиста: `A1` → 1, `1-03` → 3, `12` → 12.
pub fn position_number(position: Option<&str>) -> Option<u16> {
    let position = position?.trim();
    let digits: String = position
        .chars()
        .rev()
        .take_while(|character| character.is_ascii_digit())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    digits.parse::<u16>().ok().filter(|number| *number > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEARCH: &str = r#"{
        "results": [
            {
                "id": 123,
                "title": "Кино - Группа крови",
                "year": "1988",
                "format": ["Vinyl", "LP", "Album"],
                "label": ["Moroz Records"],
                "thumb": "https://img.discogs.com/thumb.jpg"
            },
            {
                "id": 456,
                "artist": "Аквариум",
                "title": "Радио Африка",
                "year": 1983,
                "format": ["CD"],
                "label": ["Мелодия"]
            }
        ]
    }"#;

    const RELEASE: &str = r#"{
        "id": 123,
        "title": "Группа крови",
        "year": 1988,
        "artists": [{"name": "Кино"}],
        "genres": ["Rock"],
        "styles": ["Post-Punk", "New Wave"],
        "labels": [{"name": "Moroz Records", "catno": "MR 001"}],
        "formats": [{"name": "Vinyl", "descriptions": ["LP", "Album"]}],
        "tracklist": [
            {"position": "A1", "title": "Группа крови", "duration": "4:00"},
            {"position": "A2", "title": "Закрой за мной дверь", "duration": "3:10"},
            {"position": "", "title": "Сторона B", "type_": "heading"}
        ],
        "images": [
            {"type": "primary", "uri": "https://img.discogs.com/big.jpg", "width": 600, "height": 600},
            {"type": "secondary", "uri": "https://img.discogs.com/back.jpg", "width": 300, "height": 300}
        ]
    }"#;

    #[test]
    fn encodes_utf8_and_separators() {
        assert_eq!(
            encode_query("Кино & Кино"),
            "%D0%9A%D0%B8%D0%BD%D0%BE%20%26%20%D0%9A%D0%B8%D0%BD%D0%BE"
        );
        assert_eq!(encode_query("a b/c"), "a%20b%2Fc");
    }

    #[test]
    fn parses_search_results() {
        let value: Value = serde_json::from_str(SEARCH).unwrap();
        let releases = parse_search(&value).unwrap();
        assert_eq!(releases.len(), 2);
        assert_eq!(releases[0].id, 123);
        assert_eq!(releases[0].artist, "Кино");
        assert_eq!(releases[0].title, "Группа крови");
        assert_eq!(releases[0].year, Some(1988));
        assert_eq!(releases[0].formats, ["Vinyl", "LP", "Album"]);
        assert_eq!(releases[0].labels, ["Moroz Records"]);
        assert!(releases[0].thumb.is_some());
        assert_eq!(releases[1].artist, "Аквариум");
        assert_eq!(releases[1].title, "Радио Африка");
        assert_eq!(releases[1].year, Some(1983));
    }

    #[test]
    fn parses_release_details() {
        let value: Value = serde_json::from_str(RELEASE).unwrap();
        let release = parse_release(&value).unwrap();
        assert_eq!(release.id, 123);
        assert_eq!(release.title, "Группа крови");
        assert_eq!(release.artists, ["Кино"]);
        assert_eq!(release.year, Some(1988));
        assert_eq!(release.genres, ["Rock"]);
        assert_eq!(release.styles, ["Post-Punk", "New Wave"]);
        assert_eq!(release.labels, ["Moroz Records"]);
        assert_eq!(release.formats, ["Vinyl · LP, Album"]);
        assert_eq!(
            release.tracklist.len(),
            2,
            "заголовок стороны отбрасывается"
        );
        assert_eq!(release.track_total(), 2);
        assert_eq!(release.tracklist[0].position.as_deref(), Some("A1"));
        assert_eq!(release.tracklist[0].duration.as_deref(), Some("4:00"));
        let primary = release.primary_image().unwrap();
        assert_eq!(primary.image_type, "primary");
        assert_eq!((primary.width, primary.height), (600, 600));
        assert_eq!(release.genre_label(), "Post-Punk, New Wave");
        assert_eq!(release.label_label(), "Moroz Records");
        assert_eq!(
            release.track_for_number(2).map(|t| t.title.as_str()),
            Some("Закрой за мной дверь")
        );
    }

    #[test]
    fn tag_values_include_position_only_when_matched() {
        let release = parse_release(&serde_json::from_str(RELEASE).unwrap()).unwrap();
        let fields = release.tag_values(Some(2));
        assert!(fields.contains(&(TagField::Album, "Группа крови".to_string())));
        assert!(fields.contains(&(TagField::Year, "1988".to_string())));
        assert!(fields.contains(&(TagField::Genre, "Post-Punk, New Wave".to_string())));
        assert!(fields.contains(&(TagField::Label, "Moroz Records".to_string())));
        assert!(fields.contains(&(TagField::TrackNumber, "2".to_string())));
        assert!(fields.contains(&(TagField::TrackTotal, "2".to_string())));
        let without_number = release.tag_values(None);
        assert!(!without_number
            .iter()
            .any(|(field, _)| *field == TagField::TrackNumber));
        assert!(!without_number
            .iter()
            .any(|(field, _)| *field == TagField::TrackTotal));
    }

    #[test]
    fn track_lookup_falls_back_to_order_for_reset_sides() {
        let mut release = parse_release(&serde_json::from_str(RELEASE).unwrap()).unwrap();
        release.tracklist.push(DiscogsTrack {
            position: Some("B1".to_string()),
            title: "Шестой".to_string(),
            duration: None,
        });
        // В файле это третий трек, хотя сторона B снова начинается с 1.
        assert_eq!(
            release
                .track_for_number(3)
                .map(|track| track.title.as_str()),
            Some("Шестой")
        );
    }

    #[test]
    fn position_numbers_handle_vinyl_and_discs() {
        assert_eq!(position_number(Some("A1")), Some(1));
        assert_eq!(position_number(Some("1-03")), Some(3));
        assert_eq!(position_number(Some("12")), Some(12));
        assert_eq!(position_number(Some("")), None);
        assert_eq!(position_number(None), None);
    }

    /// Сохранённый ответ `GET /releases/123` (поля, которые реально отдаёт API).
    const FULL_RELEASE: &str = r#"{
        "id": 123,
        "title": "Группа крови",
        "released": "1988-06-01",
        "released_formatted": "1988",
        "year": 1988,
        "country": "USSR",
        "notes": "℗ 1988 Мелодия. Made in USSR.",
        "uri": "https://www.discogs.com/release/123",
        "artists": [{"name": "Кино"}],
        "genres": ["Rock"],
        "styles": ["Post-Punk", "New Wave"],
        "labels": [
            {"name": "Moroz Records", "catno": "MR 001"},
            {"name": "Мелодия", "catno": "MR 002"}
        ],
        "formats": [
            {"name": "Vinyl", "descriptions": ["LP", "Album"]},
            {"name": "File", "descriptions": ["FLAC", "Album", "Compilation"]}
        ],
        "identifiers": [
            {"type": "Barcode", "value": "4600000000012"},
            {"type": "Catalog Number", "value": "MR 001"},
            {"type": "Matrix / Runout", "value": "MR-001-A"}
        ],
        "companies": [
            {"name": "Moroz Records", "entity_type_name": "Published By"},
            {"name": "Мелодия", "entity_type_name": "Phonographic Copyright (p)"},
            {"name": "Moroz Records", "entity_type_name": "Copyright (c)"},
            {"name": "Фирма Мелодия", "entity_type_name": "Distributed By"}
        ],
        "extraartists": [
            {"name": "Алексей Вишня", "role": "Producer"},
            {"name": "Игорь Тихомиров", "role": "Engineer, Mixed By"},
            {"name": "Джоанна Стингрей", "role": "Remixer"},
            {"name": "Виктор Цой", "role": "Written-By"},
            {"name": "Борис Гребенщиков", "role": "Arranged By"},
            {"name": "Юрий Каспарян", "role": "Conductor"},
            {"name": "Константин Кинчев", "role": "Lyrics By"}
        ],
        "tracklist": [
            {"position": "A1", "title": "Группа крови", "duration": "4:00"},
            {"position": "A2", "title": "Закрой за мной дверь", "duration": "3:10"}
        ],
        "images": [
            {"type": "primary", "uri": "https://img.discogs.com/big.jpg", "width": 600, "height": 600}
        ]
    }"#;

    #[test]
    fn parses_full_release_details() {
        let release = parse_release(&serde_json::from_str(FULL_RELEASE).unwrap()).unwrap();
        assert_eq!(release.released.as_deref(), Some("1988-06-01"));
        assert_eq!(release.country.as_deref(), Some("USSR"));
        assert_eq!(
            release.uri.as_deref(),
            Some("https://www.discogs.com/release/123")
        );
        assert!(release.notes.as_deref().unwrap().contains("Made in USSR"));
        // `none` и повторы отбрасываются, порядок лейблов сохраняется.
        assert_eq!(release.catalog_numbers, ["MR 001", "MR 002"]);
        assert_eq!(release.barcodes, ["4600000000012"]);
        assert_eq!(release.media_types, ["Vinyl", "File"]);
        assert_eq!(
            release.format_descriptions,
            ["LP", "Album", "FLAC", "Compilation"]
        );
        assert_eq!(release.publishers, ["Moroz Records"]);
        assert_eq!(release.copyrights, ["Мелодия", "Moroz Records"]);
        assert_eq!(release.extra_artists.len(), 7);
        assert_eq!(release.extra_artists[0].name, "Алексей Вишня");
        assert_eq!(release.extra_artists[0].role, "Producer");
    }

    #[test]
    fn maps_available_release_data_to_tags() {
        let release = parse_release(&serde_json::from_str(FULL_RELEASE).unwrap()).unwrap();
        let fields = release.tag_values(Some(2));
        let value = |field: TagField| {
            fields
                .iter()
                .find(|(candidate, _)| *candidate == field)
                .map(|(_, value)| value.as_str())
        };

        assert_eq!(value(TagField::Album), Some("Группа крови"));
        assert_eq!(value(TagField::Artist), Some("Кино"));
        assert_eq!(value(TagField::AlbumArtist), Some("Кино"));
        assert_eq!(value(TagField::Year), Some("1988"));
        assert_eq!(value(TagField::ReleaseDate), Some("1988-06-01"));
        assert_eq!(value(TagField::ReleaseCountry), Some("USSR"));
        assert_eq!(value(TagField::Genre), Some("Post-Punk, New Wave"));
        assert_eq!(value(TagField::Label), Some("Moroz Records, Мелодия"));
        assert_eq!(value(TagField::CatalogNumber), Some("MR 001, MR 002"));
        assert_eq!(value(TagField::Barcode), Some("4600000000012"));
        assert_eq!(value(TagField::MediaType), Some("Vinyl, File"));
        assert_eq!(value(TagField::Compilation), Some("1"));
        assert_eq!(value(TagField::Copyright), Some("Мелодия, Moroz Records"));
        assert_eq!(value(TagField::Publisher), Some("Moroz Records"));
        assert_eq!(value(TagField::TrackNumber), Some("2"));
        assert_eq!(value(TagField::TrackTotal), Some("2"));
        assert_eq!(
            value(TagField::Comment),
            Some("℗ 1988 Мелодия. Made in USSR.")
        );
        assert_eq!(
            value(TagField::Website),
            Some("https://www.discogs.com/release/123")
        );

        // Участники: роль из `extraartists` раскладывается по нашим полям.
        // Составная роль `Engineer, Mixed By` даёт инженера, но не продюсера.
        assert_eq!(value(TagField::Producer), Some("Алексей Вишня"));
        assert_eq!(value(TagField::Engineer), Some("Игорь Тихомиров"));
        assert_eq!(value(TagField::Remixer), Some("Джоанна Стингрей"));
        assert_eq!(value(TagField::Arranger), Some("Борис Гребенщиков"));
        assert_eq!(value(TagField::Conductor), Some("Юрий Каспарян"));
        assert_eq!(value(TagField::Composer), Some("Виктор Цой"));
        assert_eq!(value(TagField::Lyricist), Some("Константин Кинчев"));

        // Пустых значений в списке нет: предлагаем только то, что нашли.
        assert!(fields.iter().all(|(_, value)| !value.trim().is_empty()));
        assert!(fields.len() > 20, "размечено {} полей", fields.len());
    }

    #[test]
    fn missing_optional_data_adds_no_empty_tags() {
        // Минимальный ответ, как у старых тестов: новых ключей в нём нет.
        let release = parse_release(&serde_json::from_str(RELEASE).unwrap()).unwrap();
        assert_eq!(release.released, None);
        assert_eq!(release.country, None);
        assert_eq!(release.notes, None);
        assert_eq!(release.uri, None);
        // Каталожный номер и тип носителя в минимальном ответе есть.
        assert_eq!(release.catalog_numbers, ["MR 001"]);
        assert_eq!(release.media_types, ["Vinyl"]);
        assert_eq!(release.format_descriptions, ["LP", "Album"]);
        assert!(release.barcodes.is_empty());
        assert!(release.publishers.is_empty());
        assert!(release.copyrights.is_empty());
        assert!(release.extra_artists.is_empty());

        let fields = release.tag_values(Some(1));
        for field in [
            TagField::Barcode,
            TagField::Compilation,
            TagField::Copyright,
            TagField::Publisher,
            TagField::ReleaseDate,
            TagField::ReleaseCountry,
            TagField::Producer,
            TagField::Engineer,
            TagField::Remixer,
            TagField::Arranger,
            TagField::Conductor,
            TagField::Composer,
            TagField::Lyricist,
            TagField::Comment,
            TagField::Website,
        ] {
            assert!(
                !fields.iter().any(|(candidate, _)| *candidate == field),
                "пустое поле {field:?} не должно предлагаться"
            );
        }
    }

    #[test]
    fn missing_results_is_empty_not_error() {
        let value: Value = serde_json::from_str(r#"{"results":[]}"#).unwrap();
        assert!(parse_search(&value).unwrap().is_empty());
    }

    /// Живая проверка API: запускается только с `METAMUS_DISCOGS_LIVE=1`,
    /// чтобы обычный `cargo test` не ходил в сеть.
    #[test]
    fn live_search_and_release_when_enabled() {
        if std::env::var("METAMUS_DISCOGS_LIVE").is_err() {
            return;
        }
        let releases = search_releases("Кино", "Группа крови", "").unwrap();
        assert!(!releases.is_empty(), "поиск ничего не вернул");
        let details = release(releases[0].id).unwrap();
        assert!(!details.tracklist.is_empty(), "пустой треклист");
        let image = details.primary_image().unwrap();
        let cover = download_cover(&image.uri).unwrap();
        assert!(cover.width > 0 && cover.height > 0);
    }

    /// Проверка записи полей Discogs на реальных контейнерах (копии в temp).
    #[test]
    fn applies_tag_values_to_real_files_when_available() {
        use crate::write::{read_field, write_field};
        let directory =
            std::env::temp_dir().join(format!("metamus-discogs-write-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let details = parse_release(&serde_json::from_str(RELEASE).unwrap()).unwrap();
        let mut checked = 0;
        for source in ["/tmp/edit-test/edit.flac", "/tmp/edit-test/edit.mp3"] {
            let source = std::path::PathBuf::from(source);
            if !source.exists() {
                continue;
            }
            let target = directory.join(source.file_name().unwrap());
            std::fs::copy(&source, &target).unwrap();
            for (field, value) in details.tag_values(Some(2)) {
                write_field(&target, field, Some(&value)).unwrap();
            }
            assert_eq!(
                read_field(&target, TagField::Album).as_deref(),
                Some("Группа крови"),
                "{target:?}"
            );
            assert_eq!(read_field(&target, TagField::Year).as_deref(), Some("1988"));
            assert_eq!(
                read_field(&target, TagField::Label).as_deref(),
                Some("Moroz Records")
            );
            let track = crate::read_track(&target, 1).unwrap();
            assert_eq!(track.track_number, Some(2), "{target:?}");
            assert_eq!(track.total_tracks, Some(2), "{target:?}");
            checked += 1;
        }
        let _ = std::fs::remove_dir_all(&directory);
        if checked > 0 {
            eprintln!("Discogs-поля записаны на файлах: {checked}");
        }
    }

    #[test]
    fn broken_json_is_an_error_not_panic() {
        assert!(serde_json::from_str::<Value>("{").is_err());
        let value: Value = serde_json::from_str(r#"{"pagination":{}}"#).unwrap();
        assert!(parse_search(&value).is_err());
    }

    #[test]
    fn authorization_header_is_built_only_with_token() {
        assert_eq!(
            auth_header(Some("abc123")),
            Some(("Authorization", "Discogs token=abc123".to_string()))
        );
        // Пробелы вокруг значения из Keychain не ломают заголовок.
        assert_eq!(
            auth_header(Some("  abc123\n")),
            Some(("Authorization", "Discogs token=abc123".to_string()))
        );
        // Пустой токен и его отсутствие — одинаково анонимный запрос.
        assert_eq!(auth_header(Some("   ")), None);
        assert_eq!(auth_header(None), None);
    }

    #[test]
    fn wrong_or_missing_token_is_explained() {
        for code in [401, 403] {
            let message = status_error(code, "");
            assert!(message.contains("token"), "{message}");
            assert!(message.contains("Settings → Discogs"), "{message}");
        }
        // Токен в тексте ошибки не появляется — там нет ни значения, ни URL.
        let message = status_error(401, "unauthorized for token=secret");
        assert!(!message.contains("secret"), "{message}");
    }

    #[test]
    fn rate_limit_asks_to_wait() {
        let message = status_error(429, "");
        assert!(message.contains("too many requests"), "{message}");
        assert!(message.contains("Wait"), "{message}");
    }

    #[test]
    fn other_statuses_keep_code_and_body_hint() {
        let message = status_error(500, " внутренняя ошибка ");
        assert!(message.contains("500"), "{message}");
        assert!(message.contains("внутренняя ошибка"), "{message}");
        assert_eq!(status_error(404, ""), "Discogs returned error 404");
    }
}
