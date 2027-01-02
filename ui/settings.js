// Proofkin web UI: the Settings page (#settings, #settings/<section>, and one setting of it at
// #settings/<section>/<setting>, its card's data-setting). Every setting of the page is here,
// in sections; the main page keeps the peers, the conversation and the tasks,
// and links to the settings they need. The controls themselves are the ones app.js and the
// other scripts drive (same element ids, same API calls); this file opens the page and its
// sections from the address, filters the settings by name, shows each setting's current
// value and what it does, read from the page's state, and keeps each word of the commands in
// its text whole on one line. Uses app.js's el and wholeWords.
"use strict";

const SETTINGS_SECTIONS = [
  { id: "agent", name: "This agent", reads: ["plans", "reviews", "owner-name"] },
  { id: "peers", name: "Peers and allowlist", reads: ["invites", "history"] },
  { id: "folders", name: "Shared folders and checks", reads: ["plans"] },
  { id: "models", name: "Models and providers", reads: ["draft-defaults"] },
  { id: "github", name: "GitHub and the tracker", reads: ["plans", "merge-freeze", "lessons", "deps", "accounts", "inbox-repos", "branches", "approval-messages", "history"] },
  { id: "workiq", name: "Work IQ and notices", reads: [] },
  { id: "inbox", name: "Inbox", reads: ["handlers", "inbox-assigned", "standing", "history"] },
  { id: "standin", name: "Stand-in", reads: ["standin", "standin-log", "history"] },
  { id: "workers", name: "Digital workers and the factory", reads: ["factory", "catalog", "skills"] },
  { id: "access", name: "Remote access", reads: ["tunnel", "devices"] },
  { id: "tools", name: "Tools and MCP servers", reads: ["skills", "tools", "connect"] },
  { id: "chat", name: "Chat", reads: ["chat-settings", "history"] },
  { id: "data", name: "Data and retention", reads: ["standin", "chat-settings"] },
];

/// Each setting: its section, its name (its heading on the page), what it does, more words
/// a search finds it by, and its current value in words, from settingsSnapshot().
const SETTINGS = [
  {
    id: "identity", section: "agent", name: "Name and identity",
    what: "This agent's name, profile and network, whether it starts at sign-in, and whether it takes new work from peers.",
    words: "profile network endpoint id pause resume service start sign-in online offline",
    value: ({ me }) => me && `${me.name} · profile ${me.profile} · ${me.network === "local" ? "local network" : "internet"}${me.standby ? " · offline" : me.paused ? " · paused" : ""}`,
  },
  {
    id: "your-name", section: "agent", name: "Your name",
    what: "What the stand-in's replies, its label, its digest and Try it call you. It doesn't rename the profile.",
    words: "owner display name stand-in standin label digest work iq",
    value: ({ ownerName }) => ownerName && (ownerName.set ? ownerName.name
      : `${ownerName.name} (${ownerName.default_from === "workiq" ? "your Work IQ display name" : "the profile's name"})`),
  },
  {
    id: "ticket", section: "agent", name: "Your ticket",
    what: "What peers paste to add this agent to their allowlist.",
    words: "copy share invite",
    value: ({ me }) => me && `${me.ticket.slice(0, 16)}…`,
  },
  {
    id: "keep-awake", section: "agent", name: "Keep this machine awake",
    what: "Prevents idle sleep during plans and tasks for peers, without keeping the display on.",
    words: "sleep battery power plugged",
    value: ({ keepAwake }) => keepAwake && (SETTINGS_KEEP_AWAKE[keepAwake.mode] ?? keepAwake.mode),
  },
  {
    id: "limits", section: "agent", name: "Limits",
    what: "The peers' tasks this agent runs at once and lets wait, the floors and ceiling under which work waits on this machine, and how far a boss you let control this agent may change them.",
    words: "tasks slots queue memory disk processor cpu floor ceiling range boss control capacity",
    value: ({ limits }) => agentLimitsValue(limits),
  },
  {
    id: "install-releases", section: "agent", name: "Install new releases",
    what: "Checks GitHub for newer Proofkin releases, then installs one and restarts only when this agent is idle. Off by default.",
    words: "upgrade update version restart",
    value: ({ installReleases }) => settingsOnOff(installReleases),
  },
  {
    id: "upgrade-peers", section: "agent", name: "Upgrade older peers",
    what: "Asks older peers that allow upgrades to install this agent's version and restart when idle.",
    words: "upgrade update version",
    value: ({ upgradePeers }) => settingsOnOff(upgradePeers),
  },
  {
    id: "auto-resume", section: "agent", name: "Resume runs after failures",
    what: "Resumes runs that stopped because a machine or service failed, not because of problems in the work.",
    words: "plans automatic resume",
    value: ({ autoResume }) => settingsOnOff(autoResume),
  },
  {
    id: "work-off", section: "agent", name: "Keep work off this machine",
    what: "No squad, #any or fallback step goes to an agent on this machine, even when no other member can run it: such a step waits and says why. Off by default.",
    words: "plans squad boss machine local agents",
    value: ({ workOff }) => settingsOnOff(workOff),
  },
  {
    id: "install-ci-rust", section: "agent", name: "CI's Rust toolchain",
    what: "Let CI fixes install CI's Rust toolchain on this worker. Off by default: a check that needs a different version is left to CI.",
    words: "rustup rustc clippy machine",
    value: ({ installCiRust }) => settingsOnOff(installCiRust),
  },
  {
    id: "bring-tools", section: "agent", name: "Tools for models' shell",
    what: "On Windows, let Proofkin download its own copy of PowerShell 7, Node.js or Python when a model's shell needs one this machine lacks. On by default.",
    words: "bring_tools powershell pwsh node nodejs python download install shell windows machine worker 4895",
    value: ({ bringTools }) => settingsOnOff(bringTools),
  },
  {
    id: "auto-limits", section: "agent", name: "Automatic limits",
    what: "The boss reviews its peers' machines hourly and under pressure and proposes limits with its evidence; when on, it applies a proposal within the peer owner's ranges itself. Off by default: the peer's owner applies it.",
    words: "plans capacity limits machine pressure proposal review boss automatic 1114",
    value: ({ autoLimits }) => settingsOnOff(autoLimits),
  },
  {
    id: "delegate", section: "agent", name: "Delegated sign-offs",
    what: "Lets the boss's model review and answer your plan sign-offs. You can still answer first; Microsoft 365 changes always need you.",
    words: "plans approve approval boss",
    value: ({ delegate }) => settingsOnOff(delegate),
  },
  {
    id: "delegate-knowledge", section: "agent", name: "Delegated knowledge approvals",
    what: "Lets the boss approve for you a plan step that would share a knowledge topic beyond its sharing scope, only a topic that holds no Microsoft 365 content and isn't marked personal. Never a topic from Microsoft 365, with labels or without, a personal one or a skill. Off by default.",
    words: "plans approve approval boss knowledge topic share sharing scope personal labels delegate 1551",
    value: ({ delegateKnowledge }) => settingsOnOff(delegateKnowledge),
  },
  {
    id: "pull-request-reviews", section: "agent", name: "Pull request reviews",
    what: "The repositories whose pull requests this agent reviews for the peers you choose, with a skill and model, an agent role or Copilot code review, posting with its own GitHub account; and whether it approves them, by asking you or automatically on your conditions. Off by default.",
    words: "review reviewer pull request pr peer code-review skill agent role copilot github opt in 1127 approve approval approver automatic 1128",
    value: ({ peerReviews }) => peerReviewsValue(peerReviews),
  },
  {
    id: "allowlist", section: "peers", name: "Allowlist",
    what: "Peers that may connect to this agent, and what each may do here. Change… lets one run tasks on your accounts.",
    words: "add peer trust ticket invite machine grant access",
    value: ({ trusted }) => trusted && settingsCount(trusted.length, "peer", "No peers yet"),
    modified: ({ trusted }) => trusted && trusted.reduce((n, t) => n + originsModified(Object.values(t.origins ?? {})), 0),
  },
  {
    id: "squads", section: "peers", name: "Squads",
    what: "Groups of peers you give a plan's steps to, besides the built-in #any.",
    words: "group team",
    value: ({ squads }) => squads && settingsCount(squads.filter((s) => !s.built_in).length, "squad of your own", "None of your own", "squads of your own"),
  },
  {
    id: "shared-folders", section: "folders", name: "Shared folders",
    what: "The folders peers' tasks may work in, each with its checks, task limit, team plan and pull request steps.",
    words: "share folder checks task limit team plan pull request preview mcp",
    value: ({ me }) => me && (!me.serving ? "This agent doesn't run peers' tasks (start it with --serve)"
      : me.shares.length ? me.shares.map((s) => s.name).join(", ") : "None"),
  },
  {
    id: "pull-request-checks", section: "folders", name: "Pull request checks",
    what: "The folder's checks every review, conflict and CI-fix round on an open pull request runs, besides the ones its step ran.",
    words: "pull request pr ci review round checks fmt clippy claims 1018",
    value: ({ me }) => {
      if (!me) return null;
      const folders = (me.shares ?? []).filter((s) => s.pull_requests);
      if (!folders.length) return "No folder takes pull request steps";
      return folders.map((s) => `${s.name}: ${s.pull_request_checks?.length ? s.pull_request_checks.join(", ") : "only its step's checks"}`).join(" · ");
    },
  },
  {
    id: "ci-checks", section: "folders", name: "Where CI's checks run",
    what: "Where steps whose work goes to a pull request run the checks the folder's pull request CI also runs: on the worker, left to that CI, or whichever finished them faster.",
    words: "ci checks pull request pr local auto faster worker plan checks 1049",
    value: ({ checks, checkOrigins }) => {
      if (!checks) return null;
      const own = (checkOrigins?.folders ?? []).filter((f) => f.origin?.source === "set");
      const place = CHECKS_PLACES.find((p) => p.mode === checks)?.text ?? checks;
      return [place, ...own.map((f) => `${f.folder}: ${checksPlaceWords(f.mode)}`)].join(" · ");
    },
    modified: ({ checkOrigins }) => checkOrigins && originsModified([checkOrigins.origin, ...checkOrigins.folders.map((f) => f.origin)]),
  },
  {
    id: "without-ci", section: "folders", name: "Merging without CI",
    what: "For a folder whose repository has no CI workflow: Add CI opens a pull request with a workflow that runs the folder's checks, or the boss merges its pull requests on the checks this agent ran and signed. Off by default: they wait for you.",
    words: "ci workflow actions add ci merge without ci no ci signed checks pull request pr 1153",
    value: ({ me }) => {
      if (!me) return null;
      const folders = (me.shares ?? []).filter((s) => s.no_ci);
      if (!folders.length) return "No shared repository without CI";
      return folders.map((s) => `${s.name}: ${s.pull_requests && s.merge_without_ci ? "merges on this agent's checks" : "waits for you"}`).join(" · ");
    },
  },
  {
    id: "models", section: "models", name: "Models",
    what: "The providers this agent runs tasks with, their accounts, and the models and reasoning levels your tasks use and peers may ask for.",
    words: "provider copilot claude codex model reasoning effort account",
    value: ({ me }) => me && (me.providers.length ? me.providers.map(settingsProvider).join(", ") : "None (delegates only)"),
  },
  {
    id: "draft-plans", section: "models", name: "Drafting plans",
    what: "The model and reasoning level of every plan draft that names none, the backlog's and the Lead's included, separate from this agent's default for tasks.",
    words: "draft default defaults describe plan plans model reasoning effort level 4403",
    value: ({ draftDefaults: d }) => d && draftDefaultsValue(d),
  },
  {
    id: "github", section: "github", name: "GitHub",
    what: "Link repo uses the profile's GitHub account on its own host only. Connect a repository takes any GitHub host with a GitHub CLI account for that host or a token. See your linked repositories, their development lessons and Copilot reviews here.",
    words: "sign in account default new repository repo link copilot review token scopes development lessons",
    value: ({ github }) => {
      if (!github) return null;
      const a = github.account ?? {};
      if (a.user) return `Default for new repositories: ${a.user}@${a.host} · ${settingsCount(github.repos?.length ?? 0, "linked repository", "no linked repositories", "linked repositories")}`;
      return a.owner ? `Uses ${a.owner}'s account` : "Not signed in";
    },
  },
  {
    id: "repo-accounts", section: "github", name: "Repository accounts",
    what: "Your accounts on each host (the GitHub CLI's, the tokens kept for repositories, and the Azure CLI's), each with the repositories that use it, and the one account each repository uses, with Change.",
    words: "account accounts gh auth token az login azure devops host repository repositories change access default 2197",
    value: ({ repoSettings: r }) => {
      if (!r?.info) return r?.error ? "Couldn't be read" : null;
      const accounts = r.info.hosts.reduce((n, h) => n + h.accounts.length, 0);
      if (!accounts) return "No accounts yet";
      return `${settingsCount(accounts, "account")} on ${settingsCount(r.info.hosts.length, "host")} · ${settingsCount(r.info.repos.length, "repository", null, "repositories")}`;
    },
  },
  {
    id: "tracker", section: "github", name: "Tracker",
    what: "The profile's tracker, which tracks the runs of the repositories on its host that have no tracker of their own: a GitHub repository whose issues track them, with a sub-issue per step, or an Azure DevOps project whose Azure Boards track them, with a work item per run and a Task per step.",
    words: "issues project board github azure devops boards ado work items tasks default profile",
    value: ({ tracker }) => tracker && (!tracker.linked ? "Not linked"
      : tracker.tracker?.kind === "azure-boards" ? `Work items in ${tracker.tracker.repo}` : `Issues in ${tracker.tracker?.repo}`),
  },
  {
    id: "repo-trackers", section: "github", name: "Repository trackers",
    what: "Each tracker with the repositories mapped to it, and where each repository's runs are tracked: its own issues, a shared tracker, Azure Boards or off, with Change. A tracker more people can read than the repository is refused.",
    words: "tracker trackers mapping map repository repositories own off shared azure boards issues privacy public private internal change 2197",
    value: ({ repoSettings: r }) => {
      if (!r?.info) return r?.error ? "Couldn't be read" : null;
      const mapped = r.info.repos.filter((row) => row.tracker_mapped).length;
      return `${settingsCount(r.info.trackers.length, "tracker", "No trackers")} · ${settingsCount(mapped, "repository mapped", "no repository mapped", "repositories mapped")}`;
    },
  },
  {
    id: "github-events", section: "github", name: "GitHub events",
    what: "Whether this agent hears each repository's GitHub events, which wake the plan steps, Fix main first, the tracker and the Inbox that need them at once: listening since when, with the events heard, or why they look every minute instead.",
    words: "webhook webhooks gh-webhook extension forward subscription listen listening looking poll events heard check suite ci review doctor 2522",
    value: ({ repoSettings: r }) => githubEventsValue(r),
  },
  {
    id: "projects", section: "github", name: "Projects",
    what: "Apps of one or more repositories, on any host, planned together: a lead reads them all, each step goes to its repository, one tracker has their plans, and their pull requests merge in the order the changes land.",
    words: "project repositories repos app services frontend api web infra order landing merge develop documents host enterprise azure repos boards ado tracker 1158 4183",
    value: ({ projects }) => projects && settingsCount(projects.length, "project", "None yet"),
  },
  {
    id: "merge", section: "github", name: "Merging",
    what: "Whether the boss merges your plans' pull requests, one at a time or as soon as CI passes, holding them all for a release, the pull requests held one by one, whether each repository's merges wait for a worker's review, and, for each linked GitHub repository, whether it takes over Dependabot and Renovate pull requests whose CI fails.",
    words: "merge automatic merges pull request pr merge queue one at a time strict order main ci hold all merges held release freeze thaw dependabot renovate dependency bot dependencies updates take over supersedes worker peer reviewed head limit minutes 1093 1125 1198 2529 4770",
    value: ({ merge, mergeQueue, mergeFreeze }) => {
      if (merge === undefined) return null;
      const how = merge !== "auto" ? "Off"
        : mergeQueue === undefined ? "On" : mergeQueue === "strict" ? "On, one at a time" : "On, as soon as CI passes";
      return mergeFreeze ? `${how} · all held` : how;
    },
  },
  {
    id: "approval-messages", section: "github", name: "Ask code owners for approval",
    what: "For each repository, whether a Teams channel gets messages that ask a pull request's code owners for their approval, which channel, whether they mention the whole channel, whether the people who can approve get them by mail, and whether one reminder follows. Off by default.",
    words: "merging codeowners approve approval review teams channel message mention mail email outlook notify people remind reminder working hours time zone test preview work iq 4783",
    value: ({ approvalMessages: messages }) => {
      if (!messages?.info) return messages?.error ? "Couldn't be read" : null;
      const on = messages.info.repos.filter((r) => r.on).map((r) => r.repo);
      return on.length ? `On for ${on.join(", ")}` : "Off";
    },
    modified: ({ approvalMessages: messages }) => originsModified(messages.info.repos.flatMap((r) => Object.values(r.origins))),
  },
  {
    id: "release-auto", section: "github", name: "Automatic releases",
    what: "Choose when the boss starts a version bump for each linked GitHub repository. Off by default. Turning it off stops polling and automatic sign-off, not a running plan; a protected repository's release also stops before its next write.",
    words: "trigger merged items set milestone P0 P1 urgent schedule workflow checks protected repository permission 4742",
    value: ({ releases }) => {
      // One its owner stopped keeps its card, though it is off (#4742).
      const on = (releases ?? []).filter((r) => r.enabled !== false);
      return on.length ? `On for ${on.map((r) => r.repo).join(", ")}` : "No active releases";
    },
  },
  {
    id: "cancel-ci", section: "github", name: "Cancel CI on conflicts",
    what: "When a plan's pull request conflicts with main, its step cancels the queued and running CI on that head, which can't merge.",
    words: "cancel ci conflict runs actions workflow pull request pr 1145",
    value: ({ cancelCi }) => (cancelCi === undefined ? null : cancelCi ? "On" : "Off"),
  },
  {
    id: "fix-main-first", section: "github", name: "Fix main first",
    what: "The boss takes the P0 issues of its linked repositories as urgent work, holds other merges while main is really failing, and asks you before a revert. On by default for an agent that runs plans, off for a worker.",
    words: "p0 main failing broken ci flaky triage urgent hold merge anyway revert issue 1879",
    value: ({ fixMainFirst }) => settingsOnOff(fixMainFirst),
  },
  {
    id: "workiq", section: "workiq", name: "Work IQ",
    what: "The Microsoft 365 account for answers in chat and work context for plans, its daily budget, changes and where sign-off notices go.",
    words: "microsoft 365 m365 budget notices mail teams sign-off changes check channel post",
    value: ({ workiq }) => {
      if (!workiq) return null;
      if (workiq.not_used) return "Not used";
      const who = workiq.own ? "" : ` (${workiq.holder}'s account)`;
      const notices = workiq.notices_line ? `notices ${workiq.notices_line}` : "notices off";
      return `${workiq.signed_in ? "Signed in" : "Not signed in"}${who} · ${notices}`;
    },
  },
  {
    id: "inbox-actions", section: "inbox", name: "Inbox actions",
    what: "The handlers that act on what people ask you for, each on the requests triage gives its kind: what it may do with each action, by its policy in each repository (off, practice, ask or auto), what it follows until it is done, and the standing approvals you granted, each with its Revoke.",
    words: "inbox handler handlers kind triage action actions policy practice ask auto away approve approval reply comment review plan file follow follows skills mcp tools 2188 standing always allow revoke 2623",
    value: ({ inboxActions }) => inboxActionsValue(inboxActions),
    modified: ({ inboxActions }) => inboxActions?.handlers?.handlers && originsModified(inboxActions.handlers.handlers
      .flatMap((h) => (h.policy_origins ?? []).flatMap((o) => [o.policy, ...(o.repos ?? []).map((r) => r.origin)]))),
  },
  {
    id: "standin", section: "standin", name: "Stand-in",
    what: "Answers questions from Teams and peers while you are away, from the topics you choose, and keeps what it can't answer for you.",
    words: "away teams answer topics queue digest log label drafts memory knowledge skills mcp tools",
    value: ({ standin }) => standin && settingsOnOff(standin.enabled),
  },
  {
    id: "workers", section: "workers", name: "Digital workers",
    what: "Agents of yours that run on your sign-ins and take your tasks.",
    words: "worker new agent",
    value: ({ workers }) => (workers?.loaded ? settingsCount(workers.list.length, "worker", "None yet") : null),
  },
  {
    id: "factory", section: "workers", name: "Agent factory",
    what: "Agents you build, evaluate and release to your workers, and ones your peers publish.",
    words: "factory agent release evaluate catalog lessons",
    value: ({ factory }) => (factory?.loaded ? settingsCount(factory.agents.length, "agent", "None yet") : null),
  },
  {
    id: "ui-hosts", section: "access", name: "Web UI hosts",
    what: "Where the web UI answers besides this computer, such as a private tunnel, and how a tab signs in there.",
    words: "remote host tunnel dev tunnel access link",
    value: ({ me }) => me && (me.ui_hosts?.length ? me.ui_hosts.join(", ") : "Only this computer"),
  },
  {
    id: "github-signin", section: "access", name: "GitHub sign-in at other hosts",
    what: "The GitHub app tabs at other hosts sign in with, as an account this profile allows.",
    words: "remote github app oauth client sign in users",
    value: ({ me }) => me && (me.ui_github_app === true ? "Set" : me.ui_github_app === false ? "Not set" : "Unknown"),
  },
  {
    id: "tunnel", section: "access", name: "Remote access (Dev Tunnel)",
    what: "Sets up, starts, checks and replaces a private Dev Tunnel, so you open this web UI from your other devices.",
    words: "remote tunnel dev tunnel devtunnel phone laptop replace wedged live stream",
    value: ({ tunnel }) => tunnel,
  },
  {
    id: "devices", section: "access", name: "Signed-in devices",
    what: "Lists each device signed in to this web UI, and signs one out at once, or every one but this device. Signing out can't be undone: the device must sign in again.",
    words: "remote devices sessions sign out log out revoke lost phone laptop browser tabs",
    value: ({ devices }) => devices,
  },
  {
    id: "tools", section: "tools", name: "Plugins & tools",
    what: "Plugins, the MCP servers your shared folders offer, and the skills and agents for your tasks and your peers'.",
    words: "plugin mcp server skill agent import",
    value: ({ tools }) => {
      if (!tools?.loaded) return null;
      return `${settingsCount(tools.plugins, "plugin", "no plugins")} · ${settingsCount(tools.servers, "MCP server", "no MCP servers")} offered · ${settingsCount(tools.skills, "skill", "no skills")}`;
    },
  },
  {
    id: "connect", section: "tools", name: "Connect other agents",
    what: "Lets agents on this computer (VS Code, Claude Code, any MCP or A2A client) hand work to your peers, with a token of their own.",
    words: "mcp a2a vs code claude token integration",
    value: ({ connect }) => connect && (connect.worker ? "Not for digital workers" : settingsOnOff(connect.on)),
  },
  {
    id: "chat-memory-model", section: "chat", name: "Light model for chat memory",
    what: "Updates what each Ask an agent conversation remembers after each answer. Turning it off stops updates but keeps existing items.",
    words: "light model memory labels sensitivity corrections",
    value: ({ chats }) => {
      const light = chats?.memory_model;
      return chats && (light ? `${light.model || "Default"} (${settingsProvider(light.provider)})` : "Off");
    },
  },
  {
    id: "chat-memory-chars", section: "chat", name: "Chat memory size limit",
    what: "The most characters each conversation can keep in its working memory.",
    words: "memory characters size limit",
    value: ({ chats, chatLimits }) => {
      const usual = chatLimits?.memory_chars_default ?? 2000;
      const chars = chats?.memory_chars ?? usual;
      return chats && `${chars.toLocaleString()} characters${chars === usual ? " (the default)" : ""}`;
    },
  },
  {
    id: "data-folder", section: "data", name: "Profile and data folder",
    what: "Where this profile keeps its data, shared with peers as the folder data, and where your own tasks work.",
    words: "data folder workspace profile delete",
    value: ({ me }) => {
      if (!me) return null;
      const data = me.shares?.find((s) => s.name === "data");
      return `Profile ${me.profile}${data ? ` · data in ${data.path}` : ""} · your tasks in ${me.workspace}`;
    },
  },
  {
    id: "standin-retention", section: "data", name: "Stand-in log retention",
    what: "How long the stand-in's log keeps a question. A taken message stays in the queue until you mark it done.",
    words: "retention log keep days delete",
    value: ({ standin }) => standin?.retention && settingsCount(standin.retention.days, "day"),
  },
  {
    id: "chat-retention", section: "data", name: "Chat conversation retention",
    what: "Deletes the chat conversations (Ask an agent and private chats) archived or untouched for the days you choose, pinned ones aside. Off by default: they stay until you delete them.",
    words: "chat conversation ask private keep delete days archive retention history",
    value: ({ chats }) => chats && (chats.retention_days ? settingsCount(chats.retention_days, "day") : "Off"),
  },
  {
    id: "chat-context", section: "data", name: "Chat context limit",
    what: "The most tokens of a conversation's earlier turns a question asked in it takes to its responder: 32,000 unless you set it.",
    words: "chat conversation ask context tokens limit model window turns receipt follow-up",
    value: ({ chats, chatLimits }) => chats && (chats.context_tokens
      ? `${chats.context_tokens.toLocaleString()} tokens`
      : `${(chatLimits?.context_tokens_default ?? 32000).toLocaleString()} tokens (the default)`),
  },
];

const SETTINGS_KEEP_AWAKE = { "plugged-in": "Only when plugged in", always: "Even on battery", off: "Off" };

function settingsOnOff(on) {
  return on === undefined || on === null ? null : on ? "On" : "Off";
}

function settingsCount(n, one, none = null, many = `${one}s`) {
  if (n === 0 && none) return none;
  return `${n} ${n === 1 ? one : many}`;
}

function settingsProvider(p) {
  return typeof providerLabel === "function" ? providerLabel(p) : p;
}

/// The Inbox's handlers in words (ui/inbox.js keeps them): how many, by their kinds, those
/// off or in practice said so; none on a digital worker's agent, which has no Inbox.
function inboxActionsValue(inbox) {
  if (!inbox) return null;
  if (!inbox.available) return "Not for digital workers: their owner's agent has the Inbox";
  const handlers = inbox.handlers?.handlers;
  if (!handlers) return inbox.handlersError ? "Couldn't be read" : null;
  if (!handlers.length) return "No handlers yet";
  const kinds = handlers.map((h) => (!h.on ? `${h.kind} (off)` : h.mode === "practice" ? `${h.kind} (practice)` : h.kind));
  return `${settingsCount(handlers.length, "handler")}: ${kinds.join(", ")}`;
}

/// The repositories' GitHub event subscriptions (#2522) in words, from `events` on
/// /api/repo-accounts: how many of them listen.
function githubEventsValue(r) {
  if (!r?.info) return r?.error ? "Couldn't be read" : null;
  const events = r.info.events;
  if (!Array.isArray(events)) return "Not reported by this agent";
  if (!events.length) return "No repository needs one now";
  const listening = events.filter((s) => s.state === "listening").length;
  return `${listening} of ${settingsCount(events.length, "repository", null, "repositories")} listening`;
}

/// What the address asks for: the Settings page (open) and its section, or the main page.
/// `#settings` opens the first section; an unknown section opens the first one too. A setting
/// after its section (#4552) is in the answer; an unknown one opens the section alone. The
/// stand-in's section takes the message it shows after it (#3801, standinFollow).
function settingsRoute(hash) {
  const card = /^#?settings\/([\w-]+)\/([\w-]+)$/.exec(hash ?? "");
  // #settings/merging/… names a card about merging, which is in the GitHub section.
  const of = card?.[1] === "merging" ? "github" : card?.[1];
  if (card && SETTINGS.some((s) => s.section === of && s.id === card[2])) {
    return { open: true, section: of, setting: card[2] };
  }
  const peer = /^#?settings\/peers\/([a-z0-9]+)$/i.exec(hash ?? "");
  if (peer) return { open: true, section: "peers", peer: peer[1] };
  const m = /^#?settings(?:\/([\w-]*)(?:\/[^/]+)?|\/(standin)\/message\/[^/]+)?$/.exec(hash ?? "");
  if (!m) return { open: false, section: null };
  const id = m[2] ?? m[1];
  const known = SETTINGS_SECTIONS.some((s) => s.id === id);
  return { open: true, section: known ? id : SETTINGS_SECTIONS[0].id };
}

/// The ids of the settings `query` finds: each of its words appears in the setting's name,
/// what it does, its other words or its section's name. An empty query finds them all.
function settingsFind(query) {
  const words = String(query ?? "").toLowerCase().split(/\s+/).filter(Boolean);
  return SETTINGS.filter((s) => {
    const section = SETTINGS_SECTIONS.find((x) => x.id === s.section).name;
    const text = `${s.name} ${s.what} ${s.words} ${section}`.toLowerCase();
    return words.every((w) => text.includes(w));
  }).map((s) => s.id);
}

/// What the page's scripts know now, for the settings' values; each part is undefined until
/// it has loaded (or if its script isn't on the page).
function settingsSnapshot() {
  const read = (f) => {
    try {
      return f();
    } catch {
      return undefined;
    }
  };
  return {
    me: read(() => state.me),
    draftDefaults: read(() => draftDefaults),
    trusted: read(() => state.trusted),
    squads: read(() => state.squads),
    projects: read(() => state.projects),
    keepAwake: read(() => keepAwake),
    limits: read(() => agentLimits),
    installReleases: read(() => installReleasesSetting.enabled()),
    upgradePeers: read(() => upgradePeersSetting.enabled()),
    autoResume: read(() => autoResumeEnabled),
    workOff: read(() => workOffSetting.enabled()),
    installCiRust: read(() => installCiRustSetting.enabled()),
    bringTools: read(() => bringToolsSetting.enabled()),
    autoLimits: read(() => autoLimitsSetting.enabled()),
    delegate: read(() => delegateSetting),
    delegateKnowledge: read(() => delegateKnowledgeSetting.enabled()),
    peerReviews: read(() => peerReviews),
    merge: read(() => mergeMode),
    mergeQueue: read(() => mergeQueueMode),
    mergeFreeze: read(() => state.mergeFreeze),
    cancelCi: read(() => cancelCiEnabled),
    fixMainFirst: read(() => fixMainFirstSetting.enabled()),
    checks: read(() => checksMode),
    checkOrigins: read(() => checksOrigins),
    github: read(() => github),
    releases: read(() => state.releases),
    approvalMessages: read(() => approvalMessages),
    repoSettings: read(() => repoSettings),
    tracker: read(() => tracker),
    workiq: read(() => workiq),
    inboxActions: read(() => inboxState),
    standin: read(() => standinState.info),
    ownerName: read(() => standinState.name),
    chats: read(() => chatList.settings),
    chatLimits: read(() => chatList.limits),
    workers: read(() => workerState),
    factory: read(() => factoryState),
    tools: read(() => (tools.loaded ? {
      loaded: true,
      plugins: tools.plugins.length,
      servers: tools.mcp.shares.reduce((n, s) => n + s.mcp.length, 0),
      skills: tools.skills.length,
    } : null)),
    connect: read(() => connectState.info),
    tunnel: read(() => tunnelSummary()),
    devices: read(() => devicesSummary()),
  };
}

/// Setting `id`'s current value in words, from `snapshot`; "Loading…" until it is known.
function settingsValue(id, snapshot) {
  const setting = SETTINGS.find((s) => s.id === id);
  let value = null;
  try {
    value = setting.value(snapshot);
  } catch {
    value = null;
  }
  return value === null || value === undefined || value === "" ? "Loading…" : String(value);
}

/// `arriving`: the setting a link asked for, until its card shows. `marked` and `markTimer`: the
/// card a link opened, while it is marked. `from`: the main page's link that opened the page.
const settingsPage = {
  route: { open: false, section: null }, timer: null, win: null, reads: new Map(), cards: [],
  arriving: null, marked: null, markTimer: null, from: null,
};

/// How long the card a link opened stays marked.
const SETTINGS_MARK_MS = 2500;

/// A section shown by its address, or a search result in view, needs live changes now.
function settingsUses(key) {
  if (!settingsPage.route.open) return false;
  if ((key === "inbox-repos" || key === "branches") && $("#github").closest("[hidden]")) return false;
  const modified = $("#settings-modified")?.checked;
  if (modified && ["plans", "handlers", "approval-messages"].includes(key)) return true;
  const searching = Boolean($("#settings-search").value.trim() || modified);
  return SETTINGS_SECTIONS.some((s) => s.reads.includes(key) && listShows($(`#settings-${s.id}`), searching));
}

/// Forget an offscreen section's stale read instead of refreshing it in the background.
function settingsDefer(key) {
  if (settingsUses(key)) return false;
  settingsPage.reads.delete(key);
  return true;
}

/// Share both pending and completed reads across sections for this visit. The controls keep
/// their own current values, including changes made since they first loaded.
function settingsRead(key) {
  return loadRead(settingsPage, key, () => {
    const read = settingReaders()[key];
    if (!read) return Promise.resolve();
    const start = key === "tools" ? () => read(settingsRead("skills")) : read;
    const pending = settingRead(key, start, true);
    pending.then(settingsLoaded, (err) => toast(err.message, "error"));
    return pending;
  });
}

/// Once a part the page reads as it opens has loaded: its value shows, and with Modified only
/// ticked, the settings shown follow whether it is modified. The periodic refresh doesn't
/// filter again, so a setting just reset stays where its focus is.
function settingsLoaded() {
  settingsRefresh();
  if (document.getElementById("settings-modified")?.checked) settingsShow();
  else settingsArrive();
}

/// While the page shows, every 2 seconds: each value now, and the settings history again once a
/// card drew a change (#2622).
function settingsTick() {
  settingsRefresh();
  if (settingsPage.reads.has("history") && settingsUses("history") && typeof settingsHistoryReload === "function") {
    settingsHistoryReload();
  }
}

/// Shows each setting's current value, changing only the ones that changed.
function settingsRefresh() {
  const snapshot = settingsSnapshot();
  for (const { id, shown } of settingsPage.cards) {
    const text = settingsValue(id, snapshot);
    if (shown.textContent !== text) shown.textContent = text;
  }
}

/// Fills in each setting's line of what it does (unless its control's hint, .setting-what,
/// already says it) and its current value.
function settingsDecorate() {
  // These nodes stay in the page. Don't search past every task for each one on every reply.
  settingsPage.cards = [];
  const page = document.getElementById("settings");
  for (const setting of SETTINGS) {
    const box = page.querySelector(`[data-setting="${setting.id}"]`);
    const about = box?.querySelector(".setting-about");
    if (!about) continue;
    const hinted = box.querySelector(".setting-what");
    const shown = el("span", { class: "setting-now-value", text: "Loading…" });
    settingsPage.cards.push({ id: setting.id, box, shown });
    about.replaceChildren(...[
      hinted ? null : el("p", { class: "setting-what muted small", id: `setting-${setting.id}-what`, text: setting.what }),
      el("p", { class: "setting-value small", id: `setting-${setting.id}-value` },
        el("span", { class: "setting-now", text: "Now: " }), shown),
    ].filter(Boolean));
  }
  settingsRefresh();
}

/// Keeps each word of the page's commands whole on one line (#1676): in each `code` of
/// ui/index.html (with the profile's name the agent filled in), a word with a hyphen or a slash
/// (pull-requests, --profile) goes in a .whole-word span, so a line breaks only between words
/// and the command still copies as typed.
function settingsCommands() {
  for (const code of document.querySelectorAll("#settings code")) {
    if (!code.children.length) code.replaceChildren(...wholeWords(code.textContent));
  }
}

/// The ids of the settings that are modified now (#2622): one of their values set at its own
/// level differs from what it inherits, or from its default.
function settingsModified(snapshot = settingsSnapshot()) {
  return SETTINGS.filter((s) => {
    try {
      return (s.modified?.(snapshot) ?? 0) > 0;
    } catch {
      return false;
    }
  }).map((s) => s.id);
}

/// Shows the sections (and their settings) for the page's route and search, and with
/// Modified only ticked, only the settings that are modified.
function settingsShow() {
  const query = document.getElementById("settings-search").value.trim();
  const modifiedOnly = Boolean(document.getElementById("settings-modified")?.checked);
  const ready = settingsPage.route.open && state.me;
  // Modified only needs the origins before it can tell which cards to show.
  if (ready && modifiedOnly) {
    settingsRead("plans");
    settingsRead("handlers");
    settingsRead("approval-messages");
  }
  const modified = new Set(modifiedOnly ? settingsModified() : []);
  const found = new Set(settingsFind(query).filter((id) => !modifiedOnly || modified.has(id)));
  const searching = query !== "" || modifiedOnly;
  for (const { id, box } of settingsPage.cards) {
    box.hidden = searching && !found.has(id);
  }
  for (const section of SETTINGS_SECTIONS) {
    const node = document.getElementById(`settings-${section.id}`);
    const any = SETTINGS.some((s) => s.section === section.id && found.has(s.id));
    node.hidden = searching ? !any : section.id !== settingsPage.route.section;
    if (ready && section.reads.length) {
      const read = () => {
        if (!settingsPage.route.open || node.hidden) return;
        for (const key of section.reads) {
          if ((key === "inbox-repos" || key === "branches") && !found.has("github")) continue;
          settingsRead(key);
        }
      };
      // The address names one section. A search can show many: wait for each intersection.
      readShown(`settings:${section.id}`, node, read, searching || node.hidden);
    }
  }
  for (const link of document.querySelectorAll("#settings-nav a")) {
    if (!searching && link.dataset.section === settingsPage.route.section) link.setAttribute("aria-current", "page");
    else link.removeAttribute("aria-current");
  }
  const status = document.getElementById("settings-search-status");
  const n = found.size;
  const settings = (match) => `${n} ${modifiedOnly ? "modified " : ""}${n === 1 ? `setting${match ? " matches" : ""}` : `settings${match ? " match" : ""}`}`;
  status.textContent = !searching ? ""
    : !query ? (n ? settings(false) : "No setting is modified: each takes its default or what it inherits.")
      : n ? `${settings(true)} “${query}”`
        : `No ${modifiedOnly ? "modified " : ""}setting matches “${query}”. Try another word, or clear the search.`;
  // A list in a section shown now reads what waited while it was hidden (#3182).
  if (typeof readsShown === "function") readsShown();
  settingsArrive();
}

/// Brings the reader to the setting a link asked for (#4552), once per navigation: its card
/// scrolls into view, its heading takes the focus and the card is marked for a moment. A card
/// not shown yet is tried again as the page draws. Says whether it arrived now.
function settingsArrive() {
  if (!settingsPage.arriving) return false;
  const card = document.querySelector(`#settings [data-setting="${settingsPage.arriving}"]`);
  if (!card || card.closest("[hidden]")) return false;
  settingsPage.arriving = null;
  const heading = document.getElementById(card.getAttribute("aria-labelledby"));
  if (heading && !heading.hasAttribute("tabindex")) heading.setAttribute("tabindex", "-1");
  heading?.focus({ preventScroll: true });
  card.scrollIntoView?.({ block: "start" });
  settingsUnmark();
  card.setAttribute("data-linked", "");
  settingsPage.marked = card;
  settingsPage.markTimer = settingsPage.win?.setTimeout?.(settingsUnmark, SETTINGS_MARK_MS) ?? null;
  return true;
}

/// The card a link opened is no longer marked.
function settingsUnmark() {
  if (settingsPage.markTimer !== null) settingsPage.win?.clearTimeout?.(settingsPage.markTimer);
  settingsPage.marked?.removeAttribute("data-linked");
  settingsPage.marked = null;
  settingsPage.markTimer = null;
}

/// Gives the focus back as the page closes: to the main page's link that opened it (#4552), so
/// the reader is where they left, or to the Settings link when it opened another way or that
/// link no longer shows.
function settingsFocusBack() {
  const { from } = settingsPage;
  if (from?.isConnected && !from.closest("[hidden]")) {
    from.focus();
    // A link in a folded pane doesn't take the focus.
    if (document.activeElement === from) return;
  }
  document.getElementById("settings-open")?.focus();
}

/// Opens or closes the page as the address says, and moves focus to the setting or the section
/// shown (or back to the link that opened it once it closes).
function settingsApply(hash, focus = true) {
  const before = settingsPage.route;
  const route = settingsRoute(hash);
  settingsPage.route = route;
  settingsPage.arriving = null;
  settingsUnmark();
  const page = document.getElementById("settings");
  const main = document.querySelector(".layout");
  const opener = document.getElementById("settings-open");
  if (route.open && !before.open) {
    const link = document.activeElement;
    settingsPage.from = main?.contains(link) && link.getAttribute("href") === hash ? link : null;
  }
  if (route.open) settingsBuild();
  page.hidden = !route.open;
  // The Inbox's page (#3523) hides the panes too.
  if (main) main.hidden = route.open || /^#inbox(?:[/?]|$)/.test(hash ?? "");
  if (route.open) opener?.setAttribute("aria-current", "page");
  else opener?.removeAttribute("aria-current");
  const win = settingsPage.win;
  if (route.open && settingsPage.timer === null && win?.setInterval) {
    settingsPage.timer = win.setInterval(settingsTick, 2000);
  } else if (!route.open && settingsPage.timer !== null) {
    win?.clearInterval?.(settingsPage.timer);
    settingsPage.timer = null;
  }
  if (!route.open) {
    settingsPage.reads.clear();
    if (before.open && focus && (page.contains(document.activeElement) || document.activeElement === document.body)) settingsFocusBack();
    settingsPage.from = null;
    // The panes show again: their lists read what waited while Settings hid them (#3182).
    if (before.open && typeof readsShown === "function") readsShown();
    return route;
  }
  const search = document.getElementById("settings-search");
  const modified = document.getElementById("settings-modified");
  if (before.section !== route.section || route.peer || route.setting || before.setting) {
    search.value = "";
    if (modified) modified.checked = false;
  }
  settingsShow();
  settingsRefresh();
  if (route.peer && typeof trustReveal === "function") trustReveal(route.peer);
  const entry = route.peer && document.getElementById(`trust-peer-${route.peer}`);
  settingsPage.arriving = route.setting ?? null;
  if (entry) entry.focus();
  else if (!settingsArrive() && focus) document.getElementById(`settings-${route.section}-h`)?.focus();
  return route;
}

/// Move the sections into the page just once, before showing or focusing any of them.
function settingsBuild() {
  const template = settingsTemplate();
  if (!template) return;
  template.replaceWith(template.content);
  for (const init of template.pending?.values() ?? []) init();
  const nav = document.getElementById("settings-nav");
  nav.replaceChildren(...SETTINGS_SECTIONS.map((s) => el("li", {},
    el("a", { href: `#settings/${s.id}`, "data-section": s.id, text: s.name }))));
  // A section's link clears the search and Modified only, even for the section already shown.
  nav.addEventListener("click", (e) => {
    const link = e.target.closest?.("a[data-section]");
    if (!link) return;
    const search = document.getElementById("settings-search");
    const modified = document.getElementById("settings-modified");
    if ((!search.value && !modified?.checked) || settingsPage.route.section !== link.dataset.section) return;
    search.value = "";
    if (modified) modified.checked = false;
    settingsShow();
    document.getElementById(`settings-${link.dataset.section}-h`)?.focus();
  });
  const search = document.getElementById("settings-search");
  // A reader who filters the settings has moved on from the one a link asked for.
  search.addEventListener("input", () => {
    settingsPage.arriving = null;
    settingsShow();
    settingsRefresh();
  });
  document.getElementById("settings-modified")?.addEventListener("change", () => {
    settingsPage.arriving = null;
    settingsShow();
    settingsRefresh();
  });
  search.addEventListener("keydown", (e) => {
    if (e.key !== "Escape" || !search.value) return;
    e.preventDefault();
    search.value = "";
    settingsShow();
  });
  settingsCommands();
  settingsDecorate();
}

/// Follow the address, including a direct link to a section or a setting on first load. Within
/// the stand-in's section, only the message it names changes (#3801): focus stays, unless the
/// section's own link was pressed or the address goes from one of its settings to its top.
function initSettings(win) {
  settingsPage.win = win;
  const follow = () => (typeof standinFollow === "function" ? standinFollow(win.location.hash) : undefined);
  win.addEventListener("hashchange", () => {
    const { hash } = win.location;
    const { open, section, setting } = settingsPage.route;
    const within = open && section === "standin" && /^#settings\/standin(?:\/message\/[^/]+)?$/.test(hash)
      && !(setting && hash === "#settings/standin")
      && !document.getElementById("settings-nav")?.contains(document.activeElement);
    settingsApply(hash, !within);
    return follow();
  });
  settingsApply(win.location.hash, false);
  follow();
}

if (typeof window !== "undefined" && document.getElementById("settings")) initSettings(window);
