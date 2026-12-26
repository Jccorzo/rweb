//! The file that has the desks and tabs from one run of the browser to the next: [`FILE`] in its data
//! folder ([`crate::cli::data_dir`]), as text of [`crate::session`].
//!
//! [`SessionFile`] reads it once, before there is a window, and writes it when something else is to be kept
//! than it has. A new file takes the place of the old one, so it is whole at any time, and only the user may
//! read it.
//!
//! One browser at a time has it, for two would write over each other: it holds the lock of [`LOCK`] beside
//! it for as long as it runs, however it ends. Another one that is started meanwhile starts without what is
//! kept, and keeps nothing.
//!
//! What is there is never lost to a browser that cannot read it but may be able to later, or that is older
//! than the one that wrote it: that one keeps nothing either. A file in which nothing makes sense is as
//! none, and is written over.

use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, TryLockError};

use crate::data_file::{Unreadable, is_there, lock, make_folder, read, replace};
use crate::desks::Described;
use crate::session::{MOST_BYTES, Unread, fitting, from_text, to_text};
use crate::tabs::Holds;

/// What the file is called in the browser's data folder.
pub const FILE: &str = "session.json";

/// What the file is called whose lock the browser holds that has the other one. There is nothing in it.
pub const LOCK: &str = "session.lock";

/// The file, with what it is to say. The window has one and what quits the browser another, both of the same
/// file; the lock goes with the last of them.
#[derive(Clone, Debug)]
pub struct SessionFile(Arc<Shared>);

/// What a browser that starts finds of the last one.
#[derive(Debug)]
pub struct Opened {
    /// The file, to be written. `None` when this browser keeps nothing.
    pub file: Option<SessionFile>,
    /// The desks and tabs that the last browser left, if it left some.
    pub left: Option<Described<Holds>>,
    /// What is to be said when it is not all as it should be.
    pub complaint: Option<String>,
}

#[derive(Debug)]
struct Shared {
    path: PathBuf,
    /// What was kept last, if something was. Nobody waits for the disk with this.
    newest: Mutex<Option<Arc<Described<Holds>>>>,
    /// The text the file has, as it was read or written last. Held by who writes.
    written: Mutex<Option<Vec<u8>>>,
    /// The last try to write what was kept failed.
    failing: AtomicBool,
    _lock: Lock,
}

/// The lock of a file: no other browser has it meanwhile.
#[derive(Debug)]
struct Lock(File);

/// Why there is no lock.
enum NoLock {
    /// Another browser has it.
    Taken,
    /// It cannot be had: why.
    Unreadable(Unreadable),
}

impl<E: Into<Unreadable>> From<E> for NoLock {
    fn from(e: E) -> Self {
        Self::Unreadable(e.into())
    }
}

impl Lock {
    /// Takes the lock of the file at `path`, which is made if there is none.
    fn take(path: &Path) -> Result<Self, NoLock> {
        if !is_there(path)?
            && let Some(folder) = path.parent()
        {
            make_folder(folder)?;
        }
        let mut open = OpenOptions::new();
        // Nothing is written, but some file systems lock for nobody who may not.
        open.write(true).create(true).truncate(false);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
        let file = open.open(path)?;
        match file.try_lock() {
            Ok(()) => Ok(Self(file)),
            Err(fs::TryLockError::WouldBlock) => Err(NoLock::Taken),
            Err(fs::TryLockError::Error(e)) => Err(e.into()),
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        // To close the file is not enough: a program that is being started has it too, for a moment.
        let _ = self.0.unlock();
    }
}

impl SessionFile {
    /// Takes the lock in the data folder `folder` and reads the file there.
    pub fn open(folder: &Path) -> Opened {
        let (path, lock) = (folder.join(FILE), folder.join(LOCK));
        let without = |complaint| Opened {
            file: None,
            left: None,
            complaint: Some(complaint),
        };
        let lock = match Lock::take(&lock) {
            Ok(lock) => lock,
            Err(NoLock::Taken) => {
                return without(format!(
                    "Another rweb is running and has the tabs that are kept in {}, so this one starts \
                     without them and keeps none",
                    folder.display()
                ));
            }
            Err(NoLock::Unreadable(e)) => {
                return without(format!(
                    "{} cannot be locked, so rweb starts without the tabs of the last time and keeps \
                     none: {e}",
                    lock.display()
                ));
            }
        };
        let keeps_none = |why: String| {
            without(format!(
                "{} is left as it is, so rweb starts without the tabs of the last time and keeps none: \
                 {why}",
                path.display()
            ))
        };
        let read = match read(&path, MOST_BYTES as u64) {
            Ok(None) => Ok((None, None)),
            Ok(Some(text)) => match from_text(&text) {
                Ok(left) => Ok((Some(text), Some(left))),
                Err(newer @ Unread::Newer(_)) => return keeps_none(newer.to_string()),
                Err(Unread::Broken(how)) => Err(how),
            },
            Err(Unreadable::System(e)) => return keeps_none(e.to_string()),
            Err(e @ (Unreadable::NoFile | Unreadable::TooLarge(_))) => Err(e.to_string()),
        };
        let complaint = read.as_ref().err().map(|why| {
            format!(
                "{} cannot be read, so rweb starts without the tabs of the last time: {why}",
                path.display()
            )
        });
        let (written, left) = read.unwrap_or_default();
        let shared = Shared {
            path,
            newest: Mutex::new(None),
            written: Mutex::new(written),
            failing: AtomicBool::new(false),
            _lock: lock,
        };
        Opened {
            file: Some(Self(Arc::new(shared))),
            left,
            complaint,
        }
    }

    /// Has it say `described`, once it is written ([`SessionFile::write`]).
    pub fn keep(&self, described: Described<Holds>) {
        *lock(&self.0.newest) = Some(Arc::new(described));
    }

    /// Writes the file, if something was kept that it does not say yet. Where somebody writes it already
    /// this returns at once, and they write what is newest when they are done: one thread at most waits for a
    /// disk that hangs. Returns what is to be said if it cannot be written, once until it can again.
    pub fn write(&self) -> Option<String> {
        let mut complaint = None;
        loop {
            let mut written = match self.0.written.try_lock() {
                Ok(written) => written,
                Err(TryLockError::Poisoned(e)) => e.into_inner(),
                Err(TryLockError::WouldBlock) => return complaint,
            };
            let kept = self.0.newest()?;
            complaint = self.0.write(&kept, &mut written).or(complaint);
            // Only then, for who came until then has left it to this one.
            drop(written);
            let newest = self.0.newest();
            if newest.is_some_and(|newest| Arc::ptr_eq(&newest, &kept)) {
                return complaint;
            }
        }
    }

    /// [`SessionFile::write`] for the last time: it waits for who writes it already.
    pub fn write_last(&self) -> Option<String> {
        let mut written = lock(&self.0.written);
        self.0.write(&*self.0.newest()?, &mut written)
    }

    /// Whether what was kept could not be written when that was tried last. Nobody waits for the disk with
    /// this.
    pub fn is_failing(&self) -> bool {
        self.0.failing.load(Ordering::Relaxed)
    }
}

impl Shared {
    fn newest(&self) -> Option<Arc<Described<Holds>>> {
        lock(&self.newest).clone()
    }

    fn write(&self, kept: &Described<Holds>, written: &mut Option<Vec<u8>>) -> Option<String> {
        let text = to_text(&fitting(kept.clone())).into_bytes();
        let done = match written.as_ref() == Some(&text) {
            true => Ok(()),
            false => replace(&self.path, &text),
        };
        let was_failing = self.failing.swap(done.is_err(), Ordering::Relaxed);
        match done {
            Ok(()) => {
                *written = Some(text);
                None
            }
            Err(e) => {
                (!was_failing).then(|| format!("{} is not written: {e}", self.path.display()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, SystemTime};

    use crate::address::Address;
    use crate::desks::{DescribedDesk, DescribedTab};
    use crate::history::History;

    /// A folder of its own for one test, gone with it.
    struct Folder(PathBuf);

    impl Folder {
        fn new(test: &str) -> Self {
            let name = format!("rweb-session-file-{}-{test}", std::process::id());
            let folder = std::env::temp_dir().join(name);
            let _ = fs::remove_dir_all(&folder);
            fs::create_dir(&folder).unwrap();
            Self(folder)
        }

        /// The data folder. It is not there yet.
        fn data(&self) -> PathBuf {
            self.0.join("data")
        }

        fn file(&self) -> PathBuf {
            self.data().join(FILE)
        }

        /// Makes the data folder, with `text` as the file.
        fn with(self, text: impl AsRef<[u8]>) -> Self {
            fs::create_dir(self.data()).unwrap();
            fs::write(self.file(), text).unwrap();
            self
        }

        /// The names of all that is in the data folder.
        fn names(&self) -> Vec<String> {
            let all = fs::read_dir(self.data()).unwrap();
            let names = all.map(|e| e.unwrap().file_name().into_string().unwrap());
            let mut names: Vec<_> = names.collect();
            names.sort();
            names
        }

        /// What the browser that starts next has again, which is told nothing.
        fn left(&self) -> Option<Described<Holds>> {
            let opened = SessionFile::open(&self.data());
            assert!(opened.file.is_some());
            assert_eq!(opened.complaint, None);
            opened.left
        }

        /// A browser that starts and keeps nothing says so, in one line with `why` in it.
        fn keeps_none(&self, why: &str) {
            let opened = SessionFile::open(&self.data());
            assert!(opened.file.is_none() && opened.left.is_none(), "{why}");
            says(opened.complaint, &[why, "keeps none"]);
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn says(complaint: Option<String>, all: &[&str]) {
        let complaint = complaint.unwrap_or_else(|| panic!("a word about {all:?}"));
        assert!(!complaint.contains('\n'), "{complaint}");
        for what in all {
            assert!(complaint.contains(what), "{what}: {complaint}");
        }
    }

    /// The file in the data folder of `folder`, which is read without a word.
    fn open(folder: &Folder) -> SessionFile {
        let opened = SessionFile::open(&folder.data());
        assert_eq!(opened.complaint, None);
        opened.file.expect("the lock")
    }

    /// A desk with one tab, that is at page `n`.
    fn at(n: usize) -> Described<Holds> {
        let page = Address::parse(&format!("https://a.test/{n}")).unwrap();
        let holds = Holds::Page {
            history: History::earlier([(page, None)], 0),
            now: None,
            title: None,
        };
        Described {
            desks: vec![DescribedDesk {
                tabs: vec![DescribedTab {
                    holds,
                    locked: false,
                    leaves_out: Vec::new(),
                    text_of: Vec::new(),
                }],
                tree: None,
                active: Some(0),
            }],
            front: 0,
        }
    }

    #[test]
    fn what_is_kept_is_there_at_the_next_start_and_nothing_is_left_beside_it() {
        let folder = Folder::new("writing");
        let file = open(&folder);
        // Nothing was there, and nothing is to be kept yet.
        assert_eq!((file.write(), file.write_last()), (None, None));
        assert_eq!(folder.names(), [LOCK]);
        file.keep(at(1));
        assert!(!folder.file().exists(), "not before it is written");
        assert_eq!(file.write(), None);
        assert_eq!(folder.names(), [FILE, LOCK]);
        drop(file);
        assert_eq!(folder.left(), Some(at(1)));

        // What it says already is not written, whether it was read or written, and whoever has the file.
        let file = open(&folder);
        let touched = |file: &SessionFile, n: usize| {
            fs::write(folder.file(), "touched").unwrap();
            file.keep(at(n));
            assert_eq!((file.write(), file.clone().write_last()), (None, None));
            fs::read_to_string(folder.file()).unwrap() == "touched"
        };
        assert!(touched(&file, 1));
        assert!(!touched(&file, 2));
        assert!(touched(&file, 2));
        file.clone().keep(at(3));
        assert_eq!(file.write_last(), None);
        drop(file);
        assert_eq!(folder.left(), Some(at(3)));
        assert_eq!(folder.names(), [FILE, LOCK]);
    }

    #[test]
    fn a_file_that_says_nothing_is_said_and_the_next_change_writes_over_it() {
        let large = vec![b' '; MOST_BYTES + 1];
        for (text, why) in [
            (&b"no such text"[..], "expected"),
            (b"", "EOF"),
            (b"{\"version\": 1}", "desks"),
            (&large, "larger than 4194304 bytes"),
        ] {
            let folder = Folder::new("nothing").with(text);
            let opened = SessionFile::open(&folder.data());
            assert_eq!(opened.left, None);
            says(opened.complaint, &[FILE, "cannot be read", why]);
            let file = opened.file.expect("the lock");
            // Not as long as nothing changes.
            assert_eq!((file.write(), file.write_last()), (None, None));
            assert!(fs::read(folder.file()).unwrap() == text, "{why}");
            file.keep(at(1));
            assert_eq!(file.write(), None);
            drop(file);
            assert_eq!(folder.left(), Some(at(1)));
        }
        // As large as is read.
        let mut text = to_text(&at(1)).into_bytes();
        text.resize(MOST_BYTES, b' ');
        assert_eq!(Folder::new("large").with(text).left(), Some(at(1)));
    }

    #[test]
    fn what_a_newer_browser_wrote_is_not_touched() {
        let text = "{\"version\": 2,\n \"tabs\": [\"in another way\"]}";
        let folder = Folder::new("newer").with(text);
        // It does not keep the lock either: the second one is told the same.
        for _ in 0..2 {
            folder.keeps_none("newer rweb wrote it, in version 2");
            assert_eq!(fs::read_to_string(folder.file()).unwrap(), text);
        }
        assert_eq!(folder.names(), [FILE, LOCK]);
    }

    /// The system may let it be read the next time.
    #[cfg(unix)]
    #[test]
    fn a_file_the_system_does_not_let_be_read_is_not_touched() {
        let folder = Folder::new("unreadable");
        fs::create_dir(folder.data()).unwrap();
        // One that leads to itself.
        std::os::unix::fs::symlink(FILE, folder.file()).unwrap();
        folder.keeps_none(FILE);
        assert!(fs::symlink_metadata(folder.file()).unwrap().is_symlink());
        // It passed.
        fs::remove_file(folder.file()).unwrap();
        fs::write(folder.file(), to_text(&at(1))).unwrap();
        assert_eq!(folder.left(), Some(at(1)));
    }

    #[test]
    fn one_browser_at_a_time_has_the_tabs() {
        let folder = Folder::new("two").with(to_text(&at(1)));
        let file = open(&folder);
        folder.keeps_none("Another rweb");
        // What quits the browser has it too, and is the last to go.
        let last = file.clone();
        last.keep(at(2));
        drop(file);
        folder.keeps_none("Another rweb");
        assert_eq!(last.write_last(), None);
        // A program the browser starts has all its files for a moment.
        let started = last.0._lock.0.try_clone().unwrap();
        drop(last);
        assert_eq!(folder.left(), Some(at(2)));
        drop(started);
        // It is as one is that a browser left which was stopped: there is nobody who has the lock.
        assert!(folder.data().join(LOCK).exists());
        assert_eq!(folder.left(), Some(at(2)));
    }

    #[test]
    fn a_browser_that_gets_no_lock_reads_and_writes_nothing() {
        let text = to_text(&at(1));
        let folder = Folder::new("no-lock").with(&text);
        let lock = folder.data().join(LOCK);
        fs::create_dir(&lock).unwrap();
        folder.keeps_none("no regular file");
        assert_eq!(fs::read_to_string(folder.file()).unwrap(), text);
        fs::remove_dir(&lock).unwrap();
        assert_eq!(folder.left(), Some(at(1)));
        // The data folder cannot be made: a file has its place.
        fs::remove_dir_all(folder.data()).unwrap();
        fs::write(folder.data(), "").unwrap();
        folder.keeps_none(LOCK);
        assert_eq!(fs::read(folder.data()).unwrap(), b"");
    }

    #[cfg(unix)]
    #[test]
    fn nothing_waits_for_a_file_that_is_a_pipe() {
        let pipe = |path: &Path| {
            let made = std::process::Command::new("mkfifo").arg(path).status();
            assert!(made.expect("mkfifo").success());
        };
        let folder = Folder::new("pipes");
        fs::create_dir(folder.data()).unwrap();
        let lock = folder.data().join(LOCK);
        pipe(&lock);
        folder.keeps_none("no regular file");
        fs::remove_file(&lock).unwrap();
        // It is only in the way.
        pipe(&folder.file());
        let opened = SessionFile::open(&folder.data());
        says(opened.complaint, &[FILE, "no regular file"]);
        let file = opened.file.unwrap();
        file.keep(at(1));
        assert_eq!(file.write(), None);
        drop(file);
        assert_eq!(folder.left(), Some(at(1)));
    }

    #[test]
    fn a_file_that_cannot_be_written_is_said_once_until_it_can_again() {
        let folder = Folder::new("refused");
        let file = open(&folder);
        // It is a folder, which no file takes the place of.
        let in_the_way = |is_there: bool| {
            let something = folder.file().join("something");
            match is_there {
                true => fs::create_dir_all(something).unwrap(),
                false => fs::remove_dir_all(folder.file()).unwrap(),
            }
        };
        assert!(!file.is_failing());
        for n in 1..3 {
            in_the_way(true);
            file.keep(at(n));
            assert!(!file.is_failing(), "it was not tried yet");
            says(file.write(), &[FILE, "is not written"]);
            assert!(file.is_failing() && file.clone().is_failing());
            assert_eq!(
                (file.write(), file.write_last()),
                (None, None),
                "it was said"
            );
            assert_eq!(folder.names(), [FILE, LOCK], "nothing is left beside it");
            in_the_way(false);
            // It is tried again with what was kept before.
            assert!(file.is_failing());
            assert_eq!(file.write(), None);
            assert!(!file.is_failing());
            assert_eq!(fs::read_to_string(folder.file()).unwrap(), to_text(&at(n)));
            fs::remove_file(folder.file()).unwrap();
        }
        // What is to be kept is again what was written last: that something else could not be is over.
        in_the_way(true);
        file.keep(at(3));
        says(file.write_last(), &[FILE]);
        file.keep(at(2));
        assert_eq!(file.write(), None);
        assert!(!file.is_failing());
    }

    /// A disk can hang for as long as it likes.
    #[test]
    fn nobody_waits_for_who_writes_already_but_the_last() {
        let folder = Folder::new("waiting");
        let file = open(&folder);
        let writes = lock(&file.0.written);
        file.keep(at(1));
        assert_eq!(file.write(), None);
        assert!(!file.is_failing() && !folder.file().exists());
        drop(writes);
        let (holds, comes) = (AtomicBool::new(false), AtomicBool::new(false));
        std::thread::scope(|threads| {
            threads.spawn(|| {
                let writes = lock(&file.0.written);
                holds.store(true, Ordering::SeqCst);
                while !comes.load(Ordering::SeqCst) {
                    std::thread::yield_now();
                }
                for _ in 0..10_000 {
                    std::thread::yield_now();
                }
                drop(writes);
            });
            while !holds.load(Ordering::SeqCst) {
                std::thread::yield_now();
            }
            comes.store(true, Ordering::SeqCst);
            assert_eq!(file.write_last(), None);
        });
        drop(file);
        assert_eq!(folder.left(), Some(at(1)));
    }

    #[test]
    fn who_writes_last_writes_the_newest_and_the_file_is_whole_at_any_time() {
        let folder = Folder::new("at-once");
        let file = open(&folder);
        let whole = AtomicUsize::new(0);
        let is_whole = || {
            if let Ok(text) = fs::read(folder.file()) {
                assert_eq!(from_text(&text).unwrap().len(), 1);
                whole.fetch_add(1, Ordering::Relaxed);
            }
        };
        std::thread::scope(|threads| {
            let mut writers = Vec::new();
            for n in 0..100 {
                file.keep(at(n));
                let file = file.clone();
                writers.push(threads.spawn(move || file.write()));
                is_whole();
            }
            for writer in writers {
                assert_eq!(writer.join().unwrap(), None);
                is_whole();
            }
        });
        assert!(whole.into_inner() > 0);
        let there = || from_text(&fs::read(folder.file()).unwrap()).unwrap();
        assert_eq!(there(), at(99));
        // While one writes, another leaves it to them.
        for n in 100..200 {
            file.keep(at(n));
            std::thread::scope(|threads| {
                let first = threads.spawn(|| file.write());
                while file.0.written.try_lock().is_ok() && !first.is_finished() {
                    std::thread::yield_now();
                }
                file.keep(at(n + 1000));
                assert_eq!(file.write(), None);
                assert_eq!(first.join().unwrap(), None);
            });
            assert_eq!(there(), at(n + 1000));
        }
        assert_eq!(folder.names(), [FILE, LOCK]);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_a_file_stays_one_and_that_file_is_written() {
        let folder = Folder::new("links").with("");
        let own = folder.0.join("own.json");
        fs::rename(folder.file(), &own).unwrap();
        fs::write(&own, to_text(&at(1))).unwrap();
        std::os::unix::fs::symlink("../own.json", folder.file()).unwrap();
        assert_eq!(folder.left(), Some(at(1)));
        let file = open(&folder);
        file.keep(at(2));
        assert_eq!(file.write(), None);
        assert!(fs::symlink_metadata(folder.file()).unwrap().is_symlink());
        assert_eq!(fs::read_to_string(own).unwrap(), to_text(&at(2)));
    }

    #[test]
    fn what_a_browser_left_that_was_stopped_as_it_wrote_goes_after_a_while() {
        let folder = Folder::new("left").with("");
        let day = Duration::from_secs(24 * 60 * 60);
        for (name, age) in [
            ("session.json.0123456789abcdef.new", day * 2),
            ("session.json.1123456789abcdef.new", day / 2),
            ("window.json.2123456789abcdef.new", day * 2),
        ] {
            let left = File::create(folder.data().join(name)).unwrap();
            left.set_modified(SystemTime::now() - age).unwrap();
        }
        let file = SessionFile::open(&folder.data()).file.unwrap();
        file.keep(at(1));
        assert_eq!(file.write(), None);
        let stay = [
            FILE,
            "session.json.1123456789abcdef.new",
            LOCK,
            "window.json.2123456789abcdef.new",
        ];
        assert_eq!(folder.names(), stay);
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_reads_it() {
        use std::os::unix::fs::PermissionsExt as _;
        let rights = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let folder = Folder::new("rights");
        let file = open(&folder);
        file.keep(at(1));
        assert_eq!(file.write(), None);
        let data = folder.data();
        assert_eq!(rights(&data), 0o700);
        assert_eq!(
            (rights(&folder.file()), rights(&data.join(LOCK))),
            (0o600, 0o600)
        );
        // Also where others could read the one that was there, in a folder of the user's own.
        fs::set_permissions(&data, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(folder.file(), fs::Permissions::from_mode(0o644)).unwrap();
        file.keep(at(2));
        assert_eq!(file.write(), None);
        assert_eq!((rights(&data), rights(&folder.file())), (0o755, 0o600));
    }

    /// What there is no room for is left out, so that the next browser can read the rest.
    #[test]
    fn what_is_written_is_never_too_large_to_be_read() {
        let folder = Folder::new("room");
        let file = open(&folder);
        let mut many = at(1);
        let question = Holds::Conversation {
            service: crate::providers::ProviderId::Local,
            question: Some("\"\n".repeat(crate::ai::MAX_TURN_BYTES / 2)),
        };
        let asked = many.desks[0].tabs[0].clone();
        many.desks[0].tabs.extend((0..40).map(|_| DescribedTab {
            holds: question.clone(),
            ..asked.clone()
        }));
        file.keep(many.clone());
        assert_eq!(file.write(), None);
        drop(file);
        let left = folder.left().unwrap();
        assert_eq!(left.len(), crate::session::kept(&many));
        assert!(left.len() > 1 && left.tabs().eq(many.tabs().take(left.len())));
    }
}
