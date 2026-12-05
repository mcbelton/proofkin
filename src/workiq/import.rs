//! `proofkin kb import workiq`: keeps what a cited Work IQ search found as a knowledge topic,
//! marked as Microsoft 365 content with the labels of the results kept, so `context=` can use
//! it and the plan check keeps it from peers that may not have it.

use anyhow::{Context, Result, bail};

use super::audit::{CallContext, Purpose};
use super::content::{Audience, DEFAULT_CAP, retrieval_section_keeping};
use super::context::{WorkContext, retrieve_with_fallback};
use crate::knowledge::{KnowledgeBase, with_mark};
use crate::llm::thousands;
use crate::plan::{WORKIQ_QUERY_CHARS, parse_workiq_sources, workiq_request_for};
use crate::profile::validate_name;

/// The note kept with an imported topic.
const SOURCE: &str = "Work IQ retrieve";
/// The most result text an import keeps when the owner asks for more than [`DEFAULT_CAP`].
pub const MAX_CAP: usize = 64_000;
/// The least result text an import may be asked to keep.
pub const MIN_CAP: usize = 1_000;

/// How much of what Work IQ found an import keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keep {
    /// Characters of result text, from [`MIN_CAP`] to [`MAX_CAP`].
    pub chars: usize,
    /// At most this many results, the most relevant ones (none: all).
    pub results: Option<usize>,
}

impl Default for Keep {
    fn default() -> Self {
        Keep {
            chars: DEFAULT_CAP,
            results: None,
        }
    }
}

impl Keep {
    /// Fails, in words the owner can act on, when it is out of bounds.
    pub fn check(&self) -> Result<()> {
        if !(MIN_CAP..=MAX_CAP).contains(&self.chars) {
            bail!(
                "keep from {} to {} characters ({} by default), not {}",
                thousands(MIN_CAP as u64),
                thousands(MAX_CAP as u64),
                thousands(DEFAULT_CAP as u64),
                thousands(self.chars as u64),
            );
        }
        if self.results == Some(0) {
            bail!("ask for at least 1 result, or leave the number of results empty for all");
        }
        Ok(())
    }
}

/// What an import wrote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Imported {
    pub topic: String,
    /// Results kept in the topic.
    pub kept: usize,
    /// Results left out: blocked, or without a protection status.
    pub withheld: usize,
    /// The labels of the results kept (`unknown` for one without label information).
    pub labels: Vec<String>,
    /// What to tell the owner when the import fell back to grounding.
    pub fallback_note: Option<&'static str>,
    /// When the text was cut to stay within the size kept: where, about how much wasn't
    /// kept, and what the owner can do.
    pub cut: Option<String>,
    /// Results left out because fewer were asked for (the least relevant ones).
    pub not_asked: usize,
}

/// Searches Work IQ for `query` over `sources` (as `workiq=` takes them; none: `all`) through
/// `work`, and saves what it found as `topic` in `kb`. An existing topic needs `replace`.
/// Nothing is written when no result was kept.
pub async fn import_knowledge(
    work: &dyn WorkContext,
    kb: &KnowledgeBase,
    topic: &str,
    query: &str,
    sources: Option<&str>,
    replace: bool,
) -> Result<Imported> {
    import_knowledge_keeping(work, kb, topic, query, sources, replace, Keep::default()).await
}

/// [`import_knowledge`], keeping what `keep` says of what Work IQ found.
pub async fn import_knowledge_keeping(
    work: &dyn WorkContext,
    kb: &KnowledgeBase,
    topic: &str,
    query: &str,
    sources: Option<&str>,
    replace: bool,
    keep: Keep,
) -> Result<Imported> {
    validate_name(topic).map_err(|_| anyhow::anyhow!("invalid topic name {topic:?}"))?;
    keep.check()?;
    let query = query.split_whitespace().collect::<Vec<_>>().join(" ");
    if query.is_empty() {
        bail!("a Work IQ import needs a query: --query \"what to look for\"");
    }
    let query: String = query.chars().take(WORKIQ_QUERY_CHARS).collect();
    let sources = parse_workiq_sources(sources.unwrap_or("all"))?;
    if !replace && kb.read(topic).is_ok() {
        bail!("the topic '{topic}' exists already; import with --replace to overwrite it");
    }
    let Some((strategy, capabilities)) = workiq_request_for(&sources) else {
        bail!("a Work IQ import needs sources");
    };

    let call = CallContext::local(Purpose::KnowledgeImport);
    let mut fallback_note = None;
    let result = retrieve_with_fallback(work, &call, &query, strategy, &capabilities, |note| {
        fallback_note = Some(note);
    })
    .await?;
    let saved = retrieval_section_keeping(&result, &Audience::Local, keep.chars, keep.results)
        .and_then(|section| {
            if section.kept == 0 {
                let why = section
                    .withheld
                    .line()
                    .unwrap_or_else(|| "Work IQ found nothing for the query.".to_owned());
                bail!("nothing was imported, and the topic '{topic}' was not written. {why}");
            }

            let retrieved = chrono::Local::now().format("%Y-%m-%d");
            let text = format!(
                "---\nquery: {query}\nretrieved: {retrieved}\n---\n{}",
                section.text
            );
            kb.write(topic, &with_mark(&text, &section.labels), SOURCE)?;
            let cut = section.cut_line(keep.chars).map(|line| {
                let line = line.trim_start_matches('[').trim_end_matches(']');
                let advice = if keep.chars < MAX_CAP {
                    format!(
                        "Import again keeping more characters (up to {}), or asking for \
                         fewer results.",
                        thousands(MAX_CAP as u64)
                    )
                } else {
                    "That is the most an import keeps: import again with a narrower query, \
                     or asking for fewer results."
                        .to_owned()
                };
                format!("{line} {advice}")
            });
            Ok(Imported {
                topic: topic.to_owned(),
                kept: section.kept,
                withheld: section.withheld.total(),
                labels: section.labels,
                fallback_note,
                cut,
                not_asked: section.not_asked,
            })
        });
    match fallback_note {
        Some(note) => saved.context(note),
        None => saved,
    }
}
