//! The Teams channels where a policy refused the last message posted in them with an account:
//! its owner's check (see [`super::write_check::ChannelCheck`]) or a message to code owners
//! ([`crate::approval_messages`]). They are in `workiq-channel-refusals.json` in the folder of
//! the profile that holds the account, owner-only. A refusal is a decision, so it holds until a
//! later check posts in that channel; any other answer changes nothing.

use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::write_check::ChannelReport;
use crate::profile::{Profile, WorkIqAccount};
use crate::store::FileLock;

const FILE: &str = "workiq-channel-refusals.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Refusal {
    upn: String,
    tenant_id: String,
    channel_id: String,
}

impl Refusal {
    fn is_of(&self, account: &WorkIqAccount) -> bool {
        self.upn.eq_ignore_ascii_case(&account.upn) && self.tenant_id == account.tenant_id
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Refusals {
    #[serde(default)]
    refused: Vec<Refusal>,
}

/// Where `holder`, the profile that holds the account, keeps them.
pub fn path(holder: &Profile) -> PathBuf {
    holder.dir.join(FILE)
}

/// The IDs of the channels where `holder`'s `account` was refused. While the file can't be read,
/// none is known.
pub fn of(holder: &Profile, account: &WorkIqAccount) -> Vec<String> {
    let kept: Refusals = crate::inbox::read(&path(holder)).unwrap_or_default();
    kept.refused
        .into_iter()
        .filter(|refusal| refusal.is_of(account))
        .map(|refusal| refusal.channel_id)
        .collect()
}

/// Keeps what `report`, of a check with `holder`'s `account`, says of its channel.
pub fn keep(holder: &Profile, account: &WorkIqAccount, report: &ChannelReport) -> Result<()> {
    if !report.denied && !report.posted() {
        return Ok(());
    }
    note(holder, account, &report.channel_id, report.denied)
}

/// Keeps that `holder`'s `account` was `denied` a message in channel `channel_id`, or posted
/// one there.
pub(super) fn note(
    holder: &Profile,
    account: &WorkIqAccount,
    channel_id: &str,
    denied: bool,
) -> Result<()> {
    let path = path(holder);
    let _lock = FileLock::acquire(&path)?;
    let mut kept: Refusals = crate::inbox::read(&path)?;
    let same = |refusal: &Refusal| refusal.is_of(account) && refusal.channel_id == channel_id;
    let known = kept.refused.iter().any(same);
    if known == denied {
        return Ok(());
    }
    if denied {
        kept.refused.push(Refusal {
            upn: account.upn.clone(),
            tenant_id: account.tenant_id.clone(),
            channel_id: channel_id.to_owned(),
        });
    } else {
        kept.refused.retain(|refusal| !same(refusal));
    }
    crate::inbox::write(&path, &kept)
}
