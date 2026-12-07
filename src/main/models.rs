use super::*;

#[derive(Subcommand)]
pub(super) enum ModelsCommand {
    /// The models each provider the profile is signed in to offers it (Copilot lists
    /// them), with the default and the allowed ones marked.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Set the model tasks that name none run on (`none`: the provider's own default).
    #[command(after_help = "\
examples:
  proofkin models default copilot claude-opus-5.5 --effort max --profile worker
  proofkin models default copilot claude-opus-5.5 --context default --profile worker
  proofkin models default claude none --profile worker")]
    Default {
        #[arg(value_enum)]
        provider: Provider,
        /// A model's name (see `models list`), or `none`.
        model: String,
        /// Also set the reasoning effort tasks work at (see `models effort`).
        #[arg(long)]
        effort: Option<String>,
        /// Also set the context window tasks run on unless they ask for another: `max`, the
        /// largest the model offers on its provider, `default`, the provider's normal one,
        /// or `none` (the largest allowed: max unless only default is).
        #[arg(long)]
        context: Option<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Set the reasoning effort tasks that ask for none work at: minimal, low, medium,
    /// high, xhigh or max (`none`: the model's own). A model that supports fewer takes
    /// the nearest it supports below it.
    #[command(after_help = "\
examples:
  proofkin models effort copilot max --profile worker
  proofkin models effort codex none --profile worker")]
    Effort {
        #[arg(value_enum)]
        provider: Provider,
        /// A reasoning effort, or `none`.
        effort: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Set the models tasks may ask for (a comma-separated list, or `any`), with
    /// `--efforts` the reasoning efforts they may ask for, and with `--contexts` the context
    /// windows. A task asking for another model or effort is refused; one asking for a
    /// context window not allowed runs on the largest allowed, and its result says so. With
    /// a list, tasks that name none run on the default, else the first in the list; with
    /// efforts, at the default effort, else the least in the list.
    #[command(after_help = "\
examples:
  proofkin models allow copilot claude-sonnet-5.5,gpt-5.5 --profile worker
  proofkin models allow copilot any --profile worker
  proofkin models allow copilot --efforts low,medium,high --profile worker
  proofkin models allow copilot --contexts default --profile worker
  proofkin models allow copilot any --efforts any --contexts any --profile worker")]
    Allow {
        #[arg(value_enum)]
        provider: Provider,
        /// Model names, comma-separated, or `any` (left out with --efforts or --contexts:
        /// unchanged).
        #[arg(
            value_delimiter = ',',
            required_unless_present_any = ["efforts", "contexts"]
        )]
        models: Vec<String>,
        /// The reasoning efforts tasks may ask for, comma-separated (minimal, low,
        /// medium, high, xhigh, max), or `any`.
        #[arg(long, value_delimiter = ',')]
        efforts: Option<Vec<String>>,
        /// The context windows tasks may run on: `default`, the provider's normal window
        /// only (larger ones can cost more), or `max` or `any`, up to the largest the model
        /// offers.
        #[arg(long, value_delimiter = ',')]
        contexts: Option<Vec<String>>,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

/// `none` (any case) as no value.
fn unless_none(value: &str) -> Option<&str> {
    Some(value.trim()).filter(|v| !v.eq_ignore_ascii_case("none"))
}

pub(super) async fn run_models(command: ModelsCommand) -> Result<()> {
    use proofkin::models::{
        choice, describe as describe_models, describe_offered, set_allowed, set_context,
        set_contexts, set_default, set_effort, set_efforts, unlisted_windows,
    };
    let apply_note = |profile: &Profile| {
        if profile.is_running() {
            println!(
                "(its agent is running: it applies them within seconds, and tells connected peers)"
            );
        }
    };
    match command {
        ModelsCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            let accounts = profile.account_profile()?;
            let models = profile.models();
            let inherited = profile.inherited_models();
            let mut any = false;
            for provider in [Provider::Copilot, Provider::Claude, Provider::Codex] {
                if !accounts.is_configured(provider) {
                    continue;
                }
                any = true;
                let set = choice(&models, provider);
                println!(
                    "{provider}: {}{}",
                    describe_models(&set),
                    if inherited.contains(&provider) {
                        format!(" (its owner {}'s settings)", accounts.name)
                    } else {
                        String::new()
                    }
                );
                if provider != Provider::Copilot {
                    println!(
                        "  (its SDK takes any model name it knows, and the efforts {}; there is no list to show)",
                        if provider == Provider::Claude {
                            "low to max (minimal is low)"
                        } else {
                            "minimal to max"
                        }
                    );
                    if let Some(windows) = unlisted_windows(provider) {
                        println!("  ({windows})");
                    }
                    continue;
                }
                let offered =
                    proofkin::llm::CopilotBackend::list_models_with(profile.copilot_credentials()?)
                        .await?;
                let width = offered.iter().map(|m| m.id.len()).max().unwrap_or(0);
                for m in &offered {
                    let mut marks = Vec::new();
                    if set
                        .default
                        .as_deref()
                        .is_some_and(|d| d.eq_ignore_ascii_case(&m.id))
                    {
                        marks.push("default");
                    }
                    if !set.allowed.is_empty() {
                        marks.push(if set.allows(&m.id) {
                            "allowed"
                        } else {
                            "not allowed"
                        });
                    }
                    println!(
                        "  {:width$}  {}{}",
                        m.id,
                        describe_offered(m),
                        if marks.is_empty() {
                            String::new()
                        } else {
                            format!("  [{}]", marks.join(", "))
                        }
                    );
                }
                for missing in set
                    .allowed
                    .iter()
                    .chain(&set.default)
                    .filter(|a| !offered.iter().any(|m| m.id.eq_ignore_ascii_case(a)))
                {
                    println!("  {missing}: set here, but not offered to this Copilot account");
                }
            }
            if !any {
                println!(
                    "profile '{}' isn't signed in to a provider: proofkin auth login <provider> --profile {}",
                    profile.name, profile.name
                );
            }
        }
        ModelsCommand::Default {
            provider,
            model,
            effort,
            context,
            profile,
        } => {
            let mut profile = Profile::open(&profile.name)?;
            set_default(&mut profile.config.models, provider, unless_none(&model))?;
            if let Some(effort) = &effort {
                set_effort(&mut profile.config.models, provider, unless_none(effort))?;
            }
            if let Some(context) = &context {
                set_context(&mut profile.config.models, provider, unless_none(context))?;
            }
            profile.save()?;
            println!(
                "profile '{}': {provider}: {}",
                profile.name,
                describe_models(&choice(&profile.config.models, provider))
            );
            apply_note(&profile);
        }
        ModelsCommand::Effort {
            provider,
            effort,
            profile,
        } => {
            let mut profile = Profile::open(&profile.name)?;
            set_effort(&mut profile.config.models, provider, unless_none(&effort))?;
            profile.save()?;
            println!(
                "profile '{}': {provider}: {}",
                profile.name,
                describe_models(&choice(&profile.config.models, provider))
            );
            apply_note(&profile);
        }
        ModelsCommand::Allow {
            provider,
            models,
            efforts,
            contexts,
            profile,
        } => {
            let mut profile = Profile::open(&profile.name)?;
            let any =
                |list: &[String]| list.len() == 1 && list[0].trim().eq_ignore_ascii_case("any");
            if !models.is_empty() {
                let list = if any(&models) { Vec::new() } else { models };
                set_allowed(&mut profile.config.models, provider, &list)?;
            }
            if let Some(efforts) = efforts {
                let list = if any(&efforts) { Vec::new() } else { efforts };
                set_efforts(&mut profile.config.models, provider, &list)?;
            }
            if let Some(contexts) = contexts {
                let list = if any(&contexts) { Vec::new() } else { contexts };
                set_contexts(&mut profile.config.models, provider, &list)?;
            }
            profile.save()?;
            println!(
                "profile '{}': {provider}: {}",
                profile.name,
                describe_models(&choice(&profile.config.models, provider))
            );
            apply_note(&profile);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_allow_takes_the_models_the_efforts_or_both() {
        let allow = |args: &[&str]| {
            let args = [
                &["proofkin", "models", "allow", "copilot"],
                args,
                &["--profile", "w"],
            ]
            .concat();
            match Cli::try_parse_from(args) {
                Ok(Cli {
                    command:
                        Some(Command::Models(ModelsCommand::Allow {
                            models, efforts, ..
                        })),
                    ..
                }) => Some((models, efforts)),
                _ => None,
            }
        };
        let list = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            allow(&["gpt-5.5,claude-opus-5.5"]),
            Some((list(&["gpt-5.5", "claude-opus-5.5"]), None))
        );
        assert_eq!(
            allow(&["--efforts", "low,medium"]),
            Some((Vec::new(), Some(list(&["low", "medium"]))))
        );
        assert_eq!(
            allow(&["any", "--efforts", "any"]),
            Some((list(&["any"]), Some(list(&["any"]))))
        );
        assert_eq!(allow(&[]), None, "models, efforts or both");
    }

    #[test]
    fn models_default_and_allow_take_context_windows_like_efforts() {
        let parse = |args: &[&str]| {
            let args = [&["proofkin", "models"], args, &["--profile", "w"]].concat();
            match Cli::try_parse_from(args) {
                Ok(Cli {
                    command: Some(Command::Models(command)),
                    ..
                }) => Some(command),
                _ => None,
            }
        };
        let contexts = match parse(&["allow", "claude", "--contexts", "default"]) {
            Some(ModelsCommand::Allow {
                models, contexts, ..
            }) if models.is_empty() => contexts,
            _ => None,
        };
        assert_eq!(contexts, Some(vec!["default".to_owned()]));
        let context = match parse(&["default", "copilot", "m", "--context", "max"]) {
            Some(ModelsCommand::Default { context, .. }) => context,
            _ => None,
        };
        assert_eq!(context.as_deref(), Some("max"));
    }
}
