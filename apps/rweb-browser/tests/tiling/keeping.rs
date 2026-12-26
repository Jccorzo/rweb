//! What the window keeps from one run to the next: it opens as it was left, and what is changed of that
//! is written once nothing more is, and when the browser quits.

use std::path::PathBuf;

use gpui_kit::VisualTestContext;
use rweb_browser::bsp::TileRect;
use rweb_browser::desks::DockEdge;
use rweb_browser::gpui::{Look, SetLook, window_options};
use rweb_browser::window_file::{FILE, FIRST_PX, KeptWindow, LEAST_PX, WRITE_AFTER, WindowFile};

use super::commands::act;
use super::*;

/// The folder of one test's file, gone with it.
struct Folder(PathBuf);

impl Folder {
    fn new(test: &str) -> Self {
        let name = format!("rweb-keeping-{}-{test}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&folder);
        Self(folder)
    }

    fn path(&self) -> PathBuf {
        self.0.join(FILE)
    }

    /// The file, as a browser reads that starts now.
    fn open(&self) -> WindowFile {
        let (file, complaint) = WindowFile::open(self.path());
        assert_eq!(complaint, None);
        file
    }

    /// What it says, if there is one.
    fn says(&self) -> Option<KeptWindow> {
        self.path().exists().then(|| self.open().kept())
    }

    /// With a file that says `kept`.
    fn says_now(&self, kept: KeptWindow) {
        let file = self.open();
        file.keep(kept);
        assert_eq!(file.write(), None);
        assert_eq!(self.says(), Some(kept));
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Something other than a first run.
const LEFT: KeptWindow = KeptWindow {
    light: true,
    bar: DockEdge::Left,
    size: (900, 650),
    maximized: false,
};

/// The window of a browser that starts with `file`, and what of it was seen when no frame but its
/// first was drawn: its size, its look, and where its bar was.
fn start(cx: &mut TestAppContext, file: WindowFile) -> (Harness, (u32, u32), Look, TileRect) {
    let server = scripted::Server::default();
    let embedder = Rc::new(BrowserEmbedder::new());
    let limits = RuntimeLimits::DEFAULT;
    let runtime = rweb_browser::runtime(Rc::new(server), embedder.clone(), limits, None);
    let runtime = Rc::new(runtime);
    let rt = runtime.clone();
    let opened = cx.update(move |cx| {
        rweb_browser::gpui::init(cx);
        let options = window_options(&file.kept(), cx);
        let (window, view) = gpui_kit::open_window(options, cx, move |window, cx| {
            cx.new(|cx| {
                BrowserWindow::new(rt, embedder, Rc::new(NoPicker), window, cx)
                    .with_file(file, window, cx)
            })
        })
        .expect("the window opens");
        let bar = view.read(cx).bar_places().bar;
        let look = view.read(cx).look();
        let size = window.update(cx, |_, w, _| w.viewport_size()).unwrap();
        let size = (f32::from(size.width) as u32, f32::from(size.height) as u32);
        (window, view, size, look, bar)
    });
    let (window, view, size, look, bar) = opened;
    cx.update_window(window, |_, w, _| w.activate_window())
        .expect("the window is open");
    cx.run_until_parked();
    let h = Harness {
        window,
        view,
        runtime,
    };
    drawn(&h, cx);
    // What size it gets as it opens is nobody's choice.
    pass(cx, Duration::from_secs(1));
    (h, size, look, bar)
}

/// Makes the window as large as `(width, height)`.
fn resize(h: &Harness, cx: &mut TestAppContext, (width, height): (u32, u32)) {
    cx.simulate_window_resize(h.window, size(px(width as f32), px(height as f32)));
    cx.run_until_parked();
    drawn(h, cx);
}

/// Turns the clock.
fn pass(cx: &mut TestAppContext, time: Duration) {
    cx.executor().advance_clock(time);
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_window_is_as_it_was_left_from_its_first_frame_on(cx: &mut TestAppContext) {
    let folder = Folder::new("first-frame");
    let (_, size, look, bar) = start(cx, folder.open());
    assert_eq!((size, look), (FIRST_PX, Look::Dark));
    assert_eq!(bar.w, FIRST_PX.0 as f32);

    for (edge, at) in [(DockEdge::Left, 0.), (DockEdge::Right, LEFT.size.0 as f32)] {
        folder.says_now(KeptWindow { bar: edge, ..LEFT });
        let (_, size, look, bar) = start(cx, folder.open());
        assert_eq!((size, look), (LEFT.size, Look::Light));
        assert_eq!(bar.h, LEFT.size.1 as f32, "{edge:?}");
        assert!(bar.x == at || bar.x + bar.w == at, "{edge:?}");
    }
}

#[gpui_kit::test]
fn a_window_opens_no_larger_than_the_screen_and_maximized_as_it_was(cx: &mut TestAppContext) {
    let opens = |kept: KeptWindow, cx: &mut TestAppContext| {
        let options = cx.update(|cx| window_options(&kept, cx));
        let least = options.window_min_size.expect("a least size");
        assert_eq!(least, size(px(LEAST_PX.0 as f32), px(LEAST_PX.1 as f32)));
        options.window_bounds.expect("bounds")
    };
    let screen = cx.update(|cx| cx.primary_display().unwrap().visible_bounds());
    let maximized = KeptWindow {
        maximized: true,
        ..LEFT
    };
    let WindowBounds::Maximized(at) = opens(maximized, cx) else {
        panic!("it is not maximized");
    };
    assert_eq!(at.size, size(px(900.), px(650.)), "what it has after that");
    assert_eq!(at.center(), screen.center());
    let WindowBounds::Windowed(at) = opens(LEFT, cx) else {
        panic!("it is maximized");
    };
    assert_eq!(at.size, size(px(900.), px(650.)));
    assert_eq!(at.center(), screen.center());
    let size = (8000, 700);
    let WindowBounds::Windowed(at) = opens(KeptWindow { size, ..LEFT }, cx) else {
        panic!("it is maximized");
    };
    assert_eq!((at.left(), at.right()), (screen.left(), screen.right()));
    assert_eq!(at.size.height, px(700.));
}

/// The user has the browser's own rows look the other way, by the command.
pub(super) fn other_look(h: &Harness, cx: &mut TestAppContext) {
    let look = h.update(cx, |w, _| w.look()).inverted();
    act(h, cx, Box::new(SetLook(look)));
}

#[gpui_kit::test]
fn what_changed_is_written_once_nothing_did_for_a_while(cx: &mut TestAppContext) {
    let folder = Folder::new("after-a-while");
    let (h, ..) = start(cx, folder.open());
    let most = WRITE_AFTER - Duration::from_millis(1);
    other_look(&h, cx);
    pass(cx, most);
    assert_eq!(folder.says(), None);
    // Each change has its own while, and one write is for all of them.
    stage(&h, cx, StageMove::SetDockEdge(DockEdge::Left));
    pass(cx, most);
    assert_eq!(folder.says(), None);
    resize(&h, cx, LEFT.size);
    pass(cx, most);
    assert_eq!(folder.says(), None);
    pass(cx, Duration::from_millis(1));
    assert_eq!(folder.says(), Some(LEFT));

    // It is written over, and with what is newest.
    other_look(&h, cx);
    pass(cx, WRITE_AFTER);
    let light = false;
    assert_eq!(folder.says(), Some(KeptWindow { light, ..LEFT }));
}

#[gpui_kit::test]
fn nothing_is_written_of_a_window_nobody_changed(cx: &mut TestAppContext) {
    let folder = Folder::new("unchanged");
    let (h, ..) = start(cx, folder.open());
    pass(cx, WRITE_AFTER * 10);
    drawn(&h, cx);
    // To what it was, before that was written.
    other_look(&h, cx);
    other_look(&h, cx);
    pass(cx, WRITE_AFTER * 10);
    cx.quit();
    assert_eq!(folder.says(), None);
}

/// The folder of the user is another one for this, in a process of its own.
#[gpui_kit::test]
fn a_window_that_was_given_no_file_leaves_the_user_s_alone(cx: &mut TestAppContext) {
    const OWN: &str = "RWEB_TEST_DATA_FOLDER_IS_ITS_OWN";
    if std::env::var_os(OWN).is_none() {
        let folder = Folder::new("user");
        let test = std::thread::current().name().expect("a test").to_owned();
        let mut own = std::process::Command::new(std::env::current_exe().unwrap());
        own.args([&test, "--exact"]).env(OWN, "yes");
        for place in ["HOME", "XDG_DATA_HOME", "APPDATA"] {
            own.env(place, &folder.0);
        }
        let done = own.output().expect("it runs");
        let says = String::from_utf8_lossy(&done.stdout);
        assert!(done.status.success() && says.contains("1 passed"), "{says}");
        return;
    }
    let path = rweb_browser::cli::data_dir().expect("a folder").join(FILE);
    let (file, _) = WindowFile::open(path.clone());
    file.keep(LEFT);
    assert_eq!(file.write(), None);
    let says = || Some(WindowFile::open(path.clone()).0.kept());
    let was = Some(LEFT);
    let h = open(cx, Rc::new(scripted::Server::default()));
    let (look, edge) = h.update(cx, |w, _| (w.look(), w.tabs().desks().chosen_edge()));
    assert_eq!((look, edge), (Look::Dark, DockEdge::Top));
    other_look(&h, cx);
    let mut size = LEFT.size;
    for _ in 0..2 {
        size.0 += 1;
        resize(&h, cx, size);
        pass(cx, WRITE_AFTER);
        assert_eq!(says(), was);
    }
    other_look(&h, cx);
    cx.quit();
    assert_eq!(says(), was);
}

/// Changes a window from what it is on a first run to what [`LEFT`] says, of which nothing is written yet.
/// Then the platform has it over all of the screen, and says so with no frame after that.
fn leave(h: &Harness, cx: &mut TestAppContext, folder: &Folder) {
    other_look(h, cx);
    stage(h, cx, StageMove::SetDockEdge(LEFT.bar));
    resize(h, cx, LEFT.size);
    pass(cx, WRITE_AFTER / 2);
    resize(h, cx, (1920, 1080));
    h.frame(cx, |w, _| w.toggle_fullscreen());
    assert_eq!(folder.says(), None);
}

#[gpui_kit::test]
fn what_is_not_written_yet_is_written_when_the_browser_quits(cx: &mut TestAppContext) {
    let folder = Folder::new("quits");
    let (h, ..) = start(cx, folder.open());
    leave(&h, cx, &folder);
    cx.quit();
    assert_eq!(folder.says(), Some(LEFT));
}

#[gpui_kit::test]
fn what_is_not_written_yet_is_written_when_the_window_was_closed(cx: &mut TestAppContext) {
    let folder = Folder::new("closed");
    let (h, ..) = start(cx, folder.open());
    leave(&h, cx, &folder);
    assert!(VisualTestContext::from_window(h.window, cx).simulate_close());
    cx.update_window(h.window, |_, w, _| w.remove_window())
        .expect("the window is open");
    drop(h);
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
    assert_eq!(folder.says(), None);
    cx.quit();
    assert_eq!(folder.says(), Some(LEFT));
}

#[gpui_kit::test]
fn a_bar_at_the_side_is_kept_by_a_window_too_narrow_for_it(cx: &mut TestAppContext) {
    let folder = Folder::new("narrow");
    let size = (500, 650);
    folder.says_now(KeptWindow { size, ..LEFT });
    let (h, opened, _, bar) = start(cx, folder.open());
    assert_eq!(opened, size);
    assert!(bar.w > bar.h, "it is above");
    other_look(&h, cx);
    resize(&h, cx, (480, 640));
    pass(cx, WRITE_AFTER);
    let narrow = KeptWindow {
        light: false,
        size: (480, 640),
        ..LEFT
    };
    assert_eq!(folder.says(), Some(narrow));
    // It is at the side again where there is room.
    resize(&h, cx, LEFT.size);
    let bar = h.update(cx, |w, _| w.bar_places().bar);
    assert!(bar.h > bar.w);
    // The window has no room for it any more: that is not the user's doing.
    resize(&h, cx, (480, 640));
    let bar = h.update(cx, |w, _| w.bar_places().bar);
    assert!(bar.w > bar.h);
    pass(cx, WRITE_AFTER);
    assert_eq!(folder.says(), Some(narrow));
    cx.quit();
    assert_eq!(folder.says(), Some(narrow));
}

#[gpui_kit::test]
fn the_size_from_before_is_kept_of_a_window_over_all_of_the_screen(cx: &mut TestAppContext) {
    let folder = Folder::new("full-screen");
    folder.says_now(LEFT);
    let (h, ..) = start(cx, folder.open());
    resize(&h, cx, (1000, 720));
    pass(cx, WRITE_AFTER);
    // The platform makes it as large, and says why only then.
    resize(&h, cx, (1920, 1080));
    h.frame(cx, |w, _| w.toggle_fullscreen());
    drawn(&h, cx);
    other_look(&h, cx);
    pass(cx, WRITE_AFTER);
    let kept = KeptWindow {
        light: false,
        size: (1000, 720),
        ..LEFT
    };
    assert_eq!(folder.says(), Some(kept));
    cx.quit();
    assert_eq!(folder.says(), Some(kept));
}

#[gpui_kit::test]
fn a_file_that_cannot_be_written_changes_nothing_for_the_window(cx: &mut TestAppContext) {
    let folder = Folder::new("refused");
    let file = folder.open();
    // What would be its folder is a file.
    std::fs::write(&folder.0, "").unwrap();
    let (h, ..) = start(cx, file);
    for look in [Look::Light, Look::Dark, Look::Light] {
        other_look(&h, cx);
        pass(cx, WRITE_AFTER);
        assert_eq!(h.update(cx, |w, _| w.look()), look);
    }
    cx.quit();
    std::fs::remove_file(&folder.0).unwrap();
}
