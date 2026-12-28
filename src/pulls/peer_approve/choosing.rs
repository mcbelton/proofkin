//! What approvals a pull request still lacks, the peer the boss asks for each, and the
//! step card's line on it.

use super::*;

/// Where a peer's approval of a step's pull request stands, for the step's card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerApprovalState {
    /// It checks the conditions and reviews the head.
    Reviewing,
    /// It waits for its owner's answer.
    WaitingOwner,
    Approved,
    Declined,
    TimedOut,
    Failed,
    /// The boss doesn't ask it, as its `reason` says: it approves a work repository, and its
    /// machine isn't company-managed (#2311), or the boss has no account on the pull request's
    /// host (#4424).
    Skipped,
}

/// A step card's line on an approval asked of a peer: "src/: belton-devbox approves
/// automatically: reviewing, 2 min".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerApprovalLine {
    /// What it approves: a path pattern, "approvals" or "last push".
    pub what: String,
    pub peer: String,
    pub mode: ApproveMode,
    pub state: PeerApprovalState,
    /// Since when it is in this state (Unix milliseconds, the boss's clock).
    pub since_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The peer posts its automatic decisions as a comment, never an approval (#1209).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub comment_only: bool,
}

/// A connected peer that approves a pull request's repository for the boss.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApproverCandidate {
    pub name: String,
    /// The GitHub login it approves as.
    pub login: String,
    pub mode: ApproveMode,
    /// It posts its automatic decisions as a comment, which satisfies no need (#1209).
    pub comment_only: bool,
}

/// An approval a pull request still lacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Need {
    /// A path pattern, "approvals" or "last push".
    pub what: String,
    /// The logins whose approval counts first: the path's code owners, or for the others
    /// every code owner of the changed paths.
    pub owners: Vec<String>,
    /// Only its code owners can approve it.
    pub path: bool,
}

/// What `approvals` still lacks that a peer can approve, code-owned paths first. `approved`
/// are the logins peers approved the head with since it was read; `members` are the
/// code-owner teams' members, by lower-case `org/slug`.
pub fn needs_of(
    approvals: &Approvals,
    approved: &[String],
    members: &BTreeMap<String, Vec<String>>,
) -> Vec<Need> {
    if approvals.ready || approvals.decision.as_deref() == Some("CHANGES_REQUESTED") {
        return Vec::new();
    }
    let expand = |owners: &[String]| -> Vec<String> {
        owners
            .iter()
            .flat_map(|owner| match owner.contains('/') {
                true => members
                    .get(&owner.to_ascii_lowercase())
                    .cloned()
                    .unwrap_or_default(),
                false => vec![owner.clone()],
            })
            .collect()
    };
    let by_one_of = |owners: &[String]| approved.iter().any(|a| owners.iter().any(|o| same(o, a)));
    let mut needs = Vec::new();
    let mut every_owner: Vec<String> = Vec::new();
    for path in &approvals.paths {
        let owners = expand(&path.owners);
        every_owner.extend(owners.iter().cloned());
        if path.approved_by.is_none() && !by_one_of(&owners) {
            needs.push(Need {
                what: path.pattern.clone(),
                owners,
                path: true,
            });
        }
    }
    every_owner.sort_by_key(|o| o.to_ascii_lowercase());
    every_owner.dedup_by(|a, b| same(a, b));
    let new = approved
        .iter()
        .filter(|a| !approvals.approved.iter().any(|b| same(a, b)))
        .count();
    let have = u32::try_from(approvals.approved.len() + new).unwrap_or(u32::MAX);
    if have < approvals.required {
        needs.push(Need {
            what: "approvals".into(),
            owners: every_owner.clone(),
            path: false,
        });
    }
    if approvals.last_push.as_ref().is_some_and(|p| !p.approved) && approved.is_empty() {
        needs.push(Need {
            what: "last push".into(),
            owners: every_owner.clone(),
            path: false,
        });
    }
    if needs.is_empty()
        && approved.is_empty()
        && approvals.decision.as_deref() == Some("REVIEW_REQUIRED")
    {
        needs.push(Need {
            what: "approvals".into(),
            owners: every_owner,
            path: false,
        });
    }
    needs
}

/// The peer to ask for the first need it can approve, and that need: for each need in turn,
/// code owners whose peers approve automatically, then other automatic approvers (not for a
/// path, which only its code owners can approve), then code owners whose peers ask their
/// owners (`approvers=ask`: those only, then other such peers). Never a login in `excluded`
/// (the author and the last pusher), nor a peer `tried` on this head; the work's own agents
/// (`workers`) only when no other can. A peer that only comments (#1209) satisfies no need:
/// with `approvers=auto` it is asked last, when no other peer can approve, so that its check
/// is on the pull request for the person who approves.
pub fn choose_approver(
    needs: &[Need],
    candidates: &[ApproverCandidate],
    approvers: Approvers,
    excluded: &[String],
    workers: &[String],
    tried: &[String],
) -> Option<(Need, ApproverCandidate)> {
    let usable: Vec<&ApproverCandidate> = candidates
        .iter()
        .filter(|c| c.mode != ApproveMode::Off)
        .filter(|c| !tried.iter().any(|t| same(t, &c.name)))
        .filter(|c| !excluded.iter().any(|e| same(e, &c.login)))
        .collect();
    let is_worker = |c: &&ApproverCandidate| workers.iter().any(|w| same(w, &c.name));
    for need in needs {
        let owns = |c: &ApproverCandidate| need.owners.iter().any(|o| same(o, &c.login));
        let tier = |mode: ApproveMode, owner: bool| -> Vec<&ApproverCandidate> {
            let mut tier: Vec<&ApproverCandidate> = usable
                .iter()
                .copied()
                .filter(|c| c.mode == mode && owns(c) == owner && !c.comment_only)
                .collect();
            tier.sort_by(|a, b| a.name.cmp(&b.name));
            tier
        };
        let tiers = match approvers {
            Approvers::Auto => vec![
                tier(ApproveMode::Auto, true),
                if need.path {
                    Vec::new()
                } else {
                    tier(ApproveMode::Auto, false)
                },
                tier(ApproveMode::Ask, true),
            ],
            Approvers::Ask => vec![
                tier(ApproveMode::Ask, true),
                if need.path {
                    Vec::new()
                } else {
                    tier(ApproveMode::Ask, false)
                },
            ],
            Approvers::People | Approvers::Nobody => return None,
        };
        let ordered: Vec<&ApproverCandidate> = tiers.into_iter().flatten().collect();
        let pick = ordered
            .iter()
            .find(|c| !is_worker(c))
            .or_else(|| ordered.first());
        if let Some(chosen) = pick {
            return Some((need.clone(), (*chosen).clone()));
        }
    }
    if !matches!(approvers, Approvers::Auto) {
        return None;
    }
    let commenter = |c: &ApproverCandidate| c.comment_only && c.mode == ApproveMode::Auto;
    // One comment is enough: once such a peer was asked on this head, no other is.
    if candidates
        .iter()
        .any(|c| commenter(c) && tried.iter().any(|t| same(t, &c.name)))
    {
        return None;
    }
    let need = needs.first()?;
    let owns = |c: &ApproverCandidate| need.owners.iter().any(|o| same(o, &c.login));
    let mut commenters: Vec<&ApproverCandidate> =
        usable.into_iter().filter(|c| commenter(c)).collect();
    commenters.sort_by(|a, b| owns(b).cmp(&owns(a)).then_with(|| a.name.cmp(&b.name)));
    let pick = commenters
        .iter()
        .find(|c| !is_worker(c))
        .or_else(|| commenters.first())?;
    Some((need.clone(), (*pick).clone()))
}

#[cfg(test)]
mod tests {
    use super::super::tests::names;
    use super::*;
    use crate::pulls::approvals::{LastPush, PathApproval};

    fn candidate(name: &str, login: &str, mode: ApproveMode) -> ApproverCandidate {
        ApproverCandidate {
            name: name.into(),
            login: login.into(),
            mode,
            comment_only: false,
        }
    }

    fn approvals() -> Approvals {
        Approvals {
            required: 1,
            decision: Some("REVIEW_REQUIRED".into()),
            paths: vec![
                PathApproval {
                    pattern: "src/".into(),
                    owners: names(&["olga", "acme/web"]),
                    ..PathApproval::default()
                },
                PathApproval {
                    pattern: "docs/".into(),
                    owners: names(&["dora"]),
                    approved_by: Some("dora".into()),
                    ..PathApproval::default()
                },
            ],
            ..Approvals::default()
        }
    }

    #[test]
    fn missing_approvals_put_code_owned_paths_first() {
        let members: BTreeMap<String, Vec<String>> =
            [("acme/web".to_owned(), names(&["webby"]))].into();
        let needs = needs_of(&approvals(), &[], &members);
        let what: Vec<&str> = needs.iter().map(|n| n.what.as_str()).collect();
        assert_eq!(what, ["src/", "approvals"]);
        assert_eq!(needs[0].owners, names(&["olga", "webby"]));
        assert!(needs[0].path && !needs[1].path);
        // The count's code owners are every path's.
        assert_eq!(needs[1].owners, names(&["dora", "olga", "webby"]));
        // A peer's approval by a code owner covers its path and the count.
        assert!(needs_of(&approvals(), &names(&["webby"]), &members).is_empty());
        // The last push needs someone else's approval.
        let mut pushed = approvals();
        pushed.paths.clear();
        pushed.approved = names(&["dora"]);
        pushed.last_push = Some(LastPush {
            pusher: "worker-bot".into(),
            approved: false,
            asked_again: Vec::new(),
        });
        let needs = needs_of(&pushed, &[], &members);
        assert_eq!(needs[0].what, "last push");
        // Ready, or changes requested: nothing a peer's approval does.
        let mut ready = approvals();
        ready.ready = true;
        assert!(needs_of(&ready, &[], &members).is_empty());
        let mut changes = approvals();
        changes.decision = Some("CHANGES_REQUESTED".into());
        assert!(needs_of(&changes, &[], &members).is_empty());
    }

    #[test]
    fn the_boss_asks_code_owners_that_approve_automatically_first() {
        use ApproveMode::{Ask, Auto};
        let members = BTreeMap::new();
        let needs = needs_of(&approvals(), &[], &members);
        let candidates = vec![
            candidate("anna", "anna-bot", Auto),
            candidate("olga", "olga", Ask),
            candidate("zed", "olga", Auto),
        ];
        let chosen = |candidates: &[ApproverCandidate], approvers| {
            choose_approver(&needs, candidates, approvers, &[], &[], &[])
                .map(|(need, c)| (need.what, c.name))
        };
        // 1. A code owner whose peer approves automatically, for the path.
        assert_eq!(
            chosen(&candidates, Approvers::Auto),
            Some(("src/".into(), "zed".into()))
        );
        // 3. Without one, a code owner whose peer asks its owner; never a non-owner for a path.
        let without = vec![candidates[0].clone(), candidates[1].clone()];
        assert_eq!(
            chosen(&without, Approvers::Auto),
            Some(("src/".into(), "olga".into()))
        );
        // 2. For the count, other automatic approvers come before asking owners.
        let only_anna = vec![candidates[0].clone()];
        assert_eq!(
            chosen(&only_anna, Approvers::Auto),
            Some(("approvals".into(), "anna".into()))
        );
        // approvers=ask asks only peers whose owners answer.
        assert_eq!(
            chosen(&candidates, Approvers::Ask),
            Some(("src/".into(), "olga".into()))
        );
        assert_eq!(chosen(&only_anna, Approvers::Ask), None);
        // approvers=people and none ask no peer: people are asked by the step.
        assert_eq!(chosen(&candidates, Approvers::People), None);
        assert_eq!(chosen(&candidates, Approvers::Nobody), None);
    }

    #[test]
    fn the_author_the_last_pusher_and_the_works_own_agent_are_left_out() {
        use ApproveMode::Auto;
        let needs = vec![Need {
            what: "approvals".into(),
            owners: Vec::new(),
            path: false,
        }];
        let candidates = vec![
            candidate("author-peer", "alice", Auto),
            candidate("pusher-peer", "pushy", Auto),
            candidate("worker", "worker-bot", Auto),
            candidate("zoe", "zoe-bot", Auto),
        ];
        let excluded = names(&["Alice", "pushy"]);
        let workers = names(&["worker"]);
        let pick = |candidates: &[ApproverCandidate]| {
            choose_approver(
                &needs,
                candidates,
                Approvers::Auto,
                &excluded,
                &workers,
                &[],
            )
            .map(|(_, c)| c.name)
        };
        assert_eq!(pick(&candidates), Some("zoe".into()));
        // The work's own agent only while no other can approve.
        assert_eq!(pick(&candidates[..3]), Some("worker".into()));
        // The author and the last pusher never.
        assert_eq!(pick(&candidates[..2]), None);
    }

    #[test]
    fn a_declined_or_timed_out_peer_is_passed_over_for_the_next() {
        use ApproveMode::{Ask, Auto};
        let needs = needs_of(&approvals(), &[], &BTreeMap::new());
        let candidates = vec![
            candidate("first", "olga", Auto),
            candidate("second", "olga", Ask),
        ];
        let next = |tried: &[&str]| {
            choose_approver(
                &needs,
                &candidates,
                Approvers::Auto,
                &[],
                &[],
                &names(tried),
            )
            .map(|(_, c)| c.name)
        };
        assert_eq!(next(&[]), Some("first".into()));
        assert_eq!(next(&["first"]), Some("second".into()));
        assert_eq!(next(&["first", "second"]), None);
    }

    #[test]
    fn comment_only_peers_are_asked_last() {
        use ApproveMode::{Ask, Auto};
        let needs = needs_of(&approvals(), &[], &BTreeMap::new());
        let commenting = |name: &str, login: &str| ApproverCandidate {
            comment_only: true,
            ..candidate(name, login, Auto)
        };
        let candidates = vec![
            commenting("anna", "anna-bot"),
            commenting("olga-c", "olga"),
            candidate("zed", "olga", Ask),
        ];
        let pick = |approvers, tried: &[&str]| {
            choose_approver(&needs, &candidates, approvers, &[], &[], &names(tried))
                .map(|(need, c)| (need.what, c.name))
        };
        // Their comments satisfy no need: a peer that approves comes first, even one that
        // asks its owner.
        assert_eq!(
            pick(Approvers::Auto, &[]),
            Some(("src/".into(), "zed".into()))
        );
        // Then one that comments, a code owner's first, so that its check is on the pull
        // request for the person who approves.
        assert_eq!(
            pick(Approvers::Auto, &["zed"]),
            Some(("src/".into(), "olga-c".into()))
        );
        // One comment is enough.
        assert_eq!(pick(Approvers::Auto, &["zed", "olga-c"]), None);
        // approvers=ask asks only peers whose owners answer.
        assert_eq!(pick(Approvers::Ask, &["zed"]), None);
    }
}
