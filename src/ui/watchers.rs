use super::*;

/// Tells the page when a digital worker's process starts or ends, and the feed when
/// one stops on its own.
pub(super) fn watch_workers(shared: &AppState) {
    let Some(supervisor) = shared.info.workers.clone() else {
        return;
    };
    let mut changes = supervisor.subscribe();
    let pump = shared.clone();
    tokio::spawn(async move {
        // When each worker last stopped on its own, once said: its start again changing
        // or being cancelled is no new stop.
        let mut said = HashMap::new();
        loop {
            let name = match changes.recv().await {
                Ok(name) => Some(name),
                Err(broadcast::error::RecvError::Lagged(_)) => None,
                Err(broadcast::error::RecvError::Closed) => return,
            };
            if let Some(name) = name
                && let Ok(worker) = crate::workers::worker_of(&pump.info.profile, &name)
                && let crate::workers::Process::Exited {
                    at_ms,
                    code,
                    restart_at_ms,
                    ..
                } = supervisor.process(&worker)
                && said.insert(name.clone(), at_ms) != Some(at_ms)
            {
                let again = restart_at_ms
                    .map(|again| {
                        let wait = u64::try_from(again.saturating_sub(at_ms)).unwrap_or(u64::MAX);
                        format!(
                            "; it starts again in {}",
                            crate::workers::wait_in_words(Duration::from_millis(wait))
                        )
                    })
                    .unwrap_or_default();
                pump.system(
                    "warn",
                    format!(
                        "Digital worker {name} stopped on its own{}{again}; its log is under Digital workers",
                        code.map(|c| format!(" (exit code {c})")).unwrap_or_default()
                    ),
                );
            }
            pump.send(json!({ "type": "workers" }));
        }
    });
}

pub(super) fn watch_keep_awake(shared: &AppState) {
    if let Some(keeper) = shared.agent.keep_awake() {
        tokio::spawn(forward_keep_awake(
            Arc::downgrade(shared),
            keeper.watch(),
            Notifier::of,
        ));
    }
}

async fn forward_keep_awake(
    shared: Weak<Shared>,
    mut updates: mpsc::UnboundedReceiver<Snapshot>,
    mut notices: impl FnMut(&Profile) -> Option<Arc<Notifier>>,
) {
    let mut warnings = SleepWarnings::default();
    while let Some(status) = updates.recv().await {
        let Some(shared) = shared.upgrade() else {
            return;
        };
        shared.send(json!({ "type": "keep-awake", "keep_awake": status }));
        let Some(text) = warnings.update(status) else {
            continue;
        };
        shared.push_feed(json!({
            "kind": "system", "level": "warn", "text": text,
            "action": "keep-awake-on-battery",
        }));
        if let Some(notifier) = notices(&shared.info.profile) {
            let feed = Arc::downgrade(&shared);
            tokio::spawn(async move {
                if let Err(error) = notifier.send_sleep_warning(&text).await
                    && let Some(shared) = feed.upgrade()
                {
                    let error = crate::runs::one_line(&error.to_string());
                    let (error, _) = crate::redact::redact(&error);
                    shared.system(
                        "warn",
                        format!("The Microsoft 365 sleep warning wasn't sent: {error}"),
                    );
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_feed_and_notice_warn_once_on_battery_and_again_after_holding() {
        use crate::agent::AgentConfig;
        use crate::keep_awake::Status;
        use crate::profile::{WorkIqAccount, WorkIqConnection, WorkIqNotices};
        use crate::workiq::{Client, FixedToken, Incoming, Outgoing, Transport, WorkIqError};

        struct Mail {
            calls: mpsc::UnboundedSender<Value>,
            reply: Arc<tokio::sync::Semaphore>,
        }

        #[async_trait::async_trait]
        impl Transport for Mail {
            async fn send(&self, outgoing: Outgoing) -> Result<Incoming, WorkIqError> {
                match outgoing.message["method"].as_str().unwrap() {
                    "initialize" | "notifications/initialized" => {}
                    "tools/call" => {
                        self.calls.send(outgoing.message["params"].clone()).unwrap();
                        self.reply.acquire().await.unwrap().forget();
                    }
                    method => panic!("unexpected method: {method}"),
                }
                Ok(Incoming {
                    body: outgoing
                        .expect_id
                        .map(|id| json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
                    session_id: None,
                    ids: Default::default(),
                })
            }
        }

        let root = tempfile::tempdir().unwrap();
        let mut profile = Profile::open_in(root.path(), "boss").unwrap();
        profile.config.workiq = Some(WorkIqAccount {
            connection: WorkIqConnection::Cli {
                account: None,
                program: None,
            },
            upn: "boss@contoso.example".to_owned(),
            display_name: "Boss".to_owned(),
            tenant_id: String::new(),
            added: 0,
        });
        profile.config.workiq_notices = Some(WorkIqNotices::Mail);
        profile.save().unwrap();
        let mut config = AgentConfig::new("boss", profile.identity().unwrap());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        let (agent, events) = Agent::bind(config).await.unwrap();
        let server = start(
            agent.clone(),
            events,
            UiInfo {
                profile,
                network: Network::Local,
                serving: false,
                access: Access::Full,
                workspace: root.path().to_path_buf(),
                providers: Vec::new(),
                accounts: Vec::new(),
                workers: None,
            },
            None,
            "127.0.0.1:0".parse().unwrap(),
        )
        .await
        .unwrap();

        let (calls, mut mail) = mpsc::unbounded_channel();
        let reply = Arc::new(tokio::sync::Semaphore::new(0));
        let transport = Arc::new(Mail {
            calls,
            reply: reply.clone(),
        });
        let client = Arc::new(Client::with_transport(
            transport,
            Arc::new(FixedToken("test".into())),
        ));
        let (tx, updates) = mpsc::unbounded_channel();
        let battery = Snapshot {
            mode: KeepAwake::PluggedIn,
            status: Status::Battery,
            plans: 3,
            peer_tasks: 0,
        };
        let holding = Snapshot {
            status: Status::Holding,
            ..battery
        };
        for snapshot in [
            holding,
            battery,
            Snapshot {
                plans: 2,
                ..battery
            },
            holding,
            battery,
        ] {
            tx.send(snapshot).unwrap();
        }
        drop(tx);
        let mut lookups = 0;
        let timeout = Duration::from_secs(10);
        // The feed watcher must finish without waiting for Work IQ to answer either notice.
        tokio::time::timeout(
            timeout,
            forward_keep_awake(Arc::downgrade(&server.shared), updates, |profile| {
                lookups += 1;
                Notifier::with_client(profile, client.clone())
            }),
        )
        .await
        .expect("the notices do not hold up the feed");

        let Json(state) = state(State(server.shared.clone())).await.unwrap();
        let warnings: Vec<_> = state["feed"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["action"] == "keep-awake-on-battery")
            .collect();
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert_eq!(lookups, warnings.len());
        for warning in warnings {
            assert_eq!(warning["kind"], "system");
            assert_eq!(warning["level"], "warn");
            assert_eq!(
                warning["text"],
                concat!(
                    "This machine runs on battery with 3 plans running; it may sleep and stop them. ",
                    "Plug it in, or keep it awake on battery."
                )
            );
            let call = tokio::time::timeout(timeout, mail.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(call["name"], "do_action");
            assert_eq!(call["arguments"]["actionUrl"], "/me/sendMail");
            assert_eq!(
                call["arguments"]["jsonBody"]["message"]["body"],
                json!({ "contentType": "Text", "content": warning["text"] })
            );
            reply.add_permits(1);
        }
        assert!(mail.try_recv().is_err());
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }
}
