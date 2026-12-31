//! The Teams channels where a policy refused the last message an account's owner posted to check
//! them (see [`super::write_check::ChannelCheck`]): `workiq-channel-refusals.json` in the folder
//! of the profile that holds the account, owner-only. A refusal is a decision, so it holds until
//! a later check posts in that channel; any other answer changes nothing.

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
    let path = path(holder);
    let _lock = FileLock::acquire(&path)?;
    let mut kept: Refusals = crate::inbox::read(&path)?;
    let same =
        |refusal: &Refusal| refusal.is_of(account) && refusal.channel_id == report.channel_id;
    let known = kept.refused.iter().any(same);
    if known == report.denied {
        return Ok(());
    }
    if report.denied {
        kept.refused.push(Refusal {
            upn: account.upn.clone(),
            tenant_id: account.tenant_id.clone(),
            channel_id: report.channel_id.clone(),
        });
    } else {
        kept.refused.retain(|refusal| !same(refusal));
    }
    crate::inbox::write(&path, &kept)
}
