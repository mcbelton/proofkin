//! The folders of a checkout, each held open while it is read. What is in one is opened by its
//! name in the open folder, not by a path from the top, so a link that takes the place of a
//! folder after it was seen leads nowhere.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Error, Read, Result as IoResult};
use std::path::Path;

use super::{MAX_FILE, Why};
use crate::chat_context::plain;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    File,
    Folder,
    Link,
}

/// An open folder.
pub(super) struct Folder(File);

impl Folder {
    /// Opens the checkout's top: `path`, which is no link itself.
    pub(super) fn open(path: &Path) -> Result<Self, Why> {
        Self::of(system::open_top(path).map_err(why)?)
    }

    fn of(file: File) -> Result<Self, Why> {
        let meta = file.metadata().map_err(why)?;
        if !plain(&meta) {
            return Err(Why::Link);
        }
        if !meta.is_dir() {
            return Err(Why::Unreadable("it isn't a folder".to_owned()));
        }
        Ok(Self(file))
    }

    /// Opens the folder `path` below this one (with `/`), each on the way in the one above it
    /// and none of them through a link.
    pub(super) fn below(&self, path: &str) -> Result<Self, Why> {
        let mut at = Self(self.0.try_clone().map_err(why)?);
        for name in path.split('/').filter(|name| !name.is_empty()) {
            at = Self::of(system::open_in(&at.0, name).map_err(why)?)?;
        }
        Ok(at)
    }

    /// What is in it, by name. What is no file, folder or link is left out.
    pub(super) fn entries(&self) -> Result<BTreeMap<String, Kind>, Why> {
        system::entries(&self.0).map_err(why)
    }

    /// The text of its file `name`: at most [`MAX_FILE`] of it, and never what a link leads to.
    pub(super) fn text(&self, name: &str) -> Result<String, Why> {
        let file = system::open_in(&self.0, name).map_err(why)?;
        let meta = file.metadata().map_err(why)?;
        if !plain(&meta) {
            return Err(Why::Link);
        }
        if !meta.is_file() {
            return Err(Why::Unreadable("it isn't a file".to_owned()));
        }
        let mut bytes = Vec::new();
        let read = file.take(MAX_FILE + 1).read_to_end(&mut bytes);
        read.map_err(why)?;
        if bytes.len() as u64 > MAX_FILE {
            return Err(Why::TooLarge);
        }
        let text = String::from_utf8(bytes)
            .map_err(|_| Why::Unreadable("it isn't UTF-8 text".to_owned()))?;
        Ok(text.trim_start_matches('\u{FEFF}').to_owned())
    }
}

fn why(error: Error) -> Why {
    // What opening a link without following it says.
    #[cfg(unix)]
    if error.raw_os_error() == Some(libc::ELOOP) {
        return Why::Link;
    }
    Why::Unreadable(error.to_string())
}

#[cfg(unix)]
mod system {
    use std::ffi::{CStr, CString};
    use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd};

    #[cfg(target_os = "linux")]
    use libc::__errno_location as errno;
    #[cfg(not(target_os = "linux"))]
    use libc::__error as errno;

    use super::*;

    pub(super) fn open_top(path: &Path) -> IoResult<File> {
        crate::chat_context::open_unfollowed(path)
    }

    pub(super) fn open_in(folder: &File, name: &str) -> IoResult<File> {
        let name = CString::new(name)?;
        // A FIFO in a file's place doesn't block.
        let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
        // SAFETY: `folder` is open and `name` ends in a NUL; both outlive the call.
        let file = unsafe { libc::openat(folder.as_raw_fd(), name.as_ptr(), flags) };
        if file < 0 {
            return Err(Error::last_os_error());
        }
        // SAFETY: the descriptor was just opened, and nothing else owns it.
        Ok(unsafe { File::from_raw_fd(file) })
    }

    /// An open directory stream, closed when dropped.
    struct Stream(*mut libc::DIR);

    impl Drop for Stream {
        fn drop(&mut self) {
            // SAFETY: the stream is open, and nothing uses it after this.
            unsafe { libc::closedir(self.0) };
        }
    }

    pub(super) fn entries(folder: &File) -> IoResult<BTreeMap<String, Kind>> {
        // Opened anew, as a copy of the descriptor would share its place in the list.
        let listed = open_in(folder, ".")?;
        // SAFETY: the descriptor is open.
        let stream = unsafe { libc::fdopendir(listed.as_raw_fd()) };
        if stream.is_null() {
            return Err(Error::last_os_error());
        }
        // The stream owns the descriptor from here on, and closes it.
        let _ = listed.into_raw_fd();
        let stream = Stream(stream);
        let mut entries = BTreeMap::new();
        loop {
            // Only errno tells the list's end from an error.
            // SAFETY: it points to this thread's own errno.
            unsafe { *errno() = 0 };
            // SAFETY: the stream is open, and only this thread uses it.
            let entry = unsafe { libc::readdir(stream.0) };
            if entry.is_null() {
                let error = Error::last_os_error();
                return match error.raw_os_error() {
                    Some(0) | None => Ok(entries),
                    Some(_) => Err(error),
                };
            }
            // SAFETY: an entry's name ends in a NUL, and is there until the next readdir.
            let name = unsafe { CStr::from_ptr((&raw const (*entry).d_name).cast()) };
            if [c".", c".."].contains(&name) {
                continue;
            }
            // SAFETY: a stat is plain numbers, for which all zeroes is a valid value.
            let mut stat: libc::stat = unsafe { std::mem::zeroed() };
            let flags = libc::AT_SYMLINK_NOFOLLOW;
            // SAFETY: `folder` is open, `name` ends in a NUL and `stat` is writable.
            let known =
                unsafe { libc::fstatat(folder.as_raw_fd(), name.as_ptr(), &mut stat, flags) };
            // Of the entry itself, not of what a link leads to. One that is gone by now is left
            // out.
            if known != 0 {
                continue;
            }
            let kind = match stat.st_mode & libc::S_IFMT {
                libc::S_IFLNK => Kind::Link,
                libc::S_IFDIR => Kind::Folder,
                libc::S_IFREG => Kind::File,
                _ => continue,
            };
            entries.insert(name.to_string_lossy().into_owned(), kind);
        }
    }
}

#[cfg(windows)]
mod system {
    use std::ffi::c_void;
    use std::fs::OpenOptions;
    use std::io::ErrorKind;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, RawHandle};

    use super::*;

    /// UNICODE_STRING.
    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum_length: u16,
        buffer: *const u16,
    }

    /// OBJECT_ATTRIBUTES.
    #[repr(C)]
    struct ObjectAttributes {
        length: u32,
        root: RawHandle,
        name: *const UnicodeString,
        attributes: u32,
        security: *const c_void,
        quality: *const c_void,
    }

    /// IO_STATUS_BLOCK.
    #[repr(C)]
    struct IoStatus {
        status: isize,
        information: usize,
    }

    /// The start of FILE_FULL_DIR_INFO; the entry's name follows it.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Entry {
        next: u32,
        index: u32,
        times: [i64; 4],
        sizes: [i64; 2],
        attributes: u32,
        name_length: u32,
        ea_size: u32,
    }

    /// Where an entry's name starts: right after `ea_size`, before the struct's padding.
    const NAME: usize = std::mem::offset_of!(Entry, ea_size) + size_of::<u32>();

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtCreateFile(
            file: *mut RawHandle,
            access: u32,
            object: *const ObjectAttributes,
            status: *mut IoStatus,
            allocation: *const i64,
            attributes: u32,
            share: u32,
            disposition: u32,
            options: u32,
            ea: *const c_void,
            ea_length: u32,
        ) -> i32;
        fn RtlNtStatusToDosError(status: i32) -> u32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(
            file: RawHandle,
            class: i32,
            information: *mut c_void,
            length: u32,
        ) -> i32;
    }

    pub(super) fn open_top(path: &Path) -> IoResult<File> {
        const BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        OpenOptions::new()
            .read(true)
            .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT)
            .open(path)
    }

    /// No Win32 call opens a name in an open folder; this is the one they are made of.
    pub(super) fn open_in(folder: &File, name: &str) -> IoResult<File> {
        const GENERIC_READ: u32 = 0x8000_0000;
        const SYNCHRONIZE: u32 = 0x0010_0000;
        const CASE_INSENSITIVE: u32 = 0x40;
        const SHARE_ALL: u32 = 0x7;
        const OPEN: u32 = 1;
        const SYNCHRONOUS_IO: u32 = 0x20;
        const FOR_BACKUP: u32 = 0x4000;
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        let wide: Vec<u16> = name.encode_utf16().collect();
        let length = u16::try_from(wide.len() * 2)
            .map_err(|_| Error::new(ErrorKind::InvalidInput, "its name is too long"))?;
        let name = UnicodeString {
            length,
            maximum_length: length,
            buffer: wide.as_ptr(),
        };
        let object = ObjectAttributes {
            length: size_of::<ObjectAttributes>() as u32,
            root: folder.as_raw_handle(),
            name: &name,
            attributes: CASE_INSENSITIVE,
            security: std::ptr::null(),
            quality: std::ptr::null(),
        };
        let mut status = IoStatus {
            status: 0,
            information: 0,
        };
        let mut file: RawHandle = std::ptr::null_mut();
        // SAFETY: `folder` is open; `object`, the name it points to, `file` and `status` outlive
        // the call; what isn't given may be null.
        let result = unsafe {
            NtCreateFile(
                &mut file,
                GENERIC_READ | SYNCHRONIZE,
                &object,
                &mut status,
                std::ptr::null(),
                0,
                SHARE_ALL,
                OPEN,
                SYNCHRONOUS_IO | FOR_BACKUP | OPEN_REPARSE_POINT,
                std::ptr::null(),
                0,
            )
        };
        if result < 0 {
            // SAFETY: it takes and returns plain numbers.
            let code = unsafe { RtlNtStatusToDosError(result) };
            return Err(Error::from_raw_os_error(code as i32));
        }
        // SAFETY: the handle was just opened, and nothing else owns it.
        Ok(unsafe { File::from_raw_handle(file) })
    }

    pub(super) fn entries(folder: &File) -> IoResult<BTreeMap<String, Kind>> {
        const FULL_DIRECTORY: i32 = 14;
        const FULL_DIRECTORY_FROM_START: i32 = 15;
        const FILE_NOT_FOUND: i32 = 2;
        const NO_MORE_FILES: i32 = 18;
        const DIRECTORY: u32 = 0x10;
        const REPARSE_POINT: u32 = 0x400;
        // u64s keep the entries aligned.
        let mut buffer = vec![0u64; 8 * 1024];
        let length = buffer.len() * size_of::<u64>();
        let mut entries = BTreeMap::new();
        let mut class = FULL_DIRECTORY_FROM_START;
        loop {
            // SAFETY: `folder` is open and the buffer is writable for `length` bytes.
            let filled = unsafe {
                GetFileInformationByHandleEx(
                    folder.as_raw_handle(),
                    class,
                    buffer.as_mut_ptr().cast(),
                    length as u32,
                )
            };
            if filled == 0 {
                let error = Error::last_os_error();
                return match error.raw_os_error() {
                    Some(NO_MORE_FILES | FILE_NOT_FOUND) => Ok(entries),
                    _ => Err(error),
                };
            }
            class = FULL_DIRECTORY;
            let base = buffer.as_ptr().cast::<u8>();
            let mut offset = 0;
            while offset + size_of::<Entry>() <= length {
                // SAFETY: the entry lies in the buffer, which the call filled.
                let entry = unsafe { base.add(offset).cast::<Entry>().read_unaligned() };
                let (start, bytes) = (offset + NAME, entry.name_length as usize);
                if start + bytes > length {
                    break;
                }
                let wide: Vec<u16> = (0..bytes / 2)
                    // SAFETY: the name lies in the buffer, as was just checked.
                    .map(|i| unsafe { base.add(start + i * 2).cast::<u16>().read_unaligned() })
                    .collect();
                let name = String::from_utf16_lossy(&wide);
                let kind = if entry.attributes & REPARSE_POINT != 0 {
                    Kind::Link
                } else if entry.attributes & DIRECTORY != 0 {
                    Kind::Folder
                } else {
                    Kind::File
                };
                if name != "." && name != ".." {
                    entries.insert(name, kind);
                }
                if entry.next == 0 {
                    break;
                }
                offset += entry.next as usize;
            }
        }
    }
}
