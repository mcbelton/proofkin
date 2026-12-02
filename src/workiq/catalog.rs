//! The organization's AI Catalog, as returned by Work IQ's `discover`.

use std::borrow::Cow;
use std::fmt::Write;

use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use reqwest::Url;
use serde_json::Value;

use super::client::ToolResult;
use super::notice::clean_to;
use crate::plugins::{Source, is_sha256};
use crate::redact::redact;

const NOT_CATALOG: &str = "Work IQ's discover answer isn't an AI Catalog";
const MAX_URL_CHARS: usize = 2_048;
const EMPTY_HELP: &str = concat!(
    "Your organization makes skills, plugins and MCP servers available in the ",
    "Microsoft 365 admin center, and chooses who may use them."
);

/// A kind of catalog entry `proofkin plugin discover --type` can ask for.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CatalogType {
    Plugin,
    Skill,
    Mcp,
    Instructions,
}

impl CatalogType {
    pub fn media_type(self) -> &'static str {
        match self {
            Self::Plugin => "application/agent-plugins+zip",
            Self::Skill => "application/agent-skills+zip",
            Self::Mcp => "application/mcp-server-card+json",
            Self::Instructions => "application/vnd.microsoft.agent-instructions+json",
        }
    }

    fn from_media_type(media_type: &str) -> Option<Self> {
        Self::value_variants()
            .iter()
            .copied()
            .find(|ty| ty.media_type().eq_ignore_ascii_case(media_type))
    }

    fn kind(self) -> &'static str {
        match self {
            Self::Plugin => "plugin",
            Self::Skill => "skill",
            Self::Mcp => "MCP server card",
            Self::Instructions => "instructions",
        }
    }
}

/// An AI Catalog read from Work IQ, holding only the fields for display.
#[derive(Debug)]
pub struct Catalog {
    entries: Vec<Entry>,
    skipped: usize,
}

#[derive(Debug)]
struct Entry {
    identifier: String,
    name: Option<String>,
    description: Option<String>,
    version: Option<String>,
    publisher: Option<String>,
    kind: String,
    source: EntrySource,
}

#[derive(Debug)]
enum EntrySource {
    Archive(String),
    Url(String),
    Inline,
}

impl Catalog {
    /// Read AI Catalog 0.x or 1.x. A structured answer takes precedence over its text content.
    pub fn read(result: &ToolResult) -> Result<Self> {
        if result.is_error {
            bail!(NOT_CATALOG);
        }
        let payload = match &result.structured_content {
            Some(payload) => Cow::Borrowed(payload),
            None => result
                .content
                .iter()
                .find(|item| item["type"] == "text")
                .and_then(|item| item["text"].as_str())
                .and_then(|text| serde_json::from_str::<Value>(text).ok())
                .map(Cow::Owned)
                .context(NOT_CATALOG)?,
        };
        let version = payload["specVersion"].as_str().context(NOT_CATALOG)?;
        if !matches!(version.split('.').next(), Some("0" | "1")) {
            let version = clean_to(version, 40);
            bail!("Work IQ answered with an AI Catalog version Proofkin doesn't read: {version}");
        }
        let list = payload["entries"].as_array().context(NOT_CATALOG)?;
        let entries: Vec<Entry> = list.iter().filter_map(Entry::read).collect();
        let skipped = list.len() - entries.len();
        Ok(Catalog { entries, skipped })
    }

    /// The CLI listing for the profile that would import the entries.
    pub fn listing(&self, intent: &str, profile: &str) -> String {
        let count = self.entries.len();
        let intent = clean_to(intent, 200);
        let mut text = String::new();
        if count == 0 {
            let _ = writeln!(
                text,
                r#"Work IQ's catalog has nothing for "{intent}" for this account. {EMPTY_HELP}"#
            );
        } else {
            let noun = if count == 1 { "entry" } else { "entries" };
            let _ = writeln!(
                text,
                r#"Work IQ's catalog has {count} {noun} for "{intent}":"#
            );
        }
        for entry in &self.entries {
            entry.write_listing(&mut text, profile);
        }
        if self.skipped != 0 {
            let _ = writeln!(text);
            if self.skipped == 1 {
                let _ = writeln!(
                    text,
                    "1 entry wasn't a valid AI Catalog entry and isn't shown."
                );
            } else {
                let _ = writeln!(
                    text,
                    "{} entries weren't valid AI Catalog entries and aren't shown.",
                    self.skipped
                );
            }
        }
        text
    }
}

impl Entry {
    fn read(value: &Value) -> Option<Self> {
        let identifier = field(value, "identifier", 200)?;
        let media_type = value["type"].as_str()?;
        let known_type = CatalogType::from_media_type(media_type);
        let kind = known_type.map_or_else(|| clean_to(media_type, 80), |ty| ty.kind().to_owned());
        if kind.is_empty() {
            return None;
        }

        let source = match (value.get("url"), value.get("data")) {
            (Some(url), None) => {
                let mut url = https_url(url.as_str()?)?;
                let archive = matches!(known_type, Some(CatalogType::Plugin | CatalogType::Skill));
                if archive {
                    // The archive fragment is reserved for the pin, not part of the HTTP URL.
                    url.set_fragment(None);
                }
                // Serialization escapes controls and non-ASCII characters. Redact without
                // truncating the URL after percent-encoding, which could break the link.
                let shown = redact(url.as_str()).0;
                if archive {
                    let source = Source::Archive {
                        url: shown,
                        sha256: digest_pin(&value["digest"]),
                    };
                    // The printed command wraps the source in single quotes.
                    EntrySource::Archive(source.spec().replace(char::from(0x27), "%27"))
                } else {
                    EntrySource::Url(shown)
                }
            }
            (None, Some(_)) => EntrySource::Inline,
            _ => return None,
        };
        Some(Entry {
            identifier,
            name: field(value, "displayName", 80),
            description: field(value, "description", 200),
            version: field(value, "version", 40),
            publisher: field(&value["publisher"], "displayName", 80),
            kind,
            source,
        })
    }

    fn write_listing(&self, text: &mut String, profile: &str) {
        let name = self.name.as_deref().unwrap_or(&self.identifier);
        let kind = &self.kind;
        let _ = writeln!(text);
        let _ = write!(text, "{name} ({kind}");
        if let Some(version) = &self.version {
            let _ = write!(text, " {version}");
        }
        text.push(')');
        if let Some(publisher) = &self.publisher {
            let _ = write!(text, " from {publisher}");
        }
        let _ = writeln!(text);
        if let Some(description) = &self.description {
            let _ = writeln!(text, "  {description}");
        }
        let _ = writeln!(text, "  {}", self.identifier);
        match &self.source {
            EntrySource::Archive(source) => {
                let _ = writeln!(
                    text,
                    "  add it: proofkin plugin add '{source}' --profile {profile}"
                );
            }
            EntrySource::Url(url) => {
                let _ = writeln!(text, "  Proofkin can't add {kind} entries yet: {url}");
            }
            EntrySource::Inline => {
                let _ = writeln!(text, "  Proofkin can't add {kind} entries yet: (inline)");
            }
        }
    }
}

fn field(value: &Value, key: &str, max: usize) -> Option<String> {
    let text = clean_to(value[key].as_str()?, max);
    (!text.is_empty()).then_some(text)
}

fn https_url(raw: &str) -> Option<Url> {
    if raw.chars().count() > MAX_URL_CHARS {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    (url.scheme() == "https"
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

fn digest_pin(value: &Value) -> Option<String> {
    let (algorithm, hex) = value.as_str()?.split_once(':')?;
    (algorithm.eq_ignore_ascii_case("sha256") && is_sha256(hex)).then(|| hex.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn structured(payload: Value) -> ToolResult {
        ToolResult {
            structured_content: Some(payload),
            content: Vec::new(),
            is_error: false,
            ids: Default::default(),
        }
    }

    #[test]
    fn catalog_rejects_bad_shapes_and_unsupported_major_versions() {
        for payload in [
            json!([]),
            json!({ "entries": [] }),
            json!({ "specVersion": 1, "entries": [] }),
            json!({ "specVersion": "1.0", "entries": {} }),
        ] {
            let err = Catalog::read(&structured(payload)).unwrap_err();
            assert_eq!(
                err.to_string(),
                "Work IQ's discover answer isn't an AI Catalog"
            );
        }
        let result = structured(json!({ "specVersion": "2.0", "entries": [] }));
        assert_eq!(
            Catalog::read(&result).unwrap_err().to_string(),
            "Work IQ answered with an AI Catalog version Proofkin doesn't read: 2.0"
        );
    }

    #[test]
    fn only_the_first_text_item_can_supply_a_missing_structured_catalog() {
        let payload = json!({
            "specVersion": "0.9",
            "entries": [{ "identifier": "inline-skill", "type": "application/agent-skills+zip", "data": {} }],
        });
        let mut result = structured(json!({ "specVersion": "1.0", "entries": [] }));
        result.content = vec![
            json!({ "type": "image", "data": "ignored" }),
            json!({ "type": "text", "text": payload.to_string() }),
            json!({ "type": "text", "text": "ignored" }),
        ];
        assert!(Catalog::read(&result).unwrap().entries.is_empty());
        result.structured_content = Some(json!([]));
        assert_eq!(Catalog::read(&result).unwrap_err().to_string(), NOT_CATALOG);
        result.structured_content = None;
        let out = Catalog::read(&result).unwrap().listing("review", "boss");
        assert!(
            out.contains("  Proofkin can't add skill entries yet: (inline)"),
            "{out}"
        );
        result
            .content
            .insert(0, json!({ "type": "text", "text": "[]" }));
        assert_eq!(Catalog::read(&result).unwrap_err().to_string(), NOT_CATALOG);
    }

    #[test]
    fn catalog_cleans_redacts_and_bounds_its_fields_and_intent() {
        // Newline, bidirectional and zero-width formatting, escape, and tab.
        let controls: String = [0x0a, 0x202e, 0x2066, 0x200b, 0x1b, 0x09]
            .into_iter()
            .map(|code| char::from_u32(code).unwrap())
            .collect();
        let accented = char::from(0xe9).to_string();
        let ellipsis = char::from_u32(0x2026).unwrap();
        let dirty = |ch: &str| format!("ok{controls}{}", ch.repeat(215));
        let description = format!("ghp_{}{controls}{}", "a".repeat(36), "d".repeat(215));
        let result = structured(json!({
            "specVersion": "1.0",
            "entries": [
                {
                    "identifier": dirty("i"),
                    "type": dirty("t"),
                    "displayName": dirty(&accented),
                    "description": description,
                    "version": dirty("v"),
                    "publisher": { "displayName": dirty("p"), "other": "not the publisher name" },
                    "data": "not displayed",
                },
                { "identifier": "", "type": "ignored", "data": 1 },
            ],
        }));
        let out = Catalog::read(&result).unwrap().listing(&dirty("q"), "boss");
        let clipped = |ch: &str, max: usize| format!("ok {}{ellipsis}", ch.repeat(max - 4));
        let (intent, name, kind) = (clipped("q", 200), clipped(&accented, 80), clipped("t", 80));
        let (version, publisher, id) = (clipped("v", 40), clipped("p", 80), clipped("i", 200));
        let redaction = "[REDACTED:github-token]";
        let description = format!(
            "{redaction} {}{ellipsis}",
            "d".repeat(200 - redaction.len() - 2)
        );
        let expected = format!(
            r#"Work IQ's catalog has 1 entry for "{intent}":

{name} ({kind} {version}) from {publisher}
  {description}
  {id}
  Proofkin can't add {kind} entries yet: (inline)

1 entry wasn't a valid AI Catalog entry and isn't shown.
"#
        );
        assert_eq!(out, expected);
    }

    #[test]
    fn catalog_caps_urls_and_redacts_a_signed_archive_link() {
        let root = Url::parse(crate::workiq::DEFAULT_URL).unwrap();
        let prefix = root.join("archive.zip?name=").unwrap().to_string();
        let at_limit = format!("{prefix}{}", "a".repeat(2_048 - prefix.len()));
        let over_limit = format!("{at_limit}a");
        let accented = char::from(0xe9).to_string();
        let accented_url = format!("{prefix}{}", accented.repeat(2_048 - prefix.len()));
        let secret = "z".repeat(36);
        let signed = root.join(&format!("archive.zip?sig={secret}")).unwrap();
        let result = structured(json!({
            "specVersion": "1.0",
            "entries": [
                { "identifier": "limit", "type": "other", "url": at_limit },
                { "identifier": "too long", "type": "other", "url": over_limit },
                { "identifier": "accented", "type": "application/agent-plugins+zip", "url": accented_url },
                { "identifier": "relative", "type": "other", "url": "archive.zip" },
                { "identifier": "signed", "type": "application/agent-plugins+zip", "url": signed.as_str() },
            ],
        }));
        let catalog = Catalog::read(&result).unwrap();
        assert_eq!(catalog.entries.len(), 3);
        assert_eq!(catalog.skipped, 2);
        let out = catalog.listing("review", "boss");
        assert!(out.contains(&at_limit), "{out}");
        assert!(
            out.contains(Url::parse(&accented_url).unwrap().as_str()),
            "{out}"
        );
        assert!(
            out.contains("archive.zip?sig=[REDACTED:azure-sas]' --profile boss"),
            "{out}"
        );
        assert!(!out.contains(&secret), "{out}");
    }
}
