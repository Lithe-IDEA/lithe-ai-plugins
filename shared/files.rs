//! Bounded reads of the user's files.

use std::fs;
use std::io::Read as _;
use std::path::Path;

use crate::staging::Staged;

/// Why a bounded read failed.
pub enum Failure {
    /// Larger than the bound.
    TooLarge,
    /// Not text.
    Invalid,
    /// Anything else, a directory included.
    Unreadable,
}

/// The text of the file at `path`, following links; `None` when nothing is
/// there.
pub fn read_text(path: &Path, max: u64) -> Result<Option<String>, Failure> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Failure::Unreadable),
    };
    if !file.metadata().map_err(|_| Failure::Unreadable)?.is_file() {
        return Err(Failure::Unreadable);
    }
    let mut bytes = Vec::new();
    file.take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Failure::Unreadable)?;
    if bytes.len() as u64 > max {
        return Err(Failure::TooLarge);
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| Failure::Invalid)
}

/// The text of a staged copy; empty when the CLI has no file.
pub fn staged_text(staged: &Staged, max: u64) -> Result<String, Failure> {
    if staged.exists {
        read_text(&staged.path, max).map(Option::unwrap_or_default)
    } else {
        Ok(String::new())
    }
}
