//! What the owner keeps in a folder of the profile, one owner-only JSON file each unless its kind
//! keeps it otherwise (see [`Shelved::load`]: a chat conversation is a folder, see
//! [`crate::chats`]), written atomically under the folder's lock: lead sessions (see
//! [`crate::develop`]) and chat conversations. At most [`Kind::most_at_hand`] are at hand; starting
//! one past that archives the one least recently active that isn't pinned, busy or held (into
//! `archive`, at most [`Kind::most_archived`]), so none is dropped. A deleted one waits in
//! `deleted` for [`Kind::undo_ms`], in case the owner undoes it; then it is removed, with the
//! images sent with its messages (see [`Shelves::images`]), by the next change or
//! [`Shelves::purge_deleted`]. One that is full goes on in another (see
//! [`Shelves::update_or_continue`]).

use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::store::{FileLock, write_atomic_private};

/// Something kept on the shelves: its id, whether the owner pinned it, when it was archived
/// or deleted, and when it last changed and was last active.
pub trait Shelved: Serialize + DeserializeOwned {
    fn id(&self) -> &str;
    fn pinned(&self) -> bool;
    fn set_pinned(&mut self, pinned: bool);
    fn archived_ms(&self) -> Option<u64>;
    fn set_archived_ms(&mut self, at: Option<u64>);
    fn deleted_ms(&self) -> Option<u64>;
    fn set_deleted_ms(&mut self, at: Option<u64>);
    /// When it last changed: lists show the latest changed first.
    fn updated_ms(&self) -> u64;
    /// When its last message was written (when it started, before any): the least recently
    /// active one is archived to make room.
    fn last_activity_ms(&self) -> u64;
    /// Why it can't be archived now, besides being busy; none when it can.
    fn held(&self) -> Option<&'static str> {
        None
    }
    /// The owner brought it back at `now_ms`: restored it from the archive, or undid its
    /// deletion.
    fn restored(&mut self, _now_ms: u64) {}
    /// The one it goes on in, once full (see [`Shelves::update_or_continue`]).
    fn continued_in(&self) -> Option<&str> {
        None
    }
    /// It goes on in `next`, the one started when it was full.
    fn continue_in(&mut self, _next: &str) {}

    /// Reads the one with id `id` from folder `shelf` (a shelf's); none when it isn't there.
    /// Each is one owner-only JSON file, `<id>.json`, unless its kind keeps it otherwise.
    fn load(shelf: &Path, id: &str) -> Result<Option<Self>> {
        read_json(&json_path(shelf, id))
    }
    /// Writes it in folder `shelf`, owner-only.
    fn save(&mut self, shelf: &Path) -> Result<()> {
        write_atomic_private(
            &json_path(shelf, self.id()),
            &serde_json::to_vec_pretty(self)?,
        )
    }
    /// Moves it from folder `from` to folder `to`, as it is: written there first, so a failure
    /// loses nothing.
    fn shelve(&mut self, from: &Path, to: &Path) -> Result<()> {
        self.save(to)?;
        remove_file(&json_path(from, self.id()))?;
        Ok(())
    }
    /// Removes the one with id `id` from folder `shelf`. Whether there was one.
    fn unkeep(shelf: &Path, id: &str) -> Result<bool> {
        remove_file(&json_path(shelf, id))
    }
    /// Whether the one with id `id` is in folder `shelf`.
    fn is_kept(shelf: &Path, id: &str) -> bool {
        json_path(shelf, id).exists()
    }
    /// The ids of those in folder `shelf`.
    fn kept_ids(shelf: &Path) -> Result<Vec<String>> {
        let entries = match std::fs::read_dir(shelf) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", shelf.display())),
        };
        let mut ids = Vec::new();
        for entry in entries {
            let name = entry?.file_name();
            if let Some(id) = name.to_str().and_then(|n| n.strip_suffix(".json"))
                && is_id(id)
            {
                ids.push(id.to_owned());
            }
        }
        Ok(ids)
    }
}

/// The file the one with id `id` is kept in, in folder `shelf`, as one JSON file.
fn json_path(shelf: &Path, id: &str) -> PathBuf {
    shelf.join(format!("{id}.json"))
}

/// Reads the JSON file at `path`; none when there is none.
fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .with_context(|| format!("parsing {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// Removes the file at `path`. Whether there was one.
fn remove_file(path: &Path) -> Result<bool> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e).with_context(|| format!("deleting {}", path.display())),
    }
}

/// The most of those gone on in, one after another, that a change follows (see
/// [`Shelves::update_or_continue`]).
const MOST_GONE_ON: usize = 100;

/// What a kind of kept thing is called, and how many of it are kept.
#[derive(Debug)]
pub struct Kind {
    /// The name of the folder's lock.
    pub lock: &'static str,
    /// One of them, as messages name it: "session".
    pub one: &'static str,
    /// Them, as messages name them: "lead sessions".
    pub many: &'static str,
    /// What keeps one at hand when room is made: "pinned, answering or waiting for your
    /// approval".
    pub kept_at_hand: &'static str,
    /// Why a busy one isn't archived.
    pub busy: &'static str,
    pub most_at_hand: usize,
    pub most_archived: usize,
    /// How long a deleted one can be brought back.
    pub undo_ms: u64,
}

/// What the shelves did on their own, as they tell their listener (see [`Shelves::telling`]);
/// what the owner asks for, the caller knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Moved {
    /// Archived to make room for another at hand.
    ArchivedForRoom,
    /// Removed for good, with its images, once its undo time ended.
    Purged,
}

/// How a kind of thing is kept: those past the most at hand are archived (`how`), and how
/// many are at hand and archived now; a deleted one can be brought back for `undo_ms`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Kept {
    pub how: &'static str,
    pub at_hand: usize,
    pub most_at_hand: usize,
    pub archived: usize,
    pub most_archived: usize,
    pub undo_ms: u64,
}

/// Where a file is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shelf {
    /// At hand: listed, and taking new messages.
    Hand,
    /// Archived to make room, or by the owner: read, found and renamed, until restored.
    Archive,
    /// Deleted, for [`Kind::undo_ms`].
    Deleted,
}

type Listener = Arc<dyn Fn(&str, Moved) + Send + Sync>;

/// The things of one kind a profile keeps, in their folder.
pub struct Shelves<T> {
    dir: PathBuf,
    kind: &'static Kind,
    told: Option<Listener>,
    items: PhantomData<fn() -> T>,
}

/// A new id: 16 lowercase hexadecimal digits.
pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..16].to_owned()
}

/// Whether `id` could be a kept thing's id (see [`new_id`]).
pub fn is_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl<T: Shelved> Shelves<T> {
    pub fn new(dir: PathBuf, kind: &'static Kind) -> Self {
        Self {
            dir,
            kind,
            told: None,
            items: PhantomData,
        }
    }

    /// The shelves, telling `told` what they move on their own (see [`Moved`]).
    pub fn telling(mut self, told: impl Fn(&str, Moved) + Send + Sync + 'static) -> Self {
        self.told = Some(Arc::new(told));
        self
    }

    fn tell(&self, id: &str, moved: Moved) {
        if let Some(told) = &self.told {
            told(id, moved);
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Takes the folder's lock, making the folder first, owner-only (0700 on Unix).
    pub fn lock(&self) -> Result<FileLock> {
        std::fs::create_dir_all(&self.dir)
            .with_context(|| format!("creating {}", self.dir.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700))
                .with_context(|| format!("making {} owner-only", self.dir.display()))?;
        }
        FileLock::acquire(&self.dir.join(self.kind.lock))
    }

    fn check_id(&self, id: &str) -> Result<()> {
        if !is_id(id) {
            bail!("there is no {} {id:?}", self.kind.one);
        }
        Ok(())
    }

    /// The images sent with `id`'s messages, beside it, owner-only like it: they go when it
    /// is purged (see [`Shelves::purge_deleted`] and [`crate::images`]).
    pub fn images(&self, id: &str) -> Result<crate::images::ImageStore> {
        self.check_id(id)?;
        Ok(crate::images::ImageStore::new(
            self.dir.join("images").join(id),
        ))
    }

    fn shelf_dir(&self, shelf: Shelf) -> PathBuf {
        match shelf {
            Shelf::Hand => self.dir.clone(),
            Shelf::Archive => self.dir.join("archive"),
            Shelf::Deleted => self.dir.join("deleted"),
        }
    }

    /// `id`, from `shelf`; none when it isn't there.
    fn load(&self, shelf: Shelf, id: &str) -> Result<Option<T>> {
        self.check_id(id)?;
        T::load(&self.shelf_dir(shelf), id)
    }

    fn write_in(&self, shelf: Shelf, item: &mut T) -> Result<()> {
        self.check_id(item.id())?;
        let dir = self.shelf_dir(shelf);
        if shelf != Shelf::Hand {
            std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        item.save(&dir)
    }

    /// Removes `id` from `shelf`. Whether it was there.
    fn remove(&self, shelf: Shelf, id: &str) -> Result<bool> {
        self.check_id(id)?;
        T::unkeep(&self.shelf_dir(shelf), id)
    }

    /// Moves `item` from shelf `from` to shelf `to`: a failure loses nothing.
    fn shelve(&self, from: Shelf, to: Shelf, item: &mut T) -> Result<()> {
        self.check_id(item.id())?;
        let dir = self.shelf_dir(to);
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        item.shelve(&self.shelf_dir(from), &dir)
    }

    /// The ids of those at hand.
    pub fn ids(&self) -> Result<Vec<String>> {
        self.ids_in(Shelf::Hand)
    }

    /// The ids of those on `shelf`.
    fn ids_in(&self, shelf: Shelf) -> Result<Vec<String>> {
        T::kept_ids(&self.shelf_dir(shelf))
    }

    /// Those at hand, the latest changed first. A file that can't be read is left out.
    pub fn list(&self) -> Result<Vec<T>> {
        self.read_all(Shelf::Hand)
    }

    /// The archived ones, the latest changed first.
    pub fn archived(&self) -> Result<Vec<T>> {
        self.read_all(Shelf::Archive)
    }

    fn read_all(&self, shelf: Shelf) -> Result<Vec<T>> {
        let mut items: Vec<T> = self
            .ids_in(shelf)?
            .iter()
            .filter_map(|id| self.load(shelf, id).ok().flatten())
            .collect();
        items.sort_by(|a, b| b.updated_ms().cmp(&a.updated_ms()).then(b.id().cmp(a.id())));
        Ok(items)
    }

    /// `id`, at hand or archived.
    pub fn get(&self, id: &str) -> Result<Option<T>> {
        match self.load(Shelf::Hand, id)? {
            Some(item) => Ok(Some(item)),
            None => self.load(Shelf::Archive, id),
        }
    }

    /// The folder of the shelf `id` is on, at hand or archived; none when it is on neither.
    pub fn shelf_of(&self, id: &str) -> Result<Option<PathBuf>> {
        self.check_id(id)?;
        Ok([Shelf::Hand, Shelf::Archive]
            .into_iter()
            .map(|shelf| self.shelf_dir(shelf))
            .find(|dir| T::is_kept(dir, id)))
    }

    /// Starts one, which `make` makes with its new id. When [`Kind::most_at_hand`] are at
    /// hand, the one least recently active that isn't pinned, `busy` or held is archived to
    /// make room; refused when none can be, or [`Kind::most_archived`] are archived already.
    /// Returns it, and the id of the one archived.
    pub fn start(
        &self,
        make: impl FnOnce(String) -> T,
        now_ms: u64,
        busy: impl Fn(&str) -> bool,
    ) -> Result<(T, Option<String>)> {
        let _lock = self.lock()?;
        self.purge(now_ms)?;
        let archived = self.make_room(&busy, now_ms)?;
        let mut item = make(self.unused_id()?);
        self.write_in(Shelf::Hand, &mut item)?;
        Ok((item, archived))
    }

    /// Under the lock: an id none of them has, on any shelf.
    fn unused_id(&self) -> Result<String> {
        loop {
            let id = new_id();
            if !self.exists(&id)? {
                return Ok(id);
            }
        }
    }

    /// Whether `id` is kept on any shelf.
    fn exists(&self, id: &str) -> Result<bool> {
        self.check_id(id)?;
        Ok([Shelf::Hand, Shelf::Archive, Shelf::Deleted]
            .into_iter()
            .any(|shelf| T::is_kept(&self.shelf_dir(shelf), id)))
    }

    /// Whether one could be started now, as [`Shelves::start`] would make room for it;
    /// refused, saying why, when it couldn't. Moves nothing.
    pub fn check_room(&self, busy: impl Fn(&str) -> bool) -> Result<()> {
        let _lock = self.lock()?;
        self.room(&busy).map(|_| ())
    }

    /// Under the lock: none when there is room at hand; else the one to archive to make it,
    /// refused when none can be.
    fn room(&self, busy: &dyn Fn(&str) -> bool) -> Result<Option<T>> {
        let ids = self.ids_in(Shelf::Hand)?;
        let kind = self.kind;
        if ids.len() < kind.most_at_hand {
            return Ok(None);
        }
        if self.ids_in(Shelf::Archive)?.len() >= kind.most_archived {
            bail!(
                "this agent keeps {} {} at hand and {} archived ones, the most it keeps: delete \
                 one to start another",
                kind.most_at_hand,
                kind.many,
                kind.most_archived,
            );
        }
        let oldest = ids
            .iter()
            .filter_map(|id| self.load(Shelf::Hand, id).ok().flatten())
            .filter(|item| !item.pinned() && item.held().is_none() && !busy(item.id()))
            .min_by(|a, b| (a.last_activity_ms(), a.id()).cmp(&(b.last_activity_ms(), b.id())));
        match oldest {
            Some(oldest) => Ok(Some(oldest)),
            None => bail!(
                "this agent keeps {} {} at hand, and none of them can be archived to make room: \
                 each is {}. Unpin, archive or delete one to start another",
                kind.most_at_hand,
                kind.many,
                kind.kept_at_hand,
            ),
        }
    }

    /// Under the lock: when [`Kind::most_at_hand`] are at hand, archives the one least
    /// recently active that isn't pinned, `busy` or held, and returns its id.
    fn make_room(&self, busy: &dyn Fn(&str) -> bool, now_ms: u64) -> Result<Option<String>> {
        let Some(mut oldest) = self.room(busy)? else {
            return Ok(None);
        };
        oldest.set_archived_ms(Some(now_ms));
        self.shelve(Shelf::Hand, Shelf::Archive, &mut oldest)?;
        self.tell(oldest.id(), Moved::ArchivedForRoom);
        Ok(Some(oldest.id().to_owned()))
    }

    /// Under the lock: forgets the deleted ones that can't be brought back any more, with
    /// their images, and returns when the first of those left can't be (none when none is
    /// left).
    fn purge(&self, now_ms: u64) -> Result<Option<u64>> {
        let mut next: Option<u64> = None;
        for id in self.ids_in(Shelf::Deleted)? {
            let deleted = self
                .load(Shelf::Deleted, &id)
                .ok()
                .flatten()
                .and_then(|s| s.deleted_ms());
            match deleted.map(|at| at.saturating_add(self.kind.undo_ms)) {
                Some(until) if until > now_ms => {
                    next = Some(next.map_or(until, |next| next.min(until)));
                }
                _ => {
                    // Its images first: should that fail, it is still there to purge.
                    self.images(&id)?.remove_all()?;
                    if self.remove(Shelf::Deleted, &id)? {
                        self.tell(&id, Moved::Purged);
                    }
                }
            }
        }
        Ok(next)
    }

    /// Forgets the deleted ones that can't be brought back any more as of `now_ms`, as
    /// starting, deleting and undeleting one do; returns when the first of those left can't
    /// be (none when none is left). With none ever deleted, it makes nothing on the disk.
    pub fn purge_deleted(&self, now_ms: u64) -> Result<Option<u64>> {
        if !self.shelf_dir(Shelf::Deleted).is_dir() {
            return Ok(None);
        }
        let _lock = self.lock()?;
        self.purge(now_ms)
    }

    /// Deletes `id` (at hand or archived) at `now_ms`: it can be brought back for
    /// [`Kind::undo_ms`] (see [`Shelves::undelete`]). Whether there was one.
    pub fn delete(&self, id: &str, now_ms: u64) -> Result<bool> {
        self.check_id(id)?;
        let _lock = self.lock()?;
        self.purge(now_ms)?;
        for shelf in [Shelf::Hand, Shelf::Archive] {
            if let Some(mut item) = self.load(shelf, id)? {
                item.set_deleted_ms(Some(now_ms));
                self.shelve(shelf, Shelf::Deleted, &mut item)?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Deletes, as [`Shelves::delete`] does, those at hand or archived that `due` holds for;
    /// returns their ids.
    pub fn delete_where(&self, now_ms: u64, due: impl Fn(&T) -> bool) -> Result<Vec<String>> {
        let _lock = self.lock()?;
        self.purge(now_ms)?;
        let mut deleted = Vec::new();
        for shelf in [Shelf::Hand, Shelf::Archive] {
            for mut item in self.read_all(shelf)? {
                if due(&item) {
                    item.set_deleted_ms(Some(now_ms));
                    self.shelve(shelf, Shelf::Deleted, &mut item)?;
                    deleted.push(item.id().to_owned());
                }
            }
        }
        Ok(deleted)
    }

    /// Brings `id` back where it was, if it was deleted less than [`Kind::undo_ms`] before
    /// `now_ms`; at hand, that may archive another (see [`Shelves::start`]). Returns it and
    /// the id of the one archived; none if it can't be brought back.
    pub fn undelete(
        &self,
        id: &str,
        now_ms: u64,
        busy: impl Fn(&str) -> bool,
    ) -> Result<Option<(T, Option<String>)>> {
        self.undelete_with(id, now_ms, busy, |_| Ok(()))
    }

    /// As [`Shelves::undelete`], changing it with `restore` under the lock before it is put
    /// back (refused, as `restore` is). `restore` may read the others (see
    /// [`Shelves::list`]), not change them.
    pub fn undelete_with(
        &self,
        id: &str,
        now_ms: u64,
        busy: impl Fn(&str) -> bool,
        restore: impl FnOnce(&mut T) -> Result<()>,
    ) -> Result<Option<(T, Option<String>)>> {
        self.check_id(id)?;
        let _lock = self.lock()?;
        self.purge(now_ms)?;
        let Some(mut item) = self.load(Shelf::Deleted, id)? else {
            return Ok(None);
        };
        item.set_deleted_ms(None);
        item.restored(now_ms);
        restore(&mut item)?;
        let (shelf, archived) = if item.archived_ms().is_some() {
            (Shelf::Archive, None)
        } else {
            (Shelf::Hand, self.make_room(&busy, now_ms)?)
        };
        self.shelve(Shelf::Deleted, shelf, &mut item)?;
        Ok(Some((item, archived)))
    }

    /// Archives `id` (refused while it is `busy` or held), or brings an archived one back at
    /// hand, which may archive another (see [`Shelves::start`]). Returns it and the id of the
    /// other one archived; none if there is no such one.
    pub fn set_archived(
        &self,
        id: &str,
        archived: bool,
        now_ms: u64,
        busy: impl Fn(&str) -> bool,
    ) -> Result<Option<(T, Option<String>)>> {
        self.check_id(id)?;
        let _lock = self.lock()?;
        let (from, to) = if archived {
            (Shelf::Hand, Shelf::Archive)
        } else {
            (Shelf::Archive, Shelf::Hand)
        };
        let Some(mut item) = self.load(from, id)? else {
            if self.load(to, id)?.is_some() {
                bail!(
                    "this {} {} archived",
                    self.kind.one,
                    if archived { "is" } else { "isn't" }
                );
            }
            return Ok(None);
        };
        let other = if archived {
            if busy(id) {
                bail!("{}", self.kind.busy);
            }
            if let Some(why) = item.held() {
                bail!("{why}");
            }
            item.set_archived_ms(Some(now_ms));
            item.set_pinned(false);
            None
        } else {
            item.set_archived_ms(None);
            item.restored(now_ms);
            self.make_room(&busy, now_ms)?
        };
        self.shelve(from, to, &mut item)?;
        Ok(Some((item, other)))
    }

    /// Pins `id`, so it is never archived to make room, or unpins it; refused when it is
    /// archived. None if there is no such one.
    pub fn pin(&self, id: &str, pinned: bool) -> Result<Option<T>> {
        let one = self.kind.one;
        let pinned = self.update_any(id, |item| {
            if item.archived_ms().is_some() {
                bail!("this {one} is archived: restore it to pin it");
            }
            item.set_pinned(pinned);
            Ok(())
        })?;
        Ok(pinned.map(|(item, ())| item))
    }

    /// How they are kept, as of `now_ms` (forgetting the deleted ones that can't be brought
    /// back any more).
    pub fn kept(&self, now_ms: u64) -> Result<Kept> {
        let _lock = self.lock()?;
        self.purge(now_ms)?;
        Ok(Kept {
            how: "archive",
            at_hand: self.ids_in(Shelf::Hand)?.len(),
            most_at_hand: self.kind.most_at_hand,
            archived: self.ids_in(Shelf::Archive)?.len(),
            most_archived: self.kind.most_archived,
            undo_ms: self.kind.undo_ms,
        })
    }

    /// Changes `id`, at hand, with `change` under the lock, and saves it unless `change`
    /// fails; none if there is no such one at hand.
    pub fn update<V>(
        &self,
        id: &str,
        change: impl FnOnce(&mut T) -> Result<V>,
    ) -> Result<Option<(T, V)>> {
        self.check_id(id)?;
        let _lock = self.lock()?;
        let Some(mut item) = self.load(Shelf::Hand, id)? else {
            return Ok(None);
        };
        let value = change(&mut item)?;
        self.write_in(Shelf::Hand, &mut item)?;
        Ok(Some((item, value)))
    }

    /// As [`Shelves::update`], for one at hand or archived.
    pub fn update_any<V>(
        &self,
        id: &str,
        change: impl FnOnce(&mut T) -> Result<V>,
    ) -> Result<Option<(T, V)>> {
        self.check_id(id)?;
        let _lock = self.lock()?;
        for shelf in [Shelf::Hand, Shelf::Archive] {
            if let Some(mut item) = self.load(shelf, id)? {
                let value = change(&mut item)?;
                self.write_in(shelf, &mut item)?;
                return Ok(Some((item, value)));
            }
        }
        Ok(None)
    }

    /// Changes `id`, at hand, with `change` under the lock, and saves it unless `change` fails,
    /// as [`Shelves::update`] does; but when it is `full`, `change` goes to the one it goes on
    /// in ([`Shelved::continued_in`]) when that is at hand and not full, and so on, else to a
    /// new one `make` makes from the last of them, which then goes on in it (making room for it
    /// as [`Shelves::start`] does). Returns the one changed, what `change` returned, and the id
    /// of another one archived to make room; none if there is no such one at hand.
    pub fn update_or_continue<V>(
        &self,
        id: &str,
        full: impl Fn(&T) -> bool,
        make: impl FnOnce(String, &T) -> T,
        change: impl FnOnce(&mut T) -> Result<V>,
        now_ms: u64,
        busy: impl Fn(&str) -> bool,
    ) -> Result<Option<(T, V, Option<String>)>> {
        self.check_id(id)?;
        let _lock = self.lock()?;
        let Some(mut item) = self.load(Shelf::Hand, id)? else {
            return Ok(None);
        };
        for _ in 0..MOST_GONE_ON {
            if !full(&item) {
                break;
            }
            let Some(next) = item.continued_in().filter(|next| is_id(next)) else {
                break;
            };
            match self.load(Shelf::Hand, next)? {
                Some(next) => item = next,
                None => break,
            }
        }
        if !full(&item) {
            let value = change(&mut item)?;
            self.write_in(Shelf::Hand, &mut item)?;
            return Ok(Some((item, value, None)));
        }
        self.purge(now_ms)?;
        let from = item.id().to_owned();
        let gone_on = self.go_on(&from, |id| make(id, &item), change, now_ms, &busy)?;
        Ok(Some(gone_on))
    }

    /// Under the lock: a new one at hand, which `make` makes with its new id and `change`
    /// changes, goes on from `from`, which then goes on in it, wherever it is now (making room
    /// may have archived it). Returns it, what `change` returned, and the id of another one
    /// archived to make room.
    fn go_on<V>(
        &self,
        from: &str,
        make: impl FnOnce(String) -> T,
        change: impl FnOnce(&mut T) -> Result<V>,
        now_ms: u64,
        busy: &dyn Fn(&str) -> bool,
    ) -> Result<(T, V, Option<String>)> {
        let archived = self.make_room(busy, now_ms)?;
        let mut item = make(self.unused_id()?);
        let value = change(&mut item)?;
        self.write_in(Shelf::Hand, &mut item)?;
        for shelf in [Shelf::Hand, Shelf::Archive] {
            if let Some(mut old) = self.load(shelf, from)? {
                old.continue_in(item.id());
                self.write_in(shelf, &mut old)?;
                break;
            }
        }
        Ok((item, value, archived))
    }

    /// Under the lock: changes with `change` the latest active of those at hand that
    /// `matches`, else of those archived, else a new one `make` makes (making room for it as
    /// [`Shelves::start`] does), and saves it unless `change` fails. One found archived comes
    /// back at hand when room can be made for it, and stays archived, changed, when it can't.
    /// One found `full` isn't changed: a new one `make` makes from it goes on from it, as
    /// [`Shelves::update_or_continue`] has it. Returns the one changed, what `change` returned,
    /// and the id of another one archived to make room.
    pub fn change_or_start<V>(
        &self,
        matches: impl Fn(&T) -> bool,
        full: impl Fn(&T) -> bool,
        make: impl FnOnce(String, Option<&T>) -> T,
        change: impl FnOnce(&mut T) -> Result<V>,
        now_ms: u64,
        busy: impl Fn(&str) -> bool,
    ) -> Result<(T, V, Option<String>)> {
        let _lock = self.lock()?;
        self.purge(now_ms)?;
        for shelf in [Shelf::Hand, Shelf::Archive] {
            let found = self
                .read_all(shelf)?
                .into_iter()
                .filter(|item| matches(item))
                .max_by(|a, b| (a.last_activity_ms(), a.id()).cmp(&(b.last_activity_ms(), b.id())));
            let Some(mut item) = found else {
                continue;
            };
            if full(&item) {
                let from = item.id().to_owned();
                return self.go_on(&from, |id| make(id, Some(&item)), change, now_ms, &busy);
            }
            let value = change(&mut item)?;
            if shelf == Shelf::Hand {
                self.write_in(Shelf::Hand, &mut item)?;
                return Ok((item, value, None));
            }
            return match self.make_room(&busy, now_ms) {
                Ok(archived) => {
                    item.set_archived_ms(None);
                    self.shelve(Shelf::Archive, Shelf::Hand, &mut item)?;
                    Ok((item, value, archived))
                }
                Err(_) => {
                    self.write_in(Shelf::Archive, &mut item)?;
                    Ok((item, value, None))
                }
            };
        }
        let archived = self.make_room(&busy, now_ms)?;
        let mut item = make(self.unused_id()?, None);
        let value = change(&mut item)?;
        self.write_in(Shelf::Hand, &mut item)?;
        Ok((item, value, archived))
    }
}
