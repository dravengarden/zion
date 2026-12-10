//! Durable files: atomic replacement, bounded instance reads and flock leases.

use crate::json;
use crate::model::{Refusal, Result};
use serde_json::Value;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub fn random_hex(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    getrandom::fill(&mut buffer).expect("operating system randomness");
    json::hex(&buffer)
}

pub fn private_directory(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

/// Resolve the existing private directory without creating or migrating it.
/// Never choose between two independent lock domains, even if one is empty.
pub(crate) fn instance_private(root: &Path) -> Result<Option<PathBuf>> {
    fn present(path: &Path) -> Result<bool> {
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_dir() => Ok(true),
            Ok(meta) if meta.file_type().is_symlink() => Err(Refusal::new(
                "unsafe",
                "Instance directories must not be symlinks",
            )),
            Ok(_) => Err(Refusal::new(
                "config",
                "Instance private path must be a directory",
            )),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    let zion = root.join(".zion");
    let matrix = root.join(".matrix");
    match (present(&zion)?, present(&matrix)?) {
        (true, true) => Err(Refusal::new(
            "config",
            "Both .zion/ and .matrix/ exist; an instance must have exactly one private directory",
        )),
        (true, false) => Ok(Some(zion)),
        (false, true) => Ok(Some(matrix)),
        (false, false) => Ok(None),
    }
}

/// `atomic()`: write a sibling temporary file, fsync it, rename it over the
/// target and fsync the directory.
pub fn atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let parent = path.parent().unwrap_or(Path::new("."));
    private_directory(parent)?;
    let temporary = parent.join(format!(".pending-{}", random_hex(8)));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&temporary)?;
        file.write_all(data)?;
        file.flush()?;
        file.sync_all()?;
        fs::rename(&temporary, path)?;
        File::open(parent)?.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Replace a file only when its bytes change, keeping projections durable
/// without rewriting every unchanged file on each checkpoint.
pub fn atomic_if_changed(path: &Path, data: &[u8]) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && meta.len() == data.len() as u64 => {
            if fs::read(path)? == data {
                return Ok(());
            }
            atomic(path, data)
        }
        _ => atomic(path, data),
    }
}

/// `load()`: a regular, non-symlink instance file of at most 2 MiB.
pub fn load(path: &Path) -> Result<Value> {
    let meta = fs::symlink_metadata(path).map_err(|_| corrupt())?;
    if !meta.is_file() || meta.len() > 2 * 1024 * 1024 {
        return Err(corrupt());
    }
    let raw = fs::read(path)?;
    json::parse(&raw).map_err(|_| shape())
}

pub fn corrupt() -> Refusal {
    Refusal::with_status("corrupt", "Invalid instance file", 500)
}

/// What CPython's handler answers for a ValueError, KeyError or TypeError.
pub fn shape() -> Refusal {
    Refusal::new("invalid", "Invalid request shape")
}

pub fn exists(path: &Path) -> bool {
    fs::metadata(path).is_ok()
}

pub fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
}

/// Files directly in `directory` whose names end with `suffix`, sorted.
pub fn listing(directory: &Path, suffix: &str) -> io::Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        // glob("*.json") skips names starting with a dot.
        if name.ends_with(suffix) && !name.starts_with('.') {
            paths.push(entry.path());
        }
    }
    paths.sort();
    Ok(paths)
}

/// An exclusive flock on a lock file, released when the descriptor closes on drop.
pub struct FileLock(#[allow(dead_code)] File);

impl FileLock {
    fn open(path: &Path) -> io::Result<File> {
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
    }

    pub fn exclusive(path: &Path) -> io::Result<Self> {
        let file = Self::open(path)?;
        loop {
            // SAFETY: flock on an owned, open descriptor.
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
                return Ok(Self(file));
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }

    /// Lock an already open file (released when this value drops).
    pub fn exclusive_file(file: &File) -> io::Result<Self> {
        let duplicate = file.try_clone()?;
        loop {
            // SAFETY: flock on an owned, open descriptor.
            if unsafe { libc::flock(duplicate.as_raw_fd(), libc::LOCK_EX) } == 0 {
                return Ok(Self(duplicate));
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }

    /// The lock, or None when another holder has it.
    pub fn try_exclusive(path: &Path) -> io::Result<Option<Self>> {
        let file = Self::open(path)?;
        // SAFETY: flock on an owned, open descriptor.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(Some(Self(file)));
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::EWOULDBLOCK) {
            Ok(None)
        } else {
            Err(error)
        }
    }
}

/// One `\n`-terminated line of at most `limit` bytes, or None at end of input.
/// A longer line is refused before it is buffered beyond the limit.
pub fn read_line(reader: &mut impl io::BufRead, limit: usize) -> io::Result<Option<String>> {
    let mut line = Vec::new();
    let read = io::BufRead::read_until(
        &mut io::Read::take(&mut *reader, limit as u64 + 1),
        b'\n',
        &mut line,
    )?;
    if read == 0 {
        return Ok(None);
    }
    if line.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "line exceeds its limit",
        ));
    }
    String::from_utf8(line)
        .map(Some)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "line is not UTF-8"))
}

pub fn mtime(path: &Path) -> io::Result<f64> {
    let modified = fs::metadata(path)?.modified()?;
    Ok(modified
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0))
}
