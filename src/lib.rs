//! Peer-to-peer agents that connect over the internet with iroh (QUIC, NAT
//! traversal, relays), authenticate each other by public key against an
//! allowlist, and run or delegate LLM coding tasks with the GitHub Copilot,
//! Claude Agent and Codex SDKs. Each agent uses its own provider instances and
//! accounts (see [`profile`]).

pub mod account_proof;
pub mod add_ci;
pub mod agent;
pub mod attachments;
pub mod audit;
pub mod audit_export;
pub mod auth;
pub mod authorship;
pub mod awake;
pub mod azure_repos;
pub mod boundary;
pub mod capacity;
mod cargo_deps;
pub mod changed_tests;
pub mod chat_actions;
mod chat_context;
pub mod chats;
mod check_cost;
pub mod check_detect;
pub mod check_history;
pub mod check_run;
mod check_slots;
pub mod check_tools;
pub mod checks_mcp;
pub mod design;
pub mod develop;
pub mod docs;
pub mod docs_review;
pub mod docx;
pub mod e2e;
pub mod evidence;
pub mod factory;
pub mod gh_auth;
pub mod github;
pub mod github_policy;
pub mod housekeeping;
pub mod idea;
pub mod images;
pub mod invite;
pub mod join;
pub mod keep_awake;
pub mod keys;
pub mod knowledge;
pub mod llm;
pub mod mcp;
pub mod mcp_preset;
pub mod models;
pub mod network;
pub mod ops;
pub mod peer_usage;
pub mod perf;
pub mod plan;
pub mod plan_draft;
pub mod plan_improve;
pub mod playbooks;
pub mod plugins;
pub mod preview;
pub mod profile;
pub mod project;
pub mod protocol;
pub mod pulls;
pub mod ready;
pub mod redact;
pub mod release_notes;
pub mod release_publish;
pub mod render;
pub mod repo_access;
pub mod repo_account;
pub mod repo_connect;
pub mod repo_lessons;
pub mod repo_new;
pub mod repo_skill;
pub mod repository_skills;
pub mod resources;
pub mod resume;
pub mod retro;
pub mod runs;
pub mod schedule;
pub mod service;
pub mod setup;
pub mod shares;
pub mod shelves;
mod signoff;
mod signoff_changes;
pub mod skills;
pub mod spec;
pub mod spec_import;
pub mod standin;
pub mod start;
pub mod store;
pub mod team;
pub mod telemetry;
#[cfg(any(test, feature = "test-peers"))]
#[doc(hidden)]
pub mod test_peers;
pub mod tracker;
pub mod trust;
pub mod ui;
pub mod unusual;
pub mod upgrade;
pub mod watchdog;
pub mod workers;
pub mod workiq;
pub mod worktree;

pub use agent::{Agent, AgentConfig, ApprovalInfo, Delivered, Event, Network, PeerInfo};
pub use iroh::{EndpointAddr, EndpointId, SecretKey};
pub use llm::{
    Access, Executor, ExecutorConfig, LlmTask, Provider, Ran, SdkExecutor, TaskContext, Usage,
};
pub use profile::Profile;
pub use protocol::Message;
pub use trust::{M365Grant, Ticket, TrustStore, TrustedPeer};
