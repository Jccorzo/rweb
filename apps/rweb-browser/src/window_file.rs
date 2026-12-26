//! What the browser keeps of its window from one run to the next ([`KeptWindow`]): how its own rows
//! look, the edge the user put the bar at, how large the window is and whether it is maximized. Which
//! page was open where is not part of it.
//!
//! It is one small text, [`FILE`] in the browser's data folder ([`crate::cli::data_dir`]).
//! [`WindowFile`] reads it once, before there is a window, and writes it when something of it is
//! another than was read or written last. What it reads may be anything: a value that makes no sense is
//! the one a first run has, and the others stand. What of the window's state is to be kept is
//! [`WindowWatch`]'s to say.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher as _, RandomState};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::desks::DockEdge;

/// What the file is called in the browser's data folder.
pub const FILE: &str = "window.json";

/// The most that is read of it, in bytes.
const MOST_BYTES: u64 = 64 * 1024;

/// How large the window is on a first run, in pixels: its width and its height.
pub const FIRST_PX: (u32, u32) = (1100, 800);

/// The least it can be: the header of one square alone has its address and the buttons of its history
/// then, and there is a page below it.
pub const LEAST_PX: (u32, u32) = (440, 300);

/// The most a width or a height in the file is believed to be: a window over several screens can be large.
const MOST_PX: u32 = 32_767;

/// How long after the last change the file is written.
pub const WRITE_AFTER: Duration = Duration::from_secs(2);

/// How long the window has a size for that to be one it was given. As it opens, and on its way to being
/// maximized or to full screen and back, it has others for a moment, and says before or after that what
/// it is.
const STANDS_AFTER: Duration = Duration::from_millis(500);

/// How old a new file is that nobody writes any more: far older than any write takes.
const LEFT_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

/// The most names that are looked at for such files.
const MOST_NAMES: usize = 4096;

/// What is kept of the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeptWindow {
    /// The browser's own rows are black on light, and not light on black.
    pub light: bool,
    /// The edge the user put the bar at ([`crate::desks::Desks::chosen_edge`]).
    pub bar: DockEdge,
    /// How wide and how high the window is while it is neither maximized nor full screen, in pixels.
    pub size: (u32, u32),
    /// Whether it is maximized.
    pub maximized: bool,
}

impl Default for KeptWindow {
    fn default() -> Self {
        Self {
            light: false,
            bar: DockEdge::default(),
            size: FIRST_PX,
            maximized: false,
        }
    }
}

/// The names of the edges in the file.
const EDGES: [(DockEdge, &str); 4] = [
    (DockEdge::Top, "top"),
    (DockEdge::Left, "left"),
    (DockEdge::Right, "right"),
    (DockEdge::Bottom, "bottom"),
];

impl KeptWindow {
    /// The text of the file that says this.
    pub fn to_text(&self) -> String {
        let bar = EDGES.iter().find(|(edge, _)| *edge == self.bar);
        let text = json!({
            "look": if self.light { "light" } else { "dark" },
            "bar": bar.map_or("top", |(_, name)| name),
            "width": self.size.0,
            "height": self.size.1,
            "maximized": self.maximized,
        });
        format!("{text:#}\n")
    }

    /// What the file says whose bytes are `text`; or why it says nothing. What is not in it, is not
    /// known, or makes no sense is as on a first run.
    pub fn from_text(text: &[u8]) -> Result<Self, String> {
        let said: Value = serde_json::from_slice(text).map_err(|e| e.to_string())?;
        let said = said.as_object().ok_or("it is no JSON object")?;
        let first = Self::default();
        let px = |name: &str, least: u32, first: u32| {
            let px = said.get(name).and_then(Value::as_u64);
            let px = px.and_then(|px| u32::try_from(px).ok());
            let px = px.filter(|px| (1..=MOST_PX).contains(px));
            px.map_or(first, |px| px.max(least))
        };
        let name = |name: &str| said.get(name).and_then(Value::as_str);
        let bar = EDGES.iter().find(|(_, edge)| name("bar") == Some(edge));
        Ok(Self {
            light: match name("look") {
                Some("light") => true,
                Some("dark") => false,
                _ => first.light,
            },
            bar: bar.map_or(first.bar, |(edge, _)| *edge),
            size: (
                px("width", LEAST_PX.0, first.size.0),
                px("height", LEAST_PX.1, first.size.1),
            ),
            maximized: (said.get("maximized").and_then(Value::as_bool)).unwrap_or(first.maximized),
        })
    }

    /// `there`, with what of this is another than it `was`.
    fn changed_in(&self, was: &Self, there: &Self) -> Self {
        fn one<T: Copy + PartialEq>(now: T, was: T, there: T) -> T {
            if now == was { there } else { now }
        }
        Self {
            light: one(self.light, was.light, there.light),
            bar: one(self.bar, was.bar, there.bar),
            size: one(self.size, was.size, there.size),
            maximized: one(self.maximized, was.maximized, there.maximized),
        }
    }
}

// --- What of the window's state is kept --------------------------------------------------------------

/// How the window lies on the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// Where the user put it, as large as they made it.
    Free,
    /// Maximized.
    Maximized,
    /// Over all of the screen.
    FullScreen,
}

/// The window as it is now, as far as that is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowNow {
    /// Its rows are black on light.
    pub light: bool,
    /// The edge the user put the bar at.
    pub bar: DockEdge,
    /// How large it is.
    pub size: (u32, u32),
    /// How it lies on the screen.
    pub standing: Standing,
}

/// What of the window's state is to be kept, by how it looked each time it was looked at. As it opened
/// is no change: what was read stands until the user does something, also a size that the screen had no
/// room for.
///
/// Platforms do not agree on whether a window has its new size first or says first that it is maximized
/// or full screen, and there may be a look between the two, or none until long after them.
#[derive(Clone, Debug)]
pub struct WindowWatch {
    kept: KeptWindow,
    /// How it was when it was looked at last.
    last: Option<WindowNow>,
    /// When it was looked at first.
    opened: Option<Instant>,
    /// Since when it has had its size. `None` while it has the one it opened with.
    since: Option<Instant>,
    /// What was to be kept before it had its size.
    before: Placed,
    /// What was to be kept until it said that it is maximized or full screen, at a size it had had for
    /// long; and when that was.
    until: Option<(Placed, Instant)>,
    /// While it says that, it became smaller.
    shrank: bool,
}

/// What is kept of how the window lies: its size, and whether it is maximized.
type Placed = ((u32, u32), bool);

impl WindowWatch {
    /// For a window that opens as `kept` says.
    pub fn new(kept: KeptWindow) -> Self {
        Self {
            kept,
            last: None,
            opened: None,
            since: None,
            before: (kept.size, kept.maximized),
            until: None,
            shrank: false,
        }
    }

    /// What is to be kept.
    pub fn kept(&self) -> KeptWindow {
        self.kept
    }

    /// The window is as `now` says, at `at`: whether something else is to be kept than before.
    pub fn look(&mut self, now: WindowNow, at: Instant) -> bool {
        let was = self.kept;
        let Some(last) = self.last.replace(now) else {
            self.opened = Some(at);
            return false;
        };
        if now.light != last.light {
            self.kept.light = now.light;
        }
        if now.bar != last.bar {
            self.kept.bar = now.bar;
        }
        let just = |since| at.saturating_duration_since(since) < STANDS_AFTER;
        let stands = !self.since.is_some_and(just);
        let is_resized = now.size != last.size;
        let was_free = last.standing == Standing::Free;
        if now.standing == Standing::Free {
            // One that was maximized and is as large as it was for long was put away: some platforms
            // call a window maximized only while it can be seen. One that became smaller before has the
            // size again that it had when it was free.
            let is_no_news = !is_resized && (was_free || (stands && !self.shrank));
            if is_no_news || now.size.0 == 0 || now.size.1 == 0 {
                self.last = Some(WindowNow {
                    size: last.size,
                    standing: last.standing,
                    ..now
                });
                return self.kept != was;
            }
            // The platform makes room for its frame, or has a size of its own for it.
            if self.opened.is_some_and(just) {
                return self.kept != was;
            }
            if stands || !was_free {
                self.before = (self.kept.size, self.kept.maximized);
            }
            self.since = Some(at);
            self.kept.size = now.size;
            self.kept.maximized = false;
            return self.kept != was;
        }
        if was_free {
            // It had its size before it said why, however long that took; or it is to have it yet.
            self.until = None;
            if !stands || !is_resized {
                let until = (self.kept.size, self.kept.maximized);
                self.until = stands.then_some((until, at));
                (self.kept.size, self.kept.maximized) = self.before;
            }
        } else if is_resized
            && let Some((until, said)) = self.until.take()
            && just(said)
        {
            self.kept.size = until.0;
            self.kept.maximized = until.1 || now.standing == Standing::Maximized;
        }
        if now.standing != last.standing {
            self.shrank = false;
        } else if is_resized {
            self.shrank = now.size.0 <= last.size.0 && now.size.1 <= last.size.1;
        }
        if now.standing == Standing::Maximized && last.standing != Standing::Maximized {
            self.kept.maximized = true;
        }
        if is_resized {
            self.since = Some(at);
        }
        self.kept != was
    }
}

// --- The file ----------------------------------------------------------------------------------------

/// The file, with what it is to say. The window has one and what quits the browser another, both of
/// the same file.
#[derive(Clone, Debug)]
pub struct WindowFile(Arc<Shared>);

#[derive(Debug)]
struct Shared {
    path: PathBuf,
    /// What it is to say. Nobody waits for the disk with this.
    newest: Mutex<KeptWindow>,
    /// Held by who writes.
    written: Mutex<Written>,
}

#[derive(Debug)]
struct Written {
    /// What was to be kept when it was last read or written.
    kept: KeptWindow,
    /// It was said that it cannot be written.
    complained: bool,
}

/// A thread that ended with a lock in its hand left nothing half done behind it.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl WindowFile {
    /// Reads the file at `path`; and what is to be said if there is one that cannot be read. It is as on a
    /// first run then, as without one.
    pub fn open(path: PathBuf) -> (Self, Option<String>) {
        let read = match read(&path) {
            Ok(None) => Ok(KeptWindow::default()),
            Ok(Some(text)) => KeptWindow::from_text(&text),
            Err(e) => Err(e),
        };
        let (kept, complaint) = match read {
            Ok(kept) => (kept, None),
            Err(e) => {
                let complaint = format!(
                    "{} cannot be read, so the window opens as on a first start: {e}",
                    path.display()
                );
                (KeptWindow::default(), Some(complaint))
            }
        };
        let shared = Shared {
            path,
            newest: Mutex::new(kept),
            written: Mutex::new(Written {
                kept,
                complained: false,
            }),
        };
        (Self(Arc::new(shared)), complaint)
    }

    /// What it is to say: what was read, until something else was kept.
    pub fn kept(&self) -> KeptWindow {
        *lock(&self.0.newest)
    }

    /// Has it say `kept`, once it is written ([`WindowFile::write`]).
    pub fn keep(&self, kept: KeptWindow) {
        *lock(&self.0.newest) = kept;
    }

    /// Writes the file, if something else is to be kept than it was last read or written with. Where
    /// somebody writes it already this returns at once, and they write what is newest when they are done:
    /// one thread at most waits for a disk that hangs. Returns what is to be said if it cannot be written,
    /// once.
    pub fn write(&self) -> Option<String> {
        let mut complaint = None;
        loop {
            let mut written = match self.0.written.try_lock() {
                Ok(written) => written,
                Err(TryLockError::Poisoned(e)) => e.into_inner(),
                Err(TryLockError::WouldBlock) => return complaint,
            };
            let kept = self.kept();
            complaint = self.0.write(kept, &mut written).or(complaint);
            // Only then, for who came until then has left it to this one.
            drop(written);
            if self.kept() == kept {
                return complaint;
            }
        }
    }

    /// [`WindowFile::write`] for the last time: it waits for who writes it already.
    pub fn write_last(&self) -> Option<String> {
        self.0.write(self.kept(), &mut lock(&self.0.written))
    }
}

impl Shared {
    fn write(&self, kept: KeptWindow, written: &mut Written) -> Option<String> {
        if kept == written.kept {
            return None;
        }
        // Another browser of the user's may have written it since. What was changed there stands, unless
        // it was changed here too.
        let there = read(&self.path).ok().flatten();
        let there = there.and_then(|text| KeptWindow::from_text(&text).ok());
        let says = there.map_or(kept, |there| kept.changed_in(&written.kept, &there));
        match replace(&self.path, says.to_text().as_bytes()) {
            Ok(()) => {
                written.kept = kept;
                None
            }
            Err(e) => {
                let first = !std::mem::replace(&mut written.complained, true);
                first.then(|| format!("{} is not written: {e}", self.path.display()))
            }
        }
    }
}

/// Says `complaint` on the standard error, if there is one and somebody reads that.
pub fn complain(complaint: Option<String>) {
    if let Some(complaint) = complaint {
        let _ = writeln!(io::stderr(), "{complaint}");
    }
}

/// The bytes of the file at `path`; `None` when there is none.
fn read(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let kind = match fs::metadata(path) {
        Ok(about) => about.file_type(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    // To open a pipe would wait for somebody who writes to it.
    if !kind.is_file() {
        return Err("it is no regular file".to_owned());
    }
    let mut text = Vec::new();
    let file = File::open(path).map_err(|e| e.to_string())?;
    let read = file.take(MOST_BYTES + 1).read_to_end(&mut text);
    read.map_err(|e| e.to_string())?;
    if text.len() as u64 > MOST_BYTES {
        return Err(format!("it is larger than {MOST_BYTES} bytes"));
    }
    Ok(Some(text))
}

/// Puts a file with `text` in the place of the one at `path`, which is there whole until then.
fn replace(path: &Path, text: &[u8]) -> io::Result<()> {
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

/// How the name of a file ends that is to take the place of another, after the name of that.
const NEW: &str = ".new";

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
fn make_folder(folder: &Path) -> io::Result<()> {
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

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::{AtomicBool, Ordering};

    use crate::header::{HeaderPart, HeaderRoom};
    use Standing::{Free, FullScreen, Maximized};

    /// Something other than a first run in each of its fields.
    const OTHER: KeptWindow = KeptWindow {
        light: true,
        bar: DockEdge::Left,
        size: (900, 650),
        maximized: true,
    };

    /// A folder of its own for one test, gone with it.
    struct Folder(PathBuf);

    impl Folder {
        fn new(test: &str) -> Self {
            let name = format!("rweb-window-file-{}-{test}", std::process::id());
            let folder = std::env::temp_dir().join(name);
            let _ = fs::remove_dir_all(&folder);
            fs::create_dir(&folder).unwrap();
            Self(folder)
        }

        fn file(&self) -> PathBuf {
            self.0.join("data").join(FILE)
        }

        /// The names of all that is in the folder of the file.
        fn names(&self) -> Vec<String> {
            let all = fs::read_dir(self.0.join("data")).unwrap();
            let names = all.map(|e| e.unwrap().file_name().into_string().unwrap());
            names.collect()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// The file at `path`, which is read without a word.
    fn open(path: PathBuf) -> WindowFile {
        let (file, complaint) = WindowFile::open(path);
        assert_eq!(complaint, None);
        file
    }

    fn from_text(text: &str) -> KeptWindow {
        KeptWindow::from_text(text.as_bytes()).expect(text)
    }

    #[test]
    fn what_is_kept_is_read_as_it_was_written() {
        for (bar, name) in EDGES {
            let kept = KeptWindow { bar, ..OTHER };
            assert_eq!(from_text(&kept.to_text()), kept, "{name}");
            assert!(kept.to_text().contains(&format!("\"{name}\"")));
        }
        for light in [false, true] {
            for maximized in [false, true] {
                let kept = KeptWindow {
                    light,
                    maximized,
                    ..KeptWindow::default()
                };
                assert_eq!(from_text(&kept.to_text()), kept);
            }
        }
        let largest = KeptWindow {
            size: (MOST_PX, MOST_PX),
            ..OTHER
        };
        assert_eq!(from_text(&largest.to_text()), largest);
    }

    #[test]
    fn a_field_that_makes_no_sense_is_as_on_a_first_run_and_the_others_stand() {
        let first = KeptWindow::default();
        assert_eq!(from_text("{}"), first);
        let text = OTHER.to_text();
        let said: Value = serde_json::from_str(&text).unwrap();
        let without = |field: &str, value: Option<Value>| {
            let mut said = said.clone();
            let fields = said.as_object_mut().unwrap();
            fields.remove(field).expect("a field that is there");
            fields.extend(value.map(|value| (field.to_owned(), value)));
            from_text(&said.to_string())
        };
        let nonsense = [
            json!(null),
            json!("middle"),
            json!("LEFT"),
            json!(""),
            json!([1, 2]),
            json!({ "left": true }),
            json!(-3),
            json!(0),
            json!(700.5),
            json!(1e300),
            json!(-1e300),
            json!(u64::MAX),
            json!(u64::from(u32::MAX) + 901),
            json!(MOST_PX + 1),
        ];
        let wide = |w| KeptWindow {
            size: (w, OTHER.size.1),
            ..OTHER
        };
        let high = |h| KeptWindow {
            size: (OTHER.size.0, h),
            ..OTHER
        };
        for value in nonsense.map(Some).into_iter().chain([None]) {
            let look = without("look", value.clone());
            let light = first.light;
            assert_eq!(look, KeptWindow { light, ..OTHER }, "{value:?}");
            let bar = without("bar", value.clone());
            let top = first.bar;
            assert_eq!(bar, KeptWindow { bar: top, ..OTHER }, "{value:?}");
            let width = without("width", value.clone());
            assert_eq!(width, wide(first.size.0), "{value:?}");
            let height = without("height", value.clone());
            assert_eq!(height, high(first.size.1), "{value:?}");
            let maximized = without("maximized", value.clone());
            let no = first.maximized;
            let expected = KeptWindow {
                maximized: no,
                ..OTHER
            };
            assert_eq!(maximized, expected, "{value:?}");
        }
        for value in [json!(true), json!("900"), json!("1100")] {
            assert_eq!(without("width", Some(value)), wide(first.size.0));
        }
        // One that is too small for its header is as small as can be.
        assert_eq!(without("width", Some(json!(1))), wide(LEAST_PX.0));
        assert_eq!(without("height", Some(json!(299))), high(LEAST_PX.1));
        // As large as several screens beside each other.
        assert_eq!(without("width", Some(json!(10_240))), wide(10_240));
        // What a later browser keeps too is no harm.
        let later = text.replacen('{', "{\"desks\": [[1, 2], []],", 1);
        assert_eq!(from_text(&later), OTHER);
    }

    #[test]
    fn a_text_that_is_none_of_the_browser_s_says_nothing() {
        let deep = |open: &str, close: &str| {
            let n = 20_000;
            format!("{{\"look\": {}1{}}}", open.repeat(n), close.repeat(n)).into_bytes()
        };
        let texts: [Vec<u8>; 14] = [
            Vec::new(),
            b"\n".to_vec(),
            vec![0; 4096],
            b"{".to_vec(),
            b"{\"look\": \"light\"".to_vec(),
            b"{\"look\": \"light\"} and more".to_vec(),
            b"[]".to_vec(),
            b"null".to_vec(),
            b"\"light\"".to_vec(),
            b"{\"width\": NaN}".to_vec(),
            b"{\"width\": 1e999}".to_vec(),
            b"{\"look\": \"\xff\xfe\"}".to_vec(),
            deep("[", "]"),
            deep("{\"a\":", "}"),
        ];
        for text in texts {
            let read = KeptWindow::from_text(&text);
            let start = String::from_utf8_lossy(&text[..text.len().min(40)]).into_owned();
            assert!(read.is_err(), "{start:?} is {read:?}");
        }
    }

    #[test]
    fn a_file_that_says_nothing_is_said_once_and_a_missing_one_is_not() {
        let folder = Folder::new("reading");
        let path = folder.file();
        // Not even its folder is there.
        let file = open(path.clone());
        assert_eq!(file.kept(), KeptWindow::default());
        assert_eq!(file.write(), None);
        assert!(!path.parent().unwrap().exists(), "nothing was to be kept");

        fs::create_dir(path.parent().unwrap()).unwrap();
        assert_eq!(open(path.clone()).kept(), KeptWindow::default());
        let says_nothing = |why: &str| {
            let (file, complaint) = WindowFile::open(path.clone());
            assert_eq!(file.kept(), KeptWindow::default());
            let complaint = complaint.expect(why);
            assert!(complaint.contains(why), "{complaint}");
            assert!(complaint.contains(FILE) && !complaint.contains('\n'));
        };
        fs::write(&path, "no such text").unwrap();
        says_nothing("expected");
        // As large as is read, and larger.
        let mut text = OTHER.to_text().into_bytes();
        text.resize(MOST_BYTES as usize, b' ');
        fs::write(&path, &text).unwrap();
        assert_eq!(open(path.clone()).kept(), OTHER);
        text.push(b' ');
        fs::write(&path, &text).unwrap();
        says_nothing("larger than 65536 bytes");
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        says_nothing("no regular file");
        fs::remove_dir(&path).unwrap();
        // Its folder is a file.
        fs::remove_dir(path.parent().unwrap()).unwrap();
        fs::write(path.parent().unwrap(), "").unwrap();
        #[cfg(unix)]
        says_nothing("");
    }

    #[cfg(unix)]
    #[test]
    fn nothing_waits_for_a_file_that_is_a_pipe_or_has_no_end() {
        let folder = Folder::new("pipes");
        let path = folder.file();
        fs::create_dir(path.parent().unwrap()).unwrap();
        let made = std::process::Command::new("mkfifo").arg(&path).status();
        assert!(made.expect("mkfifo").success());
        assert!(WindowFile::open(path.clone()).1.is_some());
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink("/dev/zero", &path).unwrap();
        assert!(WindowFile::open(path).1.is_some());
    }

    #[test]
    fn a_change_is_written_over_the_old_file_and_nothing_is_left_beside_it() {
        let folder = Folder::new("writing");
        let path = folder.file();
        let file = open(path.clone());
        file.keep(OTHER);
        assert!(!path.exists(), "not before it is written");
        assert_eq!(file.write(), None);
        assert_eq!(open(path.clone()).kept(), OTHER);
        assert_eq!(folder.names(), [FILE]);

        // Nothing is written that it says already, whoever has the file.
        fs::write(&path, "touched").unwrap();
        assert_eq!(file.clone().write(), None);
        file.keep(OTHER);
        assert_eq!(file.write(), None);
        assert_eq!(fs::read_to_string(&path).unwrap(), "touched");
        let other = KeptWindow {
            light: false,
            ..OTHER
        };
        file.clone().keep(other);
        assert_eq!(file.write(), None);
        assert_eq!(open(path.clone()).kept(), other);
        assert_eq!(folder.names(), [FILE]);
        // What is read counts as written.
        let again = open(path.clone());
        fs::remove_file(&path).unwrap();
        assert_eq!(again.write(), None);
        assert!(!path.exists());
    }

    #[test]
    fn who_writes_last_writes_the_newest() {
        let folder = Folder::new("at-once");
        let path = folder.file();
        let file = open(path.clone());
        let wide = |w| KeptWindow {
            size: (w, 700),
            ..OTHER
        };
        std::thread::scope(|threads| {
            let mut writers = Vec::new();
            for w in 500..600 {
                file.keep(wide(w));
                let file = file.clone();
                writers.push(threads.spawn(move || file.write()));
                // Whatever is there is whole.
                if path.exists() {
                    open(path.clone());
                }
            }
            for writer in writers {
                assert_eq!(writer.join().unwrap(), None);
            }
        });
        assert_eq!(open(path.clone()).kept(), wide(599));
        // While one writes, another leaves it to them.
        for w in 600..700 {
            file.keep(wide(w));
            std::thread::scope(|threads| {
                let first = threads.spawn(|| file.write());
                while file.0.written.try_lock().is_ok() && !first.is_finished() {
                    std::thread::yield_now();
                }
                file.keep(wide(w + 1000));
                assert_eq!(file.write(), None);
                assert_eq!(first.join().unwrap(), None);
            });
            assert_eq!(open(path.clone()).kept(), wide(w + 1000));
        }
        assert_eq!(folder.names(), [FILE]);
    }

    #[test]
    fn what_another_browser_wrote_meanwhile_stands_beside_what_is_changed_here() {
        let folder = Folder::new("two");
        let path = folder.file();
        let (one, two) = (open(path.clone()), open(path.clone()));
        let light = true;
        let first = KeptWindow::default();
        one.keep(KeptWindow { light, ..first });
        assert_eq!(one.write(), None);
        // The other was opened before that, and only its size was changed.
        let size = OTHER.size;
        two.keep(KeptWindow { size, ..first });
        assert_eq!(two.write(), None);
        let both = KeptWindow {
            light,
            size,
            ..first
        };
        assert_eq!(open(path.clone()).kept(), both);
        // What each has changed itself is as it has it last, whoever wrote in between.
        one.keep(first);
        assert_eq!(one.write(), None);
        assert_eq!(open(path.clone()).kept(), KeptWindow { size, ..first });
        two.keep(KeptWindow { size, ..OTHER });
        assert_eq!(two.write(), None);
        assert_eq!(open(path.clone()).kept(), OTHER);
        // Where it says nothing any more, all is as it is here.
        for broken in [Some("no such text"), None] {
            match broken {
                Some(text) => fs::write(&path, text).unwrap(),
                None => fs::remove_file(&path).unwrap(),
            }
            let light = broken.is_some();
            one.keep(KeptWindow { light, ..first });
            assert_eq!(one.write(), None);
            assert_eq!(open(path.clone()).kept(), KeptWindow { light, ..first });
        }
    }

    /// They have the same process number here, as two in containers of their own can.
    #[test]
    fn two_browsers_that_write_at_once_leave_a_whole_file() {
        let folder = Folder::new("both");
        let path = folder.file();
        open(path.clone()).write();
        std::thread::scope(|threads| {
            let write = |light: bool| {
                let file = open(path.clone());
                threads.spawn(move || {
                    for w in 500..600 {
                        file.keep(KeptWindow {
                            light,
                            size: (w, 700),
                            ..OTHER
                        });
                        assert_eq!(file.write(), None);
                    }
                })
            };
            let writers = [true, false].map(write);
            while !writers.iter().all(|writer| writer.is_finished()) {
                if path.exists() {
                    open(path.clone());
                }
            }
        });
        assert_eq!(open(path).kept().size, (599, 700));
        assert_eq!(folder.names(), [FILE]);
    }

    /// A disk can hang for as long as it likes.
    #[test]
    fn nobody_waits_for_who_writes_already_but_the_last() {
        let folder = Folder::new("waiting");
        let path = folder.file();
        let file = open(path.clone());
        file.keep(OTHER);
        let writes = lock(&file.0.written);
        assert_eq!(file.write(), None);
        assert!(!path.exists());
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
        assert_eq!(open(path).kept(), OTHER);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_a_file_stays_one_and_that_file_is_written() {
        use std::os::unix::fs::symlink;
        let folder = Folder::new("links");
        let (path, own) = (folder.file(), folder.0.join("own"));
        fs::create_dir(path.parent().unwrap()).unwrap();
        fs::create_dir(&own).unwrap();
        let real = own.join("rweb.json");
        fs::write(&real, KeptWindow::default().to_text()).unwrap();
        symlink("../own/rweb.json", &path).unwrap();
        let file = open(path.clone());
        file.keep(OTHER);
        assert_eq!(file.write(), None);
        assert!(fs::symlink_metadata(&path).unwrap().is_symlink());
        assert_eq!(
            (open(real).kept(), open(path.clone()).kept()),
            (OTHER, OTHER)
        );
        assert_eq!(fs::read_dir(&own).unwrap().count(), 1);
        // One to nothing, or to what is no file, is only in the way: what it leads to is not touched.
        for to in [own.join("gone"), own.clone()] {
            fs::remove_file(&path).unwrap();
            symlink(&to, &path).unwrap();
            let light = to == own;
            file.keep(KeptWindow { light, ..OTHER });
            assert_eq!(file.write(), None);
            assert!(fs::symlink_metadata(&path).unwrap().is_file());
        }
        assert_eq!(fs::read_dir(&own).unwrap().count(), 1);
    }

    #[test]
    fn what_a_browser_left_that_was_stopped_as_it_wrote_goes_after_a_while() {
        let folder = Folder::new("left");
        let path = folder.file();
        let data = path.parent().unwrap();
        fs::create_dir(data).unwrap();
        let day = Duration::from_secs(24 * 60 * 60);
        for (name, age) in [
            ("window.json.0123456789abcdef.new", day * 2),
            ("window.json.1123456789abcdef.new", day / 2),
            ("window.json.2123456789abcdef.old", day * 2),
            ("window.json.my-notes-of-this.new", day * 2),
            ("window.json.7.new", day * 2),
            ("wind0w.json.3123456789abcdef.new", day * 2),
        ] {
            let file = File::create(data.join(name)).unwrap();
            file.set_modified(std::time::SystemTime::now() - age)
                .unwrap();
        }
        let file = open(path);
        file.keep(OTHER);
        assert_eq!(file.write(), None);
        let mut names = folder.names();
        names.sort();
        // One that may be written just now stays, as does what is somebody else's.
        let stay = [
            "wind0w.json.3123456789abcdef.new",
            FILE,
            "window.json.1123456789abcdef.new",
            "window.json.2123456789abcdef.old",
            "window.json.7.new",
            "window.json.my-notes-of-this.new",
        ];
        assert_eq!(names, stay);
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_reads_it_and_a_folder_that_is_there_keeps_its_rights() {
        use std::os::unix::fs::PermissionsExt as _;
        let rights = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let folder = Folder::new("rights");
        let path = folder.0.join("share").join("rweb").join(FILE);
        let file = open(path.clone());
        file.keep(OTHER);
        assert_eq!(file.write(), None);
        let mut above = path.ancestors();
        assert_eq!(above.next().map(rights), Some(0o600));
        assert_eq!(above.next().map(rights), Some(0o700));
        assert_eq!(above.next().map(rights), Some(0o700));

        let data = path.parent().unwrap();
        fs::set_permissions(data, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        file.keep(KeptWindow::default());
        assert_eq!(file.write(), None);
        assert_eq!((rights(data), rights(&path)), (0o755, 0o600));
    }

    #[test]
    fn a_file_that_cannot_be_written_is_said_once_and_tried_again() {
        let folder = Folder::new("refused");
        let path = folder.file();
        // Its folder is a file.
        let data = path.parent().unwrap();
        let file = open(path.clone());
        fs::write(data, "").unwrap();
        file.keep(OTHER);
        let complaint = file.write().expect("a word about it");
        assert!(complaint.contains(FILE) && complaint.contains("is not written"));
        assert!(!complaint.contains('\n'), "{complaint}");
        assert_eq!(file.write(), None, "it was said");
        // It is a folder, which no file takes the place of.
        fs::remove_file(data).unwrap();
        fs::create_dir_all(path.join("something")).unwrap();
        assert_eq!(file.clone().write(), None);
        assert_eq!(folder.names(), [FILE], "nothing is left beside it");
        fs::remove_dir_all(&path).unwrap();
        assert_eq!(file.write(), None);
        assert_eq!(open(path).kept(), OTHER);
    }

    #[test]
    fn the_least_window_has_a_header_of_use() {
        let room = HeaderRoom::of(LEAST_PX.0 as f32);
        for part in [HeaderPart::Path, HeaderPart::History, HeaderPart::Security] {
            assert!(room.has(part), "{part:?}");
        }
        assert!(LEAST_PX.0 < FIRST_PX.0 && LEAST_PX.1 < FIRST_PX.1);
    }

    /// A window that opened as [`OTHER`] says but smaller, and what is to be kept of it, on a clock.
    struct Watched {
        watch: WindowWatch,
        now: WindowNow,
        at: Instant,
    }

    const OPENED: (u32, u32) = (800, 600);
    const LONG: Duration = Duration::from_secs(1);
    const SHORT: Duration = Duration::from_millis(40);

    impl Watched {
        fn new(kept: KeptWindow) -> Self {
            let mut watched = Self {
                watch: WindowWatch::new(kept),
                now: WindowNow {
                    light: kept.light,
                    bar: kept.bar,
                    size: OPENED,
                    standing: Free,
                },
                at: Instant::now(),
            };
            assert!(!watched.looked(SHORT), "as it opened");
            watched
        }

        /// It is looked at `after` the time before: whether something else is to be kept.
        fn looked(&mut self, after: Duration) -> bool {
            self.at += after;
            let was = self.watch.kept();
            let changed = self.watch.look(self.now, self.at);
            assert_eq!(changed, self.watch.kept() != was);
            changed
        }

        /// It is `standing` and as large as `size`, `after` the time before.
        fn is(&mut self, after: Duration, standing: Standing, size: (u32, u32)) -> bool {
            self.now = WindowNow {
                size,
                standing,
                ..self.now
            };
            self.looked(after)
        }

        /// What is to be kept of its size, and of whether it is maximized.
        fn keeps(&self) -> ((u32, u32), bool) {
            (self.watch.kept().size, self.watch.kept().maximized)
        }
    }

    const NORMAL: KeptWindow = KeptWindow {
        maximized: false,
        ..OTHER
    };
    const ALL: (u32, u32) = (1920, 1040);

    #[test]
    fn what_was_kept_stands_until_that_is_changed() {
        // The screen had no room for the size that was kept, and nobody maximizes windows here.
        let mut w = Watched::new(OTHER);
        for after in [SHORT, LONG, LONG] {
            assert!(!w.looked(after));
        }
        assert_eq!(w.watch.kept(), OTHER);
        w.now.light = false;
        assert!(w.looked(LONG));
        assert!(!w.looked(LONG));
        let light = false;
        assert_eq!(w.watch.kept(), KeptWindow { light, ..OTHER });
        w.now.bar = DockEdge::Bottom;
        assert!(w.looked(LONG));
        let bar = DockEdge::Bottom;
        let expected = KeptWindow {
            light,
            bar,
            ..OTHER
        };
        assert_eq!(w.watch.kept(), expected);
        assert!(w.is(LONG, Free, (801, 600)));
        assert_eq!(w.keeps(), ((801, 600), false));
        // Back to what it opened with is a change too.
        assert!(w.is(LONG, Free, OPENED));
        assert_eq!(w.keeps(), (OPENED, false));
        assert!(!w.is(LONG, Free, (0, 0)), "no size of a window");
        assert!(!w.is(LONG, Free, OPENED));
        assert_eq!(w.keeps(), (OPENED, false));
    }

    #[test]
    fn the_size_from_before_is_kept_of_a_window_that_is_maximized_or_full_screen() {
        for standing in [Maximized, FullScreen] {
            let maximized = standing == Maximized;
            // It says at once what it is; or has some sizes before that, on its way, and says it soon
            // after the last of them or late.
            let slow = &[(1200, 700), (1700, 900), ALL];
            for (steps, says_after) in [
                (&[][..], LONG),
                (&[ALL], SHORT),
                (&[ALL], LONG),
                (slow, SHORT),
                (slow, LONG),
                (&slow[..2], SHORT),
            ] {
                let mut w = Watched::new(NORMAL);
                // The user made it larger before, and it opened with no size of theirs else.
                for own in [None, Some((1000, 700))] {
                    if let Some(size) = own {
                        assert!(w.is(LONG, Free, (999, 700)));
                        assert!(w.is(SHORT, Free, size));
                    }
                    let mut after = LONG;
                    for step in steps {
                        w.is(after, Free, *step);
                        after = SHORT;
                    }
                    w.is(says_after, standing, ALL);
                    let size = own.unwrap_or(NORMAL.size);
                    assert_eq!(w.keeps(), (size, maximized), "{standing:?} {steps:?}");
                    assert!(!w.looked(LONG));
                    assert!(!w.is(LONG, standing, (2560, 1400)), "another screen");
                    // It is no smaller yet as it stops being that, or is put away.
                    assert!(!w.is(LONG, Free, (2560, 1400)));
                    assert!(!w.looked(LONG));
                    assert!(!w.is(LONG, standing, (2560, 1400)));
                    assert!(!w.is(LONG, Free, (2560, 1400)));
                    // As large as before again, which it can be before it says that it is free.
                    let back = own.unwrap_or(OPENED);
                    if own.is_some() {
                        assert!(!w.is(LONG, standing, back));
                    }
                    w.is(SHORT, Free, back);
                    assert_eq!(w.keeps(), (back, false));
                }
            }
        }
    }

    #[test]
    fn a_window_that_says_what_it_is_before_it_has_the_size_for_that_keeps_its_own() {
        for standing in [Maximized, FullScreen] {
            let mut w = Watched::new(NORMAL);
            assert!(w.is(LONG, Free, (1000, 700)));
            assert!(w.is(LONG, Free, (900, 600)));
            w.is(LONG, standing, (900, 600));
            w.is(SHORT, standing, ALL);
            assert_eq!(w.keeps(), ((900, 600), standing == Maximized));
            // Another screen later is none of that.
            assert!(!w.is(SHORT, standing, (2560, 1400)));
            assert!(!w.is(LONG, standing, ALL));
            // It is free before it has its own size, too.
            w.is(LONG, Free, ALL);
            w.is(SHORT, Free, (900, 600));
            assert_eq!(w.keeps(), ((900, 600), false));
            // It says so on its way to that size.
            w.is(LONG, Free, (1200, 650));
            w.is(SHORT, standing, (1200, 650));
            w.is(SHORT, standing, ALL);
            assert_eq!(w.keeps(), ((900, 600), standing == Maximized));
        }
        // What was maximized before that is not any more.
        let mut w = Watched::new(OTHER);
        assert!(!w.is(LONG, Maximized, ALL));
        assert!(w.is(LONG, Free, (900, 600)));
        w.is(LONG, FullScreen, (900, 600));
        w.is(SHORT, FullScreen, ALL);
        assert_eq!(w.keeps(), ((900, 600), false));
        // One that is as it opened has none of the user's sizes.
        let mut w = Watched::new(OTHER);
        assert!(!w.is(SHORT, Maximized, OPENED));
        assert!(!w.is(SHORT, Maximized, ALL));
        assert_eq!(w.watch.kept(), OTHER);
    }

    #[test]
    fn a_window_that_has_its_size_again_is_free_however_late_it_says_so() {
        for standing in [Maximized, FullScreen] {
            for says_after in [SHORT, LONG] {
                let mut w = Watched::new(NORMAL);
                assert!(w.is(LONG, Free, (900, 600)));
                w.is(LONG, Free, ALL);
                w.is(SHORT, standing, ALL);
                w.is(LONG, standing, (900, 600));
                w.is(says_after, Free, (900, 600));
                assert_eq!(w.keeps(), ((900, 600), false), "{standing:?}");
                // It is only put away the next time, and on a screen that is less wide but higher.
                w.is(LONG, Free, ALL);
                w.is(SHORT, standing, ALL);
                let stays = ((900, 600), standing == Maximized);
                w.is(LONG, Free, ALL);
                assert_eq!(w.keeps(), stays, "{standing:?}");
                w.is(LONG, standing, ALL);
                w.is(LONG, standing, (1080, 1880));
                w.is(LONG, Free, (1080, 1880));
                assert_eq!(w.keeps(), stays, "{standing:?}");
            }
        }
        // Also where the screen had no room for the size that was kept.
        let mut w = Watched::new(OTHER);
        assert!(!w.is(SHORT, Maximized, ALL));
        assert!(!w.is(LONG, Maximized, OPENED));
        assert!(w.is(LONG, Free, OPENED));
        assert_eq!(w.keeps(), (OPENED, false));
    }

    #[test]
    fn a_size_the_window_gets_as_it_opens_is_not_the_user_s() {
        // Its frame has to fit into the screen too.
        let mut w = Watched::new(OTHER);
        assert!(!w.is(SHORT, Free, (798, 569)));
        assert!(!w.looked(LONG));
        assert_eq!(w.watch.kept(), OTHER);
        assert!(w.is(LONG, Free, (790, 560)));
        assert_eq!(w.keeps(), ((790, 560), false));
    }

    #[test]
    fn a_maximized_window_that_was_full_screen_is_still_maximized() {
        let mut w = Watched::new(NORMAL);
        assert!(w.is(LONG, Maximized, ALL));
        let screen = (1920, 1080);
        // It can have the size of the screen before it says why.
        for steps in [&[][..], &[screen]] {
            for step in steps {
                w.is(LONG, Free, *step);
            }
            w.is(SHORT, FullScreen, screen);
            assert_eq!(w.keeps(), (NORMAL.size, true));
            w.is(LONG, Maximized, ALL);
            assert_eq!(w.keeps(), (NORMAL.size, true));
        }
    }
}
