//! The model and reasoning effort a pull request step's CI-fix and review rounds run on
//! (#2269): each round picks them by what it is about, as the model policy picks a plan
//! step's by the kind of work it does ([`crate::models::policy`]). A CI fix picks by what
//! failed: a fix of the claims alone, each of its checks having failed on CI's claims gate
//! alone ([`crate::pulls::ci::ClaimsFix`]), is mechanical work, for the smallest capable model
//! at low effort; a fix of any other failure, such as a build's or a test's, is code, for the
//! strongest coding model at high effort. A review round picks by the review's scope, the
//! files its threads are on: threads all on the claims files are mechanical work, all on
//! documentation (the claims files aside) docs, and any thread on another file, or on none,
//! code. Each picks among the models the peer running the round offers, as its account lists
//! them and its owner allows them ([`Member`]), with the `models:` of the repository's plan
//! conventions, as the round's checkout has them, over the policy: the model and effort they
//! give the round's kind of work stand where the peer offers them
//! ([`crate::plan::conventions`]). A round isn't a large context: it runs on its model's normal
//! window (`context=default`) where the model has a long-context tier. A merge's conflict
//! resolution and the fix after it run on the peer's own defaults.

use std::collections::BTreeMap;
use std::path::Path;

use crate::llm::Provider;
use crate::models::policy::{
    LISTS_NO_MODEL, Member, Menu, OFFERS_NO_MODEL, Pick, Policy, Usual, Work,
};
use crate::plan::conventions::{Conventions, WorkModel};
use crate::pulls::claims::{CLAIMS_DIR, CLAIMS_FILE};

/// The file extensions of documentation: Markdown, reStructuredText and AsciiDoc.
const DOCS: &[&str] = &["md", "markdown", "mdx", "rst", "adoc", "asciidoc"];

/// What a round is about: the kind of work it does, and that work in words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct About {
    pub(crate) work: Work,
    /// E.g. "a fix of the claims alone".
    pub(crate) what: &'static str,
}

impl About {
    /// A CI fix's, by what failed: mechanical work when it fixes the claims alone
    /// (`claims_only`), else code.
    pub(crate) fn ci_fix(claims_only: bool) -> Self {
        if claims_only {
            Self {
                work: Work::Mechanical,
                what: "a fix of the claims alone",
            }
        } else {
            Self {
                work: Work::Code,
                what: "a fix of failed checks",
            }
        }
    }

    /// A review round's, by the review's scope, the files its threads are on (`paths`, from
    /// the repository's top): mechanical work when they are all claims files, docs when each
    /// is documentation or a claims file, else code, as for a thread on no file.
    pub(crate) fn review<'a>(paths: impl IntoIterator<Item = &'a str>) -> Self {
        let (mut any, mut docs, mut code) = (false, false, false);
        for path in paths {
            any = true;
            if is_docs(path) {
                docs = true;
            } else if !is_claims(path) {
                code = true;
            }
        }
        if code || !any {
            Self {
                work: Work::Code,
                what: "review comments on code",
            }
        } else if docs {
            Self {
                work: Work::Docs,
                what: "review comments on documentation",
            }
        } else {
            Self {
                work: Work::Mechanical,
                what: "review comments on the claims files",
            }
        }
    }
}

/// Whether `path` is a claims file: `evidence/claims.json`, or a `.json` file in
/// `evidence/claims/`.
fn is_claims(path: &str) -> bool {
    let own = path
        .strip_prefix(CLAIMS_DIR)
        .and_then(|rest| rest.strip_prefix('/'))
        .is_some_and(|name| name.ends_with(".json") && !name.contains('/'));
    path == CLAIMS_FILE || own
}

/// Whether `path` is documentation, by its extension ([`DOCS`], any case).
fn is_docs(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| DOCS.iter().any(|docs| docs.eq_ignore_ascii_case(ext)))
}

/// What a round about `about` runs on among what `member` offers `provider`'s tasks, with
/// `models` (the plan conventions' `models:`) over the policy: the model and effort they give
/// its kind of work, where `member` offers them, else the policy's pick, whose notes say why.
pub(crate) fn pick(
    about: About,
    models: &BTreeMap<Work, WorkModel>,
    provider: Provider,
    member: Member<'_>,
) -> Pick {
    let mut policy = Policy::default();
    if let Some(given) = models.get(&about.work) {
        let usual = policy.usual(about.work).clone();
        policy.set(
            about.work,
            Usual {
                model: given.model.clone().or(usual.model),
                rank: usual.rank,
                effort: given.effort.clone().unwrap_or(usual.effort),
            },
        );
    }
    policy.pick(about.work, false, &Menu::new(provider, [member]))
}

/// A round's pick ([`pick`]), with what its report says of it ([`Self::words`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RoundPick {
    pub(crate) about: About,
    pub(crate) pick: Pick,
    /// The plan conventions give the round's kind of work a model or effort (`models:`).
    conventions: bool,
    /// Why the plan conventions, or their `models:` alone, are left out, when they are: the
    /// policy picked alone.
    left_out: Option<String>,
}

impl RoundPick {
    /// The pick of a round about `about` among what `member` offers `provider`'s tasks, with
    /// the `models:` of the plan conventions of the repository checked out at `root`.
    /// Conventions that can't be read, or whose `models:` is left out, count as none, and its
    /// report says why.
    pub(crate) fn read(about: About, root: &Path, provider: Provider, member: Member<'_>) -> Self {
        let (models, left_out) = match Conventions::read(root) {
            Ok(conventions) => {
                let mut conventions = conventions.unwrap_or_default();
                (conventions.models, conventions.skipped.remove("models"))
            }
            Err(error) => (
                BTreeMap::new(),
                Some(format!("the plan conventions can't be read: {error:#}")),
            ),
        };
        Self {
            left_out: left_out.map(|why| crate::runs::one_line(&crate::redact::redact(&why).0)),
            ..Self::new(about, &models, provider, member)
        }
    }

    /// The pick of a round about `about` among what `member` offers `provider`'s tasks, with
    /// `models` over the policy.
    pub(crate) fn new(
        about: About,
        models: &BTreeMap<Work, WorkModel>,
        provider: Provider,
        member: Member<'_>,
    ) -> Self {
        Self {
            about,
            pick: pick(about, models, provider, member),
            conventions: models.contains_key(&about.work),
            left_out: None,
        }
    }

    /// What the round's report says of it, after the model that ran (Model: `gpt-5-mini`
    /// (copilot)): its effort and what the round is about (, low reasoning, picked for a fix
    /// of the claims alone (mechanical work)), then why it isn't the usual pick, where it
    /// isn't.
    pub(crate) fn words(&self) -> String {
        let mut text = match &self.pick.effort {
            Some(effort) => format!(", {effort} reasoning"),
            None => String::new(),
        };
        text += &format!(
            ", picked for {} ({} work",
            self.about.what,
            self.about.work.name()
        );
        if self.conventions {
            text += ", by the plan conventions' `models:`";
        }
        text += ")";
        // The model that ran is named before: where the peer lists none to pick, its default.
        let notes = self.pick.notes.iter().map(|note| {
            if [OFFERS_NO_MODEL, LISTS_NO_MODEL].contains(&note.as_str()) {
                "the peer's default model ran, as it lists no model to pick from".to_owned()
            } else {
                note.clone()
            }
        });
        let notes: Vec<String> = notes.chain(self.left_out.clone()).collect();
        if !notes.is_empty() {
            text += &format!("; {}", notes.join("; "));
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ModelChoice, Models, Offered, Offers};

    /// A Copilot account's model, at `multiplier` premium requests a session, that takes
    /// reasoning efforts low, medium and high.
    fn offered(id: &str, multiplier: &str) -> Offered {
        Offered {
            id: id.into(),
            name: id.into(),
            multiplier: Some(multiplier.into()),
            efforts: ["low", "medium", "high"].map(String::from).into(),
            ..Default::default()
        }
    }

    /// What peer w1's Copilot account offers: the strongest model, a mid one, and two small
    /// ones, the cheapest free.
    fn offers() -> Offers {
        let models = [
            offered("claude-opus-5.5", "15"),
            offered("claude-sonnet-5.5", "1"),
            offered("claude-haiku-4.5", "0.33"),
            offered("gpt-5-mini", "0"),
        ];
        Offers::from([(Provider::Copilot, models.into())])
    }

    /// A round's pick on w1 with `models`: its model and effort, and what its report says.
    fn picked(about: About, models: &str) -> (Option<String>, Option<String>, String) {
        let conventions = Conventions::parse(&format!("---\nmodels: {models}\n---\n"));
        let models = conventions.unwrap().models;
        let (choice, listed) = (Models::new(), offers());
        let member = Member {
            name: "w1",
            models: &choice,
            offers: &listed,
        };
        let round = RoundPick::new(about, &models, Provider::Copilot, member);
        (
            round.pick.model.clone(),
            round.pick.effort.clone(),
            round.words(),
        )
    }

    fn said(model: &str, effort: &str, words: &str) -> (Option<String>, Option<String>, String) {
        (Some(model.into()), Some(effort.into()), words.into())
    }

    /// Issue #2269: a CI fix picks its model and effort by what failed. A fix of the claims
    /// alone is mechanical work: the cheapest small model the peer offers, at low effort. A
    /// fix of a failed build or test is code: the strongest model, at high effort. What the
    /// repository's `models:` give a kind of work stands where the peer offers it (an effort
    /// alone keeps the policy's model); a model the peer doesn't offer gives way to the
    /// policy's pick, and the report says so. Only the peer owner's allowed efforts count, and
    /// a peer that lists no model to pick from runs its default model at the picked effort.
    /// Plan conventions that can't be read count as none, as does a `models:` that is left out,
    /// and the report says why.
    #[test]
    fn a_ci_fix_picks_a_light_model_when_only_the_claims_failed_and_a_strong_one_for_a_build() {
        let claims = About::ci_fix(true);
        let build = About::ci_fix(false);
        assert_eq!(
            picked(claims, ""),
            said(
                "gpt-5-mini",
                "low",
                ", low reasoning, picked for a fix of the claims alone (mechanical work)"
            )
        );
        assert_eq!(
            picked(build, ""),
            said(
                "claude-opus-5.5",
                "high",
                ", high reasoning, picked for a fix of failed checks (code work)"
            )
        );
        let owners = "mechanical claude-haiku-4.5, code claude-sonnet-5.5 medium";
        assert_eq!(
            picked(claims, owners),
            said(
                "claude-haiku-4.5",
                "low",
                ", low reasoning, picked for a fix of the claims alone (mechanical work, by \
                 the plan conventions' `models:`)"
            )
        );
        assert_eq!(
            picked(build, owners),
            said(
                "claude-sonnet-5.5",
                "medium",
                ", medium reasoning, picked for a fix of failed checks (code work, by the plan \
                 conventions' `models:`)"
            )
        );
        assert_eq!(
            picked(build, "code o9 max"),
            said(
                "claude-opus-5.5",
                "high",
                ", high reasoning, picked for a fix of failed checks (code work, by the plan \
                 conventions' `models:`); o9 isn't offered here; max effort isn't offered for \
                 it here"
            )
        );

        // A peer whose owner allows only medium and high, and whose account lists no model.
        let choice = ModelChoice {
            efforts: vec!["medium".into(), "high".into()],
            ..Default::default()
        };
        let models = Models::from([(Provider::Copilot, choice)]);
        let unlisted = Offers::new();
        let member = Member {
            name: "w2",
            models: &models,
            offers: &unlisted,
        };
        let round = RoundPick::new(claims, &BTreeMap::new(), Provider::Copilot, member);
        assert_eq!(
            (round.pick.model.as_deref(), round.pick.effort.as_deref()),
            (None, Some("medium"))
        );
        assert_eq!(
            round.words(),
            ", medium reasoning, picked for a fix of the claims alone (mechanical work); the \
             peer's default model ran, as it lists no model to pick from; low effort isn't \
             offered for it here"
        );
        // A Copilot account whose model list is empty: its default model runs too.
        let any = Models::new();
        let empty = Offers::from([(Provider::Copilot, Vec::new())]);
        let member = Member {
            name: "w3",
            models: &any,
            offers: &empty,
        };
        let round = RoundPick::new(build, &BTreeMap::new(), Provider::Copilot, member);
        assert_eq!(
            round.words(),
            ", high reasoning, picked for a fix of failed checks (code work); the peer's default \
             model ran, as it lists no model to pick from"
        );

        // An unknown key doesn't hide the owner's model from a round.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(crate::plan::conventions::FILE);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, format!("---\nfuture: on\nmodels: {owners}\n---\n")).unwrap();
        let listed = offers();
        let member = Member {
            name: "w1",
            models: &any,
            offers: &listed,
        };
        let round = RoundPick::read(build, dir.path(), Provider::Copilot, member);
        assert_eq!(round.pick.model.as_deref(), Some("claude-sonnet-5.5"));
        assert_eq!(round.words(), picked(build, owners).2);

        // A `models:` that is left out, a YAML map's too, leaves the pick to the policy, and the
        // report says why.
        for (models, why) in [
            (
                "models: tests o9",
                "models: \"tests\" isn't a kind of work (mechanical, docs, code, design)",
            ),
            (
                "models:\n  code: claude-sonnet-5.5 high",
                "e.g. `models: code claude-sonnet-5.5 high`",
            ),
        ] {
            std::fs::write(&file, format!("---\n{models}\n---\n")).unwrap();
            let round = RoundPick::read(build, dir.path(), Provider::Copilot, member);
            assert_eq!(round.pick.model.as_deref(), Some("claude-opus-5.5"));
            let words = round.words();
            let left_out = ", high reasoning, picked for a fix of failed checks (code work); plan \
                            conventions: models: ";
            assert!(words.starts_with(left_out), "{words}");
            assert!(words.contains(why), "{words}");
            assert!(words.ends_with(": it is left out"), "{words}");
        }

        // Plan conventions that can't be read count as none, and the report says why.
        std::fs::write(&file, "---\nchecks: sometimes\n---\n").unwrap();
        let round = RoundPick::read(build, dir.path(), Provider::Copilot, member);
        assert_eq!(round.pick.model.as_deref(), Some("claude-opus-5.5"));
        let words = round.words();
        let unread = ", high reasoning, picked for a fix of failed checks (code work); the plan \
                      conventions can't be read: ";
        assert!(words.starts_with(unread), "{words}");
        assert!(words.contains("checks: takes local, ci or auto"), "{words}");
    }

    /// Issue #2269: a review round picks its model and effort by the review's scope, the files
    /// its threads are on: all on documentation (Markdown, reStructuredText, AsciiDoc), the
    /// claims files aside, is docs work, for claude-sonnet-5.5 at high effort or the
    /// repository's own docs model; all on the claims files is mechanical work; any thread on
    /// another file (a `.txt` file too), a file in a folder under `evidence/claims/` or no
    /// file is code.
    #[test]
    fn a_review_round_picks_by_the_files_its_threads_are_on() {
        let docs = About::review(["README.md", "docs/model-policy.MD", "guide/intro.rst"]);
        assert_eq!(docs.work, Work::Docs);
        assert_eq!(
            picked(docs, ""),
            said(
                "claude-sonnet-5.5",
                "high",
                ", high reasoning, picked for review comments on documentation (docs work)"
            )
        );
        assert_eq!(
            picked(docs, "docs claude-haiku-4.5 medium"),
            said(
                "claude-haiku-4.5",
                "medium",
                ", medium reasoning, picked for review comments on documentation (docs work, \
                 by the plan conventions' `models:`)"
            )
        );
        let claims = About::review(["evidence/claims.json", "evidence/claims/2269-x.json"]);
        assert_eq!(
            picked(claims, ""),
            said(
                "gpt-5-mini",
                "low",
                ", low reasoning, picked for review comments on the claims files (mechanical \
                 work)"
            )
        );
        let code = About::review(["README.md", "src/pulls.rs", "evidence/claims.json"]);
        assert_eq!(
            picked(code, ""),
            said(
                "claude-opus-5.5",
                "high",
                ", high reasoning, picked for review comments on code (code work)"
            )
        );
        let scope = |paths: &[&str]| About::review(paths.iter().copied()).work;
        assert_eq!(scope(&["docs/a.md", "evidence/claims.json"]), Work::Docs);
        assert_eq!(scope(&["evidence/claims/2269-x.json"]), Work::Mechanical);
        for paths in [
            &["requirements.txt"][..],
            &["evidence/claims/old/x.json"],
            &["evidence/claims.jsonl"],
            &["README.md", ""],
            &[],
        ] {
            assert_eq!(scope(paths), Work::Code, "{paths:?}");
        }
    }
}
