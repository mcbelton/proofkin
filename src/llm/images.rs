//! A turn's or task's images (#1401) on their way to the model that runs it.
//!
//! They travel only in the request to the peer that runs the turn or task
//! ([`LlmTask::images`], in [`crate::protocol::Message::TaskRequest`]): never in its result, a
//! team's hand-offs or a message to another peer, and only with a task a model runs
//! ([`check_task`]). That peer's runner writes them to the task's temp folder
//! ([`super::policy::TEMP_DIR`], which no commit takes) under names it makes itself, never a
//! name or path from the message ([`ImageFiles`]), and attaches them with its provider's own
//! option: Copilot as file attachments of the message it sends (what the CLI's `--attachment`
//! gives), Claude by their paths in the prompt ([`prompt_note`]) with leave to read them, and
//! Codex with its `--image` option. They go when the run does, with the temp folder if the
//! run made it.
//!
//! Whether a provider's model takes images is known before any are sent ([`takes`]), and
//! whether a peer does ([`peer_takes`]): a peer too old to say it takes images can't, and a
//! runner is never given images its model can't take.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use super::{LlmTask, Provider};
use crate::images::{ImageRef, Kind, NewImage};
use crate::models::{Models, Offered, Offers};

/// Whether `provider`'s model `model` (none: the provider's own default) takes images, as far
/// as `offered`, the models the provider lists, say. Claude's and Codex's models all do. A
/// Copilot model does when Copilot's list says it supports vision; one the list doesn't say
/// so of, and Copilot's own default, which isn't known, count as ones that don't.
pub fn takes(provider: Provider, model: Option<&str>, offered: &[Offered]) -> Result<()> {
    match provider {
        Provider::Claude | Provider::Codex => Ok(()),
        Provider::Copilot => {
            let Some(model) = model else {
                bail!(
                    "Copilot's default model isn't known to take images: choose a model that does"
                );
            };
            let listed = offered.iter().find(|m| m.id.eq_ignore_ascii_case(model));
            match listed.and_then(|m| m.vision) {
                Some(true) => Ok(()),
                Some(false) => bail!("{model} doesn't take images"),
                None => bail!("{model} isn't known to take images: Copilot doesn't list it so"),
            }
        }
    }
}

/// Whether peer `name` takes images with a turn or task for `provider` on `model` (none: the
/// peer's default for the provider, as its `models` say): it must say it takes images
/// (`says`; a peer too old to say so can't), and its model must, as its `offers` list it
/// ([`takes`]).
pub fn peer_takes(
    name: &str,
    says: bool,
    models: &Models,
    offers: &Offers,
    provider: Provider,
    model: Option<&str>,
) -> Result<()> {
    if !says {
        bail!("{name} can't take images: update it to a newer Proofkin");
    }
    let model = model
        .map(str::to_owned)
        .or_else(|| crate::models::choice(models, provider).default);
    let offered = offers.get(&provider).map_or(&[][..], Vec::as_slice);
    takes(provider, model.as_deref(), offered).with_context(|| format!("{name} can't take images"))
}

/// Refuses images `task` can't carry: any on a task no model runs (a team step, a pull
/// request step, checks on demand), and any that don't keep to the limits
/// ([`crate::images::check`]). What is told of them.
pub fn check_task(task: &LlmTask) -> Result<Vec<ImageRef>> {
    if task.images.is_empty() {
        return Ok(Vec::new());
    }
    if !task.runs_model() {
        bail!("images go only with a turn or task a model runs");
    }
    crate::images::check(&task.images)
}

/// An image written for a model's run: its file, and what is told of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageFile {
    /// Absolute, in the task's temp folder, named by its place and kind (`image-1.png`).
    pub path: PathBuf,
    pub image: ImageRef,
}

/// A task's images, written to its temp folder for its model's run: removed when dropped,
/// with the temp folder if writing them made it.
#[derive(Debug, Default)]
pub struct ImageFiles {
    /// Their own folder in the temp folder.
    dir: Option<PathBuf>,
    /// The temp folder, when writing them made it.
    temp: Option<PathBuf>,
    files: Vec<ImageFile>,
}

impl ImageFiles {
    /// Writes `images` to the temp folder of `workspace` ([`super::policy::temp_folder`]), in a
    /// folder of their own, each named by its place and the kind its content is: never by a
    /// name or path from the message. Refused, writing nothing, unless they keep to the limits
    /// ([`crate::images::check`]). None writes nothing.
    pub fn write(workspace: &Path, images: &[NewImage]) -> Result<Self> {
        if images.is_empty() {
            return Ok(Self::default());
        }
        let told = crate::images::check(images)?;
        let temp = std::path::absolute(super::policy::temp_folder(workspace))
            .with_context(|| format!("finding the temp folder of {}", workspace.display()))?;
        let dir = temp.join(format!("images-{}", uuid::Uuid::new_v4().simple()));
        let mut written = Self {
            temp: (!temp.exists()).then(|| temp.clone()),
            dir: Some(dir.clone()),
            files: Vec::with_capacity(images.len()),
        };
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        for (at, (image, told)) in images.iter().zip(told).enumerate() {
            let kind = Kind::of(&image.data).context("an image that was checked has a kind")?;
            let path = dir.join(format!("image-{}.{}", at + 1, kind.extension()));
            crate::store::write_atomic_private(&path, &image.data)
                .with_context(|| format!("writing {} for the model", told.name))?;
            written.files.push(ImageFile { path, image: told });
        }
        Ok(written)
    }

    pub fn files(&self) -> &[ImageFile] {
        &self.files
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
}

impl Drop for ImageFiles {
    fn drop(&mut self) {
        if let Some(folder) = self.temp.as_ref().or(self.dir.as_ref()) {
            let _ = std::fs::remove_dir_all(folder);
        }
    }
}

/// What a model told of `files` by their paths reads at the end of its prompt (Claude's: it
/// reads each with its Read tool, which shows it the image). Empty for none.
pub fn prompt_note(files: &[ImageFile]) -> String {
    if files.is_empty() {
        return String::new();
    }
    let mut note = String::from(
        "\n\n## Images sent with this message\n\nRead each of these images with your Read \
         tool to see it:\n",
    );
    for file in files {
        note += &format!(
            "- {} ({}, {})\n",
            file.path.display(),
            file.image.name,
            file.image.media_type
        );
    }
    note
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::images::tests::png;
    use crate::models::ModelChoice;

    /// Images as a message carried them: a PNG and a GIF, named as a sender might.
    pub(crate) fn sent() -> Vec<NewImage> {
        vec![
            NewImage::new("..\\..\\outside/../evil.png", png(64)),
            NewImage::new("diagram.gif", b"GIF89a-diagram".to_vec()),
        ]
    }

    /// A peer writes a task's images to the task's temp folder, owner-only, under names of
    /// its own; they go when the run does, with the temp folder if writing them made it, and
    /// only their own folder if it was there before. Images past the limits write nothing.
    #[test]
    fn a_tasks_images_are_written_to_its_temp_folder_under_names_of_its_own_and_go_with_its_run() {
        let workspace = tempfile::tempdir().unwrap();
        let temp = workspace.path().join(super::super::policy::TEMP_DIR);
        let written = ImageFiles::write(workspace.path(), &sent()).unwrap();
        let files = written.files();
        assert_eq!(files.len(), 2);
        let dir = files[0].path.parent().unwrap().to_owned();
        assert_eq!(dir.parent().unwrap(), std::path::absolute(&temp).unwrap());
        assert!(files[0].path.is_absolute());
        let names: Vec<&str> = files
            .iter()
            .map(|f| f.path.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(names, ["image-1.png", "image-2.gif"]);
        assert_eq!(std::fs::read(&files[0].path).unwrap(), png(64));
        assert_eq!(files[1].image.media_type, "image/gif");
        assert_eq!(files[0].image.name, "evil.png");
        assert!(!workspace.path().join("evil.png").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&files[0].path)
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let note = prompt_note(files);
        assert!(note.contains(&format!(
            "- {} (evil.png, image/png)",
            files[0].path.display()
        )));
        drop(written);
        assert!(
            !temp.exists(),
            "writing them made the temp folder: it goes too"
        );

        // A temp folder that was there keeps what else is in it.
        std::fs::create_dir_all(&temp).unwrap();
        std::fs::write(temp.join("build.log"), "kept").unwrap();
        let written = ImageFiles::write(workspace.path(), &sent()).unwrap();
        let dir = written.files()[0].path.parent().unwrap().to_owned();
        drop(written);
        assert!(!dir.exists() && temp.join("build.log").exists());

        // Past the limits, or none: nothing is written.
        let other = tempfile::tempdir().unwrap();
        let six = vec![NewImage::new("x.png", png(8)); crate::images::MAX_IMAGES + 1];
        let refused = ImageFiles::write(other.path(), &six).unwrap_err();
        assert!(
            refused.to_string().contains(crate::images::LIMITS),
            "{refused}"
        );
        let pdf = [NewImage::new("pic.png", b"%PDF-1.7".to_vec())];
        assert!(ImageFiles::write(other.path(), &pdf).is_err());
        assert!(ImageFiles::write(other.path(), &[]).unwrap().is_empty());
        assert_eq!(prompt_note(&[]), "");
        assert!(std::fs::read_dir(other.path()).unwrap().next().is_none());
    }

    /// Claude's and Codex's models take images; a Copilot model only when Copilot lists it
    /// with vision, never its unnamed default. A peer takes them only if it says it does (an
    /// older one doesn't) and its model does, its default when the task names none. Only a
    /// task a model runs carries images, within the limits.
    #[test]
    fn which_providers_models_and_peers_take_images() {
        let listed = |id: &str, vision| Offered {
            id: id.into(),
            vision,
            ..Offered::default()
        };
        let offered = [
            listed("sees", Some(true)),
            listed("blind", Some(false)),
            listed("unsaid", None),
        ];
        for provider in [Provider::Claude, Provider::Codex] {
            takes(provider, None, &[]).unwrap();
            takes(provider, Some("any-model"), &[]).unwrap();
        }
        let copilot = |model| {
            takes(Provider::Copilot, model, &offered)
                .map_err(|e| e.to_string())
                .err()
        };
        assert_eq!(copilot(Some("SEES")), None);
        assert_eq!(
            copilot(Some("blind")).as_deref(),
            Some("blind doesn't take images")
        );
        assert_eq!(
            copilot(Some("unsaid")).as_deref(),
            Some("unsaid isn't known to take images: Copilot doesn't list it so")
        );
        assert!(copilot(Some("unlisted")).is_some());
        assert!(copilot(None).unwrap().contains("default model"));

        let offers = Offers::from([(Provider::Copilot, offered.to_vec())]);
        let mut models = Models::new();
        let peer = |says, models: &Models, provider, model| {
            peer_takes("w1", says, models, &offers, provider, model)
                .map_err(|e| format!("{e:#}"))
                .err()
        };
        assert_eq!(
            peer(false, &models, Provider::Claude, None).as_deref(),
            Some("w1 can't take images: update it to a newer Proofkin")
        );
        assert_eq!(peer(true, &models, Provider::Claude, None), None);
        assert_eq!(peer(true, &models, Provider::Copilot, Some("sees")), None);
        assert_eq!(
            peer(true, &models, Provider::Copilot, Some("blind")).as_deref(),
            Some("w1 can't take images: blind doesn't take images")
        );
        assert!(peer(true, &models, Provider::Copilot, None).is_some());
        models.insert(
            Provider::Copilot,
            ModelChoice {
                default: Some("sees".into()),
                ..ModelChoice::default()
            },
        );
        assert_eq!(peer(true, &models, Provider::Copilot, None), None);

        let mut task = LlmTask::new(Provider::Claude, "look");
        assert!(check_task(&task).unwrap().is_empty());
        task.images = sent();
        assert_eq!(check_task(&task).unwrap().len(), 2);
        task.images
            .push(NewImage::new("notes.txt", b"plain text".to_vec()));
        assert!(
            check_task(&task)
                .unwrap_err()
                .to_string()
                .contains("notes.txt")
        );
        task.images.truncate(2);
        let mut team = task.clone();
        team.team = Some(crate::team::TeamRequest {
            levels: 1,
            chain: Vec::new(),
            brief: "look".into(),
        });
        assert_eq!(
            check_task(&team).unwrap_err().to_string(),
            "images go only with a turn or task a model runs"
        );
    }
}
