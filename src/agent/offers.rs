use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow};
use tokio::sync::watch;

use super::{Agent, Event, Inner};
use crate::llm::{Executor, Provider};
use crate::protocol::Message;

#[cfg(test)]
use std::sync::atomic::Ordering;

type OfferResult = Result<(), String>;
type OfferReady = watch::Receiver<Option<OfferResult>>;

#[derive(Default)]
pub(super) struct OfferListings {
    active: BTreeMap<Provider, OfferReady>,
    errors: BTreeMap<Provider, String>,
    /// When a peer last had a provider's models listed again (see
    /// [`Agent::relist_for_peer`]).
    relisted: BTreeMap<Provider, tokio::time::Instant>,
}

/// How often peers may have this agent list a provider's models again (#1963).
const RELIST_EVERY: Duration = Duration::from_secs(60);

#[derive(Default, serde::Serialize)]
pub(crate) struct OfferListStatus {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) listing: Vec<Provider>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) list_errors: BTreeMap<Provider, String>,
}

pub(crate) struct OfferListing {
    pub(crate) previous_error: Option<String>,
    ready: OfferReady,
}

impl OfferListing {
    pub(crate) async fn wait(mut self) -> OfferResult {
        match self.ready.wait_for(Option::is_some).await {
            Ok(ready) => ready.as_ref().expect("listing finished").clone(),
            Err(_) => Err("model listing stopped before it finished".into()),
        }
    }
}

/// Held only by the caller that starts the listing; other callers share its result.
pub(crate) struct OfferListRun {
    agent: Agent,
    provider: Provider,
    done: Option<watch::Sender<Option<OfferResult>>>,
}

impl OfferListRun {
    pub(crate) fn finish(mut self, found: Result<Vec<crate::models::Offered>>) {
        self.complete(found);
    }

    fn complete(&mut self, found: Result<Vec<crate::models::Offered>>) {
        let Some(done) = self.done.take() else {
            return;
        };
        let mut listings = self.agent.inner.offer_listings.lock().unwrap();
        listings.active.remove(&self.provider);
        let result = match found {
            Ok(offered) => {
                listings.errors.remove(&self.provider);
                self.agent.set_offers(self.provider, offered);
                Ok(())
            }
            Err(error) => {
                let error = format!("{error:#}");
                listings.errors.insert(self.provider, error.clone());
                let _ = self.agent.inner.events.send(Event::ModelsChanged);
                Err(error)
            }
        };
        done.send_replace(Some(result));
    }
}

impl Drop for OfferListRun {
    fn drop(&mut self) {
        if self.done.is_some() {
            self.complete(Err(anyhow!("model listing stopped before it finished")));
        }
    }
}

impl Agent {
    /// This agent's providers' models, as now set.
    pub fn models(&self) -> crate::models::Models {
        self.inner.models.lock().unwrap().clone()
    }

    /// The models each provider offers this agent's accounts, as last listed (all of
    /// them, the ones it doesn't allow and those its account can't use too).
    pub fn listed(&self) -> crate::models::Offers {
        self.inner.offers.lock().unwrap().clone()
    }

    /// The models its accounts offer that its tasks may ask for, per provider listed:
    /// what peers learn for the providers it serves (see [`crate::models::for_peers`]).
    pub fn offers(&self) -> crate::models::Offers {
        self.inner.offers_for(None)
    }

    /// Changes this agent's models (e.g. from the web UI, or `profile.json` changed):
    /// its tasks run with them from now on, and connected peers learn them right
    /// away. Persisting them is up to the caller.
    pub fn set_models(&self, models: crate::models::Models) {
        {
            let mut now = self.inner.models.lock().unwrap();
            if *now == models {
                return;
            }
            *now = models.clone();
        }
        if let Some(executor) = &self.inner.executor {
            executor.set_models(models);
        }
        self.inner.models_changed();
    }

    /// Replaces the models `provider` offers this agent's account (as it lists them);
    /// connected peers learn the ones they may ask for right away.
    pub fn set_offers(&self, provider: Provider, offered: Vec<crate::models::Offered>) {
        {
            let mut offers = self.inner.offers.lock().unwrap();
            if offers.get(&provider) == Some(&offered) {
                // The page still needs to know that listing finished.
                let _ = self.inner.events.send(Event::ModelsChanged);
                return;
            }
            // An empty list of a provider that lists its models says its account offers none
            // (#1963); Claude's and Codex's say nothing.
            if offered.is_empty() && !crate::models::lists_models(provider) {
                offers.remove(&provider);
            } else {
                offers.insert(provider, offered);
            }
        }
        self.inner.models_changed();
    }

    /// Reserves a listing, observes one already running, or skips a cached list if
    /// the caller only needs to fill in missing offers.
    pub(crate) fn begin_offer_listing(
        &self,
        provider: Provider,
        missing_only: bool,
    ) -> Option<(OfferListing, Option<OfferListRun>)> {
        let mut listings = self.inner.offer_listings.lock().unwrap();
        let previous_error = listings.errors.get(&provider).cloned();
        let (ready, run) = if let Some(ready) = listings.active.get(&provider) {
            (ready.clone(), None)
        } else {
            if missing_only && self.inner.offers.lock().unwrap().contains_key(&provider) {
                return None;
            }
            let (done, ready) = watch::channel(None);
            listings.active.insert(provider, ready.clone());
            let run = OfferListRun {
                agent: self.clone(),
                provider,
                done: Some(done),
            };
            let _ = self.inner.events.send(Event::ModelsChanged);
            (ready, Some(run))
        };
        let listing = OfferListing {
            previous_error,
            ready,
        };
        Some((listing, run))
    }

    pub(crate) fn offers_with_list_status(
        &self,
        providers: &[Provider],
    ) -> (crate::models::Offers, OfferListStatus) {
        let listings = self.inner.offer_listings.lock().unwrap();
        let status = OfferListStatus {
            listing: listings
                .active
                .keys()
                .filter(|p| providers.contains(p))
                .copied()
                .collect(),
            list_errors: listings
                .errors
                .iter()
                .filter(|(p, _)| providers.contains(p))
                .map(|(p, e)| (*p, e.clone()))
                .collect(),
        };
        (self.offers(), status)
    }

    /// Lists the models each of `executor`'s providers offers this agent's accounts
    /// (see [`Agent::set_offers`]); returns why a list failed, per provider.
    pub async fn learn_offers(&self, executor: &dyn Executor) -> BTreeMap<Provider, String> {
        let mut failed = BTreeMap::new();
        for provider in executor.providers() {
            let (listing, run) = self.begin_offer_listing(provider, false).unwrap();
            if let Some(run) = run {
                run.finish(executor.list_models(provider).await);
            }
            if let Err(error) = listing.wait().await {
                failed.insert(provider, error);
            }
        }
        failed
    }

    /// Lists the models `provider` offers this agent's account again, because a peer asks
    /// (`models_request`): a task of the peer's found its provider refusing a model (#1963).
    /// Connected peers learn the new list (see [`Agent::set_offers`]). At most once a minute,
    /// whoever asks, and only for a provider it serves that lists its models.
    pub(super) fn relist_for_peer(&self, provider: Provider) {
        let Some(executor) = self.inner.executor.clone() else {
            return;
        };
        if !crate::models::lists_models(provider) || !executor.providers().contains(&provider) {
            return;
        }
        {
            let mut listings = self.inner.offer_listings.lock().unwrap();
            let now = tokio::time::Instant::now();
            if listings
                .relisted
                .get(&provider)
                .is_some_and(|at| now.duration_since(*at) < RELIST_EVERY)
            {
                return;
            }
            listings.relisted.insert(provider, now);
        }
        if let Some((_, Some(run))) = self.begin_offer_listing(provider, false) {
            tokio::spawn(async move { run.finish(executor.list_models(provider).await) });
        }
    }

    /// Applies `profile`'s models (with its owner's, for a digital worker) whenever its
    /// `profile.json`, or its owner's, changes, checking every `every`: e.g. `proofkin
    /// models allow` run while the agent runs, or the owner's Models dialog, take effect
    /// for peers right away. `executor` runs this agent's own tasks, if it isn't the
    /// agent's. Also picks up changes to the profile's delegated sign-offs setting, and
    /// while automatic approvals are forbidden (by these files or the enterprise's managed
    /// settings files, also watched) turns `auto` approve settings into `ask` (#1209).
    pub fn watch_models(
        &self,
        profile: crate::profile::Profile,
        executor: Option<Arc<dyn Executor>>,
        every: Duration,
    ) {
        let agent = self.clone();
        let mut files = vec![profile.dir.join("profile.json")];
        if let Some(owner) = &profile.config.owner
            && let Some(root) = profile.dir.parent()
        {
            files.push(root.join(owner).join("profile.json"));
        }
        files.extend(crate::pulls::peer_approve::managed_settings_paths());
        let modified = |files: &[PathBuf]| -> Vec<Option<std::time::SystemTime>> {
            files
                .iter()
                .map(|f| std::fs::metadata(f).and_then(|m| m.modified()).ok())
                .collect()
        };
        let (mut seen, mut reported) = (None, None);
        tokio::spawn(async move {
            let mut shutdown = agent.inner.shutdown.subscribe();
            let mut tick = tokio::time::interval(every);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = tick.tick() => {}
                    _ = shutdown.wait_for(|stopped| *stopped) => return,
                }
                let now = modified(&files);
                if seen.as_ref() == Some(&now) {
                    continue;
                }
                match agent.reload_delegate_setting(&profile) {
                    Ok((fresh, _)) => {
                        seen = Some(now);
                        let models = fresh.models();
                        if let Some(executor) = &executor {
                            executor.set_models(models.clone());
                        }
                        agent.set_models(models);
                        if let Err(e) = agent.forbid_auto_approvals(&fresh) {
                            eprintln!("could not turn automatic approvals into asking: {e:#}");
                        }
                    }
                    // Tried again next time (a writer may hold the file for a moment).
                    Err(e) if reported.as_ref() != Some(&now) => {
                        reported = Some(now);
                        eprintln!("could not reload the model settings: {e:#}");
                    }
                    Err(_) => {}
                }
            }
        });
    }
}

impl Inner {
    pub(super) fn capabilities(&self) -> Vec<Provider> {
        self.executor
            .as_ref()
            .map(|e| e.providers())
            .unwrap_or_default()
    }

    /// Whether its hello says it runs lead turns for peers: it runs models.
    pub(super) fn runs_lead_turns(&self) -> bool {
        #[cfg(test)]
        if self.hello_without_lead_turns.load(Ordering::Relaxed) {
            return false;
        }
        self.executor.is_some()
    }

    /// The models of the providers this agent serves, as its hello tells peers.
    pub(super) fn models_offered(&self) -> crate::models::Models {
        let serves = self.capabilities();
        self.models
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| serves.contains(p))
            .map(|(p, c)| (*p, c.clone()))
            .collect()
    }

    /// The models its accounts offer that its tasks may ask for, per provider listed
    /// among `serves` (none: every provider listed).
    pub(super) fn offers_for(&self, serves: Option<&[Provider]>) -> crate::models::Offers {
        let models = self.models.lock().unwrap().clone();
        self.offers
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| serves.is_none_or(|s| s.contains(p)))
            .map(|(p, list)| {
                let choice = crate::models::choice(&models, *p);
                (*p, crate::models::for_peers(list, &choice))
            })
            .filter(|(p, list)| !list.is_empty() || crate::models::lists_models(*p))
            .collect()
    }

    /// Tells connected peers (if it serves them) and the application that this agent's
    /// models, or the ones its accounts offer, changed.
    fn models_changed(&self) {
        let serves = self.capabilities();
        if !serves.is_empty() {
            let message = Message::Models {
                models: self.models_offered(),
                offers: self.offers_for(Some(&serves)),
            };
            for handle in self.peers.lock().unwrap().values() {
                let _ = handle.tx.send(message.clone());
            }
        }
        let _ = self.events.send(Event::ModelsChanged);
    }
}
