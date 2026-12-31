//! Agents of one machine that read a GitHub CLI account's token at once (issue #4634), each in
//! a process of its own with a fake gh whose sign-ins expire (`common/expiring_gh.rs`); and an
//! agent's calls and pushes with an account it took before the token expired.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Barrier, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use proofkin::Profile;
use proofkin::gh_auth::{Gh, GhCli, read_token};
use proofkin::github::{GithubCredentials, Repo, gh_accounts};
use proofkin::profile::GithubAuth;
use proofkin::repo_account::{Cli, OsCredentialStore, RepoAccount, RepoRef};
use proofkin::tracker::{Api, GhApi};

#[path = "common/expiring_gh.rs"]
mod expiring_gh;

use expiring_gh::ExpiringGh;

/// In a process a test starts: the file it leaves the token it read in, or `accounts` or
/// `gh_accounts` for one that lists the accounts that way instead.
const READER: &str = "PROOFKIN_TEST_GH_TOKEN_READER";

/// In a process [`reader`] started, reads as it was told and returns true.
fn read_as_told() -> bool {
    let Some(out) = std::env::var_os(READER) else {
        return false;
    };
    if out == "accounts" {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let accounts = runtime.block_on(GhCli::new().accounts()).unwrap();
        assert_eq!(accounts.len(), 1, "{accounts:?}");
    } else if out == "gh_accounts" {
        assert_eq!(gh_accounts().len(), 1);
    } else {
        let token = read_token("github.com", "octo").unwrap();
        fs::write(out, token.as_str()).unwrap();
    }
    true
}

/// An agent of another profile and Proofkin home, `home`, that runs `test` as a reader told
/// `what`.
fn reader(test: &str, gh: &ExpiringGh, home: &Path, what: &Path) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .envs(gh.env())
        .env("PROOFKIN_HOME", home)
        .env(READER, what)
        .stdout(Stdio::null())
        .spawn()
        .unwrap()
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(60), "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The programs an agent is told to run as gh and git.
fn programs(gh: &ExpiringGh) -> [PathBuf; 2] {
    let (name, program) = gh.env().swap_remove(0);
    assert_eq!(name, "PROOFKIN_GH");
    [program, gh.git()]
}

/// Issue #4670: agents that start at once run the fake gh while others are told where it is, so
/// that must not write it again.
#[test]
fn telling_an_agent_where_the_fake_gh_is_leaves_its_programs_as_they_were_written() {
    let dir = tempfile::tempdir().unwrap();
    let gh = ExpiringGh::new(dir.path());
    let written = programs(&gh);
    for program in &written {
        assert!(program.is_file(), "{}", program.display());
        fs::write(program, "as it was").unwrap();
    }
    thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| assert_eq!(programs(&gh), written));
        }
    });
    for program in &written {
        assert_eq!(fs::read_to_string(program).unwrap(), "as it was");
    }
}

/// Ends the threads that run until it is set, also when the test fails.
struct SetOnDrop<'a>(&'a AtomicBool);

impl Drop for SetOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Issue #4670: Linux refuses to run a program that is being written, and to write one that
/// runs. Both fakes run from before the first round until after the last, and each run starts
/// and answers.
#[test]
fn sixteen_threads_ask_for_the_fake_gh_and_git_while_both_run() {
    let dir = tempfile::tempdir().unwrap();
    let gh = ExpiringGh::new(dir.path());
    let written = programs(&gh);
    let [fake_gh, fake_git] = &written;
    let run = |program: &Path, args: &[&str], code: i32, answer: &str| {
        let out = Command::new(program)
            .args(args)
            .output()
            .unwrap_or_else(|e| panic!("{} didn't start: {e}", program.display()));
        let said = [out.stdout, out.stderr].concat();
        let said = String::from_utf8_lossy(&said);
        assert_eq!((out.status.code(), said.trim()), (Some(code), answer));
    };
    let run_gh = || {
        let args = ["config", "get", "expiring_credentials"];
        run(fake_gh, &args, 0, "enabled");
    };
    let run_git = || {
        let unknown = "the fake git doesn't know `version`";
        run(fake_git, &["version"], 2, unknown);
    };
    let runs: [&(dyn Fn() + Sync); 2] = [&run_gh, &run_git];

    let done = AtomicBool::new(false);
    thread::scope(|scope| {
        let _ends_the_runs = SetOnDrop(&done);
        let (ran, first_runs) = mpsc::channel();
        for run in runs {
            let (ran, done) = (ran.clone(), &done);
            scope.spawn(move || {
                run();
                ran.send(()).unwrap();
                drop(ran);
                while !done.load(Ordering::Relaxed) {
                    run();
                }
            });
        }
        drop(ran);
        assert_eq!(first_runs.iter().count(), 2, "a fake didn't run");
        for _ in 0..500 {
            let start = Barrier::new(16);
            thread::scope(|round| {
                for _ in 0..16 {
                    round.spawn(|| {
                        start.wait();
                        assert_eq!(programs(&gh), written);
                    });
                }
            });
        }
    });
}

#[test]
fn agents_that_read_one_account_at_once_renew_its_sign_in_once() {
    if read_as_told() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let gh = ExpiringGh::new(dir.path());
    gh.sign_in("github.com", "octo", Some(3600));
    gh.set("slow_ms", 1500.into());
    gh.pass(3600);
    let test = "agents_that_read_one_account_at_once_renew_its_sign_in_once";
    let tokens = ["a", "b", "c"].map(|name| dir.path().join(name));
    let mut readers: Vec<Child> = tokens
        .iter()
        .map(|out| reader(test, &gh, &out.with_extension("home"), out))
        .collect();
    for list in ["accounts", "gh_accounts"] {
        let lister = dir.path().join(list).with_extension("home");
        readers.push(reader(test, &gh, &lister, Path::new(list)));
    }
    for mut reader in readers {
        assert!(reader.wait().unwrap().success());
    }
    for token in tokens {
        let read = fs::read_to_string(token).unwrap();
        assert_eq!(read, gh.kept_token("github.com", "octo"));
    }
    let report = gh.report();
    assert_eq!((report.asked, report.refreshes), (5, 1), "{report:?}");
    assert_eq!((report.overlaps, report.killed), (0, 0), "{report:?}");
    assert_eq!(report.no_refresh, 0, "{report:?}");
}

#[test]
fn an_agent_that_ends_leaves_gh_to_renew_and_the_next_reader_waits_for_it() {
    if read_as_told() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let gh = ExpiringGh::new(dir.path());
    gh.sign_in("github.com", "octo", Some(3600));
    gh.set("slow_ms", 4000.into());
    gh.pass(3600);
    let test = "an_agent_that_ends_leaves_gh_to_renew_and_the_next_reader_waits_for_it";
    let (ended, next) = (dir.path().join("ended"), dir.path().join("next"));
    let mut agent = reader(test, &gh, &dir.path().join("ended.home"), &ended);
    until("gh renews", || gh.report().running == 1);
    agent.kill().unwrap();
    agent.wait().unwrap();
    assert_eq!(gh.report().running, 1, "gh was ended with its agent");

    let mut reader = reader(test, &gh, &dir.path().join("next.home"), &next);
    assert!(reader.wait().unwrap().success());
    assert!(!ended.exists());
    let read = fs::read_to_string(next).unwrap();
    assert_eq!(read, gh.kept_token("github.com", "octo"));
    let report = gh.report();
    assert_eq!((report.asked, report.refreshes), (2, 1), "{report:?}");
    assert_eq!((report.overlaps, report.killed), (0, 0), "{report:?}");
}

/// gh keeps its sign-ins per user, so agents share the locks whatever their Proofkin home, and
/// whether they run gh itself or a script that does.
#[test]
fn agents_with_other_proofkin_homes_share_the_locks_of_the_users_gh() {
    let test = "agents_with_other_proofkin_homes_share_the_locks_of_the_users_gh";
    if std::env::var_os(READER).is_some() {
        // Neither has this sign-in.
        let refused = read_token("github.com", "nobody").unwrap_err();
        let refused = refused.to_string();
        assert!(
            refused.contains("no GitHub CLI token for nobody"),
            "{refused}"
        );
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let gh = ExpiringGh::new(dir.path());
    let user = dir.path().join("user");
    let script = gh
        .env()
        .into_iter()
        .find(|(name, _)| *name == "PROOFKIN_GH");
    let script = script.unwrap().1;
    // The user's own home has the name from before the rename, then both.
    let programs = [
        ("one", "node".into(), ".p2pagents"),
        ("two", script, ".proofkin"),
    ];
    for (name, program, user_home) in programs {
        fs::create_dir_all(user.join(user_home)).unwrap();
        let home = dir.path().join(name);
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .envs(gh.env())
            .env("PROOFKIN_GH", program)
            .env("PROOFKIN_HOME", &home)
            .envs([("HOME", &user), ("USERPROFILE", &user)])
            .env(READER, "none")
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(status.success());
        assert!(!home.join("gh-locks").exists());
        assert_eq!(fs::read_dir(user.join(user_home)).unwrap().count(), 0);
        let locks = user.join(".proofkin-gh-locks");
        // The account's, and the one over every account.
        assert_eq!(fs::read_dir(&locks).unwrap().count(), 2);
        assert_eq!(gh.report().asked, usize::from(name == "two"));
        fs::remove_dir_all(&locks).unwrap();
    }
}

/// In a process [`as_an_agent`] starts: the folder of its fake gh and its profile.
const AGENT: &str = "PROOFKIN_TEST_GH_TOKEN_AGENT";

/// Runs `run` in a process of its own whose gh and git are the fakes, with the profile of an
/// agent that uses gh's account octo. Each of gh's sign-ins `run` starts with lasts an hour.
fn as_an_agent(test: &str, run: impl AsyncFnOnce(ExpiringGh, Profile)) {
    if let Some(dir) = std::env::var_os(AGENT) {
        let dir = Path::new(&dir);
        let mut profile = Profile::open_in(&dir.join("profiles"), "laptop").unwrap();
        profile.config.github = Some(GithubAuth::Gh {
            user: "octo".into(),
            host: "github.com".into(),
        });
        profile.save().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        return runtime.block_on(run(ExpiringGh::open(dir), profile));
    }
    let dir = tempfile::tempdir().unwrap();
    let gh = ExpiringGh::new(dir.path());
    gh.sign_in("github.com", "octo", Some(3600));
    gh.sign_in("github.com", "hubot", Some(3600));
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .envs(gh.env())
        .env("PROOFKIN_GIT", gh.git())
        // A refused push waits 10 ms for each second.
        .env("PROOFKIN_TEST_PUSH_RETRY_MS_PER_S", "10")
        .env(AGENT, dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

/// Choosing the profile's account (`proofkin github login`) asks gh as every other reader does:
/// in its turn, and without repeating a token gh names.
#[test]
fn choosing_the_profiles_account_waits_its_turn_and_never_shows_a_token() {
    as_an_agent(
        "choosing_the_profiles_account_waits_its_turn_and_never_shows_a_token",
        async |gh, mut profile| {
            gh.refuse("github.com", "octo");
            gh.set("slow_ms", 1500.into());
            gh.pass(3600);
            let expired = gh.kept_token("github.com", "octo");
            let other = std::thread::spawn(|| read_token("github.com", "octo").map(drop));
            let chosen = std::thread::spawn(move || profile.github_login("octo", "github.com"));
            assert!(other.join().unwrap().is_err());
            let error = format!("{:#}", chosen.join().unwrap().unwrap_err());
            assert!(
                error.contains("no GitHub CLI token for octo on github.com"),
                "{error}"
            );
            assert!(!error.contains(&expired), "it shows the token");
            let report = gh.report();
            // One that comes while the other waits shares its answer.
            assert!((1..=2).contains(&report.asked), "{report:?}");
            assert_eq!(report.refreshes, report.asked, "{report:?}");
            assert_eq!((report.overlaps, report.killed), (0, 0), "{report:?}");
        },
    );
}

/// The login GitHub answers a call through `api` for.
async fn viewer(api: &GhApi) -> anyhow::Result<String> {
    let reply = api
        .graphql("query { viewer { login } }", serde_json::json!({}))
        .await?;
    Ok(reply.data["viewer"]["login"].as_str().unwrap().to_owned())
}

/// Pushes a task's branch of octo/app with `account`.
async fn push(account: &GithubCredentials) -> anyhow::Result<()> {
    let app = Repo {
        name: "app".into(),
        slug: "octo/app".into(),
        host: "github.com".into(),
        path: std::env::temp_dir(),
        branch: "main".into(),
    };
    account.push(&app, "p2p/boss/1-1").await
}

#[test]
fn a_token_that_expires_between_two_calls_of_a_run_is_renewed_for_the_second() {
    as_an_agent(
        "a_token_that_expires_between_two_calls_of_a_run_is_renewed_for_the_second",
        async |gh, profile| {
            let api = GhApi::new(profile.github().unwrap());
            assert_eq!(gh.report().asked, 0, "the account alone asks gh nothing");
            assert_eq!(viewer(&api).await.unwrap(), "octo");
            gh.pass(3600);
            assert_eq!(viewer(&api).await.unwrap(), "octo");
            let report = gh.report();
            assert_eq!(report.called, ["octo 1", "octo 2"], "{report:?}");
            assert_eq!((report.refreshes, report.no_refresh), (1, 0), "{report:?}");
        },
    );
}

#[test]
fn a_push_after_the_token_expired_uses_the_renewed_one_also_when_it_is_tried_again() {
    as_an_agent(
        "a_push_after_the_token_expired_uses_the_renewed_one_also_when_it_is_tried_again",
        async |gh, profile| {
            let account = profile.github().unwrap();
            push(&account).await.unwrap();
            gh.pass(3600);
            push(&account).await.unwrap();
            assert_eq!(gh.report().pushed, ["octo 1", "octo 2"]);
            // GitHub fails the next push on its side, an hour later: the token it started with
            // has expired when it is tried again.
            gh.set("push_fails_after_s", 3600.into());
            push(&account).await.unwrap();
            assert_eq!(gh.report().pushed, ["octo 1", "octo 2", "octo 3"]);
        },
    );
}

#[test]
fn a_new_sign_in_is_used_by_the_next_call_and_push_without_a_restart() {
    as_an_agent(
        "a_new_sign_in_is_used_by_the_next_call_and_push_without_a_restart",
        async |gh, profile| {
            let account = profile.github().unwrap();
            let api = GhApi::new(account.clone());
            viewer(&api).await.unwrap();
            // The token before it still has an hour, but GitHub doesn't take it any more.
            gh.sign_in("github.com", "octo", None);
            viewer(&api).await.unwrap();
            push(&account).await.unwrap();
            let report = gh.report();
            assert_eq!(report.called, ["octo 1", "octo 2"], "{report:?}");
            assert_eq!(report.pushed, ["octo 2"], "{report:?}");
            assert_eq!(report.refreshes, 0, "{report:?}");
        },
    );
}

#[test]
fn a_repository_accounts_token_is_renewed_and_never_replaced_by_the_profiles() {
    as_an_agent(
        "a_repository_accounts_token_is_renewed_and_never_replaced_by_the_profiles",
        async |gh, profile| {
            let app = RepoRef::parse("octo/app").unwrap();
            let hubot = RepoAccount::GhAuth {
                user: "hubot".into(),
            };
            let store = OsCredentialStore::new(profile.clone());
            proofkin::repo_account::keep_login(&profile.dir, &app, hubot, &store).unwrap();
            let account =
                proofkin::repo_account::github_for(&profile, &app.host, &app.slug, &Cli::gh())
                    .await
                    .unwrap();
            let api = GhApi::new(account.clone());
            assert_eq!(viewer(&api).await.unwrap(), "hubot");
            gh.pass(3600);
            assert_eq!(viewer(&api).await.unwrap(), "hubot");
            gh.pass(3600);
            push(&account).await.unwrap();

            // gh still renews the profile's own account, which mustn't stand in for it.
            gh.refuse("github.com", "hubot");
            gh.pass(3600);
            for failed in [viewer(&api).await.map(drop), push(&account).await] {
                let error = format!("{:#}", failed.unwrap_err());
                assert!(error.contains("no GitHub CLI token for hubot"), "{error}");
            }
            let report = gh.report();
            assert_eq!(report.called, ["hubot 1", "hubot 2"], "{report:?}");
            assert_eq!(report.pushed, ["hubot 3"], "{report:?}");
        },
    );
}

#[test]
fn a_sign_in_gh_cant_renew_fails_the_call_and_the_push_with_how_to_sign_in_again() {
    as_an_agent(
        "a_sign_in_gh_cant_renew_fails_the_call_and_the_push_with_how_to_sign_in_again",
        async |gh, profile| {
            let account = profile.github().unwrap();
            let api = GhApi::new(account.clone());
            viewer(&api).await.unwrap();
            gh.refuse("github.com", "octo");
            gh.pass(3600);
            let expired = gh.kept_token("github.com", "octo");
            for failed in [viewer(&api).await.map(drop), push(&account).await] {
                let error = format!("{:#}", failed.unwrap_err());
                assert!(
                    error.contains("no GitHub CLI token for octo on github.com")
                        && error.contains("gh auth login --hostname github.com"),
                    "{error}"
                );
                assert!(!error.contains(&expired), "{error}");
            }
            let report = gh.report();
            assert_eq!((report.called.len(), report.pushed.len()), (1, 0));

            // Once the owner signs in again, the same run goes on.
            gh.sign_in("github.com", "octo", Some(3600));
            viewer(&api).await.unwrap();
            push(&account).await.unwrap();
        },
    );
}
