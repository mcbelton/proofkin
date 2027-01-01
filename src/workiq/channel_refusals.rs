//! The Teams channels where a policy refused the last message posted in them with an account:
//! its owner's check (see [`super::write_check::ChannelCheck`]) or a message to code owners
//! ([`crate::approval_messages`]). They are in `workiq-channel-refusals.json` in the folder of
//! the profile that holds the account, owner-only, each with the reason and the fix the answer
//! gave. A refusal is a decision, so it holds until a later check posts in that channel; any
//! other answer changes nothing.

use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::write_check::{Answer, ChannelReport};
use crate::profile::{Profile, WorkIqAccount};
use crate::store::FileLock;

const FILE: &str = "workiq-channel-refusals.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refusal {
    upn: String,
    tenant_id: String,
    pub channel_id: String,
    /// Why it was refused and what changes that, in the answer's words; empty when an older
    /// release kept it.
    #[serde(default)]
    pub why: String,
    #[serde(default)]
    pub fix: String,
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

/// The refusals of `holder`'s `account`, one for a channel. An error says that they can't be
/// read: any channel may have one then.
pub fn of(holder: &Profile, account: &WorkIqAccount) -> Result<Vec<Refusal>> {
    let kept: Refusals = crate::inbox::read(&path(holder))?;
    Ok(kept
        .refused
        .into_iter()
        .filter(|refusal| refusal.is_of(account))
        .collect())
}

/// Checks that a refusal could be kept for `holder` now, by saving those it has again.
pub(super) fn check_saves(holder: &Profile) -> Result<()> {
    let path = path(holder);
    let _lock = FileLock::acquire(&path)?;
    let kept: Refusals = crate::inbox::read(&path)?;
    crate::inbox::write(&path, &kept)
}

/// Keeps what `report`, of a check with `holder`'s `account`, says of its channel.
pub fn keep(holder: &Profile, account: &WorkIqAccount, report: &ChannelReport) -> Result<()> {
    note(holder, account, &report.channel_id, &report.answer)
}

/// Keeps what `answer`, to a message of `holder`'s `account` in channel `channel_id`, says of
/// it: that the policy refused it, or that it was posted.
pub(super) fn note(
    holder: &Profile,
    account: &WorkIqAccount,
    channel_id: &str,
    answer: &Answer,
) -> Result<()> {
    let refusal = match answer {
        Answer::Refused {
            why,
            fix,
            policy: true,
            ..
        } => Some(Refusal {
            upn: account.upn.clone(),
            tenant_id: account.tenant_id.clone(),
            channel_id: channel_id.to_owned(),
            why: why.clone(),
            fix: fix.clone(),
        }),
        Answer::Posted { .. } => None,
        _ => return Ok(()),
    };
    let path = path(holder);
    let _lock = FileLock::acquire(&path)?;
    let mut kept: Refusals = crate::inbox::read(&path)?;
    let same = |refusal: &Refusal| refusal.is_of(account) && refusal.channel_id == channel_id;
    if kept.refused.iter().find(|kept| same(kept)) == refusal.as_ref() {
        return Ok(());
    }
    kept.refused.retain(|refusal| !same(refusal));
    kept.refused.extend(refusal);
    crate::inbox::write(&path, &kept)
}
