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
    let search = Search::new(query, sources)?;
    if !replace && kb.read(topic).is_ok() {
        bail!("the topic '{topic}' exists already; import with --replace to overwrite it");
    }
    let call = CallContext::local(Purpose::KnowledgeImport);
    let found = search.run(work, &call, keep).await?;
    let saved = (|| {
        if let Some(why) = &found.nothing {
            bail!("nothing was imported, and the topic '{topic}' was not written. {why}");
        }
        kb.write(topic, &found.text, SOURCE)?;
        let cut = found.cut.as_ref().map(|line| {
            let advice = if keep.chars < MAX_CAP {
                format!(
                    "Import again keeping more characters (up to {}), or asking for fewer \
                     results.",
                    thousands(MAX_CAP as u64)
                )
            } else {
                "That is the most an import keeps: import again with a narrower query, or \
                 asking for fewer results."
                    .to_owned()
            };
            format!("{line} {advice}")
        });
        Ok(Imported {
            topic: topic.to_owned(),
            kept: found.kept,
            withheld: found.withheld,
            labels: found.labels.clone(),
            fallback_note: found.fallback_note,
            cut,
            not_asked: found.not_asked,
        })
    })();
    match found.fallback_note {
        Some(note) => saved.context(note),
        None => saved,
    }
}

/// A cited Work IQ search, checked before anything is asked: its query, on one line and at
/// most [`WORKIQ_QUERY_CHARS`] characters, and where it looks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Search {
    query: String,
    strategy: &'static str,
    capabilities: Vec<&'static str>,
}

/// What a [`Search`] found, as a knowledge topic keeps it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// The topic's text: the query and the day it was retrieved in front matter, then the
    /// results kept, marked as Microsoft 365 content with their labels (see [`with_mark`]).
    pub text: String,
    /// Results kept.
    pub kept: usize,
    /// Results left out: blocked, or without a protection status.
    pub withheld: usize,
    /// The labels of the results kept (`unknown` for one without label information).
    pub labels: Vec<String>,
    /// What to tell the owner when the search fell back to grounding.
    pub fallback_note: Option<&'static str>,
    /// When the text was cut to stay within the size kept: where, and about how much wasn't
    /// kept (the line the text ends with, without its brackets).
    pub cut: Option<String>,
    /// Results left out because fewer were asked for (the least relevant ones).
    pub not_asked: usize,
    /// Why nothing was kept, when no result was: the text is then no topic's.
    pub nothing: Option<String>,
}

impl Search {
    /// A search for `query` over `sources` (as `workiq=` takes them; none: `all`), refused,
    /// saying why, without a query or with sources Work IQ doesn't know.
    pub fn new(query: &str, sources: Option<&str>) -> Result<Self> {
        let query = query.split_whitespace().collect::<Vec<_>>().join(" ");
        if query.is_empty() {
            bail!("a Work IQ import needs a query: --query \"what to look for\"");
        }
        let query: String = query.chars().take(WORKIQ_QUERY_CHARS).collect();
        let sources = parse_workiq_sources(sources.unwrap_or("all"))?;
        let Some((strategy, capabilities)) = workiq_request_for(&sources) else {
            bail!("a Work IQ import needs sources");
        };
        Ok(Self {
            query,
            strategy,
            capabilities,
        })
    }

    /// The query, as it is sent.
    pub fn query(&self) -> &str {
        &self.query
    }

    /// Searches through `work` on behalf of `call`, keeping what `keep` says of what it found.
    /// An error reading what it found says when the search fell back to grounding.
    pub async fn run(
        &self,
        work: &dyn WorkContext,
        call: &CallContext,
        keep: Keep,
    ) -> Result<Found> {
        keep.check()?;
        let mut fallback_note = None;
        let (query, strategy) = (&self.query, self.strategy);
        let result = retrieve_with_fallback(work, call, query, strategy, &self.capabilities, |n| {
            fallback_note = Some(n);
        })
        .await?;
        let section =
            retrieval_section_keeping(&result, &Audience::Local, keep.chars, keep.results);
        let section = match (section, fallback_note) {
            (Ok(section), _) => section,
            (Err(e), Some(note)) => return Err(e.context(note)),
            (Err(e), None) => return Err(e),
        };
        let nothing = (section.kept == 0).then(|| {
            section
                .withheld
                .line()
                .unwrap_or_else(|| "Work IQ found nothing for the query.".to_owned())
        });
        let retrieved = chrono::Local::now().format("%Y-%m-%d");
        let text = format!(
            "---\nquery: {query}\nretrieved: {retrieved}\n---\n{}",
            section.text
        );
        let cut = section.cut_line(keep.chars).map(|line| {
            line.trim_start_matches('[')
                .trim_end_matches(']')
                .to_owned()
        });
        Ok(Found {
            text: with_mark(&text, &section.labels),
            kept: section.kept,
            withheld: section.withheld.total(),
            labels: section.labels,
            fallback_note,
            cut,
            not_asked: section.not_asked,
            nothing,
        })
    }
}
