//! Owner-local directory suggestions for Chat. Work IQ's People retrieval facet gives
//! `web.title`, not an address, so read just the directory fields needed for a suggestion.

use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::{Value, json};

use super::account::encode;
use super::audit::{Audit, CallContext, Purpose};
use super::document::number;
use crate::profile::Profile;

const LIMIT: usize = 8;
const WAIT: Duration = Duration::from_secs(8);

#[derive(Serialize)]
pub(crate) struct Person {
    name: String,
    title: String,
    address: String,
}

fn directory_path(query: &str) -> String {
    // Escape the OData string literal before encoding it as part of a URL.
    let prefix = encode(&query.replace('\'', "''"));
    format!(
        "/users?$select=displayName,jobTitle,mail,userType&$top={LIMIT}&\
         $filter=userType%20eq%20'Member'%20and%20(startswith(displayName,'{prefix}')\
         %20or%20startswith(surname,'{prefix}')%20or%20startswith(mail,'{prefix}'))"
    )
}

fn person(row: &Value) -> Option<Person> {
    let name = row["displayName"].as_str()?.trim();
    let address = row["mail"].as_str()?.trim();
    let title = row["jobTitle"].as_str().unwrap_or_default().trim();
    // The name becomes part of a Markdown question. Don't let a directory entry
    // insert links, mentions, issue references or invisible changes of direction.
    if row["userType"] != "Member"
        || name.is_empty()
        || name.contains(['@', '#', '<', '>', '[', ']', '`', '\\', ':', '*', '_'])
        || name
            .chars()
            .chain(title.chars())
            .any(|c| c.is_control() || crate::hidden::is_format(c))
        || !crate::chat_actions::is_address(address)
    {
        return None;
    }
    Some(Person {
        name: name.to_owned(),
        title: title.to_owned(),
        address: address.to_owned(),
    })
}

pub(crate) async fn search(profile: &Profile, query: &str) -> Result<Vec<Person>> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    ensure!(query.chars().count() <= 128 && !query.chars().any(char::is_control));

    // Hold the usual daily budget slot, but don't fingerprint a short, guessable prefix
    // (or the Graph path containing it) in the audit.
    let audit = Audit::for_profile(profile);
    let call = CallContext::local(Purpose::ChatAction);
    let pending = audit.begin(&call, "fetch", &json!({ "query": "" }))?;
    let result = tokio::time::timeout(WAIT, async {
        let client = super::connect(profile)?;
        let result = client.fetch(&[&directory_path(query)]).await?;
        ensure!(!result.is_error && !super::gateway::withheld_anywhere(&result));
        let response = result
            .structured_content
            .context("Missing directory reply")?;
        let entity = &response["results"][0];
        ensure!(number(entity.get("statusCode")) == Some(200));
        let data = &entity["data"];
        let rows = data
            .get("value")
            .unwrap_or(data)
            .as_array()
            .context("Missing directory entries")?;
        Ok(rows.iter().filter_map(person).take(LIMIT).collect())
    })
    .await?;
    pending.finish_private(result.is_ok());
    result
}
