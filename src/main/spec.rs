use super::*;

#[derive(Subcommand)]
pub(super) enum SpecCommand {
    /// Run built-in checks on a folder: a check (api, threats, review:decks, ...), a
    /// group (spec, design, review, agent, ready) or all.
    #[command(after_help = "\
checks:
  spec:spec spec:api spec:ux spec:trace              the spec package (spec/, prototype/, evidence/claims.json)
  design:arch design:data design:threats             the design package (design/)
  design:tests design:ops
  review:decks review:rehearsal                      the review pack (review/) and its rehearsal
  review:findings                                    a model's review of the documents (review/ai-review.md)
  agent:blueprint agent:evals agent:report           an agent kept as code (agent/, proofkin factory init)
  ready:requirements ready:checklist ready:gaps      the readiness package (ready/): requirements,
                                                     checklist, report, and its gaps without an issue
  perf:analysis                                      a model's analysis of a perf check's run
                                                     (perf/analysis.md)
'all' (the default) runs the spec checks, and the design, review, agent and ready checks
when design/, review/, agent/ and ready/ exist; name a check or a group (spec, design,
review, agent, ready) to run it anyway. Short names work too: api, threats, decks.
A spec package is:
  spec/SPEC.md          user stories (US-1: ...) and acceptance criteria (AC-1 (US-1): Given/When/Then)
  spec/openapi.json     the REST API contract; operations list their criteria in x-acceptance
  prototype/index.html  a self-contained clickable prototype; screens marked data-story/data-ac
  evidence/claims.json  a claim per acceptance criterion, proven later by tests
examples:
  proofkin spec check
  proofkin spec check api --dir D:\\src\\shop
  proofkin spec check design")]
    Check {
        /// A check, a group (spec, design, review, agent, ready) or all.
        #[arg(default_value = "all")]
        part: String,
        /// The folder holding the package.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
    },
    /// Create a starter spec package (an example that passes every check) to edit.
    Init {
        /// The feature's title.
        title: String,
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Replace an existing spec package.
        #[arg(long)]
        force: bool,
    },
    /// Turn a Spec Kit feature, an OpenSpec change or a spec document on SharePoint or
    /// OneDrive into a plan: a claim per user story, requirement and success criterion,
    /// proven by the folder's tests or a sign-off.
    #[command(after_help = "\
What it reads:
  Spec Kit   specs/NNN-name/ (spec.md, plan.md, tasks.md; .specify/memory/constitution.md)
             claims US-1.. (user stories), FR-001.. (requirements), SC-001.. (success criteria)
  OpenSpec   openspec/changes/<id>/ (proposal.md, tasks.md, specs/<capability>/spec.md)
             claims <capability>-1.. (added and modified requirements), ACCEPT
  --from     a Word (.docx), Markdown (.md) or text (.txt) document on SharePoint or OneDrive,
             read through Work IQ with the profile's sign-in, as a Spec Kit spec.md: claims
             US-1.., FR-001.., SC-001.., or DOC-1 (a sign-off) if it has none of them
Give a feature's folder, or a project folder with one feature. The spec is saved as
knowledge topic spec-<feature> (openspec-<change>, spec-<document>) in the profile; the
plan's steps are given it, so peers need no copy. A document's topic keeps its sensitivity
label: peers need a Microsoft 365 grant that includes it. Its plan says track: off, since
its claims and steps quote it and a tracked run would put them on GitHub. The plan goes to
stdout (or --out): run it with /plan <file>, or paste it in the web UI's Plan mode (or pick
the implement-speckit playbook).
examples:
  proofkin spec import D:\\src\\shop\\specs\\001-photo-albums --profile boss --set peer=alice > albums.plan
  proofkin spec import ~/src/shop/openspec/changes/add-dark-mode --profile boss --set peer=alice --set reviewers=qa --out dark.plan
  proofkin spec import --from https://contoso.sharepoint.com/sites/Shop/Shared%20Documents/Albums.docx --profile boss --set peer=alice --out albums.plan")]
    Import {
        /// The feature's folder (or a project folder with one feature).
        path: Option<PathBuf>,
        /// The https:// link of a Word, Markdown or text document on SharePoint or OneDrive
        /// to read through Work IQ, instead of a folder.
        #[arg(long, value_name = "URL")]
        from: Option<String>,
        /// Who and where: peer=NAME (required), folder=app, reviewers=qa (a squad),
        /// test=test (the folder's check), approver=me.
        #[arg(long = "set", value_name = "NAME=VALUE")]
        set: Vec<String>,
        /// Write the plan to this file instead of stdout.
        #[arg(long)]
        out: Option<PathBuf>,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
pub(super) enum DesignCommand {
    /// Create a starter design package, review pack and readiness package (an example
    /// that, with the spec starter, passes every check) to edit.
    #[command(after_help = "\
It writes:
  design/architecture.md      context, components, domain model, deployment, quality attributes, decisions
  design/workflows.md         UML sequence and state diagrams, a workflow per user story
  design/adr/ADR-0001-*.md    architecture decision records
  design/data-dictionary.md   every field with type, classification, purpose and retention
  design/dataflow.md          the data flow diagram with trust boundaries, and the flows (DF-1)
  design/threat-model.md      STRIDE threats (TM-1) with mitigations, risk and status
  design/test-plan.md         a test for every acceptance criterion and high-risk threat
  design/operations.md        rollout, rollback, SLOs, metrics, dashboards, alerts, runbooks
  review/technical.md         technical review deck (Marp)
  review/product.md           product review deck (Marp)
  review/leadership.md        leadership review deck (Marp)
  review/customer-feedback.md customer feedback document
  ready/requirements.md       functional requirements traced to the stories, measurable non-functional ones
  ready/checklist.md          the production readiness checklist (RC-1), each item with its proof
  ready/report.md             each item Met (with evidence), Partial or Missing, and the verdict
Check them with: proofkin spec check design (and review, ready)")]
    Init {
        /// The feature's title.
        title: String,
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Replace an existing design package.
        #[arg(long)]
        force: bool,
    },
    /// Render the review pack and design documents as self-contained HTML: decks as
    /// slide shows (speaker notes, print to PDF), documents as pages.
    #[command(after_help = "\
Open <out>/index.html in a browser. For PowerPoint, the decks are Marp Markdown:
  npx @marp-team/marp-cli review/leadership.md --pptx")]
    Render {
        /// The folder holding design/, review/ and prototype/.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Where to write the HTML (default: <dir>/review/html).
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

/// The built-in checks `part` names: a check (full or short name), a group or all.
fn spec_checks(part: &str, dir: &std::path::Path) -> Result<Vec<&'static str>> {
    use proofkin::spec::{BUILT_IN_CHECKS, CHANGED, DEPS, HOOKS};
    let read_only = || {
        BUILT_IN_CHECKS
            .iter()
            .copied()
            .filter(|n| *n != DEPS && *n != CHANGED && *n != HOOKS)
    };
    let group = |prefix: &str| -> Vec<&'static str> {
        read_only().filter(|n| n.starts_with(prefix)).collect()
    };
    Ok(match part {
        "all" => {
            let mut names = group("spec:");
            for (folder, prefix) in [
                ("design", "design:"),
                ("review", "review:"),
                ("ready", "ready:"),
            ] {
                if dir.join(folder).is_dir() {
                    names.extend(group(prefix));
                } else {
                    println!("{folder}/: not started (proofkin design init writes a starter)");
                }
            }
            // A rehearsal is optional: the rehearse playbook writes it.
            if !dir.join("review").join("rehearsal.md").exists() {
                names.retain(|n| *n != "review:rehearsal");
            }
            // So is a model's review of the documents: the review-docs playbook writes it.
            if !dir.join(proofkin::docs_review::REVIEW).exists() {
                names.retain(|n| *n != proofkin::docs_review::CHECK);
            }
            // An agent kept as code, with its report once it was evaluated.
            if dir.join("agent").is_dir() {
                names.extend(group("agent:"));
                let reported = std::fs::read_dir(dir.join("agent").join("reports"))
                    .map(|mut e| {
                        e.any(|f| {
                            f.is_ok_and(|f| f.file_name().to_string_lossy().ends_with(".json"))
                        })
                    })
                    .unwrap_or(false);
                if !reported {
                    names.retain(|n| *n != "agent:report");
                }
            }
            names
        }
        "design" | "review" | "agent" | "ready" => group(&format!("{part}:")),
        name if read_only().any(|n| n == name) => {
            vec![read_only().find(|n| *n == name).expect("listed")]
        }
        DEPS => bail!("deps updates Cargo.lock in a plan step: add `deps` to `verify=`"),
        CHANGED => bail!(
            "changed runs the tests a plan step's change adds or edits: add `changed` to `verify=`"
        ),
        HOOKS => bail!(
            "hooks runs the repository's git hooks on a plan step's changes: add `hooks` to \
             `verify=`"
        ),
        short => {
            let found: Vec<&'static str> = read_only()
                .filter(|n| n.split_once(':').is_some_and(|(_, s)| s == short))
                .collect();
            if found.len() != 1 {
                bail!(
                    "there is no check '{short}' (checks: {}; groups: spec, design, review, agent, ready, all)",
                    read_only().collect::<Vec<_>>().join(", ")
                );
            }
            found
        }
    })
}

pub(super) async fn run_spec(command: SpecCommand) -> Result<()> {
    use proofkin::spec;
    match command {
        SpecCommand::Check { part, dir } => {
            let names = spec_checks(part.trim(), &dir)?;
            let mut failed = Vec::new();
            for name in names {
                let report = spec::run(name, &dir);
                println!(
                    "{name}: {}",
                    if report.passed() { "passed" } else { "FAILED" }
                );
                for note in &report.notes {
                    println!("  ok: {note}");
                }
                for problem in &report.problems {
                    println!("  - {problem}");
                }
                if !report.passed() {
                    failed.push(name);
                }
            }
            if !failed.is_empty() {
                bail!("{} failed", failed.join(", "));
            }
        }
        SpecCommand::Init { title, dir, force } => {
            for path in spec::init(&dir, &title, force)? {
                println!("created {path}");
            }
            println!(
                "Edit them, then: proofkin spec check --dir {}\n\
                 Or let peers write them: pick the 'spec' playbook in Plan mode.",
                dir.display()
            );
        }
        SpecCommand::Import {
            path,
            from,
            set,
            out,
            profile,
        } => {
            let mut vars = set_vars(&set)?;
            let link = match (path, from) {
                (Some(_), Some(_)) => bail!(
                    "give a folder or --from <link>, not both: --from reads a spec document on \
                     SharePoint or OneDrive instead of a folder"
                ),
                (None, None) => bail!(
                    "give the spec to import: a feature's folder, or --from <link> for a \
                     document on SharePoint or OneDrive"
                ),
                (Some(path), None) => {
                    vars.insert("spec".into(), path.display().to_string());
                    false
                }
                (None, Some(link)) => {
                    // A link that isn't one is refused before the sign-in is looked at.
                    proofkin::workiq::document::share_path(&link)?;
                    vars.insert("spec".into(), link);
                    true
                }
            };
            let profile = Profile::open(&profile.name)?;
            let rendered = if link {
                let work = proofkin::workiq::context::ClientWork::for_profile(&profile)?;
                proofkin::playbooks::render_document(&vars, &work).await?
            } else {
                proofkin::playbooks::render_full(proofkin::playbooks::SPEC_IMPORT, &vars)?
            };
            rendered.save_knowledge(&profile.knowledge())?;
            for note in &rendered.notes {
                eprintln!("{note}");
            }
            match out {
                Some(file) => {
                    std::fs::write(&file, &rendered.text)
                        .with_context(|| format!("writing {}", file.display()))?;
                    eprintln!(
                        "Wrote the plan to {0}. Run it with /plan {0} in the agent of profile '{1}', or paste it in the web UI's Plan mode.",
                        file.display(),
                        profile.name
                    );
                }
                None => print!("{}", rendered.text),
            }
        }
    }
    Ok(())
}

pub(super) fn run_design(command: DesignCommand) -> Result<()> {
    use proofkin::{design, preview};
    match command {
        DesignCommand::Init { title, dir, force } => {
            for path in design::init(&dir, &title, force)? {
                println!("created {path}");
            }
            println!(
                "Edit them, then: proofkin spec check design --dir {0} (and review)\n\
                 See the review pack: proofkin design render --dir {0}\n\
                 Or let peers write them: pick the 'design' playbook in Plan mode.",
                dir.display()
            );
        }
        DesignCommand::Render { dir, out } => {
            let out = out.unwrap_or_else(|| dir.join("review").join("html"));
            let sources = preview::sources_from_dir(&dir);
            if preview::label(&sources) != Some("review pack") {
                bail!(
                    "{} has no review/ decks or design/ documents to render (proofkin design init writes a starter)",
                    dir.display()
                );
            }
            let files = preview::site(&sources);
            for (path, content) in &files {
                let target = out.join(path);
                std::fs::create_dir_all(target.parent().expect("has a parent"))?;
                std::fs::write(&target, content)
                    .with_context(|| format!("writing {}", target.display()))?;
            }
            println!(
                "wrote {} files; open {}",
                files.len(),
                out.join("index.html").display()
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_checks_include_the_rehearsal_only_once_there_is_one() {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["design", "review"] {
            std::fs::create_dir(dir.path().join(folder)).unwrap();
        }
        let all = spec_checks("all", dir.path()).unwrap();
        assert!(all.contains(&"review:decks") && !all.contains(&"review:rehearsal"));
        assert!(!all.contains(&"review:findings"));
        std::fs::write(dir.path().join("review/ai-review.md"), "# Review\n").unwrap();
        assert!(
            spec_checks("all", dir.path())
                .unwrap()
                .contains(&"review:findings")
        );
        std::fs::write(dir.path().join("review/rehearsal.md"), "# Rehearsal\n").unwrap();
        assert!(
            spec_checks("all", dir.path())
                .unwrap()
                .contains(&"review:rehearsal")
        );
        assert_eq!(
            spec_checks("rehearsal", dir.path()).unwrap(),
            ["review:rehearsal"]
        );
    }
}
