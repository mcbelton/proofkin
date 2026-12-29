//! How the page names the `#N` a lead session's messages mention (#2332). GitHub numbers a
//! repository's issues and pull requests in one sequence, so `#2325` may be either. The page
//! links each `#N` of a message to the tracker's repository (`ui/markdown.js`), and names it by
//! what this agent learned it is: a session's view says which repository its numbers are of
//! (`mentions_repo`, the tracker's, or in a project's session the project's, see
//! [`numbered_in`]; null when there is none, when the page links none),
//! and lists on each message the pull requests among the numbers it mentions
//! (`pull_requests`, see [`develop::mentions`]); the others are issues, or not known yet.
//!
//! What a number is, GitHub is asked in the background ([`watch`]), [`BATCH`] numbers a
//! request, with the profile's GitHub account, as a plan's waits read the tracker's issues;
//! what it says is kept, as a number never changes what it is. A number GitHub couldn't be
//! asked about is named an issue, as before, and asked about again after [`RETRY_MS`]. The
//! sessions that mention a pull request found so are drawn again (their `develop` event).

use std::collections::BTreeSet;

use super::*;
use after::ItemKind;

/// The most numbers one request asks GitHub about.
const BATCH: usize = 50;
/// How long a number GitHub couldn't be asked about waits to be asked about again.
const RETRY_MS: u64 = 10 * 60 * 1000;
/// The most numbers whose kind is kept: past it, what was learned is let go, to be asked again.
const MAX_KNOWN: usize = 10_000;

/// A number of a repository: its `owner/repo` in lower case, and the number.
type Key = (String, u64);

/// What the numbers the sessions mention are, as learned, and those to ask GitHub about.
#[derive(Default)]
pub(in crate::ui) struct Mentions {
    state: Mutex<State>,
    /// Told when there are numbers to ask about.
    wanted: Arc<Notify>,
}

#[derive(Default)]
struct State {
    /// What GitHub said each number is: an issue, a pull request, or neither (none).
    known: HashMap<Key, Option<ItemKind>>,
    /// The numbers to ask about, and those being asked about, each with the sessions that
    /// mention it.
    wanted: BTreeMap<Key, BTreeSet<String>>,
    asking: HashMap<Key, BTreeSet<String>>,
    /// When each number GitHub couldn't be asked about may be asked about again.
    retry_at: HashMap<Key, u64>,
}

impl Mentions {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl State {
    /// Number `key`, not known yet, which session `session` mentions, is to be asked about,
    /// unless it is being asked about already (its session is then drawn again with the
    /// answer) or waits to be asked about again; whether it is wanted now.
    fn want(&mut self, key: Key, session: &str, now_ms: u64) -> bool {
        if let Some(sessions) = self.asking.get_mut(&key) {
            sessions.insert(session.to_owned());
            return false;
        }
        if self.retry_at.get(&key).is_some_and(|at| *at > now_ms) {
            return false;
        }
        self.wanted
            .entry(key)
            .or_default()
            .insert(session.to_owned());
        true
    }

    /// The next numbers to ask about, now being asked about: up to [`BATCH`] of one
    /// repository, with the repository. None when none is wanted.
    fn take(&mut self) -> Option<(String, Vec<u64>)> {
        let repo = self.wanted.keys().next()?.0.clone();
        let keys: Vec<Key> = self
            .wanted
            .keys()
            .filter(|(of, _)| *of == repo)
            .take(BATCH)
            .cloned()
            .collect();
        let numbers = keys.iter().map(|(_, number)| *number).collect();
        for key in keys {
            let sessions = self.wanted.remove(&key).unwrap_or_default();
            self.asking.insert(key, sessions);
        }
        Some((repo, numbers))
    }

    /// Takes in what GitHub answered about `numbers` of `repo`, which were being asked about
    /// (`answered`: an error when it couldn't be asked); those it didn't answer for wait
    /// [`RETRY_MS`] from `now_ms` to be asked about again. Returns the sessions that mention a
    /// pull request among them, to draw again.
    fn learned(
        &mut self,
        repo: &str,
        numbers: &[u64],
        answered: Result<Vec<(u64, Option<ItemKind>)>>,
        now_ms: u64,
    ) -> BTreeSet<String> {
        let answered: HashMap<u64, Option<ItemKind>> = match answered {
            Ok(answered) => answered.into_iter().collect(),
            // Each number is asked about again later: meanwhile the page names it an issue.
            Err(_) => HashMap::new(),
        };
        if self.known.len() + answered.len() > MAX_KNOWN {
            self.known.clear();
        }
        self.retry_at.retain(|_, at| *at > now_ms);
        let mut redraw = BTreeSet::new();
        for &number in numbers {
            let key = (repo.to_owned(), number);
            let sessions = self.asking.remove(&key).unwrap_or_default();
            match answered.get(&number) {
                Some(&kind) => {
                    if kind == Some(ItemKind::PullRequest) {
                        redraw.extend(sessions);
                    }
                    self.known.insert(key, kind);
                }
                None => {
                    self.retry_at.insert(key, now_ms.saturating_add(RETRY_MS));
                }
            }
        }
        redraw
    }
}

/// Names the `#N` of session `session`'s messages in its `view` (see the module): the
/// repository they are numbers of (`mentions_repo`), and on each message but an event (which
/// the page shows as plain text), the pull requests among them (`pull_requests`), when it
/// mentions one. The numbers not known yet are asked about in the background (see [`watch`]).
pub(super) fn name(s: &Shared, session: &Session, view: &mut Value) {
    let repo = numbered_in(
        &s.info.profile,
        session.project.as_deref(),
        &s.agent.peers(),
    );
    view["mentions_repo"] = json!(repo);
    let Some(repo) = repo.map(|repo| repo.to_ascii_lowercase()) else {
        return;
    };
    let at = now();
    let mut wanted = false;
    let mut pulls: Vec<Vec<u64>> = Vec::with_capacity(session.messages.len());
    {
        let mut state = s.develop.mentions.state();
        for message in &session.messages {
            let mut found = Vec::new();
            if message.role != Role::Event {
                for number in develop::mentions(&message.text) {
                    let key = (repo.clone(), number);
                    match state.known.get(&key).copied() {
                        Some(kind) => {
                            if kind == Some(ItemKind::PullRequest) {
                                found.push(number);
                            }
                        }
                        None => wanted |= state.want(key, &session.id, at),
                    }
                }
            }
            pulls.push(found);
        }
    }
    if wanted {
        s.develop.mentions.wanted.notify_one();
    }
    if let Some(messages) = view["messages"].as_array_mut() {
        for (message, pulls) in messages.iter_mut().zip(pulls) {
            if !pulls.is_empty() {
                message["pull_requests"] = json!(pulls);
            }
        }
    }
}

/// The repository a bare `#N` of a session of `project` is a number of: the tracker's
/// (`owner/repo`), or in a project the one the project says ([`IssueResolver`], #4430), as
/// `host/owner/repo` unless it is that tracker's. None when nothing settles it: a number is
/// never named after a guess.
///
/// [`IssueResolver`]: crate::tracker::IssueResolver
fn numbered_in(profile: &Profile, project: Option<&str>, peers: &[PeerInfo]) -> Option<String> {
    let path = crate::tracker::Slot::Main.path(profile);
    let tracker = crate::tracker::TrackerConfig::load(&path).ok().flatten();
    let Some(project) = project else {
        return tracker.map(|tracker| tracker.repo);
    };
    let store = crate::project::ProjectStore::load(&profile.projects_path()).ok()?;
    let project = store.find(project).ok()?;
    let repo = crate::tracker::IssueResolver::new(profile, Some(project), peers)
        .and_then(|resolver| resolver.place(&crate::plan::NamedIssue::Local(1)))
        .ok()?
        .repo;
    let own = tracker.filter(|tracker| {
        tracker.host.eq_ignore_ascii_case(&repo.host)
            && tracker.repo.eq_ignore_ascii_case(&repo.slug)
    });
    Some(own.map_or_else(|| repo.to_string(), |tracker| tracker.repo))
}

/// Asks GitHub what the numbers the sessions mention are, as their views want them (see
/// [`name`]), until the agent stops.
pub(in crate::ui) fn watch(s: &AppState) {
    let shared = Arc::downgrade(s);
    let (wanted, agent) = (s.develop.mentions.wanted.clone(), s.agent.clone());
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = agent.wait_stopped() => return,
                () = wanted.notified() => {}
            }
            let Some(s) = shared.upgrade() else { return };
            while ask_next(&s).await {}
        }
    });
}

/// Asks GitHub about the next numbers wanted (see [`State::take`]), and has the sessions that
/// mention a pull request among them drawn again; false when none is wanted.
async fn ask_next(s: &Shared) -> bool {
    let Some((repo, numbers)) = s.develop.mentions.state().take() else {
        return false;
    };
    let answered = s
        .develop
        .github()
        .kinds(&s.profile_now(), &repo, &numbers)
        .await;
    let redraw = s
        .develop
        .mentions
        .state()
        .learned(&repo, &numbers, answered, now());
    for session in redraw {
        s.send(json!({ "type": "develop", "session": session }));
    }
    true
}

/// What each of `numbers` is in GitHub repository `repo` (`owner/repo`), asked in one request
/// (`issueOrPullRequest`): an issue or a pull request, or neither (none: GitHub has no such
/// issue or pull request). A number GitHub refused to answer for, alone, is left out; a
/// request it refused fails.
pub(super) async fn kinds(
    api: &dyn crate::tracker::Api,
    repo: &str,
    numbers: &[u64],
) -> Result<Vec<(u64, Option<ItemKind>)>> {
    let (owner, name) = repo
        .split_once('/')
        .with_context(|| format!("{repo} isn't owner/repo"))?;
    let fields: Vec<String> = numbers
        .iter()
        .map(|n| format!("n{n}: issueOrPullRequest(number: {n}) {{ __typename }}"))
        .collect();
    let query = format!(
        "query MentionKinds($owner: String!, $name: String!) {{ repository(owner: $owner, \
         name: $name) {{ {} }} }}",
        fields.join(" ")
    );
    let reply = api
        .graphql(&query, json!({ "owner": owner, "name": name }))
        .await?;
    let repository = &reply.data["repository"];
    if repository.is_null() {
        let said = reply
            .errors
            .first()
            .map_or("it said nothing", |e| e.message.as_str());
        bail!("GitHub didn't read {repo}: {said}");
    }
    let found = numbers.iter().filter_map(|&number| {
        let alias = format!("n{number}");
        match repository[alias.as_str()]["__typename"].as_str() {
            Some("PullRequest") => Some((number, Some(ItemKind::PullRequest))),
            Some("Issue") => Some((number, Some(ItemKind::Issue))),
            Some(_) => None,
            // Neither, when GitHub says it has none such, or answered with no error at all.
            None => {
                let own = reply
                    .errors
                    .iter()
                    .find(|e| e.path.iter().any(|p| p.as_str() == Some(alias.as_str())));
                let missing = match own {
                    Some(error) => error.kind.as_deref() == Some("NOT_FOUND"),
                    None => reply.errors.is_empty(),
                };
                missing.then_some((number, None))
            }
        }
    });
    Ok(found.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GitHub's GraphQL API answering every query with `answer`, keeping what it was asked.
    struct Answering {
        answer: Value,
        asked: Mutex<Vec<(String, Value)>>,
    }

    impl Answering {
        fn new(answer: Value) -> Self {
            Self {
                answer,
                asked: Mutex::default(),
            }
        }
    }

    #[async_trait]
    impl crate::tracker::Api for Answering {
        async fn graphql(&self, query: &str, variables: Value) -> Result<crate::tracker::Reply> {
            self.asked
                .lock()
                .unwrap()
                .push((query.to_owned(), variables));
            Ok(crate::tracker::Reply::from_value(self.answer.clone()))
        }
    }

    /// Issue #2332: GitHub is asked about all the numbers in one request. A pull request is
    /// one and an issue is one; a number with neither, as GitHub says (or with no error at
    /// all), is neither; one GitHub refused to answer for alone is left out, to be asked about
    /// again; and a repository it doesn't read fails the request.
    #[tokio::test]
    async fn github_says_in_one_request_which_numbers_are_pull_requests() {
        let api = Answering::new(json!({
            "data": { "repository": {
                "n2325": { "__typename": "PullRequest" },
                "n7": { "__typename": "Issue" },
                "n99": null,
                "n5": null,
            } },
            "errors": [
                {
                    "type": "NOT_FOUND",
                    "path": ["repository", "n99"],
                    "message": "Could not resolve to an issue or pull request with the number \
                                of 99.",
                },
                {
                    "type": "FORBIDDEN",
                    "path": ["repository", "n5"],
                    "message": "Resource not accessible by integration",
                },
            ],
        }));
        let found = kinds(&api, "acme/app", &[2325, 7, 99, 5]).await.unwrap();
        assert_eq!(
            found,
            [
                (2325, Some(ItemKind::PullRequest)),
                (7, Some(ItemKind::Issue)),
                (99, None),
            ]
        );
        let asked = api.asked.lock().unwrap().clone();
        assert_eq!(asked.len(), 1, "one request");
        assert_eq!(asked[0].1, json!({ "owner": "acme", "name": "app" }));
        for n in [2325, 7, 99, 5] {
            let field = format!("n{n}: issueOrPullRequest(number: {n}) {{ __typename }}");
            assert!(asked[0].0.contains(&field), "{}", asked[0].0);
        }

        let quiet = Answering::new(json!({ "data": { "repository": { "n8": null } } }));
        assert_eq!(kinds(&quiet, "acme/app", &[8]).await.unwrap(), [(8, None)]);

        let gone = Answering::new(json!({
            "data": { "repository": null },
            "errors": [{
                "type": "NOT_FOUND",
                "path": ["repository"],
                "message": "Could not resolve to a Repository with the name 'acme/gone'.",
            }],
        }));
        let err = kinds(&gone, "acme/gone", &[1]).await.unwrap_err();
        assert_eq!(
            err.to_string(),
            "GitHub didn't read acme/gone: Could not resolve to a Repository with the name \
             'acme/gone'."
        );
    }

    /// Issue #2332: a number is asked about once, up to 50 of a repository a request, and the
    /// sessions that mention one GitHub says is a pull request (those that wanted it while it
    /// was asked about too) are drawn again. One GitHub couldn't be asked about is asked about
    /// again only 10 minutes later.
    #[test]
    fn a_number_is_asked_about_once_and_again_only_after_github_couldnt_answer() {
        let mut state = State::default();
        let key = |n: u64| ("acme/app".to_owned(), n);
        assert!(state.want(key(2325), "s1", 0));
        assert!(state.want(key(7), "s1", 0));
        assert_eq!(state.take(), Some(("acme/app".to_owned(), vec![7, 2325])));
        assert!(!state.want(key(2325), "s2", 0), "it is being asked about");
        assert_eq!(state.take(), None);
        let answered = Ok(vec![
            (7, Some(ItemKind::Issue)),
            (2325, Some(ItemKind::PullRequest)),
        ]);
        let redraw = state.learned("acme/app", &[7, 2325], answered, 0);
        assert_eq!(redraw, BTreeSet::from(["s1".to_owned(), "s2".to_owned()]));
        assert_eq!(state.known[&key(2325)], Some(ItemKind::PullRequest));
        assert_eq!(state.known[&key(7)], Some(ItemKind::Issue));

        // Only issues: no session is drawn again.
        assert!(state.want(key(8), "s1", 0));
        let (_, numbers) = state.take().unwrap();
        let redraw = state.learned("acme/app", &numbers, Ok(vec![(8, None)]), 0);
        assert!(redraw.is_empty());
        assert_eq!(state.known[&key(8)], None);

        // GitHub couldn't be asked: not again for 10 minutes.
        assert!(state.want(key(30), "s1", 1_000));
        let (_, numbers) = state.take().unwrap();
        let redraw = state.learned("acme/app", &numbers, Err(anyhow!("offline")), 1_000);
        assert!(redraw.is_empty());
        assert!(!state.known.contains_key(&key(30)));
        assert!(!state.want(key(30), "s1", 1_000 + RETRY_MS - 1));
        assert!(state.want(key(30), "s1", 1_000 + RETRY_MS));

        // Many numbers: 50 a request, a repository at a time.
        let mut state = State::default();
        for n in 1..=60 {
            state.want(key(n), "s1", 0);
        }
        state.want(("acme/lib".to_owned(), 3), "s1", 0);
        let (repo, first) = state.take().unwrap();
        assert_eq!((repo.as_str(), first.len()), ("acme/app", 50));
        let (repo, rest) = state.take().unwrap();
        assert_eq!((repo.as_str(), rest), ("acme/app", (51..=60).collect()));
        assert_eq!(state.take(), Some(("acme/lib".to_owned(), vec![3])));
    }

    /// Links `repo` as the profile's tracker, as `proofkin tracker link` keeps it.
    fn link_tracker(s: &Shared, repo: &str) {
        let path = crate::tracker::Slot::Main.path(&s.info.profile);
        crate::tracker::TrackerConfig {
            repo: repo.to_owned(),
            host: crate::github::default_host().to_owned(),
            project: None,
            open_runs: Vec::new(),
            accepted_reopens: Default::default(),
            hide_plan_details: false,
            new_issues: Default::default(),
        }
        .save(&path)
        .unwrap();
    }

    /// Issue #4430: a `#N` in a project's session is a number of the project's repository, named
    /// with its host unless it is the tracker's own, and of none when the project doesn't settle
    /// which or isn't there any more: never the tracker's by a guess. Without a project it is the
    /// tracker's.
    #[test]
    fn a_projects_numbers_are_its_repositorys_or_none() {
        use crate::project::tests::save_shop;

        let dir = tempfile::tempdir().unwrap();
        let profile = crate::tracker::testing::two_hosts_profile(dir.path());
        let shop = |repos: &[&str], tracker: Option<&str>| {
            save_shop(&profile, repos, tracker);
            numbered_in(&profile, Some("shop"), &[])
        };
        let (corp, public) = ("corp.ghe.com/acme/app", "github.com/acme/app");
        assert_eq!(shop(&[corp], None).as_deref(), Some(corp));
        assert_eq!(shop(&[public], None).as_deref(), Some("acme/app"));
        assert_eq!(shop(&[corp, "corp.ghe.com/acme/web"], None), None);
        assert_eq!(shop(&[corp, public], Some(corp)).as_deref(), Some(corp));
        assert_eq!(numbered_in(&profile, Some("gone"), &[]), None);
        assert_eq!(
            numbered_in(&profile, None, &[]).as_deref(),
            Some("acme/app")
        );
    }

    /// Issue #2332: once a GitHub tracker is linked, a session's view names the pull requests
    /// its messages mention, as GitHub says they are, the owner's and the lead's alike, and
    /// says which repository their numbers are of; an issue, a number with neither and an
    /// event's text aren't named. GitHub is asked once about each number, in the background,
    /// and the page is told to draw the session again. Without a tracker the page links no
    /// `#N`, so nothing is named or asked.
    #[tokio::test]
    async fn a_pull_request_a_message_mentions_is_named_a_pull_request() {
        let f = super::super::tests::fixture(false).await;
        let s = f.shared();
        f.github
            .kinds
            .lock()
            .unwrap()
            .extend([(2325, ItemKind::PullRequest), (7, ItemKind::Issue)]);
        let id = f.session().await;
        Sessions::of(&s.info.profile)
            .update(&id, |session| {
                session.ask("Did #2325 merge? And is #7 done?", 1)?;
                let answer = "#2325 merged; #7 stays open, and #8 is new.";
                session.answer(Message::answer(answer, None, Vec::new(), 2));
                let closed = develop::Event::new(develop::EventKind::IssueClosed, "#9 closed", 3);
                session.answer(Message::happened(vec![closed], 0, 3));
                Ok(())
            })
            .unwrap();
        let view = |s: &AppState| super::super::get(State(s.clone()), Path(id.clone()));

        let Json(unlinked) = view(&s).await.unwrap();
        assert_eq!(unlinked["mentions_repo"], Value::Null);
        assert!(unlinked["messages"][1].get("pull_requests").is_none());
        assert!(f.github.kinds_asked.lock().unwrap().is_empty());

        link_tracker(&s, "acme/app");
        let mut events = s.tx.subscribe();
        let Json(first) = view(&s).await.unwrap();
        assert_eq!(first["mentions_repo"], "acme/app");
        let named = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let Json(named) = view(&s).await.unwrap();
                if named["messages"][1].get("pull_requests").is_some() {
                    return named;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("GitHub is asked in the background");
        assert_eq!(named["messages"][0]["pull_requests"], json!([2325]));
        assert_eq!(named["messages"][1]["pull_requests"], json!([2325]));
        assert!(
            named["messages"][2].get("pull_requests").is_none(),
            "an event"
        );
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let event = match events.recv().await {
                    Ok(event) => event,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(e) => panic!("the event stream ended: {e}"),
                };
                let event: Value = serde_json::from_str(&event).unwrap();
                if event["type"] == "develop" && event["session"] == id.as_str() {
                    break;
                }
            }
        })
        .await
        .expect("the page is told to draw the session again");
        assert_eq!(
            *f.github.kinds_asked.lock().unwrap(),
            [("acme/app".to_owned(), vec![7, 8, 2325])],
            "each number once, in one request: not the event's #9"
        );
        f.agent.shutdown().await;
    }
}
