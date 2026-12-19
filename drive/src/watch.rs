//! Linux `inotify` watcher for `~/iCloud Drive`: wakes the background sync promptly when a local
//! file or folder changes, while ignoring hidden/temp files and coalescing burst edits.

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Result of waiting for local changes up to a timeout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchEvent {
    /// One or more visible files or directories changed locally.
    LocalChange,
    /// The wait duration elapsed with no visible local change.
    Timeout,
}

const WATCH_MASK: u32 = libc::IN_CLOSE_WRITE
    | libc::IN_MOVED_FROM
    | libc::IN_MOVED_TO
    | libc::IN_CREATE
    | libc::IN_DELETE
    | libc::IN_DELETE_SELF
    | libc::IN_MOVE_SELF
    | libc::IN_EXCL_UNLINK;

/// Recursive non-hidden directory watcher backed by a single `inotify` instance.
pub struct LocalWatch {
    fd: OwnedFd,
    root: PathBuf,
    /// Watch descriptor -> directory path.
    wd_to_path: HashMap<i32, PathBuf>,
    /// Directory path -> watch descriptor.
    path_to_wd: HashMap<PathBuf, i32>,
}

impl LocalWatch {
    /// Opens an `inotify` instance and registers watches for `root` and all existing non-hidden
    /// subdirectories. Returns `None` if `inotify` cannot be initialized (the caller falls back
    /// to periodic sleeping).
    pub fn new(root: PathBuf) -> Option<Self> {
        // SAFETY: `inotify_init1` returns a fresh file descriptor or -1.
        let raw = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if raw < 0 {
            return None;
        }
        // SAFETY: `raw` is a newly opened owned file descriptor.
        let fd = unsafe { OwnedFd::from_raw_fd(raw as RawFd) };
        let mut watch = Self {
            fd,
            root,
            wd_to_path: HashMap::new(),
            path_to_wd: HashMap::new(),
        };
        watch.sync_watches();
        Some(watch)
    }

    /// Ensures every non-hidden directory under `root` is watched and prunes stale entries.
    pub fn sync_watches(&mut self) {
        if !self.root.is_dir() {
            for wd in self.wd_to_path.keys().copied() {
                // SAFETY: `self.fd` is a live inotify fd and `wd` is a registered watch descriptor.
                unsafe { libc::inotify_rm_watch(self.fd.as_raw_fd(), wd) };
            }
            self.wd_to_path.clear();
            self.path_to_wd.clear();
            return;
        }
        let mut live = Vec::new();
        collect_dirs(&self.root, &mut live);
        for dir in &live {
            if !self.path_to_wd.contains_key(dir) {
                self.add_dir(dir);
            }
        }
        let live_set: std::collections::HashSet<&PathBuf> = live.iter().collect();
        let stale: Vec<(PathBuf, i32)> = self
            .path_to_wd
            .iter()
            .filter(|(p, _)| !live_set.contains(p))
            .map(|(p, &wd)| (p.clone(), wd))
            .collect();
        for (path, wd) in stale {
            // SAFETY: `self.fd` is a live inotify fd.
            unsafe { libc::inotify_rm_watch(self.fd.as_raw_fd(), wd) };
            self.path_to_wd.remove(&path);
            self.wd_to_path.remove(&wd);
        }
    }

    fn add_dir(&mut self, dir: &Path) {
        let Ok(c_dir) = CString::new(dir.as_os_str().as_bytes()) else {
            return;
        };
        // SAFETY: `self.fd` is a live inotify fd and `c_dir` is a valid NUL-terminated path.
        let wd = unsafe { libc::inotify_add_watch(self.fd.as_raw_fd(), c_dir.as_ptr(), WATCH_MASK) };
        if wd >= 0 {
            if let Some(old) = self.wd_to_path.insert(wd, dir.to_path_buf())
                && old != dir
            {
                self.path_to_wd.remove(&old);
            }
            self.path_to_wd.insert(dir.to_path_buf(), wd);
        }
    }

    /// Discards any queued `inotify` events (called right after a sync pass so downloads/writes
    /// performed by the engine itself do not immediately trigger another pass).
    pub fn drain(&mut self) {
        let mut buf = [0u8; 4096];
        loop {
            // SAFETY: `self.fd` is a non-blocking inotify fd and `buf` is valid writable memory.
            let n = unsafe { libc::read(self.fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                break;
            }
        }
    }

    /// Blocks until either a visible local change occurs (coalesced by `debounce`) or `timeout`
    /// elapses. `settle` is the minimum quiet time after a file write before returning so the
    /// planner's settling window does not defer the changed file until the next periodic pass.
    pub fn wait_or_timeout(&mut self, timeout: Duration, debounce: Duration, settle: Duration) -> WatchEvent {
        let deadline = Instant::now() + timeout;
        if self.wd_to_path.is_empty() && self.root.is_dir() {
            self.sync_watches();
        }
        if self.wd_to_path.is_empty() {
            std::thread::sleep(timeout);
            return WatchEvent::Timeout;
        }

        let mut saw_change = false;
        let mut saw_write = false;
        let mut quiet_deadline: Option<Instant> = None;

        loop {
            let now = Instant::now();
            let target = match quiet_deadline {
                Some(q) => q.min(deadline),
                None => deadline,
            };
            let Some(remaining) = target.checked_duration_since(now) else {
                return if saw_change {
                    WatchEvent::LocalChange
                } else {
                    WatchEvent::Timeout
                };
            };

            let ms = libc::c_int::try_from(remaining.as_millis().max(1)).unwrap_or(libc::c_int::MAX);
            let mut pfd = libc::pollfd {
                fd: self.fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `pfd` points to one valid `pollfd` with a live inotify fd.
            let ready = unsafe { libc::poll(&raw mut pfd, 1, ms) };
            if ready == 0 {
                return if saw_change {
                    WatchEvent::LocalChange
                } else {
                    WatchEvent::Timeout
                };
            }
            if ready < 0 {
                if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                let left = deadline.saturating_duration_since(Instant::now());
                if !left.is_zero() {
                    std::thread::sleep(left);
                }
                return if saw_change {
                    WatchEvent::LocalChange
                } else {
                    WatchEvent::Timeout
                };
            }
            let (changed, wrote) = self.read_events();
            if changed {
                saw_change = true;
                saw_write |= wrote;
                let wait = if saw_write { settle.max(debounce) } else { debounce };
                quiet_deadline = Some(Instant::now() + wait);
            }
        }
    }

    /// Reads all currently queued events, updating directory watches for newly created or removed
    /// folders. Returns `(saw_visible_change, saw_file_write)`.
    fn read_events(&mut self) -> (bool, bool) {
        let mut changed = false;
        let mut wrote = false;
        let mut new_dirs: Vec<PathBuf> = Vec::new();
        let mut removed_wds: Vec<i32> = Vec::new();
        let mut overflow = false;

        let mut buf = [0u8; 4096];
        let hdr_size = size_of::<libc::inotify_event>();
        loop {
            // SAFETY: `self.fd` is a non-blocking inotify fd and `buf` is valid writable memory.
            let n = unsafe { libc::read(self.fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                break;
            }
            let total = n as usize;
            let mut offset = 0usize;
            while offset + hdr_size <= total {
                // SAFETY: `offset + hdr_size <= total`; `read_unaligned` handles arbitrary alignment.
                let ev: libc::inotify_event =
                    unsafe { std::ptr::read_unaligned(buf.as_ptr().add(offset).cast::<libc::inotify_event>()) };
                let name_len = ev.len as usize;
                let next = offset.saturating_add(hdr_size).saturating_add(name_len);
                if next > total {
                    break;
                }
                let name = if name_len > 0 {
                    let raw_name = &buf[offset + hdr_size..next];
                    CStr::from_bytes_until_nul(raw_name)
                        .ok()
                        .and_then(|c| c.to_str().ok())
                        .unwrap_or_default()
                } else {
                    ""
                };
                offset = next;

                let mask = ev.mask;
                if mask & libc::IN_Q_OVERFLOW != 0 {
                    overflow = true;
                    changed = true;
                    wrote = true;
                    continue;
                }
                if mask & libc::IN_IGNORED != 0 {
                    removed_wds.push(ev.wd);
                    continue;
                }
                if mask & (libc::IN_DELETE_SELF | libc::IN_MOVE_SELF) != 0 {
                    removed_wds.push(ev.wd);
                    changed = true;
                    continue;
                }
                // Hidden files (including `.icloud-drive-*.part` temp files) are never synced.
                if name.starts_with('.') {
                    continue;
                }
                changed = true;
                if (mask & libc::IN_CLOSE_WRITE != 0) || (mask & libc::IN_CREATE != 0 && mask & libc::IN_ISDIR == 0) {
                    wrote = true;
                }
                if mask & libc::IN_ISDIR != 0
                    && mask & (libc::IN_CREATE | libc::IN_MOVED_TO) != 0
                    && !name.is_empty()
                    && let Some(parent) = self.wd_to_path.get(&ev.wd)
                {
                    new_dirs.push(parent.join(name));
                }
            }
        }

        for wd in removed_wds {
            if let Some(path) = self.wd_to_path.remove(&wd) {
                self.path_to_wd.remove(&path);
            }
        }
        if overflow {
            self.sync_watches();
        } else {
            for dir in new_dirs {
                let mut sub = Vec::new();
                collect_dirs(&dir, &mut sub);
                for d in sub {
                    self.add_dir(&d);
                }
            }
        }
        (changed, wrote)
    }
}

fn collect_dirs(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return;
    };
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return;
    }
    out.push(dir.to_path_buf());
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        if entry.file_type().is_ok_and(|ft| ft.is_dir() && !ft.is_symlink()) {
            collect_dirs(&entry.path(), out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inotify_wakes_on_visible_edit_and_ignores_hidden_files() {
        let dir = icloud_session::temp::tempdir().unwrap();
        let mut watch = LocalWatch::new(dir.path().to_path_buf()).unwrap();

        // Hidden temp files must not wake the watcher.
        fs::write(dir.path().join(".icloud-drive-123.part"), "tmp").unwrap();
        assert_eq!(
            watch.wait_or_timeout(
                Duration::from_millis(60),
                Duration::from_millis(10),
                Duration::from_millis(10)
            ),
            WatchEvent::Timeout
        );

        // A visible file triggers a prompt wakeup.
        fs::write(dir.path().join("hello.txt"), "hi").unwrap();
        assert_eq!(
            watch.wait_or_timeout(
                Duration::from_secs(2),
                Duration::from_millis(10),
                Duration::from_millis(20)
            ),
            WatchEvent::LocalChange
        );

        // Creating a nested subdirectory registers its watch so edits inside it wake too.
        fs::create_dir(dir.path().join("Docs")).unwrap();
        assert_eq!(
            watch.wait_or_timeout(
                Duration::from_secs(2),
                Duration::from_millis(10),
                Duration::from_millis(10)
            ),
            WatchEvent::LocalChange
        );
        fs::write(dir.path().join("Docs/plan.txt"), "v1").unwrap();
        assert_eq!(
            watch.wait_or_timeout(
                Duration::from_secs(2),
                Duration::from_millis(10),
                Duration::from_millis(20)
            ),
            WatchEvent::LocalChange
        );

        // Draining self-written events prevents spurious re-triggers.
        fs::write(dir.path().join("Docs/from_sync.txt"), "remote").unwrap();
        watch.sync_watches();
        watch.drain();
        assert_eq!(
            watch.wait_or_timeout(
                Duration::from_millis(60),
                Duration::from_millis(10),
                Duration::from_millis(10)
            ),
            WatchEvent::Timeout
        );
    }
}
