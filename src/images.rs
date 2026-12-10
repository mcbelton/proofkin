//! Images sent with a message (#1401). A message in any box of the web UI (Chat, Run task,
//! Plan, Develop, From an idea, the stand-in's Try it), a task, a plan step and an idea's
//! problem may each carry up to [`MAX_IMAGES`] images: PNG, JPEG, GIF or WebP, known by their
//! content rather than their name or stated type, of at most [`MAX_IMAGE_BYTES`] each (see
//! [`check`]).
//!
//! A message's images are kept in the profile beside the message, as private as it is
//! (owner-only), in an [`ImageStore`] of the store that keeps the message:
//! - the web UI's tasks, plans and plan steps (Chat, Run task, Plan), by task or plan id:
//!   [`crate::profile::Profile::task_images`];
//! - a lead session's messages (Develop), one store per session:
//!   [`crate::develop::Sessions::images`];
//! - the flows from an idea, by flow id: [`crate::idea::Ideas::images`].
//!
//! The stand-in's Try it keeps nothing of what it is asked, so it keeps no image either.
//!
//! Only an [`ImageRef`] leaves a store: an image's name, type, size and SHA-256, never its
//! content. It is what the audit log records of a message's images (see
//! [`crate::audit::AuditEntry::images`]), and all of them that may be posted to the tracker,
//! logged, saved as knowledge or passed to other steps; the content is read back only with
//! [`ImageStore::read`], and goes only to the peer that runs the turn or task the message asks
//! for (see [`crate::llm::images`]). A store that removes a message removes its images with
//! it, so none outlives its message.
//!
//! The documents, knowledge topics and links attached to a message (#1840) are kept the same
//! way, beside its images: their text as a model gets it ([`ImageStore::save_with`],
//! [`ImageStore::attached`]), removed with the message (see [`crate::attachments`]).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::attachments::AttachedText;
use crate::evidence::sha256_hex;
use crate::store::write_atomic_private;

/// The largest image a message may carry, in bytes (5 MB).
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;
/// The most images a message may carry.
pub const MAX_IMAGES: usize = 5;
/// The limits in words, as a refusal states them.
pub const LIMITS: &str =
    "a message may carry PNG, JPEG, GIF or WebP images only, at most 5 MB each and 5 per message";
/// The largest request the web UI takes with a message and its images: a full message's
/// images ([`MAX_IMAGES`] of [`MAX_IMAGE_BYTES`]) in base64, and 2 MB for the rest.
pub const MAX_MESSAGE_REQUEST: usize =
    MAX_IMAGES * 4 * MAX_IMAGE_BYTES.div_ceil(3) + 2 * 1024 * 1024;
/// The longest name an image keeps, in characters.
const MAX_NAME_CHARS: usize = 100;
/// The longest message key an [`ImageStore`] takes.
const MAX_KEY_CHARS: usize = 128;
/// The file that lists a message's images, beside them.
const INDEX: &str = "images.json";
/// The file that keeps the text of a message's attachments, beside its images.
const ATTACHED: &str = "attachments.json";

/// The kinds of image a message may carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Png,
    Jpeg,
    Gif,
    Webp,
}

impl Kind {
    /// The kind of image `data` is, by its first bytes; none when it is none of them.
    pub fn of(data: &[u8]) -> Option<Self> {
        if data.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Self::Png)
        } else if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
            Some(Self::Jpeg)
        } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
            Some(Self::Gif)
        } else if data.len() >= 12 && data.starts_with(b"RIFF") && &data[8..12] == b"WEBP" {
            Some(Self::Webp)
        } else {
            None
        }
    }

    pub fn media_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
        }
    }

    /// The file name ending of an image of this kind (`png`, `jpg`, `gif`, `webp`).
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Gif => "gif",
            Self::Webp => "webp",
        }
    }
}

/// An image as it was sent with a message: the name it was given and its content. A turn or
/// task carries its images so to the peer that runs it (see [`crate::llm::images`]), the
/// content in base64: `{"name": "shot.png", "data": "iVBORw0..."}`.
#[derive(Clone, PartialEq, Eq)]
pub struct NewImage {
    pub name: String,
    pub data: Vec<u8>,
}

impl NewImage {
    pub fn new(name: impl Into<String>, data: impl Into<Vec<u8>>) -> Self {
        Self {
            name: name.into(),
            data: data.into(),
        }
    }
}

// Never the content, should one be printed.
impl std::fmt::Debug for NewImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewImage")
            .field("name", &self.name)
            .field("size", &self.data.len())
            .finish()
    }
}

impl Serialize for NewImage {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            name: &'a str,
            data: String,
        }
        Wire {
            name: &self.name,
            data: data_encoding::BASE64.encode(&self.data),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for NewImage {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Wire {
            #[serde(default)]
            name: String,
            data: String,
        }
        let wire = Wire::deserialize(deserializer)?;
        let data = data_encoding::BASE64
            .decode(wire.data.as_bytes())
            .map_err(|_| serde::de::Error::custom("an image's data isn't base64"))?;
        Ok(Self {
            name: wire.name,
            data,
        })
    }
}

/// What is told of an image kept with a message: its name, type, size and SHA-256, never its
/// content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageRef {
    pub name: String,
    /// `image/png`, `image/jpeg`, `image/gif` or `image/webp`, as its content says.
    pub media_type: String,
    /// In bytes.
    pub size: u64,
    /// Of its content, in lowercase hex.
    pub sha256: String,
}

impl ImageRef {
    /// In words: "diagram.png (2048 bytes, sha256 …)".
    pub fn describe(&self) -> String {
        format!(
            "{} ({} bytes, sha256 {})",
            self.name, self.size, self.sha256
        )
    }
}

/// An image kept with a message as the web UI shows it: what is told of it, and the link
/// that serves it to the profile's own web UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShownImage {
    #[serde(flatten)]
    pub image: ImageRef,
    pub url: String,
}

/// `images`, kept with a message, as the web UI shows them: each linked as `{base}/{n}`, from
/// 0 in the order they were sent.
pub fn shown(images: &[ImageRef], base: &str) -> Vec<ShownImage> {
    images
        .iter()
        .enumerate()
        .map(|(at, image)| ShownImage {
            image: image.clone(),
            url: format!("{base}/{at}"),
        })
        .collect()
}

/// `images`, which keep to the limits, under the names `told` gives them (see [`check`]): as
/// they go to the runner, never with a path the sender's name had.
pub fn as_told(images: &[NewImage], told: &[ImageRef]) -> Vec<NewImage> {
    images
        .iter()
        .zip(told)
        .map(|(image, told)| NewImage::new(told.name.clone(), image.data.clone()))
        .collect()
}

/// `images` described one after another (see [`ImageRef::describe`]).
pub fn describe(images: &[ImageRef]) -> String {
    images
        .iter()
        .map(ImageRef::describe)
        .collect::<Vec<_>>()
        .join(", ")
}

/// What is told of `images`, refused unless they keep to the limits (see [`LIMITS`]): at most
/// [`MAX_IMAGES`], each a PNG, JPEG, GIF or WebP image by its content, of at most
/// [`MAX_IMAGE_BYTES`]. Each keeps the last part of its name, without control characters, cut
/// to 100 characters; an image without one is named for its place and kind (`image-2.png`).
pub fn check(images: &[NewImage]) -> Result<Vec<ImageRef>> {
    if images.len() > MAX_IMAGES {
        bail!("this message has {} images: {LIMITS}", images.len());
    }
    let mut refs = Vec::with_capacity(images.len());
    for (at, image) in images.iter().enumerate() {
        let name = clean_name(&image.name);
        let shown = if name.is_empty() {
            format!("image {}", at + 1)
        } else {
            name.clone()
        };
        if image.data.len() > MAX_IMAGE_BYTES {
            bail!("{shown} is larger than 5 MB: {LIMITS}");
        }
        let Some(kind) = Kind::of(&image.data) else {
            bail!("{shown} isn't a PNG, JPEG, GIF or WebP image: {LIMITS}");
        };
        refs.push(ImageRef {
            name: if name.is_empty() {
                format!("image-{}.{}", at + 1, kind.extension())
            } else {
                name
            },
            media_type: kind.media_type().to_owned(),
            size: image.data.len() as u64,
            sha256: sha256_hex(&image.data),
        });
    }
    Ok(refs)
}

/// What is told of `images` whether or not they keep to the limits, for records of what a
/// message carried such as the audit log: as [`check`] tells it when they do, else each by
/// its name, size and SHA-256, with the type its content has (`unknown` if none of them).
pub fn told(images: &[NewImage]) -> Vec<ImageRef> {
    if let Ok(refs) = check(images) {
        return refs;
    }
    images
        .iter()
        .enumerate()
        .map(|(at, image)| {
            let name = clean_name(&image.name);
            ImageRef {
                name: if name.is_empty() {
                    format!("image-{}", at + 1)
                } else {
                    name
                },
                media_type: Kind::of(&image.data)
                    .map_or("unknown", Kind::media_type)
                    .to_owned(),
                size: image.data.len() as u64,
                sha256: sha256_hex(&image.data),
            }
        })
        .collect()
}

/// The last part of `name` (a path's file name), without control characters, trimmed and
/// cut to [`MAX_NAME_CHARS`]. Documents attached to a message keep their names so too
/// ([`crate::attachments`]).
pub(crate) fn clean_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = last.chars().filter(|c| !c.is_control()).collect();
    clean.trim().chars().take(MAX_NAME_CHARS).collect()
}

/// The images of a store's messages, owner-only: a folder per message, named by its key, with
/// its images and their [`ImageRef`]s, and the text of its attachments.
#[derive(Debug, Clone)]
pub struct ImageStore {
    dir: PathBuf,
}

impl ImageStore {
    /// The images kept in `dir`, beside the messages they were sent with.
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Keeps `images` with message `message`, in place of any it had, once they keep to the
    /// limits (see [`check`]); none removes those it had. What is told of them. It keeps no
    /// attachments: those it had go too (see [`ImageStore::save_with`]).
    pub fn save(&self, message: &str, images: &[NewImage]) -> Result<Vec<ImageRef>> {
        self.save_with(message, images, &[])
    }

    /// [`ImageStore::save`], keeping the text of the documents, topics and links attached to the
    /// message beside its images (see [`crate::attachments`]), in place of any it had. What is
    /// told of its images.
    pub fn save_with(
        &self,
        message: &str,
        images: &[NewImage],
        attached: &[AttachedText],
    ) -> Result<Vec<ImageRef>> {
        let refs = check(images)?;
        let dir = self.message_dir(message)?;
        self.remove(message)?;
        if refs.is_empty() && attached.is_empty() {
            return Ok(refs);
        }
        let saved = (|| -> Result<()> {
            private_dir(&self.dir)?;
            private_dir(&dir)?;
            if !attached.is_empty() {
                write_atomic_private(&dir.join(ATTACHED), &serde_json::to_vec_pretty(attached)?)?;
            }
            for (at, image) in images.iter().enumerate() {
                write_atomic_private(&dir.join(image_file(at)), &image.data)?;
            }
            // Listed last: a message's images are there once they all are.
            write_atomic_private(&dir.join(INDEX), &serde_json::to_vec_pretty(&refs)?)
        })();
        if let Err(e) = saved {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(e.context(format!("keeping the images of message {message}")));
        }
        Ok(refs)
    }

    /// The text of the documents, topics and links attached to message `message`, in the order
    /// they were sent; none when it has none.
    pub fn attached(&self, message: &str) -> Result<Vec<AttachedText>> {
        let path = self.message_dir(message)?.join(ATTACHED);
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| format!("parsing {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// What is told of message `message`'s images, in the order they were sent; none when it
    /// has none.
    pub fn list(&self, message: &str) -> Result<Vec<ImageRef>> {
        let path = self.message_dir(message)?.join(INDEX);
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| format!("parsing {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// Image `at` (from 0) of message `message`, with its content; none when it has no such
    /// image. Refused when its content isn't what was sent any more.
    pub fn read(&self, message: &str, at: usize) -> Result<Option<(ImageRef, Vec<u8>)>> {
        let Some(image) = self.list(message)?.into_iter().nth(at) else {
            return Ok(None);
        };
        let path = self.message_dir(message)?.join(image_file(at));
        let data = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        if data.len() as u64 != image.size || sha256_hex(&data) != image.sha256 {
            bail!("{} changed since it was sent", image.name);
        }
        Ok(Some((image, data)))
    }

    /// Removes message `message`'s images; whether it had any.
    pub fn remove(&self, message: &str) -> Result<bool> {
        remove_dir(&self.message_dir(message)?)
    }

    /// Removes the images of every message in the store, and the store's folder; whether
    /// there was one.
    pub fn remove_all(&self) -> Result<bool> {
        remove_dir(&self.dir)
    }

    /// The keys of the messages with images here, sorted.
    pub fn messages(&self) -> Result<Vec<String>> {
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", self.dir.display())),
        };
        let mut keys = Vec::new();
        for entry in entries {
            let entry = entry.with_context(|| format!("reading {}", self.dir.display()))?;
            if entry.file_type()?.is_dir()
                && let Some(key) = entry.file_name().to_str()
                && is_key(key)
            {
                keys.push(key.to_owned());
            }
        }
        keys.sort();
        Ok(keys)
    }

    /// Removes the images of the messages `keep` doesn't keep (by key): those of messages
    /// their store let go. How many messages' images went.
    pub fn retain(&self, keep: impl Fn(&str) -> bool) -> Result<usize> {
        let mut removed = 0;
        for key in self.messages()? {
            if !keep(&key) && self.remove(&key)? {
                removed += 1;
            }
        }
        Ok(removed)
    }

    fn message_dir(&self, message: &str) -> Result<PathBuf> {
        if !is_key(message) {
            bail!("there is no message {message:?}");
        }
        Ok(self.dir.join(message))
    }
}

/// Whether `key` can name a message in an [`ImageStore`]: letters, digits, `-`, `_` and `.`,
/// not starting with a dot, at most [`MAX_KEY_CHARS`].
fn is_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_KEY_CHARS
        && !key.starts_with('.')
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn image_file(at: usize) -> String {
    format!("image-{}", at + 1)
}

/// Makes folder `dir`, owner-only (0700 on Unix).
fn private_dir(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("making {} owner-only", dir.display()))?;
    }
    Ok(())
}

fn remove_dir(dir: &Path) -> Result<bool> {
    match std::fs::remove_dir_all(dir) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e).with_context(|| format!("removing {}", dir.display())),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A PNG's first bytes, then `size` bytes in all.
    pub(crate) fn png(size: usize) -> Vec<u8> {
        let mut data = b"\x89PNG\r\n\x1a\n".to_vec();
        data.resize(size.max(data.len()), 7);
        data
    }

    /// Only PNG, JPEG, GIF and WebP images are taken, known by their content whatever their
    /// name says, of at most 5 MB each and 5 per message; anything else is refused with the
    /// limits.
    #[test]
    fn images_keep_to_their_kinds_size_and_number() {
        let mut webp = b"RIFF\x10\0\0\0WEBPVP8 ".to_vec();
        webp.extend([1; 8]);
        let images = [
            NewImage::new("C:\\Users\\ada\\shot.png", png(64)),
            NewImage::new("photo.txt", b"\xFF\xD8\xFF\xE0rest".to_vec()),
            NewImage::new("", b"GIF89a....".to_vec()),
            NewImage::new("../../a\u{7}.webp", webp.clone()),
            NewImage::new("largest.png", png(MAX_IMAGE_BYTES)),
        ];
        let refs = check(&images).unwrap();
        let told: Vec<(&str, &str, u64)> = refs
            .iter()
            .map(|r| (r.name.as_str(), r.media_type.as_str(), r.size))
            .collect();
        assert_eq!(
            told,
            [
                ("shot.png", "image/png", 64),
                ("photo.txt", "image/jpeg", 8),
                ("image-3.gif", "image/gif", 10),
                ("a.webp", "image/webp", webp.len() as u64),
                ("largest.png", "image/png", MAX_IMAGE_BYTES as u64),
            ]
        );
        assert_eq!(refs[0].sha256, sha256_hex(&png(64)));
        assert_eq!(refs[0].sha256.len(), 64);

        let refused = |images: &[NewImage]| check(images).unwrap_err().to_string();
        assert_eq!(
            refused(&[NewImage::new("big.png", png(MAX_IMAGE_BYTES + 1))]),
            format!("big.png is larger than 5 MB: {LIMITS}")
        );
        // Named and stated as an image, but a PDF; a BMP; nothing; a RIFF that isn't WebP.
        for data in [
            b"%PDF-1.7".to_vec(),
            b"BM\0\0".to_vec(),
            Vec::new(),
            b"RIFF\0\0\0\0WAVE".to_vec(),
        ] {
            assert_eq!(
                refused(&[NewImage::new("pic.png", data)]),
                format!("pic.png isn't a PNG, JPEG, GIF or WebP image: {LIMITS}")
            );
        }
        let six = vec![NewImage::new("x.png", png(16)); MAX_IMAGES + 1];
        assert_eq!(
            refused(&six),
            format!("this message has 6 images: {LIMITS}")
        );
        assert!(LIMITS.contains("PNG, JPEG, GIF or WebP") && LIMITS.contains("5 MB each"));
        assert!(LIMITS.contains("5 per message"));
        // A refused message keeps none of its images.
        let dir = tempfile::tempdir().unwrap();
        let store = ImageStore::new(dir.path().join("images"));
        assert!(store.save("1", &six).is_err());
        assert!(store.messages().unwrap().is_empty());
    }

    /// A message's images are kept owner-only, read back as they were sent, and removed with
    /// it; only messages' keys name their folders.
    #[test]
    fn a_store_keeps_a_messages_images_privately_until_it_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let store = ImageStore::new(dir.path().join("images"));
        let gif = b"GIF87a-content".to_vec();
        let refs = store
            .save(
                "7",
                &[
                    NewImage::new("a.png", png(32)),
                    NewImage::new("b.gif", gif.clone()),
                ],
            )
            .unwrap();
        assert_eq!(store.list("7").unwrap(), refs);
        assert_eq!(store.read("7", 1).unwrap(), Some((refs[1].clone(), gif)));
        assert_eq!(store.read("7", 2).unwrap(), None);
        assert_eq!(store.list("8").unwrap(), []);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(store.dir()), 0o700);
            assert_eq!(mode(&store.dir().join("7")), 0o700);
            assert_eq!(mode(&store.dir().join("7").join("image-1")), 0o600);
        }
        // Content changed on the disk isn't passed off as what was sent.
        std::fs::write(store.dir().join("7").join("image-1"), png(33)).unwrap();
        let error = store.read("7", 0).unwrap_err().to_string();
        assert_eq!(error, "a.png changed since it was sent");

        for key in ["", ".", "..", "../x", "a/b", ".hidden", &"k".repeat(129)] {
            assert!(store.save(key, &[]).is_err(), "{key:?}");
            assert!(store.remove(key).is_err(), "{key:?}");
        }
        store.save("9", &[NewImage::new("c.png", png(8))]).unwrap();
        assert_eq!(store.messages().unwrap(), ["7", "9"]);
        // Saving none removes those a message had.
        store.save("9", &[]).unwrap();
        assert_eq!(store.messages().unwrap(), ["7"]);
        assert!(store.remove("7").unwrap());
        assert!(!store.remove("7").unwrap());
        assert!(store.messages().unwrap().is_empty());
    }

    /// Retention: the images of every message its store let go are removed, the others kept.
    #[test]
    fn retain_removes_the_images_of_messages_let_go() {
        let dir = tempfile::tempdir().unwrap();
        let store = ImageStore::new(dir.path().join("images"));
        for key in ["1", "2", "3"] {
            store.save(key, &[NewImage::new("x.png", png(8))]).unwrap();
        }
        assert_eq!(store.retain(|key| key == "2").unwrap(), 2);
        assert_eq!(store.messages().unwrap(), ["2"]);
        assert!(store.remove_all().unwrap());
        assert!(!store.dir().exists());
        assert_eq!(store.retain(|_| false).unwrap(), 0);
    }

    /// #1840: the text of a message's documents, topics and links is kept owner-only beside its
    /// images, with or without them, read back as it was attached, and removed with the
    /// message, whether it is removed, let go or saved again without them.
    #[test]
    fn removing_a_message_removes_its_documents_with_its_images() {
        use crate::attachments::{AttachedText, Source};
        let dir = tempfile::tempdir().unwrap();
        let store = ImageStore::new(dir.path().join("images"));
        let spec = AttachedText::new(Source::Document, "spec.md", "Albums hold 500 photos.");
        let topic = AttachedText::new(Source::Topic, "deploys", "Use the blue slot.")
            .with_labels(vec!["General".to_owned()]);
        let both = [spec.clone(), topic];
        store
            .save_with("3", &[NewImage::new("a.png", png(16))], &both)
            .unwrap();
        store
            .save_with("4", &[], std::slice::from_ref(&spec))
            .unwrap();
        store
            .save_with("5", &[], std::slice::from_ref(&spec))
            .unwrap();
        assert_eq!(store.attached("3").unwrap(), both);
        assert_eq!(store.list("3").unwrap().len(), 1);
        assert_eq!(store.attached("4").unwrap(), std::slice::from_ref(&spec));
        assert!(store.list("4").unwrap().is_empty());
        assert_eq!(store.attached("6").unwrap(), []);
        assert_eq!(store.messages().unwrap(), ["3", "4", "5"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let kept = store.dir().join("4").join(ATTACHED);
            let mode = std::fs::metadata(kept).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        assert!(store.remove("3").unwrap());
        assert_eq!(store.attached("3").unwrap(), []);
        assert!(store.list("3").unwrap().is_empty());
        // Saved again without them, or let go, a message keeps none of them.
        store.save("4", &[]).unwrap();
        assert_eq!(store.attached("4").unwrap(), []);
        assert_eq!(store.retain(|_| false).unwrap(), 1);
        assert_eq!(store.attached("5").unwrap(), []);
        assert!(store.messages().unwrap().is_empty());
    }
}
