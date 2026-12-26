//! The file that has the desks and tabs from one run of the browser to the next: [`FILE`] in its data
//! folder ([`crate::cli::data_dir`]), as text of [`crate::session`].
//!
//! [`SessionFile`] reads it once, before there is a window, and writes it when something else is to be kept
//! than it has. A new file takes the place of the old one, so it is whole at any time, and only the user may
//! read it. When something removed or replaced the file that this browser read or wrote last, what it is to
//! say is written once more, at the latest when the browser quits. What a browser that was stopped as it
//! wrote left beside it, which says as much as the file, is removed by the next one that has the lock.
//!
//! One browser at a time has it, for two would write over each other: it holds the lock of [`LOCK`] beside
//! it for as long as it runs, however it ends. Another one that is started meanwhile starts without what is
//! kept, and keeps nothing. It waits a moment before that, for the one before it may just be ending. The lock
//! is on a file, and holds nobody back once that is gone: so before it writes, a browser takes the lock of the
//! one that is there now, and writes nothing when another has that.
//!
//! What is there is never lost to a browser that cannot read it but may be able to later, or that is older
//! than the one that wrote it, which one that is too large is taken for: that one keeps nothing either. A
//! file in which nothing makes sense is as none, and is written over.

use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, TryLockError};
use std::time::Duration;

use crate::data_file::{
    Stamp, Unreadable, is_at, is_there, leads_nowhere, lock, make_folder, read_stamped,
    remove_left, replace_stamped,
};
use crate::desks::Described;
use crate::session::{MOST_BYTES, Unread, fitting, from_text, to_text};
use crate::tabs::Holds;

/// What the file is called in the browser's data folder.
pub const FILE: &str = "session.json";

/// What the file is called whose lock the browser holds that has the other one. There is nothing in it.
pub const LOCK: &str = "session.lock";

/// How long a browser that starts waits before it tries again to have the lock that another one has.
const TRY_AFTER: Duration = Duration::from_millis(25);

/// How often it does: for about a second. One that quit is still there for a moment after its window went, and
/// longer when the disk is slow.
const TRIES: usize = 40;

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
    /// The data folder.
    folder: PathBuf,
    /// What was kept last, if something was. Nobody waits for the disk with this.
    newest: Mutex<Option<Arc<Described<Holds>>>>,
    /// What this browser has of the disk. Held by who writes.
    disk: Mutex<Disk>,
    /// The last try to write what was kept failed.
    failing: AtomicBool,
}

#[derive(Debug)]
struct Disk {
    lock: Lock,
    /// The text of the file, as it was read or written last, and which file that was.
    written: Option<(Vec<u8>, Stamp)>,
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
    /// Takes the lock in the data folder `folder` and reads the file there. While another browser has the
    /// lock this waits for up to a second: that one may just be ending.
    pub fn open(folder: &Path) -> Opened {
        let mut tries = 0..TRIES;
        Self::open_after(folder, || {
            let tries_again = tries.next().is_some();
            if tries_again {
                std::thread::sleep(TRY_AFTER);
            }
            tries_again
        })
    }

    /// The same, but `waits` says each time that another browser has the lock whether to try again, once it
    /// waited as long as it likes.
    fn open_after(folder: &Path, mut waits: impl FnMut() -> bool) -> Opened {
        let (path, lock) = (folder.join(FILE), folder.join(LOCK));
        let without = |complaint| Opened {
            file: None,
            left: None,
            complaint: Some(complaint),
        };
        let taken = loop {
            match Lock::take(&lock) {
                Err(NoLock::Taken) if waits() => {}
                taken => break taken,
            }
        };
        let lock = match taken {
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
        // Who has the lock is the only one that writes.
        remove_left(&path);
        let keeps_none = |why: String| {
            without(format!(
                "{} is left as it is, so rweb starts without the tabs of the last time and keeps none: \
                 {why}",
                path.display()
            ))
        };
        let read = match read_stamped(&path, MOST_BYTES as u64) {
            Ok(None) if leads_nowhere(&path) => return keeps_none(LEADS_NOWHERE.to_owned()),
            Ok(None) => Ok((None, None)),
            Ok(Some(read)) => match from_text(&read.0) {
                Ok(left) => Ok((Some(read), Some(left))),
                Err(newer @ Unread::Newer(_)) => return keeps_none(newer.to_string()),
                Err(Unread::Broken(how)) => Err(how),
            },
            // This browser writes none that is too large.
            Err(e @ (Unreadable::System(_) | Unreadable::TooLarge(_))) => {
                return keeps_none(e.to_string());
            }
            Err(e @ Unreadable::NoFile) => Err(e.to_string()),
        };
        let complaint = read.as_ref().err().map(|why| {
            format!(
                "{} cannot be read, so rweb starts without the tabs of the last time: {why}",
                path.display()
            )
        });
        let (written, left) = read.unwrap_or_default();
        let shared = Shared {
            folder: folder.to_owned(),
            newest: Mutex::new(None),
            disk: Mutex::new(Disk { lock, written }),
            failing: AtomicBool::new(false),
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

    /// Writes the file, if it does not say what was kept last, or is not the one any more that this browser
    /// read or wrote last. Where somebody writes it already this returns at once, and they write what is newest
    /// when they are done: one thread at most waits for a disk that hangs. Returns what is to be said if it
    /// cannot be written, once until it can again.
    pub fn write(&self) -> Option<String> {
        let mut complaint = None;
        loop {
            let mut disk = match self.0.disk.try_lock() {
                Ok(disk) => disk,
                Err(TryLockError::Poisoned(e)) => e.into_inner(),
                Err(TryLockError::WouldBlock) => return complaint,
            };
            let kept = self.0.newest();
            complaint = self.0.write(kept.as_deref(), &mut disk).or(complaint);
            // Only then, for who came until then has left it to this one.
            drop(disk);
            let as_before = match (self.0.newest(), kept) {
                (Some(newest), Some(kept)) => Arc::ptr_eq(&newest, &kept),
                (newest, _) => newest.is_none(),
            };
            if as_before {
                return complaint;
            }
        }
    }

    /// [`SessionFile::write`] for the last time: it waits for who writes it already.
    pub fn write_last(&self) -> Option<String> {
        let mut disk = lock(&self.0.disk);
        self.0.write(self.0.newest().as_deref(), &mut disk)
    }

    /// Whether what was kept could not be written when that was tried last. Nobody waits for the disk with
    /// this.
    pub fn is_failing(&self) -> bool {
        self.0.failing.load(Ordering::Relaxed)
    }
}

/// Why a link that leads to no file is neither read nor written.
const LEADS_NOWHERE: &str = "it is a link to a file that is not there";

impl Shared {
    fn newest(&self) -> Option<Arc<Described<Holds>>> {
        lock(&self.newest).clone()
    }

    /// Has the file say what was `kept`, or what it said when nothing was since the browser was started. One
    /// in which nothing made sense then stays until something is.
    fn write(&self, kept: Option<&Described<Holds>>, disk: &mut Disk) -> Option<String> {
        let written = disk.written.as_ref();
        let text = match kept {
            Some(kept) => to_text(&fitting(kept.clone())).into_bytes(),
            None => written?.0.clone(),
        };
        let path = self.folder.join(FILE);
        let is_there = written
            .is_some_and(|(last, stamp)| *last == text && Stamp::at(&path).as_ref() == Some(stamp));
        let done = match is_there {
            true => Ok(()),
            false => disk.put(&self.folder, &path, text),
        };
        let was_failing = self.failing.swap(done.is_err(), Ordering::Relaxed);
        let why = done.err().filter(|_| !was_failing)?;
        Some(format!("{} is not written: {why}", path.display()))
    }
}

impl Disk {
    /// Puts a file with `text` at `path` in `folder`, with the lock of the lock file that is there now; or why
    /// not.
    fn put(&mut self, folder: &Path, path: &Path, text: Vec<u8>) -> Result<(), String> {
        let lock = folder.join(LOCK);
        if !is_at(&self.lock.0, &lock) {
            self.lock = Lock::take(&lock).map_err(|e| match e {
                NoLock::Taken => "another rweb is running and has the file by now".to_owned(),
                NoLock::Unreadable(e) => format!("{} cannot be locked: {e}", lock.display()),
            })?;
        }
        if leads_nowhere(path) {
            return Err(LEADS_NOWHERE.to_owned());
        }
        let stamp = replace_stamped(path, &text).map_err(|e| e.to_string())?;
        self.written = Some((text, stamp));
        Ok(())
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

        /// A browser that starts and keeps nothing says so, in one line with `why` in it. It does not wait
        /// for another one.
        fn keeps_none(&self, why: &str) {
            let opened = SessionFile::open_after(&self.data(), || false);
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
                    text_size: crate::text_size::TextSize::NORMAL,
                    leaves_out: Arc::default(),
                    text_of: Vec::new(),
                }],
                tree: None,
                active: Some(0),
            }],
            front: 0,
            closed: Vec::new(),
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
        let is_written = |file: &SessionFile, n: usize| {
            let before = Stamp::at(&folder.file());
            file.keep(at(n));
            assert_eq!((file.write(), file.clone().write_last()), (None, None));
            Stamp::at(&folder.file()) != before
        };
        assert!(!is_written(&file, 1));
        assert!(is_written(&file, 2));
        assert!(!is_written(&file, 2));
        file.clone().keep(at(3));
        assert_eq!(file.write_last(), None);
        drop(file);
        assert_eq!(folder.left(), Some(at(3)));
        assert_eq!(folder.names(), [FILE, LOCK]);
    }

    #[test]
    fn a_file_that_says_nothing_is_said_and_the_next_change_writes_over_it() {
        for (text, why) in [
            (&b"no such text"[..], "expected"),
            (b"", "EOF"),
            (b"{\"version\": 1}", "desks"),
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
    }

    /// This browser writes none that is larger than it reads, so a later one did.
    #[test]
    fn a_file_that_is_too_large_is_not_touched() {
        let mut text = to_text(&at(1)).into_bytes();
        text.resize(MOST_BYTES, b' ');
        assert_eq!(Folder::new("large").with(&text).left(), Some(at(1)));
        for start in ["{\"version\": 2}", "{\"version\": 1}", "no such text"] {
            text[..start.len()].copy_from_slice(start.as_bytes());
            text.resize(MOST_BYTES + 1, b' ');
            let folder = Folder::new("larger").with(&text);
            folder.keeps_none("larger than 4194304 bytes");
            assert!(fs::read(folder.file()).unwrap() == text, "{start}");
        }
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

    /// Where the link leads may be a disk that is not there just now.
    #[cfg(unix)]
    #[test]
    fn a_link_that_leads_to_no_file_stays_one() {
        let folder = Folder::new("nowhere").with("");
        let is_link = || fs::symlink_metadata(folder.file()).unwrap().is_symlink();
        fs::remove_file(folder.file()).unwrap();
        std::os::unix::fs::symlink("../disk/own.json", folder.file()).unwrap();
        folder.keeps_none("a link to a file that is not there");
        assert!(is_link() && !folder.0.join("disk").exists());
        // The folder it leads to is there, and no file in it.
        let disk = folder.0.join("disk");
        fs::create_dir(&disk).unwrap();
        folder.keeps_none("a link to a file that is not there");
        fs::write(disk.join("own.json"), to_text(&at(1))).unwrap();
        // The disk goes while the browser runs, and comes back.
        let file = open(&folder);
        let away = folder.0.join("away");
        fs::rename(&disk, &away).unwrap();
        file.keep(at(2));
        let why = [FILE, "is not written", "a link to a file that is not there"];
        says(file.write(), &why);
        assert!(file.is_failing() && is_link());
        assert_eq!(folder.names(), [FILE, LOCK]);
        fs::rename(&away, &disk).unwrap();
        assert_eq!(file.write_last(), None);
        assert!(!file.is_failing() && is_link());
        drop(file);
        assert_eq!(folder.left(), Some(at(2)));
    }

    #[test]
    fn a_browser_that_starts_waits_for_the_one_that_is_ending() {
        let folder = Folder::new("ending").with(to_text(&at(1)));
        // It is gone by the third time.
        let (mut before, mut tries) = (Some(open(&folder)), 0);
        let opened = SessionFile::open_after(&folder.data(), || {
            tries += 1;
            if tries == 3 {
                before = None;
            }
            true
        });
        assert_eq!(
            (tries, opened.complaint, opened.left),
            (3, None, Some(at(1)))
        );
        // One that goes on running is not waited for longer than that.
        let mut tries = 0..5;
        let another = SessionFile::open_after(&folder.data(), || tries.next().is_some());
        assert!(another.file.is_none() && another.left.is_none() && tries.is_empty());
        says(another.complaint, &["Another rweb", "keeps none"]);
        assert!(opened.file.is_some());
        // Nothing else is waited for.
        drop(opened.file);
        fs::write(folder.file(), "{\"version\": 2}").unwrap();
        let newer = SessionFile::open_after(&folder.data(), || panic!("nobody has it"));
        says(newer.complaint, &["newer"]);
        assert_eq!(
            TRY_AFTER * u32::try_from(TRIES).unwrap(),
            Duration::from_secs(1)
        );
    }

    /// Something else removed it, or wrote something there.
    #[test]
    fn what_the_file_says_is_there_when_the_browser_quits_whatever_became_of_it() {
        // As much text as there was, so that the size does not tell.
        let other = |folder: &Folder| vec![b' '; fs::read(folder.file()).unwrap().len()];
        let set_time = |path: &Path, time: SystemTime| {
            let file = OpenOptions::new().write(true).open(path).unwrap();
            file.set_modified(time).unwrap();
        };
        let time = |path: &Path| fs::metadata(path).unwrap().modified().unwrap();
        let changes: [&dyn Fn(&Folder); 5] = [
            &|folder| fs::remove_file(folder.file()).unwrap(),
            &|folder| fs::remove_dir_all(folder.data()).unwrap(),
            &|folder| fs::write(folder.file(), "{}").unwrap(),
            &|folder| {
                let before = time(&folder.file());
                fs::write(folder.file(), other(folder)).unwrap();
                set_time(&folder.file(), before + Duration::from_secs(5));
            },
            // Another file of the same time.
            &|folder| {
                let new = folder.data().join("other");
                fs::write(&new, other(folder)).unwrap();
                set_time(&new, time(&folder.file()));
                if cfg!(unix) {
                    fs::rename(new, folder.file()).unwrap();
                } else {
                    fs::remove_file(new).unwrap();
                }
            },
        ];
        for change in changes {
            // Nothing changed since it was read.
            let folder = Folder::new("changed").with(to_text(&at(1)));
            let file = open(&folder);
            change(&folder);
            assert_eq!(file.write_last(), None);
            assert_eq!(fs::read_to_string(folder.file()).unwrap(), to_text(&at(1)));
            // Nor since it was written.
            file.keep(at(2));
            assert_eq!(file.write(), None);
            change(&folder);
            assert_eq!(file.write(), None);
            assert_eq!(fs::read_to_string(folder.file()).unwrap(), to_text(&at(2)));
            change(&folder);
            assert_eq!(file.write_last(), None);
            drop(file);
            assert_eq!(folder.left(), Some(at(2)));
            assert_eq!(folder.names(), [FILE, LOCK]);
        }
        // Where there was none, or one that says nothing, it stays so as long as nothing changes.
        let folder = Folder::new("unchanged").with("no such text");
        for text in [Some("no such text"), None] {
            let file = SessionFile::open(&folder.data()).file.unwrap();
            assert_eq!((file.write(), file.write_last()), (None, None));
            assert_eq!(fs::read_to_string(folder.file()).ok().as_deref(), text);
            let _ = fs::remove_file(folder.file());
        }
        // What cannot be written is said then too.
        let folder = Folder::new("in-the-way").with(to_text(&at(1)));
        let file = open(&folder);
        fs::remove_file(folder.file()).unwrap();
        fs::create_dir_all(folder.file().join("something")).unwrap();
        says(file.write_last(), &[FILE, "is not written"]);
        assert!(file.is_failing());
    }

    /// Somebody removed the file with the lock, which is empty: a lock is on a file and not on its name.
    #[cfg(unix)]
    #[test]
    fn a_browser_whose_lock_file_is_gone_writes_nothing_over_what_another_one_has() {
        let folder = Folder::new("lock-gone").with(to_text(&at(1)));
        let file = open(&folder);
        // Nobody else is there: it has the lock of a new one.
        fs::remove_file(folder.data().join(LOCK)).unwrap();
        file.keep(at(2));
        assert_eq!(file.write(), None);
        assert_eq!(folder.names(), [FILE, LOCK]);
        folder.keeps_none("Another rweb");
        // Another one came first.
        fs::remove_file(folder.data().join(LOCK)).unwrap();
        let another = open(&folder);
        file.keep(at(3));
        says(file.write(), &[FILE, "is not written", "another rweb"]);
        assert!(file.is_failing());
        assert_eq!(fs::read_to_string(folder.file()).unwrap(), to_text(&at(2)));
        // What this one has to say is there all the same.
        file.keep(at(2));
        assert_eq!(file.write(), None);
        assert!(!file.is_failing());
        another.keep(at(4));
        assert_eq!(another.write(), None);
        says(file.write_last(), &["another rweb"]);
        assert!(file.is_failing());
        assert_eq!(fs::read_to_string(folder.file()).unwrap(), to_text(&at(4)));
        // Once that one is gone it has the file again.
        drop(another);
        file.keep(at(5));
        assert_eq!(file.write(), None);
        assert!(!file.is_failing());
        folder.keeps_none("Another rweb");
        drop(file);
        assert_eq!(folder.left(), Some(at(5)));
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
        let started = lock(&last.0.disk).lock.0.try_clone().unwrap();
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
    }

    /// A disk can hang for as long as it likes.
    #[test]
    fn nobody_waits_for_who_writes_already_but_the_last() {
        let folder = Folder::new("waiting");
        let file = open(&folder);
        let writes = lock(&file.0.disk);
        file.keep(at(1));
        assert_eq!(file.write(), None);
        assert!(!file.is_failing() && !folder.file().exists());
        drop(writes);
        let (holds, comes) = (AtomicBool::new(false), AtomicBool::new(false));
        std::thread::scope(|threads| {
            threads.spawn(|| {
                let writes = lock(&file.0.disk);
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
                while file.0.disk.try_lock().is_ok() && !first.is_finished() {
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
    fn what_a_browser_left_that_was_stopped_as_it_wrote_goes_with_the_next_start() {
        let folder = Folder::new("left").with(to_text(&at(1)));
        let day = Duration::from_secs(24 * 60 * 60);
        let (new, old) = (
            "session.json.0123456789abcdef.new",
            "session.json.1123456789abcdef.new",
        );
        let other = "window.json.2123456789abcdef.new";
        let leave = |name, age| {
            let left = File::create(folder.data().join(name)).unwrap();
            left.set_modified(SystemTime::now() - age).unwrap();
        };
        leave(new, Duration::ZERO);
        leave(old, day * 2);
        leave(other, day * 2);
        let file = open(&folder);
        assert_eq!(folder.names(), [FILE, LOCK, other]);
        // One that has no lock leaves alone what the other one may be writing.
        leave(new, Duration::ZERO);
        folder.keeps_none("Another rweb");
        assert_eq!(folder.names(), [FILE, new, LOCK, other]);
        // One that is there while the file is written goes once it is old.
        leave(old, day * 2);
        file.keep(at(2));
        assert_eq!(file.write(), None);
        assert_eq!(folder.names(), [FILE, new, LOCK, other]);
        drop(file);
        #[cfg(unix)]
        {
            // Where the file is a link they are beside the one it leads to.
            let own = folder.0.join("own");
            fs::create_dir(&own).unwrap();
            fs::rename(folder.file(), own.join("tabs.json")).unwrap();
            std::os::unix::fs::symlink("../own/tabs.json", folder.file()).unwrap();
            let left = own.join("tabs.json.0123456789abcdef.new");
            let not_its = own.join("other.json.0123456789abcdef.new");
            for path in [&left, &not_its] {
                fs::write(path, "").unwrap();
            }
            drop(open(&folder));
            assert!(!left.exists() && not_its.exists());
            fs::remove_file(folder.file()).unwrap();
        }
        // It goes too where the file itself is left as it is.
        leave(new, Duration::ZERO);
        fs::write(folder.file(), r#"{"version":2}"#).unwrap();
        folder.keeps_none("version");
        assert_eq!(folder.names(), [FILE, LOCK, other]);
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
        assert_eq!(many.len() - left.len(), crate::session::lost(&many));
        assert!(left.len() > 1 && left.tabs().eq(many.tabs().take(left.len())));
    }
}
