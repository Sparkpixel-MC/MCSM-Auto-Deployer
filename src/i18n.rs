//! Localisation.
//!
//! The dashboard, the server-rendered sign-in pages, the API error messages
//! and the configuration validation all share one message catalogue:
//! `src/web/locales/<code>.json`. The language is chosen from the `mcsm_lang`
//! cookie (set by the language switcher), then from `Accept-Language`, and
//! falls back to English.

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use rust_embed::RustEmbed;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{BTreeMap, HashMap};
use std::convert::Infallible;
use std::fmt;
use std::ops::Deref;
use std::sync::OnceLock;

#[derive(RustEmbed)]
#[folder = "src/web/locales"]
struct LocaleFiles;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Language {
    /// Code used in the cookie, the JSON file name and `<html lang>`.
    pub code: &'static str,
    /// Name written in the language itself, shown in the switcher.
    pub name: &'static str,
    pub rtl: bool,
}

/// The six official United Nations languages.
pub const LANGUAGES: &[Language] = &[
    Language {
        code: "en",
        name: "English",
        rtl: false,
    },
    Language {
        code: "zh",
        name: "简体中文",
        rtl: false,
    },
    Language {
        code: "fr",
        name: "Français",
        rtl: false,
    },
    Language {
        code: "es",
        name: "Español",
        rtl: false,
    },
    Language {
        code: "ru",
        name: "Русский",
        rtl: false,
    },
    Language {
        code: "ar",
        name: "العربية",
        rtl: true,
    },
];

pub const DEFAULT_LANGUAGE: &Language = &LANGUAGES[0];
pub const COOKIE: &str = "mcsm_lang";

pub struct Catalogue {
    messages: HashMap<&'static str, HashMap<String, String>>,
}

impl Catalogue {
    pub fn global() -> &'static Catalogue {
        static CATALOGUE: OnceLock<Catalogue> = OnceLock::new();
        CATALOGUE.get_or_init(Catalogue::load)
    }

    fn load() -> Self {
        let mut messages = HashMap::new();
        for language in LANGUAGES {
            let parsed = LocaleFiles::get(&format!("{}.json", language.code))
                .and_then(|file| serde_json::from_slice::<HashMap<String, String>>(&file.data).ok())
                .unwrap_or_default();
            messages.insert(language.code, parsed);
        }
        Catalogue { messages }
    }

    #[cfg(test)]
    fn keys(&self, code: &str) -> Vec<&str> {
        let mut keys: Vec<&str> = self
            .messages
            .get(code)
            .map(|table| table.keys().map(String::as_str).collect())
            .unwrap_or_default();
        keys.sort_unstable();
        keys
    }

    /// Distinct keys without their plural-form suffix.
    #[cfg(test)]
    pub fn base_keys(&self, code: &str) -> Vec<&str> {
        let mut keys: Vec<&str> = self.keys(code).iter().map(|key| base_key(key)).collect();
        keys.sort_unstable();
        keys.dedup();
        keys
    }

    /// A message in `language`, falling back to English and finally to the key
    /// itself so a missing entry is always visible rather than empty.
    pub fn text<'a>(&'a self, language: &'a Language, key: &'a str) -> &'a str {
        self.messages
            .get(language.code)
            .and_then(|table| table.get(key))
            .or_else(|| {
                self.messages
                    .get(DEFAULT_LANGUAGE.code)
                    .and_then(|table| table.get(key))
            })
            .map(String::as_str)
            .unwrap_or(key)
    }
}

/// Translates messages for one request. `Copy`, so it can be passed freely.
#[derive(Debug, Clone, Copy)]
pub struct L10n {
    pub language: &'static Language,
}

impl Default for L10n {
    fn default() -> Self {
        Self {
            language: DEFAULT_LANGUAGE,
        }
    }
}

impl L10n {
    pub fn new(language: &'static Language) -> Self {
        Self { language }
    }

    pub fn tr(&self, key: &str) -> String {
        Catalogue::global().text(self.language, key).to_string()
    }

    /// Replaces `{name}` placeholders.
    pub fn trf(&self, key: &str, params: &[(&str, &str)]) -> String {
        let mut text = self.tr(key);
        for (name, value) in params {
            text = text.replace(&format!("{{{name}}}"), value);
        }
        text
    }

    /// The Chinese source language. Log lines, step details and stored errors
    /// keep their Chinese rendering for the terminal, state files and API
    /// consumers; the dashboard renders them in the reader's own language.
    pub fn chinese() -> Self {
        Self {
            language: language("zh").unwrap_or(DEFAULT_LANGUAGE),
        }
    }
}

/// One interpolation value of a [`Text`]: either a plain string (a name, a
/// number, raw output from another system) or another localisable message,
/// which lets an error carry a translated inner cause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Param {
    Plain(String),
    Message(Box<Text>),
}

impl Param {
    fn render(&self, l10n: &L10n) -> String {
        match self {
            Self::Plain(value) => value.clone(),
            Self::Message(text) => text.render(l10n),
        }
    }
}

impl From<&str> for Param {
    fn from(value: &str) -> Self {
        Self::Plain(value.to_string())
    }
}

impl From<String> for Param {
    fn from(value: String) -> Self {
        Self::Plain(value)
    }
}

impl From<&String> for Param {
    fn from(value: &String) -> Self {
        Self::Plain(value.clone())
    }
}

impl From<Text> for Param {
    fn from(value: Text) -> Self {
        Self::Message(Box::new(value))
    }
}

/// A log line, deployment step detail or error message that carries its
/// catalogue key and interpolation values so it can be rendered in the
/// language of whoever reads it. `text` always holds the Chinese rendering: it
/// goes to the terminal, is persisted in state files and is the fallback when
/// a key is missing from the catalogue.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Text {
    key: Option<String>,
    params: BTreeMap<String, Param>,
    /// Non-empty for joined messages (`outer: inner`) such as error chains.
    parts: Vec<Text>,
    text: String,
}

impl Text {
    /// A message from the catalogue: `key` names the template and `params`
    /// fill its `{placeholders}`.
    pub fn new(key: &str, params: &[(&str, Param)]) -> Self {
        let params: BTreeMap<String, Param> = params
            .iter()
            .map(|(name, value)| ((*name).to_string(), value.clone()))
            .collect();
        let text = render_template(&L10n::chinese(), key, &params);
        Self {
            key: Some(key.to_string()),
            params,
            parts: Vec::new(),
            text,
        }
    }

    /// A literal value that is never translated: a file name, a path, a
    /// provider's own error output.
    pub fn raw(value: impl Into<String>) -> Self {
        Self {
            text: value.into(),
            ..Self::default()
        }
    }

    /// Joins messages the way an error chain is printed: `outer: inner`.
    pub fn join(parts: impl IntoIterator<Item = Text>) -> Self {
        let mut parts: Vec<Text> = parts
            .into_iter()
            .filter(|part| !part.text.is_empty())
            .collect();
        if parts.len() == 1 {
            return parts.remove(0);
        }
        let text = parts
            .iter()
            .map(|part| part.text.as_str())
            .collect::<Vec<_>>()
            .join(": ");
        Self {
            key: None,
            params: BTreeMap::new(),
            parts,
            text,
        }
    }

    /// Wraps an `anyhow` error chain as one message. Layers built from a
    /// [`Text`] keep their catalogue key; other layers (I/O, HTTP clients,
    /// JSON) are printed verbatim.
    pub fn from_error(error: &anyhow::Error) -> Text {
        if let Some(text) = error.downcast_ref::<Text>() {
            return text.clone();
        }
        if let Some(mcsm) = error.downcast_ref::<crate::mcsm::McsmError>() {
            return mcsm.to_text();
        }
        Text::join(error.chain().map(|cause| Text::raw(cause.to_string())))
    }

    /// The Chinese source text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Renders the message in the language of `l10n`.
    pub fn render(&self, l10n: &L10n) -> String {
        if let Some(key) = &self.key {
            render_template(l10n, key, &self.params)
        } else if !self.parts.is_empty() {
            self.parts
                .iter()
                .map(|part| part.render(l10n))
                .collect::<Vec<_>>()
                .join(": ")
        } else {
            self.text.clone()
        }
    }
}

fn render_template(l10n: &L10n, key: &str, params: &BTreeMap<String, Param>) -> String {
    let mut rendered = l10n.tr(key);
    for (name, value) in params {
        rendered = rendered.replace(&format!("{{{name}}}"), &value.render(l10n));
    }
    rendered
}

impl fmt::Display for Text {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.text)
    }
}

impl std::error::Error for Text {}

impl From<&str> for Text {
    fn from(value: &str) -> Self {
        Self::raw(value)
    }
}

impl From<String> for Text {
    fn from(value: String) -> Self {
        Self::raw(value)
    }
}

impl From<&String> for Text {
    fn from(value: &String) -> Self {
        Self::raw(value.clone())
    }
}

impl Serialize for Text {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        if self.key.is_none() && self.parts.is_empty() {
            // Raw messages stay plain strings on disk.
            return serializer.serialize_str(&self.text);
        }
        let mut map = serializer.serialize_map(None)?;
        if let Some(key) = &self.key {
            map.serialize_entry("key", key)?;
        }
        if !self.params.is_empty() {
            map.serialize_entry("params", &self.params)?;
        }
        if !self.parts.is_empty() {
            map.serialize_entry("parts", &self.parts)?;
        }
        map.serialize_entry("text", &self.text)?;
        map.end()
    }
}

impl<'de> Deserialize<'de> for Text {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Fields {
            #[serde(default)]
            key: Option<String>,
            #[serde(default)]
            params: BTreeMap<String, Param>,
            #[serde(default)]
            parts: Vec<Text>,
            #[serde(default)]
            text: String,
        }
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Either {
            Plain(String),
            Full(Fields),
        }
        Ok(match Either::deserialize(deserializer)? {
            Either::Plain(text) => Text::raw(text),
            Either::Full(fields) => Text {
                key: fields.key,
                params: fields.params,
                parts: fields.parts,
                text: fields.text,
            },
        })
    }
}

impl Serialize for Param {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Plain(value) => serializer.serialize_str(value),
            Self::Message(text) => text.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for Param {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Either {
            Plain(String),
            Message(Box<Text>),
        }
        Ok(match Either::deserialize(deserializer)? {
            Either::Plain(value) => Param::Plain(value),
            Either::Message(text) => Param::Message(text),
        })
    }
}

/// Adds a localisable outer message to a failed result; the inner error chain
/// fills the template's `{error}` placeholder and is translated recursively.
pub trait LocalizeErr<T> {
    fn context_text(self, key: &str, params: &[(&str, Param)]) -> Result<T, anyhow::Error>;
}

impl<T, E> LocalizeErr<T> for Result<T, E>
where
    E: Into<anyhow::Error>,
{
    fn context_text(self, key: &str, params: &[(&str, Param)]) -> Result<T, anyhow::Error> {
        self.map_err(|error| {
            let error: anyhow::Error = error.into();
            wrap_error(key, params, Text::from_error(&error))
        })
    }
}

fn wrap_error(key: &str, params: &[(&str, Param)], inner: Text) -> anyhow::Error {
    let mut all: Vec<(&str, Param)> = params.to_vec();
    all.push(("error", inner.into()));
    anyhow::Error::new(Text::new(key, &all))
}

/// Exact language code match, e.g. from the cookie.
pub fn language(code: &str) -> Option<&'static Language> {
    LANGUAGES.iter().find(|language| language.code == code)
}

/// Matches a language range such as `zh-CN`, `fr-CA` or `es-419` to a
/// supported language by its primary subtag. All Chinese variants map to the
/// single (Simplified) Chinese catalogue.
pub fn match_language(range: &str) -> Option<&'static Language> {
    let primary = range
        .split(['-', ';', '='])
        .next()
        .map(str::trim)
        .unwrap_or_default()
        .to_ascii_lowercase();
    if primary.is_empty() || primary == "*" {
        return None;
    }
    LANGUAGES.iter().find(|language| language.code == primary)
}

/// Parses an `Accept-Language` header into (range, quality) pairs ordered by
/// descending quality, keeping the original order for equal qualities.
pub fn parse_accept_language(header: &str) -> Vec<(String, f32)> {
    let mut ranges: Vec<(String, f32)> = header
        .split(',')
        .filter_map(|entry| {
            let mut parts = entry.split(';').map(str::trim);
            let range = parts.next()?.to_string();
            if range.is_empty() {
                return None;
            }
            let quality = parts
                .find_map(|parameter| {
                    let (name, value) = parameter.split_once('=')?;
                    name.trim()
                        .eq_ignore_ascii_case("q")
                        .then(|| value.trim().parse::<f32>().ok())
                        .unwrap_or(None)
                })
                .unwrap_or(1.0);
            Some((range, quality.clamp(0.0, 1.0)))
        })
        .collect();
    ranges.sort_by(|left, right| right.1.total_cmp(&left.1));
    ranges
}

/// Chooses the language for a request: an explicit cookie wins, then the
/// browser's preferences, then English.
pub fn negotiate(cookie: Option<&str>, accept_language: Option<&str>) -> &'static Language {
    if let Some(language) = cookie.and_then(language) {
        return language;
    }
    if let Some(header) = accept_language {
        for (range, quality) in parse_accept_language(header) {
            if quality <= 0.0 {
                continue;
            }
            if let Some(language) = match_language(&range) {
                return language;
            }
        }
    }
    DEFAULT_LANGUAGE
}

/// Axum extractor: the language negotiated for this request.
#[derive(Debug, Clone, Copy)]
pub struct Locale(pub L10n);

impl<S> FromRequestParts<S> for Locale
where
    S: Send + Sync,
{
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(Locale(L10n::new(negotiate_headers(&parts.headers))))
    }
}

impl Deref for Locale {
    type Target = L10n;

    fn deref(&self) -> &L10n {
        &self.0
    }
}

/// Plural-form suffixes used by the client (`tasks.restartBadge.one`,
/// `… .few`, …). The bare key is the `other` form. Only the test-only key
/// scanners below strip these, to compare the catalogues across languages.
#[cfg(test)]
const PLURAL_FORMS: [&str; 6] = ["zero", "one", "two", "few", "many", "other"];

#[cfg(test)]
fn is_plural_form(segment: &str) -> bool {
    PLURAL_FORMS.contains(&segment)
}

/// Strips a plural-form suffix so catalogues may ship only the forms their
/// language needs.
#[cfg(test)]
fn base_key(key: &str) -> &str {
    match key.rsplit_once('.') {
        Some((base, form)) if !base.is_empty() && is_plural_form(form) => base,
        _ => key,
    }
}

pub fn negotiate_headers(headers: &axum::http::HeaderMap) -> &'static Language {
    let cookie = headers
        .get(axum::http::header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .and_then(|cookie| {
            cookie.split(';').find_map(|part| {
                let (name, value) = part.trim().split_once('=')?;
                (name == COOKIE).then(|| value)
            })
        });
    negotiate(
        cookie,
        headers
            .get(axum::http::header::ACCEPT_LANGUAGE)
            .and_then(|value| value.to_str().ok()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn code(language: &Language) -> &'static str {
        language.code
    }

    #[test]
    fn accept_language_is_parsed_and_ordered_by_quality() {
        let parsed = parse_accept_language("fr-CH;q=0.8, fr;q=0.9, en-US, *;q=0.5, broken;q=x");
        assert_eq!(
            parsed,
            vec![
                ("en-US".to_string(), 1.0),
                ("broken".to_string(), 1.0),
                ("fr".to_string(), 0.9),
                ("fr-CH".to_string(), 0.8),
                ("*".to_string(), 0.5),
            ]
        );
        assert!(parse_accept_language("").is_empty());
    }

    #[test]
    fn negotiation_prefers_cookie_then_browser_then_default() {
        assert_eq!(code(negotiate(None, None)), "en");
        assert_eq!(code(negotiate(Some("xx"), Some("ru"))), "ru");
        assert_eq!(code(negotiate(Some("es"), Some("ru"))), "es");
        assert_eq!(code(negotiate(None, Some("zh-CN,zh;q=0.9"))), "zh");
        assert_eq!(code(negotiate(None, Some("ar-EG;q=0.7, de;q=0.9"))), "ar");
        assert_eq!(code(negotiate(None, Some("de;q=0.9, *;q=0.5"))), "en");
        // A range the user explicitly disabled never matches.
        assert_eq!(code(negotiate(None, Some("fr;q=0, ru"))), "ru");
        assert_eq!(code(match_language("ZH-hant").unwrap()), "zh");
        assert!(match_language("pt-BR").is_none());
    }

    #[test]
    fn every_language_ships_the_same_keys() {
        let catalogue = Catalogue::global();
        let english = catalogue.base_keys("en");
        assert!(english.len() > 300, "catalogue looks incomplete");
        for language in LANGUAGES {
            let keys = catalogue.base_keys(language.code);
            let missing: Vec<&str> = english
                .iter()
                .copied()
                .filter(|key| !keys.contains(key))
                .collect();
            let extra: Vec<&str> = keys
                .iter()
                .copied()
                .filter(|key| !english.contains(key))
                .collect();
            assert!(
                missing.is_empty() && extra.is_empty(),
                "{}: missing {missing:?} extra {extra:?}",
                language.code
            );
        }
    }

    #[test]
    fn plural_suffixes_are_stripped_but_only_for_known_forms() {
        assert_eq!(base_key("tasks.restartBadge.few"), "tasks.restartBadge");
        assert_eq!(base_key("tasks.restartBadge"), "tasks.restartBadge");
        // A real key that merely ends in a form-like word keeps its own base.
        assert_eq!(base_key("tasks.category.other"), "tasks.category");
        assert_eq!(base_key("tasks.phase.idle"), "tasks.phase.idle");
    }

    #[test]
    fn messages_have_consistent_placeholders() {
        let catalogue = Catalogue::global();
        let placeholders = |text: &str| -> Vec<String> {
            let mut names: Vec<String> = text
                .match_indices('{')
                .filter_map(|(start, _)| {
                    let end = text[start..].find('}')? + start;
                    Some(text[start + 1..end].to_string())
                })
                .collect();
            names.sort_unstable();
            names
        };
        let reference_keys = catalogue.base_keys("en");
        for language in LANGUAGES {
            for key in catalogue.keys(language.code) {
                let base = base_key(key);
                let expected = placeholders(catalogue.text(DEFAULT_LANGUAGE, base));
                let translated = placeholders(catalogue.text(language, key));
                assert_eq!(
                    expected,
                    translated,
                    "{code}:{key} placeholder mismatch",
                    code = language.code
                );
            }
        }
        assert!(reference_keys.iter().all(|key| !key.is_empty()));
    }

    #[test]
    fn placeholders_are_replaced_and_missing_keys_stay_visible() {
        let l10n = L10n::default();
        assert!(l10n.trf("api.batch_started", &[("n", "3")]).contains('3'));
        assert_eq!(l10n.tr("does.not.exist"), "does.not.exist");
    }

    /// Every dotted string literal in the sources whose first segment is a
    /// catalogue namespace must name a catalogue key; a typo would otherwise
    /// reach the UI as the raw key.
    #[test]
    fn every_key_referenced_by_the_sources_exists() {
        let catalogue = Catalogue::global();
        let english = catalogue.base_keys("en");
        let sources = collect_sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"));
        assert!(sources.len() > 20, "source walk came up short");
        for (path, text) in &sources {
            for literal in string_literals(text) {
                let Some((namespace, _)) = literal.split_once('.') else {
                    continue;
                };
                let is_namespace = english
                    .iter()
                    .any(|key| key.starts_with(&format!("{namespace}.")));
                // File names such as config.toml share a namespace by accident.
                if !is_namespace || literal.ends_with(".toml") {
                    continue;
                }
                if literal.ends_with('.') {
                    assert!(
                        english.iter().any(|key| key.starts_with(&literal)),
                        "{}: nothing under {literal}",
                        path.display()
                    );
                } else {
                    assert!(
                        english.contains(&base_key(&literal)),
                        "{}: {literal} is not a catalogue key",
                        path.display()
                    );
                }
            }
        }
    }

    /// Reads every Rust / JS / HTML source below `root` (this file excluded:
    /// its tests quote keys on purpose).
    fn collect_sources(root: &Path) -> Vec<(PathBuf, String)> {
        let mut sources = Vec::new();
        let entries = std::fs::read_dir(root).expect("source directory");
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                sources.extend(collect_sources(&path));
                continue;
            }
            let is_source = matches!(
                path.extension().and_then(|ext| ext.to_str()),
                Some("rs" | "js" | "html")
            );
            let is_this_file = path.file_name().and_then(|name| name.to_str()) == Some("i18n.rs");
            if is_source && !is_this_file {
                let text = std::fs::read_to_string(&path).expect("utf-8 source");
                sources.push((path, text));
            }
        }
        sources
    }

    /// Collects every quoted `a.b.c` token: a quote, key-shaped characters
    /// (letters, digits, `_`, `.`, at least one dot), a quote — or, for a
    /// template prefix such as `tasks.snackbar.${kind}`, the `${` that follows.
    /// The scan is stateless, so apostrophes inside comments, prose or regular
    /// expressions can never desynchronise it.
    fn string_literals(text: &str) -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        let mut literals = Vec::new();
        let mut index = 0;
        while index < chars.len() {
            if !matches!(chars[index], '"' | '\'' | '`') {
                index += 1;
                continue;
            }
            let start = index + 1;
            let mut end = start;
            while end < chars.len()
                && (chars[end].is_ascii_alphanumeric() || matches!(chars[end], '_' | '.'))
            {
                end += 1;
            }
            let is_template_prefix = end > start
                && chars[end - 1] == '.'
                && chars.get(end) == Some(&'$')
                && chars.get(end + 1) == Some(&'{');
            let closes = end < chars.len() && matches!(chars[end], '"' | '\'' | '`');
            let is_key_shape =
                chars[start].is_ascii_lowercase() && chars[start..end].contains(&'.');
            if (closes || is_template_prefix) && is_key_shape {
                literals.push(chars[start..end].iter().collect());
            }
            index = end;
        }
        literals
    }

    #[test]
    fn string_literals_are_extracted_from_all_quote_styles() {
        let literals = string_literals(
            "t('tasks.title'); t(\"api.sso_required\"); tn(`logs.count`, 1); \
             t(`tasks.snackbar.${kind}`, { name }); t('tasks.phase.' + p); x = 'config.toml'; \
             s = \"escaped \\\" quote\"; let c = '\"'; named(\"config.task_missing_id\"); &'a str",
        );
        assert_eq!(
            literals,
            vec![
                "tasks.title",
                "api.sso_required",
                "logs.count",
                "tasks.snackbar.",
                "tasks.phase.",
                "config.toml",
                "config.task_missing_id",
            ]
        );
    }

    #[test]
    fn text_round_trips_through_serde_and_keeps_legacy_strings() {
        let text = Text::new(
            "step.cleanup.failed",
            &[(
                "error",
                Text::new("err.task.busy", &[("name", "Core".into())]).into(),
            )],
        );
        let json = serde_json::to_string(&text).expect("serialize");
        let back: Text = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, text);
        assert_eq!(back.text(), text.text());
        let french = L10n::new(language("fr").expect("fr"));
        assert_eq!(back.render(&french), text.render(&french));
        assert!(back.render(&french).contains("Core"));

        // A plain string from an older state file loads as raw text.
        let legacy: Text = serde_json::from_str("\"旧消息\"").expect("legacy");
        assert_eq!(legacy.text(), "旧消息");
        assert_eq!(legacy.render(&french), "旧消息");

        // Raw texts stay plain strings on disk.
        let raw = Text::raw("plain");
        assert_eq!(serde_json::to_string(&raw).unwrap(), "\"plain\"");
        assert_eq!(Text::raw("outer").to_string(), "outer");
    }

    #[test]
    fn errors_keep_their_localisable_layers() {
        fn inner() -> anyhow::Result<()> {
            anyhow::bail!(Text::new("err.task.busy", &[("name", "Core".into())]));
        }
        let error = inner()
            .context_text(
                "err.engine.resolve_source",
                &[("provider", "GitHub".into()), ("source", "a/b".into())],
            )
            .expect_err("error");
        let text = Text::from_error(&error);
        let french = L10n::new(language("fr").expect("fr"));
        let rendered = text.render(&french);
        assert!(
            rendered.contains("GitHub") && rendered.contains("Core"),
            "{rendered}"
        );
        assert_ne!(text.text(), rendered);
        assert!(text.text().contains("GitHub") && text.text().contains("Core"));
        // A failure with no catalogue key stays verbatim.
        let plain = anyhow::anyhow!("raw failure");
        assert_eq!(Text::from_error(&plain).render(&french), "raw failure");
        assert_eq!(Text::join(Vec::new()).text(), "");
    }

    /// Every `Text::new("key", …)` and `context_text("key", …)` call must
    /// pass exactly the placeholders its English template declares;
    /// `context_text` additionally receives `error` from the wrapped failure.
    #[test]
    fn text_calls_pass_exactly_the_template_placeholders() {
        let catalogue = Catalogue::global();
        let sources = collect_sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"));
        let mut checked = 0_usize;
        for (path, text) in &sources {
            for (start, wraps_error) in text_call_offsets(text) {
                let Some(args) = balanced_args(text, start) else {
                    continue;
                };
                let Some((key, mut params)) = parse_text_call(args) else {
                    continue;
                };
                let template = catalogue.text(DEFAULT_LANGUAGE, &key);
                assert_ne!(
                    template,
                    key,
                    "{}: {key} is not in the catalogue",
                    path.display()
                );
                let mut expected = template_placeholders(template);
                expected.sort();
                if wraps_error {
                    params.push("error".to_string());
                }
                params.sort();
                assert_eq!(
                    expected,
                    params,
                    "{}: {key} placeholders differ from the call",
                    path.display()
                );
                checked += 1;
            }
        }
        assert!(checked > 250, "only {checked} Text calls were checked");
    }

    /// Byte offset just past the opening parenthesis of every `Text::new(`
    /// and `context_text(` call, with whether it wraps an error.
    fn text_call_offsets(text: &str) -> Vec<(usize, bool)> {
        let mut offsets = Vec::new();
        for (marker, wraps_error) in [("Text::new(", false), ("context_text(", true)] {
            let mut from = 0;
            while let Some(found) = text[from..].find(marker) {
                let start = from + found + marker.len();
                offsets.push((start, wraps_error));
                from = start;
            }
        }
        offsets.sort_unstable();
        offsets
    }

    fn balanced_args(text: &str, start: usize) -> Option<&str> {
        let bytes = text.as_bytes();
        let mut depth = 1_usize;
        let mut index = start;
        let mut in_string = false;
        let mut escaped = false;
        while index < bytes.len() {
            let byte = bytes[index];
            if in_string {
                if escaped {
                    escaped = false;
                } else if byte == b'\\' {
                    escaped = true;
                } else if byte == b'"' {
                    in_string = false;
                }
            } else if byte == b'"' {
                in_string = true;
            } else if byte == b'(' {
                depth += 1;
            } else if byte == b')' {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[start..index]);
                }
            }
            index += 1;
        }
        None
    }

    /// Extracts `"key"` and the `("param", value)` names of a Text call.
    fn parse_text_call(args: &str) -> Option<(String, Vec<String>)> {
        let rest = args.trim_start();
        if !rest.starts_with('"') {
            return None;
        }
        let end = rest[1..].find('"')? + 1;
        let key = rest[1..end].to_string();
        let chars: Vec<char> = rest[end + 1..].chars().collect();
        let mut params = Vec::new();
        let mut depth = 0_usize;
        let mut in_string = false;
        let mut escaped = false;
        let mut index = 0;
        while index < chars.len() {
            let c = chars[index];
            if in_string {
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    in_string = false;
                }
                index += 1;
                continue;
            }
            match c {
                '"' => in_string = true,
                '(' => {
                    if depth == 1 {
                        let mut j = index + 1;
                        while j < chars.len() && chars[j].is_whitespace() {
                            j += 1;
                        }
                        if chars.get(j) == Some(&'"') {
                            let mut k = j + 1;
                            while k < chars.len() && chars[k] != '"' {
                                k += 1;
                            }
                            let name: String = chars[j + 1..k.min(chars.len())].iter().collect();
                            let after = chars
                                .get(k + 1..)
                                .and_then(|tail| tail.iter().find(|c| !c.is_whitespace()));
                            if after == Some(&',')
                                && !name.is_empty()
                                && name.chars().all(|c| {
                                    c.is_ascii_lowercase() || c == '_' || c.is_ascii_digit()
                                })
                            {
                                params.push(name);
                            }
                        }
                    }
                    depth += 1;
                }
                '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth = depth.saturating_sub(1),
                _ => {}
            }
            index += 1;
        }
        Some((key, params))
    }

    fn template_placeholders(template: &str) -> Vec<String> {
        let mut names = Vec::new();
        let mut rest = template;
        while let Some(open) = rest.find('{') {
            let Some(close) = rest[open..].find('}') else {
                break;
            };
            names.push(rest[open + 1..open + close].to_string());
            rest = &rest[open + close + 1..];
        }
        names
    }
}
