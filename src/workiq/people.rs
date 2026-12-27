//! Owner-local directory suggestions for Chat. Work IQ's People retrieval facet gives
//! `web.title`, not an address, so read just the directory fields needed for a suggestion.

use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::{Value, json};

use super::account::encode;
use super::audit::{Audit, CallContext, Purpose};
use super::client::Client;
use super::document::number;
use crate::profile::{Profile, WorkIqAccount};

const LIMIT: usize = 8;
/// The fewest characters searched for, as in the page (plan-suggest.js).
const MIN_CHARS: usize = 2;
const WAIT: Duration = Duration::from_secs(8);

#[derive(Serialize)]
pub(crate) struct Person {
    name: String,
    title: String,
    address: String,
}

/// The connection an account's searches share, so each doesn't get a new token, open a new
/// session or start the Work IQ CLI again.
pub(crate) struct Directory {
    account: WorkIqAccount,
    client: Client,
}

impl Directory {
    /// The client kept for the account `profile` uses now; one of another account is dropped.
    fn client<'a>(kept: &'a mut Option<Self>, profile: &Profile) -> Result<&'a Client> {
        let (_, account) = profile.workiq_account()?;
        kept.take_if(|directory| directory.account != account);
        let directory = match kept {
            Some(directory) => directory,
            empty => empty.insert(Directory {
                client: super::connect(profile)?,
                account,
            }),
        };
        Ok(&directory.client)
    }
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

/// The people whose name or mail starts with `query`, through the connection in `kept`; `None`
/// once the day's searches are used up.
pub(crate) async fn search(
    kept: &mut Option<Directory>,
    profile: &Profile,
    query: &str,
) -> Result<Option<Vec<Person>>> {
    let query = query.trim();
    if query.chars().count() < MIN_CHARS {
        return Ok(Some(Vec::new()));
    }
    ensure!(query.chars().count() <= 128 && !query.chars().any(char::is_control));

    // Hold a slot of the searches' daily budget, but don't fingerprint a short, guessable
    // prefix (or the Graph path containing it) in the audit. Only a used-up budget refuses.
    let audit = Audit::for_profile(profile);
    let call = CallContext::local(Purpose::PeopleSearch);
    let Ok(pending) = audit.begin(&call, "fetch", &json!({ "query": "" })) else {
        return Ok(None);
    };
    let result = tokio::time::timeout(WAIT, async {
        let client = Directory::client(kept, profile)?;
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
        Ok(Some(rows.iter().filter_map(person).take(LIMIT).collect()))
    })
    .await?;
    pending.finish_private(result.is_ok());
    result
}
