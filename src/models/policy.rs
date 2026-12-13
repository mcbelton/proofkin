//! The model policy (#2269): the model, reasoning effort and context window a plan step runs
//! on, by the kind of work it does ([`Work`]), picked from what the members of its target offer
//! ([`Menu`]). The plan drafter is told each target's menu and the policy's picks there
//! ([`menus_text`]), so each step gets a model that fits its work rather than the strongest for
//! all ([`Policy::default`]): mechanical changes the smallest capable model at low, docs
//! claude-sonnet-5.5 at high, code the strongest coding model at high, and cross-cutting design
//! and security or privacy reviews the strongest model at max. A step with a large context runs
//! on its model's long-context tier where one is offered, any other on the normal window, which
//! costs less.
//!
//! Proofkin tells how strong a model is from its name ([`Class`]): `haiku`, `mini`, `nano`,
//! `flash` and `lite` models are small, `sonnet` ones mid and `opus` ones strong; any other is
//! small or strong by the premium-request multiplier its provider lists (under 1 or not), else
//! not known. Of a family's versions, only the newest counts for the stronger picks:
//! `claude-opus-4.1` gives way to `claude-opus-4.5`, whatever each costs. Each kind of work's
//! [`Usual`] can be replaced ([`Policy::set`]), so an owner's own policy can be laid over this
//! one, and a pull request round can pick for its own work from its member's menu.

use std::cmp::Ordering;

use super::{Models, Offers, Window, effort_rank, fit_effort, pick_tier, short_tokens};
use crate::agent::PeerInfo;
use crate::factory::routing::{Route, multiplier};
use crate::llm::Provider;
use crate::plan::{ANY_SQUAD, SquadStore};

/// The providers menus are read for, in the order they are shown.
const PROVIDERS: [Provider; 3] = [Provider::Copilot, Provider::Claude, Provider::Codex];

/// The most models shown of a provider, and of a target's menu.
const MAX_SHOWN: usize = 60;

/// A pick's note where its target's members list models but none they may run.
pub const OFFERS_NO_MODEL: &str = "it offers no model";
/// A pick's note where its target's members list no models at all.
pub const LISTS_NO_MODEL: &str = "its members list no model: their default runs";

/// The kinds of work a step does, as the policy tells them apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Work {
    /// A version bump, a rename, a claims file fix.
    Mechanical,
    Docs,
    /// Code, web UI and tests.
    Code,
    /// Cross-cutting design, and security or privacy reviews.
    Design,
}

impl Work {
    pub const ALL: [Work; 4] = [Work::Mechanical, Work::Docs, Work::Code, Work::Design];

    /// Its name, as owners write it (`docs`).
    pub fn name(self) -> &'static str {
        match self {
            Work::Mechanical => "mechanical",
            Work::Docs => "docs",
            Work::Code => "code",
            Work::Design => "design",
        }
    }

    /// The kind of work named `name` (any case).
    pub fn parse(name: &str) -> Option<Self> {
        let name = name.trim();
        Self::ALL
            .into_iter()
            .find(|work| work.name().eq_ignore_ascii_case(name))
    }

    /// What its steps do, in words.
    pub fn about(self) -> &'static str {
        match self {
            Work::Mechanical => "a version bump, a rename, a claims file fix",
            Work::Docs => "documentation only",
            Work::Code => "code, web UI and tests",
            Work::Design => "cross-cutting design, and security or privacy reviews",
        }
    }
}

/// Where a policy looks among the models a target offers for a kind of work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rank {
    /// The smallest class, the cheapest of it, one that takes the effort asked for first.
    Smallest,
    /// The cheapest mid model, else the least above the small ones, else the strongest.
    Mid,
    /// The strongest, one tuned for code first among equals.
    StrongestCoding,
    /// The strongest, a general one first among equals.
    Strongest,
}

impl Rank {
    pub fn words(self) -> &'static str {
        match self {
            Rank::Smallest => "the smallest capable model",
            Rank::Mid => "a mid model",
            Rank::StrongestCoding => "the strongest coding model",
            Rank::Strongest => "the strongest model",
        }
    }
}

/// What a policy gives a kind of work: the model it names, if any, else (and where the one it
/// names isn't offered) the best of `rank` that is, at reasoning effort `effort`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usual {
    pub model: Option<String>,
    pub rank: Rank,
    pub effort: String,
}

/// What each kind of work runs on (see the module docs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    /// By [`Work`], in its order.
    usual: [Usual; 4],
}

impl Default for Policy {
    fn default() -> Self {
        let usual = |model: Option<&str>, rank, effort: &str| Usual {
            model: model.map(str::to_owned),
            rank,
            effort: effort.to_owned(),
        };
        Self {
            usual: [
                usual(None, Rank::Smallest, "low"),
                usual(Some("claude-sonnet-5.5"), Rank::Mid, "high"),
                usual(None, Rank::StrongestCoding, "high"),
                usual(None, Rank::Strongest, "max"),
            ],
        }
    }
}

impl Policy {
    pub fn usual(&self, work: Work) -> &Usual {
        &self.usual[work as usize]
    }

    /// Gives `work` another usual model and effort, as an owner's own policy does.
    pub fn set(&mut self, work: Work, usual: Usual) {
        self.usual[work as usize] = usual;
    }

    /// What a step doing `work` runs on among what `menu` offers, with a large context (big
    /// diffs, many files) or not: the usual model if it is offered (or may be asked for, where
    /// the members list none and their provider runs it), else the best of its rank that is;
    /// the usual effort as that model takes it here; and for a model with a long-context tier
    /// that a member lets run on it, `max` with a large context and `default` without.
    pub fn pick(&self, work: Work, large: bool, menu: &Menu) -> Pick {
        let usual = self.usual(work);
        let mut pick = Pick::default();
        let named = usual
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty());
        let item = match named {
            Some(name) => match menu.find(name) {
                Some(item) => Some(item),
                None if !menu.open.is_empty() && runs(menu.provider, name) => {
                    pick.model = Some(name.to_owned());
                    None
                }
                None => {
                    pick.notes.push(format!("{name} isn't offered here"));
                    menu.best(usual.rank, &usual.effort)
                }
            },
            None => menu.best(usual.rank, &usual.effort),
        };
        match item {
            Some(item) => pick.model = Some(item.id.clone()),
            None if pick.model.is_some() => {}
            None if menu.open.is_empty() => pick.notes.push(OFFERS_NO_MODEL.to_owned()),
            None => pick.notes.push(LISTS_NO_MODEL.to_owned()),
        }
        let efforts = item.map_or(&menu.efforts, |item| &item.efforts);
        pick.effort = match efforts {
            Some(list) => fit_effort(&usual.effort, list),
            None => Some(usual.effort.to_ascii_lowercase()),
        };
        match &pick.effort {
            Some(effort) if effort.eq_ignore_ascii_case(&usual.effort) => {}
            Some(_) => pick
                .notes
                .push(format!("{} effort isn't offered for it here", usual.effort)),
            None => pick
                .notes
                .push("it takes no reasoning effort here".to_owned()),
        }
        match item.filter(|item| item.long_window().is_some()) {
            Some(item) if item.max_context => {
                let window = if large { "max" } else { "default" };
                pick.context = Some(window.to_owned());
            }
            Some(_) if large => pick
                .notes
                .push("only its normal context window is allowed here".to_owned()),
            None if large => pick
                .notes
                .push("no long-context tier is offered for it".to_owned()),
            _ => {}
        }
        pick
    }

    /// The policy in words, for the drafter: what it gives each kind of work, a large context,
    /// and a step that needs more than an hour of its model's time.
    pub fn rules(&self) -> String {
        let mut text = String::from(
            "Give each model step its own `model=`, `effort=` and `context=` for the kind of \
             work it does, as its target's picks below give them. A model or effort the owner's \
             goal or note names holds over them. The picks follow this policy, by kind of \
             work:\n",
        );
        for work in Work::ALL {
            let usual = self.usual(work);
            let model = match &usual.model {
                Some(model) => format!("{model} (else {})", usual.rank.words()),
                None => usual.rank.words().to_owned(),
            };
            text += &format!(
                "- {} ({}): {model}, at {};\n",
                work.name(),
                work.about(),
                usual.effort
            );
        }
        text += "- a large context (big diffs, many files): `context=max`, the long-context \
                 tier, where its model offers one; any other step `context=default`, the \
                 normal window, which costs less.\n\n\
                 The picks take only what the step's target offers: where it doesn't offer a \
                 kind's usual model, effort or context window, they say what they take \
                 instead. Write a plan's `model:` and `effort:` lines only when the owner asks \
                 for one model for all its steps. One Copilot model run stops after an hour of \
                 its model's work: split a step expected to need more than an hour into steps \
                 that each need less, or give it `attempts=3` (with its `verify=`), so its work \
                 goes on in another attempt.";
        text
    }
}

/// What a step runs on, as a policy picks it: the options its line takes (none: the member's
/// default), with why it isn't the policy's usual, if it isn't.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pick {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub context: Option<String>,
    pub notes: Vec<String>,
}

impl Pick {
    /// The options a step's line takes for it: `model=claude-opus-5.5 effort=high
    /// context=default`, empty when it leaves them all to the member.
    pub fn options(&self) -> String {
        let mut options = Vec::new();
        let named = [
            ("model", &self.model),
            ("effort", &self.effort),
            ("context", &self.context),
        ];
        for (key, value) in named {
            if let Some(value) = value {
                options.push(format!("{key}={value}"));
            }
        }
        options.join(" ")
    }
}

/// A member of a target, as a menu reads it: its name, its owner's model settings and the
/// models its accounts offer.
#[derive(Debug, Clone, Copy)]
pub struct Member<'a> {
    pub name: &'a str,
    pub models: &'a Models,
    pub offers: &'a Offers,
}

impl<'a> Member<'a> {
    pub fn of(peer: &'a PeerInfo) -> Self {
        Self {
            name: &peer.name,
            models: &peer.models,
            offers: &peer.offers,
        }
    }
}

/// What the members of a target offer one provider's steps: the models they may run there, as
/// their accounts list them or, where they list none, as their owners allow them, with what
/// their settings let steps ask for.
#[derive(Debug, Clone, PartialEq)]
pub struct Menu {
    pub provider: Provider,
    pub members: Vec<String>,
    /// The models offered, each once, by name.
    pub models: Vec<Item>,
    /// The members that let steps ask for any model and whose accounts list none, so others
    /// than those listed may run there.
    pub open: Vec<String>,
    /// Each member's defaults as a step's options would name them (`model=claude-sonnet-5.5
    /// effort=medium`, empty for one that sets none), each once.
    pub defaults: Vec<String>,
    /// The reasoning efforts some member lets steps ask for, least first; none: any.
    pub efforts: Option<Vec<String>>,
    /// Some member lets steps run on the largest context window (`context=max`).
    pub max_context: bool,
}

/// A model a menu offers.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub id: String,
    /// The premium requests a session on it costs, as its provider lists it.
    pub multiplier: Option<f64>,
    /// The reasoning efforts it takes, as its provider lists them (empty: none can be set);
    /// none where they aren't listed.
    pub takes: Option<Vec<String>>,
    /// The reasoning efforts a step may ask it for here: those it takes that a member offering
    /// it allows, least first; none: any.
    pub efforts: Option<Vec<String>>,
    /// Its context windows as its provider lists them, the normal one first.
    pub windows: Vec<Window>,
    /// A member offering it lets steps run on `context=max`.
    pub max_context: bool,
}

impl Item {
    /// Its long-context tier: the largest window its provider lists, when that is larger than
    /// its normal one (none for a model with one window, or whose windows' sizes aren't all
    /// listed, as no step could then ask for the larger).
    pub fn long_window(&self) -> Option<&Window> {
        let largest = pick_tier(&self.windows, "max")?;
        (largest.tokens > self.windows.first()?.tokens).then_some(largest)
    }
}

impl Menu {
    /// What `members` offer `provider`'s steps.
    pub fn new<'a>(provider: Provider, members: impl IntoIterator<Item = Member<'a>>) -> Self {
        let mut menu = Self {
            provider,
            members: Vec::new(),
            models: Vec::new(),
            open: Vec::new(),
            defaults: Vec::new(),
            efforts: Some(Vec::new()),
            max_context: false,
        };
        for member in members {
            let choice = super::choice(member.models, provider);
            menu.members.push(member.name.to_owned());
            let defaults = Pick {
                model: choice.default.clone(),
                effort: choice.effort.clone(),
                context: choice.context.clone(),
                notes: Vec::new(),
            }
            .options();
            if !menu.defaults.contains(&defaults) {
                menu.defaults.push(defaults);
            }
            let allowed = (!choice.efforts.is_empty()).then(|| choice.efforts.clone());
            union(&mut menu.efforts, allowed.clone());
            let max_context = choice.allows_context("max");
            menu.max_context |= max_context;
            let Some(listed) = member.offers.get(&provider) else {
                if choice.allowed.is_empty() {
                    menu.open.push(member.name.to_owned());
                }
                for id in choice.allowed.iter().chain(&choice.default) {
                    menu.add(Item {
                        id: id.clone(),
                        multiplier: None,
                        takes: None,
                        efforts: allowed.clone(),
                        windows: Vec::new(),
                        max_context,
                    });
                }
                continue;
            };
            for offered in listed.iter().filter(|m| choice.allows(&m.id)) {
                let efforts = offered
                    .efforts
                    .iter()
                    .filter(|e| choice.allows_effort(e))
                    .cloned()
                    .collect();
                menu.add(Item {
                    id: offered.id.clone(),
                    multiplier: multiplier(offered),
                    takes: Some(offered.efforts.clone()),
                    efforts: Some(efforts),
                    windows: offered.windows.clone(),
                    max_context,
                });
            }
        }
        menu.models.sort_by_key(|item| item.id.to_ascii_lowercase());
        menu
    }

    /// What those of `peers` that run `provider` offer its steps.
    pub fn of_peers<'a>(provider: Provider, peers: impl IntoIterator<Item = &'a PeerInfo>) -> Self {
        let running = peers
            .into_iter()
            .filter(|peer| peer.capabilities.contains(&provider));
        Self::new(provider, running.map(Member::of))
    }

    /// The model named `id` (any case), if it is listed.
    pub fn find(&self, id: &str) -> Option<&Item> {
        self.models.iter().find(|m| m.id.eq_ignore_ascii_case(id))
    }

    fn add(&mut self, item: Item) {
        let Some(known) = self
            .models
            .iter_mut()
            .find(|m| m.id.eq_ignore_ascii_case(&item.id))
        else {
            self.models.push(item);
            return;
        };
        known.multiplier = known.multiplier.or(item.multiplier);
        known.takes = match (known.takes.take(), item.takes) {
            (Some(mut takes), Some(more)) => {
                add_efforts(&mut takes, more);
                Some(takes)
            }
            (takes, more) => takes.or(more),
        };
        union(&mut known.efforts, item.efforts);
        if known.windows.is_empty() {
            known.windows = item.windows;
        }
        known.max_context |= item.max_context;
    }

    /// The listed model of `rank`, for work at reasoning effort `effort`: none when none is
    /// listed.
    fn best(&self, rank: Rank, effort: &str) -> Option<&Item> {
        match rank {
            Rank::Smallest => self.models.iter().min_by(|a, b| smaller(a, b, effort)),
            Rank::Mid => {
                let current = newest(&self.models);
                let mid = current.iter().filter(|item| class(item) == Class::Mid);
                let above = current.iter().filter(|item| class(item) > Class::Small);
                mid.min_by(|a, b| cheaper(a, b))
                    .or_else(|| above.min_by(|a, b| class(a).cmp(&class(b)).then(cheaper(a, b))))
                    .or_else(|| current.iter().max_by(|a, b| stronger(a, b, false)))
                    .copied()
            }
            Rank::StrongestCoding => newest(&self.models)
                .into_iter()
                .max_by(|a, b| stronger(a, b, true)),
            Rank::Strongest => newest(&self.models)
                .into_iter()
                .max_by(|a, b| stronger(a, b, false)),
        }
    }
}

/// Adds the reasoning efforts of `more` to `list`, kept least first.
fn add_efforts(list: &mut Vec<String>, more: Vec<String>) {
    for effort in more {
        if !list.contains(&effort) {
            list.push(effort);
        }
    }
    list.sort_by_key(|e| effort_rank(e));
}

/// Adds the reasoning efforts of `more` to `list`, where none is any, which takes in the rest.
fn union(list: &mut Option<Vec<String>>, more: Option<Vec<String>>) {
    match (list.as_mut(), more) {
        (Some(have), Some(more)) => add_efforts(have, more),
        _ => *list = None,
    }
}

/// How strong a model is, weakest first, as Proofkin tells from its name, else from its cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Class {
    /// `haiku`, `mini`, `nano`, `flash` or `lite` in its name, or a multiplier under 1.
    Small,
    /// `sonnet` in its name.
    Mid,
    /// Neither its name says, nor its provider what it costs.
    Unknown,
    /// `opus` in its name, or a multiplier of 1 or more.
    Strong,
}

fn class(item: &Item) -> Class {
    let words = words(&item.id);
    let named = |names: &[&str]| words.iter().any(|w| names.contains(&w.as_str()));
    if named(&["haiku", "mini", "nano", "flash", "lite"]) {
        Class::Small
    } else if named(&["sonnet"]) {
        Class::Mid
    } else if named(&["opus"]) {
        Class::Strong
    } else {
        match item.multiplier {
            Some(x) if x < 1.0 => Class::Small,
            Some(_) => Class::Strong,
            None => Class::Unknown,
        }
    }
}

/// The words of model name `id`, in lower case: `gpt-5.1-codex-mini` is gpt, 5.1, codex, mini.
fn words(id: &str) -> Vec<String> {
    id.to_ascii_lowercase()
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '.'))
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Whether model `id` is tuned for code, as its name says (`gpt-5.5-codex`).
fn tuned_for_code(id: &str) -> bool {
    words(id).iter().any(|w| {
        matches!(
            w.as_str(),
            "codex" | "code" | "coder" | "codestral" | "devstral"
        )
    })
}

/// Model `id`'s family and version: the words of its name but numbers, and the first numbers
/// in it (`claude-opus-4.5` is `claude-opus` 4.5, `claude-3-5-sonnet-20241022` `claude-sonnet`
/// 3.5, `gpt-5-mini` `gpt-mini` 5).
fn family(id: &str) -> (String, Vec<u32>) {
    let (mut family, mut version) = (Vec::new(), Vec::new());
    let mut past = false;
    for word in words(id) {
        let numbers: Option<Vec<u32>> = word.split('.').map(|n| n.parse().ok()).collect();
        match numbers {
            Some(numbers) if !past => version.extend(numbers),
            Some(_) => {}
            None => {
                past |= !version.is_empty();
                family.push(word);
            }
        }
    }
    (family.join("-"), version)
}

fn version(id: &str) -> Vec<u32> {
    family(id).1
}

/// The models of `items` that no newer version of their family there supersedes.
fn newest(items: &[Item]) -> Vec<&Item> {
    let read: Vec<(String, Vec<u32>)> = items.iter().map(|item| family(&item.id)).collect();
    items
        .iter()
        .zip(&read)
        .filter(|(_, (name, version))| {
            !read
                .iter()
                .any(|(other, newer)| other == name && newer > version)
        })
        .map(|(item, _)| item)
        .collect()
}

/// Whether `a` is stronger than `b` (Greater): by class, then cost (an unknown one the least),
/// then, with `coding`, one tuned for code, else a general one, then the newer, then by name.
fn stronger(a: &Item, b: &Item, coding: bool) -> Ordering {
    let cost = |item: &Item| item.multiplier.unwrap_or(f64::NEG_INFINITY);
    let fits = |item: &Item| tuned_for_code(&item.id) == coding;
    class(a)
        .cmp(&class(b))
        .then(cost(a).total_cmp(&cost(b)))
        .then(fits(a).cmp(&fits(b)))
        .then(version(&a.id).cmp(&version(&b.id)))
        .then(b.id.cmp(&a.id))
}

/// Whether `a` goes before `b` for mechanical work (Less): by class, then cost (an unknown one
/// the most), then one that takes reasoning effort `effort`, then the newer, then by name.
fn smaller(a: &Item, b: &Item, effort: &str) -> Ordering {
    let cost = |item: &Item| item.multiplier.unwrap_or(f64::INFINITY);
    let takes = |item: &Item| {
        item.efforts
            .as_ref()
            .is_none_or(|list| list.iter().any(|e| e.eq_ignore_ascii_case(effort)))
    };
    class(a)
        .cmp(&class(b))
        .then(cost(a).total_cmp(&cost(b)))
        .then(takes(b).cmp(&takes(a)))
        .then(version(&b.id).cmp(&version(&a.id)))
        .then(a.id.cmp(&b.id))
}

/// Whether `a` goes before `b` of the models a mid pick looks at (Less): the cheaper (an
/// unknown cost the most), then the newer, then by name.
fn cheaper(a: &Item, b: &Item) -> Ordering {
    let cost = |item: &Item| item.multiplier.unwrap_or(f64::INFINITY);
    cost(a)
        .total_cmp(&cost(b))
        .then(version(&b.id).cmp(&version(&a.id)))
        .then(a.id.cmp(&b.id))
}

/// Whether `provider` runs model `model`, as far as its name says: Copilot runs every
/// vendor's, Claude Anthropic's and Codex OpenAI's.
fn runs(provider: Provider, model: &str) -> bool {
    let route = Route {
        provider,
        model: Some(model.to_owned()),
        effort: None,
    };
    let vendor = crate::factory::judge::family(&route);
    match provider {
        Provider::Copilot => true,
        Provider::Claude => vendor.as_deref() == Some("anthropic"),
        Provider::Codex => vendor.as_deref() == Some("openai"),
    }
}

/// What the drafter is told of the models of the connected `peers`, as external content
/// (what peers say of themselves): each model they offer, by provider, with what a session on
/// it costs, the reasoning efforts and context windows it takes, and what it is good for; then
/// each target (each peer, `#any` when it is built in, then each squad with a member
/// connected), with the models its members let its steps ask for and `policy`'s picks there
/// for each kind of work. Targets with the same menu share a line. Empty when no peer offers
/// a model.
pub fn menus_text(peers: &[PeerInfo], squads: &SquadStore, policy: &Policy) -> String {
    let mut offered = String::new();
    for provider in PROVIDERS {
        let menu = Menu::of_peers(provider, peers);
        for item in menu.models.iter().take(MAX_SHOWN) {
            offered += &format!("- {provider} {}\n", about(provider, item));
        }
        if menu.models.len() > MAX_SHOWN {
            let more = menu.models.len() - MAX_SHOWN;
            offered += &format!("- {provider}: {more} more\n");
        }
        if !menu.open.is_empty() {
            let on = menu.open.join(", ");
            offered += &match provider {
                Provider::Copilot => format!(
                    "- {provider}: on {on}, steps may ask for any model their accounts offer, \
                     which they don't list\n"
                ),
                _ => format!(
                    "- {provider}: on {on}, steps may ask for any model {provider} runs, at \
                     {provider}'s own price\n"
                ),
            };
        }
    }
    if offered.is_empty() {
        return String::new();
    }
    let mut targets: Vec<(String, Vec<&PeerInfo>)> = peers
        .iter()
        .map(|peer| (format!("@{}", peer.name), vec![peer]))
        .collect();
    let names = squads
        .is_any(ANY_SQUAD)
        .then_some(ANY_SQUAD)
        .into_iter()
        .chain(squads.squads.iter().map(|squad| squad.name.as_str()));
    for name in names {
        if let Some(members) = squads.online(name, peers).filter(|m| !m.is_empty()) {
            targets.push((format!("#{name}"), members));
        }
    }
    let mut groups: Vec<(Vec<String>, Provider, String)> = Vec::new();
    for (label, members) in &targets {
        for provider in PROVIDERS {
            let menu = Menu::of_peers(provider, members.iter().copied());
            if menu.members.is_empty() {
                continue;
            }
            let body = menu_text(&menu, policy);
            match groups
                .iter_mut()
                .find(|(_, p, b)| *p == provider && *b == body)
            {
                Some((labels, _, _)) => labels.push(label.clone()),
                None => groups.push((vec![label.clone()], provider, body)),
            }
        }
    }
    let mut text = String::from(
        "The models the connected peers offer, by provider: what a session on it costs, the \
         reasoning efforts and context windows it takes, and what it is good for:\n",
    );
    text += &offered;
    text += "\nWhat each target's members let its steps ask for, and the picks for each kind \
             of work there (the options to write on its steps):\n";
    for (labels, provider, body) in groups {
        text += &format!("- {} using {provider}: {body}", labels.join(", "));
    }
    text
}

/// A model `provider` offers, for the drafter: its name, cost, efforts, windows and what it is
/// good for.
fn about(provider: Provider, item: &Item) -> String {
    let cost = match item.multiplier.map(|x| x.to_string()) {
        Some(x) if x == "0" => "free: no premium requests".to_owned(),
        Some(x) if x == "1" => "1 premium request a session".to_owned(),
        Some(x) => format!("{x} premium requests a session"),
        None if provider == Provider::Copilot => "its cost isn't listed".to_owned(),
        None => format!("{provider}'s own price"),
    };
    let takes = match &item.takes {
        Some(takes) if takes.is_empty() => "no reasoning effort".to_owned(),
        Some(takes) => format!("reasoning {}", takes.join(", ")),
        None => "its reasoning efforts aren't listed".to_owned(),
    };
    let size = |w: &Window| w.tokens.map(short_tokens);
    let windows = match item.windows.as_slice() {
        [] => "its context windows aren't listed".to_owned(),
        [only] => format!(
            "context {}",
            size(only).unwrap_or_else(|| only.tier.clone())
        ),
        windows => {
            let each: Vec<String> = windows
                .iter()
                .map(|w| match size(w) {
                    Some(size) => format!("{} {size}", w.tier),
                    None => w.tier.clone(),
                })
                .collect();
            format!("context {}", each.join(", "))
        }
    };
    let good = match class(item) {
        Class::Small => "small and fast: for mechanical work",
        Class::Mid => "mid: for docs",
        Class::Strong => "strong: for code, and at max effort for design",
        Class::Unknown => "Proofkin doesn't know how strong it is",
    };
    let tuned = if tuned_for_code(&item.id) {
        ", tuned for code"
    } else {
        ""
    };
    format!("{}: {cost}; {takes}; {windows}; {good}{tuned}", item.id)
}

/// A target's `menu` for the drafter, after its name and provider: the models its members let
/// its steps ask for, their defaults, efforts and context windows, then `policy`'s pick for
/// each kind of work there, on lines of their own.
fn menu_text(menu: &Menu, policy: &Policy) -> String {
    let ids: Vec<&str> = menu
        .models
        .iter()
        .take(MAX_SHOWN)
        .map(|item| item.id.as_str())
        .collect();
    let models = match (ids.is_empty(), menu.open.is_empty()) {
        (true, true) => "no model it may run".to_owned(),
        (true, false) => "any model its provider runs, none listed".to_owned(),
        (false, true) => format!("models {}", ids.join(", ")),
        (false, false) => format!("models {} and any other its provider runs", ids.join(", ")),
    };
    let defaults = if menu.defaults.iter().all(String::is_empty) {
        "no defaults of their own".to_owned()
    } else {
        let each: Vec<&str> = menu
            .defaults
            .iter()
            .map(|d| if d.is_empty() { "none" } else { d.as_str() })
            .collect();
        format!("defaults {}", each.join(" or "))
    };
    let efforts = match &menu.efforts {
        Some(efforts) => format!("reasoning efforts {}", efforts.join(", ")),
        None => "any reasoning effort".to_owned(),
    };
    let contexts = if menu.max_context {
        "context windows max and default"
    } else {
        "only the default context window"
    };
    let mut text = format!("{models}; {defaults}; {efforts}; {contexts}\n");
    if menu.models.is_empty() && menu.open.is_empty() {
        return text;
    }
    for work in Work::ALL {
        let pick = policy.pick(work, false, menu);
        let large = policy.pick(work, true, menu);
        let options = pick.options();
        let options = if options.is_empty() {
            "their defaults"
        } else {
            options.as_str()
        };
        text += &format!("  - {}: {options}", work.name());
        if large.context != pick.context
            && let Some(window) = &large.context
        {
            text += &format!("; a large context: context={window}");
        }
        if !pick.notes.is_empty() {
            text += &format!(" ({})", pick.notes.join("; "));
        }
        text += "\n";
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ModelChoice, Offered};

    fn offered(id: &str, multiplier: &str, efforts: &[&str], windows: &[(&str, u64)]) -> Offered {
        Offered {
            id: id.into(),
            name: id.into(),
            multiplier: Some(multiplier.into()),
            efforts: efforts.iter().map(|e| e.to_string()).collect(),
            windows: windows
                .iter()
                .map(|(tier, tokens)| Window {
                    tier: tier.to_string(),
                    tokens: Some(*tokens),
                })
                .collect(),
            ..Default::default()
        }
    }

    const ALL: &[&str] = &["low", "medium", "high", "xhigh", "max"];
    const UP_TO_HIGH: &[&str] = &["low", "medium", "high"];
    const LONG: &[(&str, u64)] = &[("default", 200_000), ("long_context", 1_000_000)];

    /// A Copilot account's models: the strongest at 15 premium requests a session, with a
    /// long-context tier, an older one of its family at 10, two mid ones and a small one of the
    /// same vendor, another vendor's flagship and its coding model, and two free ones, one that
    /// takes no reasoning effort.
    fn copilot() -> Vec<Offered> {
        let high: &[(&str, u64)] = &[("default", 200_000)];
        let gpt: &[(&str, u64)] = &[("default", 400_000)];
        vec![
            offered("claude-opus-5.5", "15", ALL, LONG),
            offered("claude-opus-4.1", "10", UP_TO_HIGH, high),
            offered("claude-sonnet-5.5", "1", UP_TO_HIGH, LONG),
            offered("claude-sonnet-4.5", "1", UP_TO_HIGH, high),
            offered("claude-haiku-4.5", "0.33", UP_TO_HIGH, high),
            offered("gpt-5.5", "1", &["low", "medium", "high", "xhigh"], gpt),
            offered("gpt-5.5-codex", "1", UP_TO_HIGH, gpt),
            offered("gpt-5-mini", "0", UP_TO_HIGH, &[("default", 264_000)]),
            offered("gpt-4.1", "0", &[], &[("default", 128_000)]),
        ]
    }

    fn only(ids: &[&str]) -> Vec<Offered> {
        let listed = |m: &Offered| ids.contains(&m.id.as_str());
        copilot().into_iter().filter(listed).collect()
    }

    fn without(ids: &[&str]) -> Vec<Offered> {
        let left = |m: &Offered| !ids.contains(&m.id.as_str());
        copilot().into_iter().filter(left).collect()
    }

    /// The menu of one Copilot member that offers `offers` and whose owner set `choice`.
    fn menu(offers: Vec<Offered>, choice: ModelChoice) -> Menu {
        let models = Models::from([(Provider::Copilot, choice)]);
        let offers = Offers::from([(Provider::Copilot, offers)]);
        let member = Member {
            name: "w1",
            models: &models,
            offers: &offers,
        };
        Menu::new(Provider::Copilot, [member])
    }

    fn up_to_high() -> ModelChoice {
        ModelChoice {
            efforts: UP_TO_HIGH.iter().map(|e| e.to_string()).collect(),
            ..Default::default()
        }
    }

    fn picked(pick: Pick) -> (String, Vec<String>) {
        (pick.options(), pick.notes)
    }

    fn noted(options: &str, notes: &[&str]) -> (String, Vec<String>) {
        let notes = notes.iter().map(|n| n.to_string()).collect();
        (options.to_owned(), notes)
    }

    #[test]
    fn each_kind_of_work_gets_its_usual_model_and_effort_where_the_target_offers_them() {
        let policy = Policy::default();
        let full = menu(copilot(), ModelChoice::default());
        let pick = |work, large| picked(policy.pick(work, large, &full));
        // The cheapest small model that takes low effort: not gpt-4.1, free too, which takes
        // none.
        assert_eq!(
            pick(Work::Mechanical, false),
            noted("model=gpt-5-mini effort=low", &[])
        );
        assert_eq!(
            pick(Work::Docs, false),
            noted("model=claude-sonnet-5.5 effort=high context=default", &[])
        );
        // The strongest is the newest of its family, not an older one, whatever each costs.
        assert_eq!(
            pick(Work::Code, false),
            noted("model=claude-opus-5.5 effort=high context=default", &[])
        );
        assert_eq!(
            pick(Work::Design, false),
            noted("model=claude-opus-5.5 effort=max context=default", &[])
        );
        // A large context runs on the long-context tier where the model offers one.
        assert_eq!(
            pick(Work::Code, true),
            noted("model=claude-opus-5.5 effort=high context=max", &[])
        );
        assert_eq!(
            pick(Work::Mechanical, true),
            noted(
                "model=gpt-5-mini effort=low",
                &["no long-context tier is offered for it"]
            )
        );
        for work in Work::ALL {
            assert_eq!(Work::parse(&work.name().to_uppercase()), Some(work));
        }

        // Of one vendor's models at one cost, code goes to the one tuned for it and design to
        // the general one, at the most effort it takes.
        let openai = menu(only(&["gpt-5.5", "gpt-5.5-codex"]), ModelChoice::default());
        assert_eq!(
            picked(policy.pick(Work::Code, false, &openai)),
            noted("model=gpt-5.5-codex effort=high", &[])
        );
        assert_eq!(
            picked(policy.pick(Work::Design, false, &openai)),
            noted(
                "model=gpt-5.5 effort=xhigh",
                &["max effort isn't offered for it here"]
            )
        );

        // A squad offers what any of its members offers, each model as the members that offer
        // it allow it.
        let opus = Offers::from([(Provider::Copilot, only(&["claude-opus-5.5"]))]);
        let sonnet = Offers::from([(Provider::Copilot, only(&["claude-sonnet-5.5"]))]);
        let high = Models::from([(Provider::Copilot, up_to_high())]);
        let any = Models::new();
        let squad = Menu::new(
            Provider::Copilot,
            [
                Member {
                    name: "w1",
                    models: &high,
                    offers: &opus,
                },
                Member {
                    name: "w2",
                    models: &any,
                    offers: &sonnet,
                },
            ],
        );
        assert_eq!(
            picked(policy.pick(Work::Docs, false, &squad)),
            noted("model=claude-sonnet-5.5 effort=high context=default", &[])
        );
        assert_eq!(
            picked(policy.pick(Work::Design, false, &squad)),
            noted(
                "model=claude-opus-5.5 effort=high context=default",
                &["max effort isn't offered for it here"]
            )
        );
    }

    #[test]
    fn a_kind_whose_usual_model_or_effort_isnt_offered_gets_the_nearest_the_target_offers() {
        let policy = Policy::default();
        let pick =
            |work, large, offers, choice| picked(policy.pick(work, large, &menu(offers, choice)));
        let docs = |offers| pick(Work::Docs, false, offers, ModelChoice::default());
        let elsewhere = "claude-sonnet-5.5 isn't offered here";
        // Another mid model, else the cheapest above the small ones, never the strongest.
        assert_eq!(
            docs(without(&["claude-sonnet-5.5"])),
            noted("model=claude-sonnet-4.5 effort=high", &[elsewhere])
        );
        assert_eq!(
            docs(without(&["claude-sonnet-5.5", "claude-sonnet-4.5"])),
            noted("model=gpt-5.5 effort=high", &[elsewhere])
        );
        // With only small models, docs and code go to the strongest of them.
        let small = || only(&["claude-haiku-4.5", "gpt-5-mini", "gpt-4.1"]);
        assert_eq!(
            docs(small()),
            noted("model=claude-haiku-4.5 effort=high", &[elsewhere])
        );
        assert_eq!(
            pick(Work::Code, false, small(), ModelChoice::default()),
            noted("model=claude-haiku-4.5 effort=high", &[])
        );
        // The members' efforts and context windows hold: design at the most they allow, and a
        // large context on the normal window when they allow only that one.
        let limited = ModelChoice {
            contexts: vec!["default".into()],
            ..up_to_high()
        };
        assert_eq!(
            pick(Work::Design, true, copilot(), limited),
            noted(
                "model=claude-opus-5.5 effort=high",
                &[
                    "max effort isn't offered for it here",
                    "only its normal context window is allowed here"
                ]
            )
        );
        // A model that takes no reasoning effort gets none.
        assert_eq!(
            pick(
                Work::Mechanical,
                false,
                only(&["gpt-4.1"]),
                ModelChoice::default()
            ),
            noted("model=gpt-4.1", &["it takes no reasoning effort here"])
        );
        // An account that offers no model it may run gets none.
        assert_eq!(
            pick(Work::Code, false, Vec::new(), ModelChoice::default()),
            noted("effort=high", &["it offers no model"])
        );
    }

    #[test]
    fn members_that_list_no_models_get_the_usual_one_by_name_where_their_provider_runs_it() {
        let policy = Policy::default();
        let pick = |work, menu: &Menu| picked(policy.pick(work, false, menu));
        let offers = Offers::new();
        // Codex lists no models: its owner allows two, which Proofkin tells apart by name.
        let two = Models::from([(
            Provider::Codex,
            ModelChoice {
                allowed: vec!["gpt-5.5".into(), "gpt-5.5-mini".into()],
                ..Default::default()
            },
        )]);
        let member = Member {
            name: "w1",
            models: &two,
            offers: &offers,
        };
        let codex = Menu::new(Provider::Codex, [member]);
        assert_eq!(
            pick(Work::Mechanical, &codex),
            noted("model=gpt-5.5-mini effort=low", &[])
        );
        assert_eq!(
            pick(Work::Code, &codex),
            noted("model=gpt-5.5 effort=high", &[])
        );
        assert_eq!(
            pick(Work::Docs, &codex),
            noted(
                "model=gpt-5.5 effort=high",
                &["claude-sonnet-5.5 isn't offered here"]
            )
        );
        // An owner who allows any model: the usual one by name where the provider runs it,
        // else the member's default model, at the usual effort.
        let any = Models::new();
        let member = Member {
            name: "w1",
            models: &any,
            offers: &offers,
        };
        let claude = Menu::new(Provider::Claude, [member]);
        assert_eq!(claude.open, ["w1"]);
        assert_eq!(
            pick(Work::Docs, &claude),
            noted("model=claude-sonnet-5.5 effort=high", &[])
        );
        let default_runs = "its members list no model: their default runs";
        assert_eq!(
            pick(Work::Design, &claude),
            noted("effort=max", &[default_runs])
        );
        let codex = Menu::new(Provider::Codex, [member]);
        assert_eq!(
            pick(Work::Docs, &codex),
            noted(
                "effort=high",
                &["claude-sonnet-5.5 isn't offered here", default_runs]
            )
        );
    }
}
