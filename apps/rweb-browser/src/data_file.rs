//! The small files the browser keeps in its data folder: read with a bound and never waited for ([`read`]),
//! and written so that each is whole at any time and the user's alone ([`replace`]). What is in them is
//! [`crate::window_file`]'s and [`crate::session_file`]'s to say.

use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher as _, RandomState};
use std::io::{self, Read as _, Write as _};
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// How old a new file is that nobody writes any more: far older than any write takes.
const LEFT_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

/// The most names that are looked at for such files.
const MOST_NAMES: usize = 4096;

/// How the name of a file ends that is to take the place of another, after the name of that.
const NEW: &str = ".new";

/// Why a file that is there is not read.
#[derive(Debug)]
pub(crate) enum Unreadable {
    /// It is a folder, a pipe or whatever else is no regular file.
    NoFile,
    /// It has more than this many bytes.
    TooLarge(u64),
    /// The system does not let it be read: it may the next time.
    System(io::Error),
}

impl fmt::Display for Unreadable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoFile => f.write_str("it is no regular file"),
            Self::TooLarge(most) => write!(f, "it is larger than {most} bytes"),
            Self::System(e) => e.fmt(f),
        }
    }
}

impl From<io::Error> for Unreadable {
    fn from(e: io::Error) -> Self {
        Self::System(e)
    }
}

/// Whether there is a file at `path` that can be opened without waiting: to open a pipe would wait for
/// somebody who writes to it.
pub(crate) fn is_there(path: &Path) -> Result<bool, Unreadable> {
    match fs::metadata(path) {
        Ok(about) if about.is_file() => Ok(true),
        Ok(_) => Err(Unreadable::NoFile),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// The bytes of the file at `path`, of which there are at most `most`; `None` when there is none.
pub(crate) fn read(path: &Path, most: u64) -> Result<Option<Vec<u8>>, Unreadable> {
    if !is_there(path)? {
        return Ok(None);
    }
    let mut text = Vec::new();
    File::open(path)?.take(most + 1).read_to_end(&mut text)?;
    if text.len() as u64 > most {
        return Err(Unreadable::TooLarge(most));
    }
    Ok(Some(text))
}

/// Puts a file with `text` in the place of the one at `path`, which is there whole until then.
pub(crate) fn replace(path: &Path, text: &[u8]) -> io::Result<()> {
    // Where a link leads to a file, that is the one: the user keeps it there.
    let is_file = fs::metadata(path).is_ok_and(|about| about.is_file());
    let real = is_file.then(|| fs::canonicalize(path).ok()).flatten();
    let path = real.as_deref().unwrap_or(path);
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    make_folder(folder)?;
    // Another browser may write its own meanwhile, on another machine even: a number of the process
    // would not tell the two apart.
    let mut new = name.to_owned();
    new.push(format!(".{:016x}{NEW}", RandomState::new().hash_one(())));
    let new = folder.join(new);
    let done = write_new(&new, text).and_then(|()| fs::rename(&new, path));
    match &done {
        Ok(()) => remove_left(folder, name),
        Err(_) => {
            let _ = fs::remove_file(&new);
        }
    }
    done
}

/// Whether `called` is a name [`replace`] makes for what is to take the place of the file called `name`.
fn is_new_for(name: &OsStr, called: &OsStr) -> bool {
    let rest = called
        .as_encoded_bytes()
        .strip_prefix(name.as_encoded_bytes());
    let number = rest.and_then(|rest| rest.strip_prefix(b".")?.strip_suffix(NEW.as_bytes()));
    number.is_some_and(|number| number.len() == 16 && number.iter().all(u8::is_ascii_hexdigit))
}

/// Removes the new files for the one called `name` that were left in `folder` by browsers that were
/// stopped as they wrote. The folder may be one of the user's own, where a link leads.
fn remove_left(folder: &Path, name: &OsStr) {
    for left in fs::read_dir(folder).into_iter().flatten().take(MOST_NAMES) {
        let Some(left) = left.ok().filter(|left| is_new_for(name, &left.file_name())) else {
            continue;
        };
        let written = left.metadata().and_then(|about| about.modified());
        let age = written.ok().and_then(|written| written.elapsed().ok());
        if age.is_some_and(|age| age > LEFT_AFTER) {
            let _ = fs::remove_file(left.path());
        }
    }
}

/// Makes `folder` if it is not there, for this user alone. One that is there stays as it is.
pub(crate) fn make_folder(folder: &Path) -> io::Result<()> {
    let mut make = fs::DirBuilder::new();
    make.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
    make.create(folder)
}

/// Writes a new file for this user alone, down to the disk.
fn write_new(path: &Path, text: &[u8]) -> io::Result<()> {
    let mut make = OpenOptions::new();
    make.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut make, 0o600);
    let mut file = make.open(path)?;
    file.write_all(text)?;
    file.sync_all()
}

/// A thread that ended with a lock in its hand left nothing half done behind it.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn why_a_file_is_not_read_is_told_apart() {
        let folder = std::env::temp_dir().join(format!("rweb-data-file-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        let path = folder.join("some.json");
        // Neither it nor its folder is there.
        assert!(matches!(read(&path, 3), Ok(None)));
        make_folder(&folder).unwrap();
        assert!(matches!(read(&path, 3), Ok(None)));
        for (text, is_read) in [("", true), ("abc", true), ("abcd", false)] {
            replace(&path, text.as_bytes()).unwrap();
            match read(&path, 3) {
                Ok(Some(read)) => assert!(is_read && read == text.as_bytes(), "{text}"),
                Err(Unreadable::TooLarge(3)) => assert!(!is_read, "{text}"),
                read => panic!("{text} is {read:?}"),
            }
        }
        assert!(matches!(read(&folder, 3), Err(Unreadable::NoFile)));
        // Not a word of the system's for one that is not there.
        #[cfg(unix)]
        assert!(matches!(
            read(&path.join("below-a-file"), 3),
            Err(Unreadable::System(_))
        ));
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn only_a_name_made_for_a_new_file_is_one() {
        let is_new = |called: &str| is_new_for(OsStr::new("some.json"), OsStr::new(called));
        assert!(is_new("some.json.0123456789abcdef.new"));
        for other in [
            "some.json",
            "some.json.new",
            "some.json.0123456789abcde.new",
            "some.json.0123456789abcdeg.new",
            "some.json.0123456789abcdef.old",
            "some.jsn.0123456789abcdef.new",
            "other.some.json.0123456789abcdef.new",
        ] {
            assert!(!is_new(other), "{other}");
        }
    }
}
