//! Undoing what the handlers made (#2188): the owner undoes a change a handler made, signed off
//! or on its own, where its host allows (see [`super::act::Action::undo`]): a Teams reply or a
//! comment is deleted, an approval withdrawn (its vote reset on Azure Repos, its review
//! dismissed on GitHub), a filed work item deleted and a filed issue closed. A mail can't be
//! unsent, GitHub keeps a review once it is posted, and a plan that started stops from its card
//! in the web UI: undoing those is refused, saying so.
//!
//! A change is undone once: it is kept as being undone before it is undone (see
//! [`Status::Undoing`]), then as undone, never made again. When its host doesn't undo it, it
//! stays made, saying why; when the agent stops meanwhile, it is kept as made when the agent
//! starts again, saying whether it was undone isn't known (see [`super::policies::settle`]).
//! The Work IQ calls undoing it takes (a Teams reply's) count on its handler's daily Work IQ
//! budget. Each change undone goes in the agent's audit log, as an Inbox change undone, never
//! with what it says (see [`crate::audit::InboxActRecord`]).

use anyhow::Result;
use serde_json::Value;

use super::act::{self, Acting, Made};
use super::engine::Tools;
use super::policies::{Refusal, act_record, budget_of, numbered, seconds, take_workiq};
use super::runs::{Acted, Ended, Proposal, Runs, Status};
use crate::inbox::Requests;
use crate::profile::Profile;
use crate::workiq::client::Client;

/// Undoes for `profile`'s owner the change that proposal number `n` (from 1) of run `run` made,
/// with Work IQ through `client` and the tools of `tools` (see the module's documentation).
/// Refused with a [`Refusal`], changing nothing, unless it was made, by an action Proofkin
/// takes whose host lets it be undone, and its handler's budget has the Work IQ calls undoing
/// it takes left today. Returns the proposal as it ended: undone, or still made, saying why
/// not.
pub async fn undo(
    profile: &Profile,
    client: Option<&Client>,
    tools: &Tools<'_>,
    run: &str,
    n: usize,
) -> Result<Proposal> {
    let now = seconds(tools.clock);
    let (kind, change, made) = {
        let mut runs = Runs::load(profile)?;
        let (found, at) = numbered(&mut runs, run, n)?;
        let kind = found.handler.clone();
        let acted = made_of(&mut found.proposals[at])?;
        let Some(change) = acted.change.clone() else {
            let why = "nothing says what it made, so it can't be undone".to_owned();
            return Err(Refusal::Conflict(why).into());
        };
        let made = acted
            .ended
            .as_ref()
            .map_or(Value::Null, |ended| ended.made.clone());
        (kind, change, made)
    };
    let Some(action) = act::of_kind(tools.actions, change.action) else {
        let why = format!("Proofkin doesn't take the action {}", change.action);
        return Err(Refusal::Conflict(why).into());
    };
    action
        .undoable(&change, &made)
        .map_err(|why| Refusal::Conflict(format!("it can't be undone: {why}")))?;
    let calls = action.undo_workiq_calls(&change);
    let per_day = budget_of(profile, &kind)?.workiq_calls_per_day;
    let today = tools.clock.now().date_naive().to_string();
    let audit = client.and_then(Client::audit);
    // Kept as being undone before it is undone: it is undone once.
    let undoing = Runs::update(profile, |runs| {
        let (found, at) = numbered(runs, run, n)?;
        made_of(&mut found.proposals[at])?;
        if let Err(why) = take_workiq(runs, &kind, per_day, calls, &today, audit) {
            let why = format!(
                "{why}, until midnight: undo it again tomorrow, or raise the handler's daily Work \
                 IQ budget"
            );
            return Err(Refusal::Conflict(why).into());
        }
        let (found, at) = numbered(runs, run, n)?;
        made_of(&mut found.proposals[at])?.status = Status::Undoing;
        Ok(found.clone())
    })?;
    let requests = Requests::load(profile)?;
    let acting = Acting {
        profile,
        run: &undoing,
        request: requests.get(&undoing.request),
        client,
        gh: tools.gh,
        az: tools.az,
        store: tools.store,
    };
    let (status, ended) = match action.undo(&acting, &change, &made).await {
        Made::Done { .. } => (Status::Undone, Ended::new(now, "Undone, at your ask")),
        Made::Partly { why, .. } => {
            let text = format!("Undone, at your ask, but {why}");
            (Status::Undone, Ended::new(now, &text))
        }
        Made::Failed(why) | Made::Again(why) => {
            (Status::Done, Ended::new(now, &format!("Not undone: {why}")))
        }
        Made::Uncertain(why) => {
            let text = format!("Whether it was undone isn't known ({why}): check it");
            (Status::Done, Ended::new(now, &text))
        }
    };
    let (policy, link) = Runs::update(profile, |runs| {
        let (found, at) = numbered(runs, run, n)?;
        let Some(acted) = found.proposals[at].acted.as_mut() else {
            return Err(Refusal::Unknown("its proposal is gone".to_owned()).into());
        };
        acted.status = status;
        acted.undone = Some(ended.clone());
        let link = acted.ended.as_ref().and_then(|ended| ended.link.clone());
        Ok((acted.policy, link))
    })?;
    if status == Status::Undone {
        let record = act_record(&undoing, n - 1, &change, policy, status, link);
        tools.audit.record_inbox_act(record);
    }
    let mut runs = Runs::load(profile)?;
    let (found, at) = numbered(&mut runs, run, n)?;
    Ok(found.proposals[at].clone())
}

/// What Proofkin did with `proposal`, refused unless it made a change that can be undone,
/// saying what it is instead.
fn made_of(proposal: &mut Proposal) -> std::result::Result<&mut Acted, Refusal> {
    let is = match proposal.acted.as_ref().map(|acted| acted.status) {
        Some(Status::Done) => return Ok(proposal.acted.as_mut().expect("it has a status")),
        Some(Status::Undone) => "it was undone already",
        Some(Status::Undoing) => "it is being undone now",
        Some(Status::Making) => "it is being made now: undo it once it is made",
        Some(Status::Failed) => "it wasn't made, so there is nothing to undo",
        Some(Status::Uncertain) => {
            "whether it was made isn't known: check it where it would have been made"
        }
        _ => "nothing of it was made, so there is nothing to undo",
    };
    Err(Refusal::Conflict(is.to_owned()))
}
