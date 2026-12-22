//! Word and PDF files the owner picks from Microsoft 365 to attach to a message (#1840), through
//! Work IQ with the profile's account: found by what they are about ([`find`]), told before
//! they are sent ([`crate::workiq::document::picked`]), and read when the message is
//! ([`read`]). Their text is read on this agent as a sent document's is (see [`super::read`]),
//! and they keep their sensitivity label, so they follow the rules of imported knowledge: no
//! peer whose grant lacks the label gets one (see [`super::refusal`]), and one can't be saved
//! as a topic shared beyond it (see [`super::topic`]).

use anyhow::{Context, Result, bail};
use serde::Serialize;

use super::{AttachedText, NewDocument};
use crate::workiq::audit::{CallContext, Purpose};
use crate::workiq::content::{Audience, UNKNOWN};
use crate::workiq::context::WorkContext;
use crate::workiq::document::{self, Picked};

/// The most files a search offers.
const MAX_FOUND: usize = 25;
/// How much of a search's result text is looked through for files, in characters: only their
/// names, links and labels are kept.
const SEARCH_CAP: usize = 64_000;

/// A Word or PDF file on SharePoint or OneDrive Work IQ found, for the owner to pick.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Found {
    pub name: String,
    pub url: String,
    /// Its sensitivity label as Work IQ reports it (`unlabeled`, or `no label information`).
    pub label: String,
}

/// The Word and PDF files on SharePoint and OneDrive Work IQ finds for `query`, with the
/// profile's account, for the owner to pick from: by name, link and label, never their text.
pub async fn find(work: &dyn WorkContext, query: &str) -> Result<Vec<Found>> {
    find_in(work, query, Purpose::Attachment).await
}

pub(crate) async fn find_in(
    work: &dyn WorkContext,
    query: &str,
    purpose: Purpose,
) -> Result<Vec<Found>> {
    let query = query.split_whitespace().collect::<Vec<_>>().join(" ");
    if query.is_empty() {
        bail!("say what the file is about, or part of its name");
    }
    let query: String = query
        .chars()
        .take(crate::plan::WORKIQ_QUERY_CHARS)
        .collect();
    let call = CallContext::local(purpose);
    let files = ["OneDriveAndSharePoint"];
    let result = crate::workiq::context::retrieve_with_fallback(
        work,
        &call,
        &query,
        "grounding",
        &files,
        |_| {},
    )
    .await?;
    let section = crate::workiq::content::retrieval_section_keeping(
        &result,
        &Audience::Local,
        SEARCH_CAP,
        Some(MAX_FOUND),
    )?;
    Ok(section
        .sources
        .into_iter()
        .filter_map(|source| {
            let url = source.link?;
            let path = reqwest::Url::parse(&url).ok()?.path().to_ascii_lowercase();
            let picked = path.ends_with(".docx") || path.ends_with(".pdf");
            (picked && crate::workiq::document::share_path(&url).is_ok()).then_some(Found {
                name: source.title,
                url,
                label: source.label,
            })
        })
        .collect())
}

/// The Word or PDF file at the SharePoint or OneDrive link `url`, read through `work` and turned
/// into text on this agent as a sent document is (see [`super::read`]), with its sensitivity
/// label: `unlabeled` when Work IQ says it has none, and `unknown` when it gave no label
/// information, which no peer may have.
pub async fn read(work: &dyn WorkContext, url: &str) -> Result<AttachedText> {
    let (picked, bytes) = document::picked_content(work, url).await?;
    as_attachment(picked, bytes).await
}

/// Check the current label both when picking a file and again before reading its content.
pub(crate) async fn pick_for_standin(
    work: &dyn WorkContext,
    url: &str,
    standin: &crate::standin::StandIn,
) -> Result<Picked> {
    let call = CallContext::local(Purpose::StandIn);
    let picked = document::picked_in(work, url, &call).await?;
    let label = picked.label.as_deref().unwrap_or(UNKNOWN);
    if label.eq_ignore_ascii_case(UNKNOWN) {
        bail!(
            "{} has unknown sensitivity: the stand-in's askers may not get content without \
             label information",
            picked.name
        );
    }
    let allowed = standin.labels();
    if !allowed.iter().any(|name| name.eq_ignore_ascii_case(label)) {
        bail!(
            "{} has sensitivity label {label}, which the stand-in's askers may not get",
            picked.name
        );
    }
    Ok(picked)
}

pub(super) async fn read_for_standin(
    work: &dyn WorkContext,
    url: &str,
    standin: &crate::standin::StandIn,
) -> Result<AttachedText> {
    let picked = pick_for_standin(work, url, standin).await?;
    let call = CallContext::local(Purpose::StandIn);
    let bytes = document::picked_bytes(work, &picked, &call).await?;
    as_attachment(picked, bytes).await
}

async fn as_attachment(picked: Picked, bytes: Vec<u8>) -> Result<AttachedText> {
    let label = picked.label.unwrap_or_else(|| UNKNOWN.to_owned());
    let document = NewDocument::new(picked.name.clone(), bytes);
    let mut read =
        tokio::task::spawn_blocking(move || super::read(std::slice::from_ref(&document)))
            .await
            .context("reading the file stopped")??;
    let attached = read
        .pop()
        .with_context(|| format!("{} gave no text", picked.name))?;
    Ok(attached.with_labels(vec![label]))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use data_encoding::BASE64;
    use serde_json::{Value, json};

    use super::*;
    use crate::docx::tests::{docx, para};
    use crate::workiq::client::ToolResult;
    use crate::workiq::content::UNLABELED;

    const WORD: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
    const LINK: &str = "https://contoso.sharepoint.com/sites/Team/Shared%20Documents/Board.docx";

    /// Work IQ with one file: `fetch` tells it (with its label, if it has one) and `fetch_blob`
    /// gives its content. It keeps the tools called.
    #[derive(Debug)]
    struct OneFile {
        mime: &'static str,
        label: Option<&'static str>,
        bytes: Vec<u8>,
        purpose: Purpose,
        called: Mutex<Vec<&'static str>>,
    }

    fn answer(structured: Value) -> ToolResult {
        ToolResult {
            content: Vec::new(),
            structured_content: Some(structured),
            is_error: false,
            ids: Default::default(),
        }
    }

    #[async_trait]
    impl WorkContext for OneFile {
        async fn retrieve(
            &self,
            _: &CallContext,
            _: &str,
            _: &str,
            _: &[&str],
        ) -> Result<ToolResult> {
            bail!("this Work IQ searches nothing")
        }

        async fn fetch(&self, context: &CallContext, _: &[&str]) -> Result<ToolResult> {
            assert_eq!(context.purpose, self.purpose);
            self.called.lock().unwrap().push("fetch");
            let mut data = json!({
                "name": "Board.docx",
                "size": self.bytes.len(),
                "file": { "mimeType": self.mime },
            });
            if let Some(label) = self.label {
                data["sensitivityLabel"] = json!({ "displayName": label });
            }
            Ok(answer(
                json!({ "results": [{ "statusCode": 200, "data": data }] }),
            ))
        }

        async fn fetch_blob(&self, context: &CallContext, _: &str) -> Result<ToolResult> {
            assert_eq!(context.purpose, self.purpose);
            self.called.lock().unwrap().push("fetch_blob");
            Ok(answer(json!({
                "statusCode": 200,
                "blobName": "Board.docx",
                "contentType": self.mime,
                "sizeBytes": self.bytes.len(),
                "base64Content": BASE64.encode(&self.bytes),
            })))
        }
    }

    fn board(mime: &'static str, label: Option<&'static str>) -> OneFile {
        OneFile {
            mime,
            label,
            bytes: docx(&[para("Title", "Board"), para("", "Revenue is up.")].concat()),
            purpose: Purpose::Attachment,
            called: Mutex::new(Vec::new()),
        }
    }

    #[tokio::test]
    async fn standin_files_use_its_budget_and_check_labels_before_fetching_content() {
        let standin = crate::standin::StandIn::default();
        let file = |label| OneFile {
            purpose: Purpose::StandIn,
            ..board(WORD, label)
        };
        for label in [Some("Confidential"), None] {
            let work = file(label);
            let error = read_for_standin(&work, LINK, &standin).await.unwrap_err();
            assert!(
                error.to_string().contains(label.unwrap_or(UNKNOWN)),
                "{error}"
            );
            assert_eq!(*work.called.lock().unwrap(), ["fetch"]);
        }
        let work = file(Some("general"));
        let read = read_for_standin(&work, LINK, &standin).await.unwrap();
        assert_eq!(read.text, "# Board\n\nRevenue is up.\n");
        assert_eq!(*work.called.lock().unwrap(), ["fetch", "fetch_blob"]);
    }

    fn standin_file(label: Option<&'static str>) -> OneFile {
        OneFile {
            purpose: Purpose::StandIn,
            ..board(WORD, label)
        }
    }

    /// A file Work IQ reports with an empty label is `unlabeled`: read when the stand-in's
    /// labels allow that, refused before its content is fetched when they don't.
    #[tokio::test]
    async fn a_standin_that_allows_unlabeled_reads_a_file_with_an_empty_label() {
        let mut standin = crate::standin::StandIn::default();
        let work = standin_file(Some(""));
        let error = read_for_standin(&work, LINK, &standin).await.unwrap_err();
        assert!(error.to_string().contains(UNLABELED), "{error}");
        assert_eq!(*work.called.lock().unwrap(), ["fetch"]);

        standin.set_labels(&[UNLABELED.to_owned()]).unwrap();
        let work = standin_file(Some(""));
        let read = read_for_standin(&work, LINK, &standin).await.unwrap();
        assert_eq!(read.text, "# Board\n\nRevenue is up.\n");
        assert_eq!(read.labels, Some(vec![UNLABELED.to_owned()]));
        assert_eq!(*work.called.lock().unwrap(), ["fetch", "fetch_blob"]);
    }

    /// Allowing `unlabeled` doesn't let through a file with no label information at all.
    #[tokio::test]
    async fn a_standin_that_allows_unlabeled_still_refuses_a_file_without_label_information() {
        let mut standin = crate::standin::StandIn::default();
        standin.set_labels(&[UNLABELED.to_owned()]).unwrap();
        let work = standin_file(None);
        let error = read_for_standin(&work, LINK, &standin).await.unwrap_err();
        assert!(error.to_string().contains("unknown sensitivity"), "{error}");
        assert_eq!(*work.called.lock().unwrap(), ["fetch"]);
    }

    /// A Word file picked from Microsoft 365 is read as a sent document is, keeping its
    /// sensitivity label, or `unknown` when Work IQ gives no label information; a file of
    /// another type is refused before its content is fetched, and so is a link that isn't a
    /// SharePoint or OneDrive one, before any call.
    #[tokio::test]
    async fn a_picked_file_is_read_as_a_document_keeping_its_sensitivity_label() {
        let labeled = board(WORD, Some("Confidential"));
        let read = read(&labeled, LINK).await.unwrap();
        assert_eq!(read.source, super::super::Source::Document);
        assert_eq!(read.name, "Board.docx");
        assert_eq!(read.text, "# Board\n\nRevenue is up.\n");
        assert_eq!(read.labels, Some(vec!["Confidential".to_owned()]));
        assert_eq!(*labeled.called.lock().unwrap(), ["fetch", "fetch_blob"]);

        let unlabeled = board(WORD, None);
        let read = super::read(&unlabeled, LINK).await.unwrap();
        assert_eq!(read.labels, Some(vec![UNKNOWN.to_owned()]));

        let sheet = board("application/vnd.ms-excel", Some("General"));
        let error = super::read(&sheet, LINK).await.unwrap_err().to_string();
        assert!(error.contains("is not a Word or PDF file"), "{error}");
        assert_eq!(*sheet.called.lock().unwrap(), ["fetch"]);

        let elsewhere = board(WORD, None);
        let error = super::read(&elsewhere, "https://example.com/Board.docx")
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("is not a SharePoint or OneDrive link"),
            "{error}"
        );
        assert!(elsewhere.called.lock().unwrap().is_empty());
    }
}
