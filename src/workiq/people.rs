//! Owner-local directory suggestions for Chat. Work IQ's People retrieval facet gives
//! `web.title`, not an address, so read just the directory fields needed for a suggestion.
//! And whether an address is a member's of the organization ([`member`]), for the people that
//! messages to code owners mention (#4783).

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
/// How long [`member`] waits, which also starts the Work IQ CLI.
const MEMBER_WAIT: Duration = Duration::from_secs(60);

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

/// The directory's entries at `path`.
async fn entries(client: &Client, path: &str) -> Result<Vec<Value>> {
    let result = client.fetch(&[path]).await?;
    ensure!(
        !result.is_error && !super::gateway::withheld_anywhere(&result),
        "Work IQ gave no directory entries"
    );
    let response = result
        .structured_content
        .context("Missing directory reply")?;
    let entity = &response["results"][0];
    ensure!(
        number(entity.get("statusCode")) == Some(200),
        "Work IQ didn't let the directory be read"
    );
    let data = &entity["data"];
    let rows = data.get("value").unwrap_or(data).as_array();
    Ok(rows.context("Missing directory entries")?.clone())
}

/// A member of the account's organization, as its directory has them.
pub(crate) struct Member {
    /// Their Microsoft Entra object ID.
    pub id: String,
    pub name: String,
    /// The address they were looked up by, as the directory writes it.
    pub address: String,
}

fn member_path(address: &str) -> String {
    let address = encode(&address.replace('\'', "''"));
    format!(
        "/users?$select=id,displayName,mail,userPrincipalName,userType&$top={LIMIT}&\
         $filter=userType%20eq%20'Member'%20and%20(mail%20eq%20'{address}'\
         %20or%20userPrincipalName%20eq%20'{address}')"
    )
}

/// `row` when it is a member whose mail or sign-in address is exactly `address`. An account of
/// another organization can be a member too: its sign-in name then has `#EXT#`, and it isn't one
/// here, as its mail leaves the organization.
fn member_of(row: &Value, address: &str) -> Option<Member> {
    let found = ["mail", "userPrincipalName"]
        .iter()
        .filter_map(|key| row[key].as_str())
        .find(|known| known.eq_ignore_ascii_case(address))?;
    let id = row["id"].as_str()?;
    let id_ok = id.len() == 36 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    let signs_in = row["userPrincipalName"].as_str()?.to_ascii_lowercase();
    let own = row["userType"] == "Member" && !signs_in.contains("#ext#");
    (own && id_ok).then(|| Member {
        id: id.to_owned(),
        name: super::notice::clean(row["displayName"].as_str().unwrap_or_default()),
        address: found.to_owned(),
    })
}

/// The one member of the organization of `profile`'s account with `address`; `None` when it has
/// none, as for a guest. It counts as a search for people.
pub(crate) async fn member(profile: &Profile, address: &str) -> Result<Option<Member>> {
    let mut members = Members::new(profile, Purpose::PeopleSearch);
    members.find(address).await
}

/// Looks up members of the organization of `profile`'s account, all through one connection.
pub(crate) struct Members<'a> {
    profile: &'a Profile,
    /// What the look-ups are for, and so which daily budget counts them.
    purpose: Purpose,
    client: Option<Client>,
}

impl<'a> Members<'a> {
    pub(crate) fn new(profile: &'a Profile, purpose: Purpose) -> Self {
        Self {
            profile,
            purpose,
            client: None,
        }
    }

    /// The one member with `address`, as [`member`] has them. The audit doesn't say for whom.
    pub(crate) async fn find(&mut self, address: &str) -> Result<Option<Member>> {
        let audit = Audit::for_profile(self.profile);
        let call = CallContext::local(self.purpose.clone());
        let pending = audit.begin(&call, "fetch", &json!({ "query": "" }))?;
        let found = tokio::time::timeout(MEMBER_WAIT, async {
            let client = match &mut self.client {
                Some(client) => client,
                none => none.insert(super::connect(self.profile)?),
            };
            client.offered_tool("fetch").await?;
            entries(client, &member_path(address)).await
        })
        .await
        .context("Work IQ took too long to answer")
        .and_then(|rows| rows);
        pending.finish_private(found.is_ok());
        let mut members: Vec<Member> = found?
            .iter()
            .filter_map(|row| member_of(row, address))
            .collect();
        ensure!(
            members.len() < 2,
            "the directory has several people with that address"
        );
        Ok(members.pop())
    }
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
    let mut cli_reads = false;
    let searched = tokio::time::timeout(WAIT, async {
        let client = Directory::client(kept, profile)?;
        client.offered_tool("fetch").await?;
        cli_reads = client.is_cli();
        let rows = entries(client, &directory_path(query)).await?;
        Ok(Some(rows.iter().filter_map(person).take(LIMIT).collect()))
    })
    .await;
    // The CLI goes on with a read nobody waits for, so stop it before another search starts.
    // One still starting is kept: the next search may find it ready.
    if searched.is_err() && cli_reads {
        *kept = None;
    }
    let result = searched?;
    pending.finish_private(result.is_ok());
    result
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use super::*;
    use crate::profile::WorkIqConnection;
    use crate::workiq::stdio::{NoToken, StdioTransport};

    const SLOW_CLI: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/workiq_slow_mcp.py"
    );

    /// A profile signed in through the CLI, and its kept connection to Python run with
    /// `args` in place of the CLI.
    fn signed_in(root: &Path, args: &[&str]) -> (Profile, Option<Directory>) {
        let account = WorkIqAccount {
            connection: WorkIqConnection::Cli {
                account: None,
                program: None,
            },
            upn: "alice@contoso.com".into(),
            display_name: "Alice Smith".into(),
            tenant_id: "tenant".into(),
            added: 0,
        };
        let mut profile = Profile::open_in(root, "alice").unwrap();
        profile.config.workiq = Some(account.clone());
        profile.save().unwrap();
        let python = if cfg!(windows) { "python" } else { "python3" };
        let transport = StdioTransport::with_command(python, args, None);
        let client = Client::with_transport(Arc::new(transport), Arc::new(NoToken));
        (profile, Some(Directory { account, client }))
    }

    /// #4783: only an account of the organization itself counts: not a guest, nor one of another
    /// organization that the directory lists as a member.
    #[test]
    fn only_an_account_of_the_organization_itself_is_a_member() {
        let row = |mail: &str, signs_in: &str, kind: &str| {
            json!({ "id": "a11a0000-0000-4000-8000-000000000001", "displayName": "Gil Park",
                "mail": mail, "userPrincipalName": signs_in, "userType": kind })
        };
        let (gil, own) = ("gil@fabrikam.example", "gil@contoso.example");
        let external = "gil_fabrikam.example#EXT#@contoso.example";
        assert!(member_of(&row(own, own, "Member"), "Gil@contoso.example").is_some());
        for (mail, signs_in, kind) in [
            (gil, external, "Member"),
            (gil, external, "Guest"),
            (own, own, "Guest"),
        ] {
            let found = member_of(&row(mail, signs_in, kind), mail);
            assert!(found.is_none(), "{mail} {signs_in} {kind}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_search_that_times_out_stops_the_cli_reading_for_it_but_not_one_still_starting() {
        let (slow, starting) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let plan = json!({ directory_path("Ana"): { "delay_ms": 11_000 } });
        std::fs::write(slow.path().join("plan.json"), plan.to_string()).unwrap();
        let (reader, mut reading) =
            signed_in(slow.path(), &[SLOW_CLI, slow.path().to_str().unwrap()]);
        let (starter, mut unready) =
            signed_in(starting.path(), &["-c", "import time; time.sleep(60)"]);
        // On a busy machine Python can take longer to start than a search waits.
        let ready = &reading.as_ref().unwrap().client;
        ready.offered_tool("fetch").await.unwrap();

        let (read, started) = tokio::join!(
            search(&mut reading, &reader, "Ana"),
            search(&mut unready, &starter, "Ana"),
        );
        for late in [read.err(), started.err()] {
            assert!(late.unwrap().is::<tokio::time::error::Elapsed>());
        }
        assert!(unready.is_some(), "a CLI still starting is kept");
        assert!(reading.is_none(), "the next search starts another CLI");

        // Past the time the CLI would have answered, had it gone on reading.
        tokio::time::sleep(Duration::from_secs(5)).await;
        let record = std::fs::read_to_string(slow.path().join("calls.jsonl")).unwrap();
        assert!(record.contains(r#""event": "received""#), "{record}");
        assert!(!record.contains(r#""event": "answered""#), "{record}");
    }
}
