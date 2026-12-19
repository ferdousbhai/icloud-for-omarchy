//! Private temporary directories and files using `O_CREAT | O_EXCL` and kernel CSPRNG names.

use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::uuid::random_bytes;

const MAX_ATTEMPTS: usize = 64;

fn random_hex(len_bytes: usize) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut raw = vec![0u8; len_bytes];
    random_bytes(&mut raw);
    let mut out = String::with_capacity(len_bytes * 2);
    for b in raw {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// A private temporary directory (mode `0700`) removed recursively on drop.
#[derive(Debug)]
pub struct TempDir {
    path: Option<PathBuf>,
}

impl TempDir {
    pub fn new() -> io::Result<Self> {
        Builder::new().tempdir()
    }

    pub fn new_in(dir: impl AsRef<Path>) -> io::Result<Self> {
        Builder::new().tempdir_in(dir)
    }

    pub fn path(&self) -> &Path {
        self.path.as_deref().expect("TempDir already consumed")
    }

    pub fn keep(mut self) -> PathBuf {
        self.path.take().expect("TempDir already consumed")
    }

    pub fn into_path(self) -> PathBuf {
        self.keep()
    }

    pub fn close(mut self) -> io::Result<()> {
        if let Some(path) = self.path.take() {
            fs::remove_dir_all(path)?;
        }
        Ok(())
    }
}

impl AsRef<Path> for TempDir {
    fn as_ref(&self) -> &Path {
        self.path()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = fs::remove_dir_all(path);
        }
    }
}

/// Error returned by [`NamedTempFile::persist`].
#[derive(Debug)]
pub struct PersistError {
    pub error: io::Error,
    pub file: NamedTempFile,
}

impl fmt::Display for PersistError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "failed to persist temporary file: {}", self.error)
    }
}

impl std::error::Error for PersistError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

/// A private temporary file (mode `0600`) unlinked on drop unless persisted.
#[derive(Debug)]
pub struct NamedTempFile {
    file: File,
    path: Option<PathBuf>,
}

impl NamedTempFile {
    pub fn new() -> io::Result<Self> {
        Builder::new().tempfile()
    }

    pub fn new_in(dir: impl AsRef<Path>) -> io::Result<Self> {
        Builder::new().tempfile_in(dir)
    }

    pub fn path(&self) -> &Path {
        self.path.as_deref().expect("NamedTempFile already consumed")
    }

    pub fn as_file(&self) -> &File {
        &self.file
    }

    pub fn as_file_mut(&mut self) -> &mut File {
        &mut self.file
    }

    pub fn persist(mut self, new_path: impl AsRef<Path>) -> Result<File, PersistError> {
        let Some(old) = self.path.as_ref() else {
            return Err(PersistError {
                error: io::Error::other("temporary file already consumed"),
                file: self,
            });
        };
        if let Err(error) = fs::rename(old, new_path.as_ref()) {
            return Err(PersistError { error, file: self });
        }
        self.path = None;
        let file = self.file.try_clone().unwrap_or_else(|_| {
            // Re-open impossible path fallback shouldn't occur for valid fd; swap with devnull unreachable.
            File::open(new_path.as_ref()).expect("persisted file exists")
        });
        Ok(file)
    }

    pub fn persist_noclobber(mut self, new_path: impl AsRef<Path>) -> Result<File, PersistError> {
        let Some(old) = self.path.as_ref() else {
            return Err(PersistError {
                error: io::Error::other("temporary file already consumed"),
                file: self,
            });
        };
        if let Err(error) = fs::hard_link(old, new_path.as_ref()) {
            return Err(PersistError { error, file: self });
        }
        let _ = fs::remove_file(old);
        self.path = None;
        let file = self
            .file
            .try_clone()
            .unwrap_or_else(|_| File::open(new_path.as_ref()).expect("persisted file exists"));
        Ok(file)
    }
}

impl Read for NamedTempFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.file.read(buf)
    }
}

impl Write for NamedTempFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.file.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Seek for NamedTempFile {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.file.seek(pos)
    }
}

impl Drop for NamedTempFile {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = fs::remove_file(path);
        }
    }
}

/// Configures temporary file or directory prefix and suffix.
pub struct Builder<'a> {
    prefix: &'a str,
    suffix: &'a str,
}

impl Default for Builder<'_> {
    fn default() -> Self {
        Self::new()
    }
}

impl<'a> Builder<'a> {
    pub fn new() -> Self {
        Self {
            prefix: ".tmp",
            suffix: "",
        }
    }

    pub fn prefix(&mut self, prefix: &'a str) -> &mut Self {
        self.prefix = prefix;
        self
    }

    pub fn suffix(&mut self, suffix: &'a str) -> &mut Self {
        self.suffix = suffix;
        self
    }

    pub fn tempdir(&self) -> io::Result<TempDir> {
        self.tempdir_in(std::env::temp_dir())
    }

    pub fn tempdir_in(&self, dir: impl AsRef<Path>) -> io::Result<TempDir> {
        let dir = dir.as_ref();
        for _ in 0..MAX_ATTEMPTS {
            let name = format!("{}{}{}", self.prefix, random_hex(8), self.suffix);
            let path = dir.join(name);
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Ok(TempDir { path: Some(path) }),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "exhausted temporary directory attempts",
        ))
    }

    pub fn tempfile(&self) -> io::Result<NamedTempFile> {
        self.tempfile_in(std::env::temp_dir())
    }

    pub fn tempfile_in(&self, dir: impl AsRef<Path>) -> io::Result<NamedTempFile> {
        let dir = dir.as_ref();
        for _ in 0..MAX_ATTEMPTS {
            let name = format!("{}{}{}", self.prefix, random_hex(8), self.suffix);
            let path = dir.join(name);
            match OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
            {
                Ok(file) => return Ok(NamedTempFile { file, path: Some(path) }),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "exhausted temporary file attempts",
        ))
    }
}

pub fn tempdir() -> io::Result<TempDir> {
    TempDir::new()
}

pub fn tempdir_in(dir: impl AsRef<Path>) -> io::Result<TempDir> {
    TempDir::new_in(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn tempdir_and_named_tempfile_are_private_and_cleaned_up() {
        let dir = tempdir().unwrap();
        let dir_path = dir.path().to_path_buf();
        assert_eq!(fs::metadata(&dir_path).unwrap().permissions().mode() & 0o777, 0o700);

        let file_path = {
            let mut f = Builder::new()
                .prefix("test-")
                .suffix(".txt")
                .tempfile_in(&dir_path)
                .unwrap();
            let p = f.path().to_path_buf();
            assert_eq!(fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
            assert!(p.file_name().unwrap().to_string_lossy().starts_with("test-"));
            assert!(p.file_name().unwrap().to_string_lossy().ends_with(".txt"));
            f.write_all(b"hello").unwrap();
            p
        };
        assert!(!file_path.exists());

        drop(dir);
        assert!(!dir_path.exists());
    }
}
