//! Explicit age-based trace expiry, independent of hard size/count caps.
use super::{is_agsh_trace_filename, reject_symlink_components, ShellState};
use rustix::fs::{open, openat, statat, unlinkat, AtFlags, Dir, Mode, OFlags};
use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::time::SystemTime;

const MAX_ENTRIES: usize = 32768;

impl ShellState {
    pub(crate) fn trace_storage(&self, apply: bool, preview: bool) -> io::Result<String> {
        let storage = &self.config.storage;
        if self.is_private() || (apply && !storage.expire_raw) {
            return Err(io::Error::other(
                "expiry disabled (requires storage.expire_raw = true)",
            ));
        }
        let cutoff = storage
            .retention_age()
            .and_then(|age| SystemTime::now().checked_sub(age))
            .ok_or_else(|| {
                io::Error::other("invalid raw_retention (use a positive duration such as 14d)")
            })?;
        let dir = self.trace_dir_for_storage()?;
        reject_symlink_components(&dir)?;
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mut files = 0;
        let mut bytes = 0u64;
        let mut eligible = 0;
        let mut removed = 0;
        let mut partial = false;
        let mut output = String::new();
        let fd = match open(&dir, flags | OFlags::DIRECTORY, Mode::empty()) {
            Ok(fd) => Some(File::from(fd)),
            Err(rustix::io::Errno::NOENT) => None,
            Err(e) => return Err(e.into()),
        };
        if let Some(fd) = fd {
            let uid = rustix::process::geteuid().as_raw();
            let meta = fd.metadata()?;
            if meta.uid() != uid || meta.mode() & 0o077 != 0 {
                return Err(io::Error::other("trace directory is not private"));
            }
            // Anchor both inspection and unlink to the same directory descriptor.
            for (index, entry) in Dir::read_from(&fd)?.enumerate() {
                if index == MAX_ENTRIES {
                    partial = true;
                    break;
                }
                let entry = entry?;
                let name = entry.file_name();
                if !is_agsh_trace_filename(OsStr::from_bytes(name.to_bytes())) {
                    continue;
                }
                let Ok(stat) = statat(&fd, name, AtFlags::SYMLINK_NOFOLLOW) else {
                    continue;
                };
                if !rustix::fs::FileType::from_raw_mode(stat.st_mode).is_file()
                    || stat.st_uid != uid
                    || stat.st_mode & 0o7777 != 0o600
                    || stat.st_nlink != 1
                {
                    continue;
                }
                let Ok(file) = openat(&fd, name, flags | OFlags::NONBLOCK, Mode::empty()) else {
                    continue;
                };
                let metadata = File::from(file).metadata()?;
                if metadata.ino() != stat.st_ino || !metadata.is_file() {
                    continue;
                }
                files += 1;
                bytes = bytes.saturating_add(metadata.len());
                if !metadata.modified().is_ok_and(|mtime| mtime < cutoff) {
                    continue;
                }
                eligible += 1;
                if preview {
                    output.push_str(&format!(
                        "{} {} bytes\n",
                        name.to_string_lossy(),
                        metadata.len()
                    ));
                }
                if apply {
                    let Ok(check) = statat(&fd, name, AtFlags::SYMLINK_NOFOLLOW) else {
                        continue;
                    };
                    if check.st_ino != stat.st_ino
                        || check.st_dev != stat.st_dev
                        || check.st_mode != stat.st_mode
                        || check.st_uid != uid
                        || check.st_nlink != 1
                        || check.st_size != stat.st_size
                        || check.st_mtime != stat.st_mtime
                    {
                        continue;
                    }
                    match unlinkat(&fd, name, AtFlags::empty()) {
                        Ok(()) => removed += 1,
                        Err(rustix::io::Errno::NOENT) => {}
                        Err(e) => return Err(e.into()),
                    }
                }
            }
        }
        output.push_str(&format!(
            "files={files} bytes={bytes} expire_raw={} raw_retention={} eligible={eligible} removed={removed} partial={partial}\n",
            storage.expire_raw, storage.raw_retention.trim()
        ));
        Ok(output)
    }
}
