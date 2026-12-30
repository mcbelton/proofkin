//! One answer of gh's for the callers of this process that ask it the same thing at the same
//! time (issue #4634). gh answers about its sign-ins one call at a time, so callers that each
//! asked for themselves would wait for all those before them. A token goes only to those that
//! wait for it; the lists of accounts are given again for a while ([`KEPT_FOR`]).

use std::collections::HashMap;
use std::hash::Hash;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use anyhow::Result;

use super::NoToken;
use super::asking::{Asked, Said};

/// How long a list of the accounts is given again at most.
pub(super) const KEPT_FOR: Duration = Duration::from_secs(30);

/// Takes the answer a caller waits for.
type Waiter<T> = Box<dyn FnOnce(Result<T, NoToken>) + Send>;
type Waiters<T> = Mutex<Vec<Waiter<T>>>;
/// Takes what gh said to a call.
pub(super) type Done = Box<dyn FnOnce(Result<Said>) + Send>;

/// gh's answers of one kind, by what was asked.
pub(super) struct Shared<K, T> {
    asks: Mutex<HashMap<K, Ask<T>>>,
    /// How long an answer is kept: zero for one that only those that wait for it get.
    keeps: Duration,
}

struct Ask<T> {
    /// The last answer, and when gh gave it.
    kept: Option<(T, Instant)>,
    /// The callers of the call that gh answers now, and that call while one of them waits. Its
    /// thread alone owns the callers, so they hear of its end however it ends.
    asking: Option<(Weak<Waiters<T>>, Weak<Asked>)>,
}

impl<T> Ask<T> {
    fn kept_within(&self, age: Duration) -> Option<&T> {
        let (answer, at) = self.kept.as_ref()?;
        (at.elapsed() < age).then_some(answer)
    }

    fn is_asked(&self) -> bool {
        let asking = self.asking.as_ref();
        asking.is_some_and(|(waiters, _)| waiters.strong_count() > 0)
    }
}

/// What a caller gets at once.
pub(super) enum Joined<T> {
    Kept(T),
    /// Its waiter gets the answer. Once every caller has dropped this, gh isn't asked if it
    /// wasn't yet.
    Waiting(Arc<Asked>),
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<K, T> Shared<K, T>
where
    K: Clone + Eq + Hash + Send + 'static,
    T: Clone + Send + 'static,
{
    pub(super) fn keeping(keeps: Duration) -> Self {
        Self {
            asks: Mutex::default(),
            keeps,
        }
    }

    /// The answer kept for `key` if gh gave it less than `reuse` ago; else `waiter` gets that of
    /// the call under way, or of the one `ask` starts, which `read` reads. A failure goes to
    /// those that wait for it and is never kept.
    pub(super) fn join(
        &'static self,
        key: K,
        reuse: Duration,
        ask: impl FnOnce(Done) -> io::Result<Asked>,
        read: impl FnOnce(Said) -> Result<T, NoToken> + Send + 'static,
        waiter: Waiter<T>,
    ) -> io::Result<Joined<T>> {
        let mut asks = locked(&self.asks);
        asks.retain(|_, ask| ask.is_asked() || ask.kept_within(self.keeps).is_some());
        if let Some(ask) = asks.get(&key) {
            if let Some(kept) = ask.kept_within(reuse.min(self.keeps)) {
                return Ok(Joined::Kept(kept.clone()));
            }
            if let Some((waiters, asked)) = &ask.asking
                && let (Some(waiters), Some(asked)) = (waiters.upgrade(), asked.upgrade())
            {
                locked(&waiters).push(waiter);
                return Ok(Joined::Waiting(asked));
            }
        }
        let waiters = Arc::new(Mutex::new(vec![waiter]));
        let ours = Arc::downgrade(&waiters);
        let of = key.clone();
        let asked = Arc::new(ask(Box::new(move |said| {
            let answer = said.map_err(NoToken::NotRun).and_then(read);
            self.answered(&of, &waiters, answer);
        }))?);
        let ask = asks.entry(key).or_insert(Ask {
            kept: None,
            asking: None,
        });
        ask.asking = Some((ours, Arc::downgrade(&asked)));
        Ok(Joined::Waiting(asked))
    }

    fn answered(&self, key: &K, waiters: &Arc<Waiters<T>>, answer: Result<T, NoToken>) {
        let waiting = {
            let mut asks = locked(&self.asks);
            // It isn't kept where it was forgotten, or another call was started since.
            let ours = |asking: &mut (Weak<Waiters<T>>, _)| {
                std::ptr::eq(asking.0.as_ptr(), Arc::as_ptr(waiters))
            };
            if let Some(ask) = asks.get_mut(key)
                && ask.asking.take_if(ours).is_some()
                && !self.keeps.is_zero()
                && let Ok(answer) = &answer
            {
                ask.kept = Some((answer.clone(), Instant::now()));
            }
            std::mem::take(&mut *locked(waiters))
        };
        for waiter in waiting {
            waiter(answer.as_ref().map(T::clone).map_err(NoToken::told_again));
        }
    }

    /// Gives later callers no answer from before now for the keys that `which` picks. Those that
    /// wait get theirs.
    pub(super) fn forget(&self, which: impl Fn(&K) -> bool) {
        locked(&self.asks).retain(|key, _| !which(key));
    }

    /// Gives later callers no answer of a gh that runs already: theirs is of one that starts
    /// after now. Those that wait get theirs, and a call whose turn hasn't come is still shared.
    pub(super) fn forget_begun(&self) {
        let begins_later = |ask: &Ask<T>| {
            let asked = ask.asking.as_ref().and_then(|(_, asked)| asked.upgrade());
            asked.is_some_and(|asked| !asked.has_begun())
        };
        locked(&self.asks).retain(|_, ask| begins_later(ask));
    }
}

#[cfg(test)]
mod tests {
    use super::super::expiring_gh::ExpiringGh;
    use super::super::{GhCli, GhToken, NoToken, TOKENS, refused};
    use super::{Duration, Instant};

    fn cli(fake: &ExpiringGh) -> GhCli {
        let (program, prefix) = fake.command();
        GhCli::with_program(program, prefix).with_locks(fake.locks())
    }

    /// What `callers` callers of gh at once get, half of them on threads of their own.
    async fn at_once(gh: &GhCli, callers: usize) -> Vec<Result<GhToken, NoToken>> {
        let calls: Vec<_> = (0..callers)
            .map(|caller| {
                let gh = gh.clone();
                tokio::spawn(async move {
                    if caller % 2 == 0 {
                        return gh.token("github.com", "octo").await;
                    }
                    let read = move || gh.token_blocking("github.com", "octo");
                    tokio::task::spawn_blocking(read).await.unwrap()
                })
            })
            .collect();
        let mut answers = Vec::new();
        for call in calls {
            answers.push(call.await.unwrap());
        }
        answers
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn fifty_callers_at_once_start_one_or_two_gh_and_share_what_it_says() {
        let dir = tempfile::tempdir().unwrap();
        let fake = ExpiringGh::new(dir.path());
        fake.sign_in("github.com", "octo", Some(3600));
        fake.set("slow_ms", 500.into());
        fake.pass(3600);
        let gh = cli(&fake);
        let answers = at_once(&gh, 50).await;
        let kept = fake.kept_token("github.com", "octo");
        assert_eq!(answers.len(), 50);
        for token in answers {
            assert_eq!(token.unwrap().as_str(), kept);
        }
        let report = fake.report();
        assert!((1..=2).contains(&report.asked), "{report:?}");
        assert_eq!((report.refreshes, report.overlaps), (1, 0), "{report:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_failure_goes_to_those_that_wait_and_isnt_kept() {
        let dir = tempfile::tempdir().unwrap();
        let fake = ExpiringGh::new(dir.path());
        let gh = cli(&fake);
        for answer in at_once(&gh, 10).await {
            let error = answer.unwrap_err();
            assert!(matches!(error, NoToken::NotSignedIn { .. }), "{error}");
        }
        fake.sign_in("github.com", "octo", None);
        let token = gh.token("github.com", "octo").await.unwrap();
        assert_eq!(token.as_str(), fake.kept_token("github.com", "octo"));
    }

    #[tokio::test]
    async fn a_token_goes_only_to_those_that_wait_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let fake = ExpiringGh::new(dir.path());
        fake.sign_in("github.com", "octo", None);
        let gh = cli(&fake);
        let first = gh.token("github.com", "octo").await.unwrap();
        // Signed in again in a terminal, before GitHub refused the first one.
        fake.sign_in("github.com", "octo", None);
        let second = gh.token("github.com", "octo").await.unwrap();
        assert_ne!(second, first);
        assert_eq!(second.as_str(), fake.kept_token("github.com", "octo"));
        assert_eq!(fake.report().asked, 2);
        let asks = super::locked(&TOKENS.asks);
        let mut kept = asks.iter().filter(|(_, ask)| ask.kept.is_some());
        assert!(kept.next().is_none(), "a token is kept");
    }

    /// That gh may have read the refused token. Those refused share a later call.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_read_after_a_refusal_never_joins_one_that_gh_began_before_it() {
        let dir = tempfile::tempdir().unwrap();
        let fake = ExpiringGh::new(dir.path());
        fake.sign_in("github.com", "octo", Some(3600));
        fake.set("slow_ms", 3000.into());
        fake.pass(3600);
        let gh = cli(&fake);
        let read = || {
            let gh = gh.clone();
            tokio::spawn(async move { gh.token("github.com", "octo").await.unwrap() })
        };
        let before = read();
        let started = Instant::now();
        while fake.report().running == 0 {
            assert!(started.elapsed().as_secs() < 60, "{:?}", fake.report());
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let after: Vec<_> = (0..10)
            .map(|_| {
                refused();
                read()
            })
            .collect();
        before.await.unwrap();
        let kept = fake.kept_token("github.com", "octo");
        for token in after {
            assert_eq!(token.await.unwrap().as_str(), kept);
        }
        let report = fake.report();
        assert_eq!(report.asked, 2, "{report:?}");
        assert_eq!((report.refreshes, report.overlaps), (1, 0), "{report:?}");
        assert_eq!(report.killed, 0, "{report:?}");
    }

    #[tokio::test]
    async fn the_accounts_are_shared_until_gh_switches_account() {
        use super::super::Gh;
        let dir = tempfile::tempdir().unwrap();
        let fake = ExpiringGh::new(dir.path());
        fake.sign_in("github.com", "octo", None);
        let gh = cli(&fake);
        let read = async || {
            let gh = gh.clone();
            let read = move || gh.kept_accounts_blocking(super::KEPT_FOR).unwrap();
            tokio::task::spawn_blocking(read).await.unwrap()
        };
        let one = read().await;
        assert_eq!(one.len(), 1);
        fake.sign_in("github.com", "alice", None);
        assert_eq!(read().await, one);
        assert_eq!(fake.report().asked, 1);
        // What must see a sign-in made just now asks gh itself.
        assert_eq!(gh.accounts().await.unwrap().len(), 2);

        let _ = gh.switch("github.com", "octo").await;
        assert_eq!(read().await.len(), 2);

        fake.sign_in("github.com", "bob", None);
        assert_eq!(read().await.len(), 2);
        gh.forget_accounts();
        assert_eq!(read().await.len(), 3);
    }
}
