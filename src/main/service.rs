use super::*;

#[derive(Subcommand)]
pub(super) enum ServiceCommand {
    /// Set up an existing profile to start at sign-in. Pass its usual start options after --.
    Install {
        #[command(flatten)]
        profile: ProfileArg,
        #[arg(last = true, value_name = "ARGS")]
        args: Vec<String>,
    },
    /// Show the sign-in entry, saved start options and whether the agent is running.
    Status {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Stop the sign-in service and remove the entry and its saved start options.
    Uninstall {
        #[command(flatten)]
        profile: ProfileArg,
    },
    #[command(hide = true)]
    Run {
        #[command(flatten)]
        profile: ProfileArg,
    },
}

fn service_agent_args(profile: &str, args: &[String]) -> Result<RunArgs> {
    let start = ["proofkin".into()]
        .into_iter()
        .chain(proofkin::service::profile_args(profile))
        .chain(args.iter().cloned());
    let parsed = Cli::try_parse_from(start)
        .map_err(|error| anyhow!("invalid agent start arguments: {error}"))?;
    anyhow::ensure!(
        parsed.command.is_none() && parsed.upgrade.is_none(),
        "give agent start options after --, not a Proofkin command"
    );
    Ok(parsed.run)
}

pub(super) async fn run_service(command: ServiceCommand) -> Result<()> {
    use proofkin::service;

    match command {
        ServiceCommand::Install { profile, args } => {
            let profile = Profile::open(&profile.name)?;
            service_agent_args(&profile.name, &args)?;
            service::install(&profile, args)?;
            println!(
                "profile '{}': service installed; it starts at sign-in",
                profile.name
            );
            if cfg!(target_os = "linux") {
                println!("To start before you sign in on Linux, run: loginctl enable-linger");
            }
        }
        ServiceCommand::Status { profile } => {
            let profile = Profile::open(&profile.name)?;
            let status = service::status(&profile)?;
            let installed = if status.installed {
                "installed"
            } else {
                "not installed"
            };
            let running = if status.running {
                "running"
            } else {
                "not running"
            };
            println!(
                "profile '{}': service {installed}; agent {running}",
                profile.name
            );
            if let Some(args) = &status.args {
                let mut start = service::profile_args(&profile.name);
                start.extend_from_slice(args);
                println!("Saved arguments: {}", serde_json::to_string(&start)?);
            } else {
                println!("No saved start arguments.");
            }
            if status.opens_window {
                let command = service::reinstall_command(
                    &profile.name,
                    status.args.as_deref().unwrap_or_default(),
                );
                println!("This entry opens a window when it starts: run {command} to replace it.");
            }
        }
        ServiceCommand::Uninstall { profile } => {
            let profile = Profile::open(&profile.name)?;
            service::uninstall(&profile)?;
            println!("profile '{}': service uninstalled", profile.name);
        }
        ServiceCommand::Run { profile } => {
            service::run(&profile.name, release_api_base()?).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_install_accepts_agent_options_after_double_dash_for_its_profile() {
        let cli = Cli::try_parse_from([
            "proofkin",
            "service",
            "install",
            "--profile",
            "worker",
            "--",
            "--ui",
            "--ui-port",
            "7420",
            "--workspace",
            "my workspace",
        ])
        .unwrap();
        let Some(Command::Service(ServiceCommand::Install { profile, args })) = cli.command else {
            panic!("expected a service install");
        };
        assert_eq!(
            args,
            ["--ui", "--ui-port", "7420", "--workspace", "my workspace"]
        );
        let run = service_agent_args(&profile.name, &args).unwrap();
        assert_eq!(run.profile.as_deref(), Some("worker"));
        assert!(run.ui);
        assert_eq!(run.ui_port, Some(7420));
        assert_eq!(run.workspace, PathBuf::from("my workspace"));
        assert!(service_agent_args("worker", &[]).is_ok());
        for invalid in [
            vec!["--profile", "different"],
            vec!["--upgrade"],
            vec!["profile", "delete"],
        ] {
            assert!(
                service_agent_args(
                    "worker",
                    &invalid.into_iter().map(str::to_owned).collect::<Vec<_>>()
                )
                .is_err()
            );
        }
        assert!(
            Cli::try_parse_from([
                "proofkin",
                "service",
                "install",
                "--profile",
                "worker",
                "--ui"
            ])
            .is_err()
        );
    }
}
