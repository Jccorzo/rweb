//! The capability methods end to end: sandboxed page code calls them from event closures and
//! tasks, the runtime checks each use against the grant table, an embedder with real prompts
//! answers, and a scripted server serves the requests. Refusals included.

mod support;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use rweb_protocol::cookie::SiteContext;
use rweb_protocol::{Capability, CapabilityMask};
use rweb_runtime::caps::{Answer as Choice, Ask, Embedder, GrantScope, Policy, Prompt};
use rweb_runtime::nav::NavTarget;
use rweb_runtime::tab::{PageOutput, View};
use rweb_runtime::transport::{Credentials, LocalFuture};
use rweb_runtime::tree::{TreeElement, TreeTab};
use rweb_runtime::{Diagnostic, Runtime, RuntimeLimits};
use support::*;

/// An embedder that asks the user for everything elevated, with a clipboard and a file picker
/// that record their uses.
#[derive(Default)]
struct Prompting {
    clipboard: RefCell<String>,
    clipboard_reads: Cell<u32>,
    picks: Cell<u32>,
    prompt_changes: Cell<u32>,
}

impl Embedder for Prompting {
    fn elevated_policy(&self, _: &str, _: &Ask) -> Policy {
        Policy::Ask
    }
    fn prompts_changed(&self) {
        self.prompt_changes.set(self.prompt_changes.get() + 1);
    }
    fn clipboard_read(&self) -> LocalFuture<Result<String, String>> {
        self.clipboard_reads.set(self.clipboard_reads.get() + 1);
        let text = self.clipboard.borrow().clone();
        Box::pin(async move { Ok(text) })
    }
    fn clipboard_write(&self, text: &str) -> Result<(), String> {
        *self.clipboard.borrow_mut() = text.to_owned();
        Ok(())
    }
    fn pick_file(&self) -> LocalFuture<Result<Option<(String, String)>, String>> {
        self.picks.set(self.picks.get() + 1);
        Box::pin(async { Ok(Some(("notes.txt".to_owned(), "picked text".to_owned()))) })
    }
}

struct Setup {
    server: Server,
    embedder: Rc<Prompting>,
    rt: Runtime,
    t: TreeTab,
}

fn setup() -> Setup {
    let server = Server::default();
    let embedder = Rc::new(Prompting::default());
    let rt = Runtime::new(
        Rc::new(server.clone()),
        embedder.clone(),
        RuntimeLimits::DEFAULT,
    );
    let t = rt.open_tree_tab(ORIGIN).unwrap();
    Setup {
        server,
        embedder,
        rt,
        t,
    }
}

/// A page with one capability parameter `c: <cap>`, a `status` line, and one button per
/// `(id, body)`: the body runs in a task with `c` in scope and returns the status text.
fn page(cap: &str, buttons: &[(&str, &str)]) -> String {
    let mut out = format!(
        "\
pub struct Status {{ pub text: String }}
pub fn f(c: {cap}, window: &mut Window, cx: &mut App) -> Div {{
    let state = window.use_keyed_state(\"status\", cx, |_, _| Status {{ text: \"idle\".to_string() }});
    let mut root = div().id(\"root\").child(div().id(\"status\").child(state.read(cx).text.clone()));
"
    );
    for (id, body) in buttons {
        out.push_str(&format!(
            "\
    let st = state.clone();
    let cap = c.clone();
    root = root.child(div().id(\"{id}\").child(\"{id}\").on_click(move |_, _, cx| {{
        let st = st.clone();
        let c = cap.clone();
        cx.spawn(async move |cx| {{
            let text: String = {{ {body} }};
            st.update(cx, |v, cx| {{ v.text = text; cx.notify(); }});
        }}).detach();
    }}));
"
        ));
    }
    out.push_str("    root\n}");
    out
}

fn load(s: &mut Setup, path: &str, cap: Capability, source: &str) {
    s.server.answer(
        path,
        Answer::frames(
            &PageSpec::page(path, ("m", "f"), &[("m", source)])
                .caps(CapabilityMask::EMPTY.with(cap))
                .props(vec![])
                .encode()
                .all(),
        ),
    );
    run(s.t.handle().navigate(path));
    assert_eq!(s.t.handle().state_name(), "ready", "{:?}", s.t.render());
}

fn root(view: &View<TreeElement>) -> &TreeElement {
    match view {
        View::Page {
            output: PageOutput::Element(e),
            banner: None,
            ..
        } => e,
        other => panic!("not a clean element page: {other:?}"),
    }
}

fn status(t: &mut TreeTab) -> String {
    let view = t.render();
    root(&view).find("status").expect("status").children[0].text()
}

/// Clicks `id` and starts the tasks it spawned.
fn click(t: &mut TreeTab, id: &str) -> LocalFuture<Vec<Diagnostic>> {
    let view = t.render();
    t.click(&view, id).unwrap();
    t.tasks_detached()
}

/// Polls `tasks` as far as they go: they must be waiting (for the user).
fn waits(tasks: &mut LocalFuture<Vec<Diagnostic>>) {
    for _ in 0..100 {
        assert!(
            poll_once(tasks).is_none(),
            "the task finished without waiting for the user"
        );
    }
}

fn visible(rt: &Runtime) -> Option<Prompt> {
    rt.grants().visible().cloned()
}

#[test]
fn origin_http_reaches_only_the_page_origin() {
    let mut s = setup();
    let source = page(
        "OriginHttp",
        &[
            (
                "own",
                "match c.get(\"/api/items\").await { Ok(b) => b, Err(e) => format!(\"err: {}\", e) }",
            ),
            (
                "other",
                "match c.get(\"https://evil.test/x\").await { Ok(b) => b, Err(e) => format!(\"err: {}\", e) }",
            ),
            (
                "scheme_relative",
                "match c.get(\"//evil.test/x\").await { Ok(b) => b, Err(e) => format!(\"err: {}\", e) }",
            ),
        ],
    );
    load(&mut s, "/p", Capability::OriginHttp, &source);
    assert!(
        visible(&s.rt).is_none(),
        "an ordinary capability asks nobody"
    );
    s.server.answer(
        "/api/items",
        Answer::full(200, "text/plain", b"three items"),
    );
    assert!(run(click(&mut s.t, "own")).is_empty());
    assert_eq!(status(&mut s.t), "three items");
    assert_eq!(s.server.requests_to("/api/items"), 1);
    // Like the page's own load (a same-site navigation), it carries the origin's cookies, as
    // a same-site request.
    for (path, credentials) in [
        ("/p", Credentials::Navigation(SiteContext::SameSite)),
        ("/api/items", Credentials::Include(SiteContext::SameSite)),
    ] {
        let url = format!("{ORIGIN}{path}");
        let requests = s.server.requests.borrow();
        let request = requests.iter().find(|r| r.url == url).unwrap();
        assert_eq!(request.credentials, credentials, "{path}");
    }

    let before = s.server.requests.borrow().len();
    for id in ["other", "scheme_relative"] {
        assert!(run(click(&mut s.t, id)).is_empty());
        let text = status(&mut s.t);
        assert!(
            text.starts_with("err: ") && text.contains("is not a path on this page's origin"),
            "{id}: {text}"
        );
    }
    assert_eq!(
        s.server.requests.borrow().len(),
        before,
        "a refused request reaches no server"
    );
}

#[test]
fn cross_origin_http_asks_per_host_and_stops_when_revoked() {
    let mut s = setup();
    let get = |url: &str| {
        format!(
            "match c.get(\"{url}\").await {{ Ok(b) => b, Err(e) => format!(\"err: {{}}\", e) }}"
        )
    };
    let (api, other, plain) = (
        get("https://api.test/data"),
        get("https://other.test/x"),
        get("http://plain.test/x"),
    );
    let source = page(
        "CrossOriginHttp",
        &[("api", &api), ("other", &other), ("plain", &plain)],
    );
    load(&mut s, "/p", Capability::CrossOriginHttp, &source);
    assert!(visible(&s.rt).is_none(), "nothing is asked before a use");
    s.server.answer_url(
        "https://api.test/data",
        Answer::full(200, "text/plain", b"api data"),
    );

    // The first use asks the user, naming the origin and the host; the task waits.
    let mut tasks = click(&mut s.t, "api");
    waits(&mut tasks);
    let prompt = visible(&s.rt).expect("a prompt");
    assert_eq!(
        prompt.to_string(),
        "http://app.test wants to send requests to https://api.test"
    );
    assert!(s.embedder.prompt_changes.get() > 0, "the embedder was told");
    assert!(
        s.server
            .requests
            .borrow()
            .iter()
            .all(|r| !r.url.contains("api.test"))
    );
    assert!(s.rt.answer_prompt(prompt.id, Choice::AllowPage));
    assert!(run(tasks).is_empty());
    assert_eq!(status(&mut s.t), "api data");
    // A request to another origin carries no cookies, and none it sets are kept.
    let last = s.server.requests.borrow().last().cloned().unwrap();
    assert_eq!(last.url, "https://api.test/data");
    assert_eq!(last.credentials, Credentials::Omit);

    // Another host is its own question; denied, the page gets `Err` and no request goes out.
    let mut tasks = click(&mut s.t, "other");
    waits(&mut tasks);
    let prompt = visible(&s.rt).expect("a second prompt");
    assert!(prompt.to_string().ends_with("https://other.test"));
    assert!(s.rt.answer_prompt(prompt.id, Choice::Deny));
    assert!(run(tasks).is_empty());
    assert_eq!(
        status(&mut s.t),
        "err: the `CrossOriginHttp` capability was not granted"
    );
    assert!(
        s.server
            .requests
            .borrow()
            .iter()
            .all(|r| !r.url.contains("other.test"))
    );

    // Plain HTTP outside loopback is refused before anything is asked.
    assert!(run(click(&mut s.t, "plain")).is_empty());
    assert!(
        status(&mut s.t).contains("is plain HTTP"),
        "{}",
        status(&mut s.t)
    );
    assert!(visible(&s.rt).is_none());

    // The grant shows as revocable; revoked from the chrome, the token already handed out
    // stops working at its next use.
    let pills = s.rt.grants().granted(ORIGIN, s.t.handle().context().tab);
    let api_ask = Ask {
        cap: Capability::CrossOriginHttp,
        target: Some("https://api.test".into()),
    };
    assert_eq!(pills, vec![(api_ask.clone(), GrantScope::Page)]);
    assert!(s.rt.revoke_grant(ORIGIN, &api_ask));
    let requests = s.server.requests.borrow().len();
    assert!(run(click(&mut s.t, "api")).is_empty());
    assert_eq!(
        status(&mut s.t),
        "err: the `CrossOriginHttp` capability was revoked"
    );
    assert_eq!(s.server.requests.borrow().len(), requests);
    assert!(
        visible(&s.rt).is_none(),
        "a revoked grant is not asked again"
    );
}

#[test]
fn navigator_go_navigates_only_from_the_page_shown() {
    let mut s = setup();
    let go = |target: &str| {
        format!("match c.go(\"{target}\") {{ Ok(_) => \"asked\".to_string(), Err(e) => e }}")
    };
    let (path, relative, https, loopback, plain, script) = (
        go("/orders/2"),
        go("3"),
        go("https://other.test/a?b=1"),
        go("http://localhost:3000/dev"),
        go("http://evil.test/"),
        go("javascript:alert(1)"),
    );
    let source = page(
        "Navigator",
        &[
            ("path", &path),
            ("relative", &relative),
            ("https", &https),
            ("loopback", &loopback),
            ("plain", &plain),
            ("script", &script),
        ],
    );
    load(&mut s, "/orders/1", Capability::Navigator, &source);
    let h = s.t.handle().clone();

    assert!(run(click(&mut s.t, "path")).is_empty());
    assert_eq!(status(&mut s.t), "asked");
    assert_eq!(
        h.take_navigation_requests(),
        vec![NavTarget::Path("/orders/2".into())]
    );
    assert!(h.take_navigation_requests().is_empty(), "taken once");
    for id in ["relative", "https", "loopback"] {
        assert!(run(click(&mut s.t, id)).is_empty());
    }
    assert_eq!(
        h.take_navigation_requests(),
        vec![
            NavTarget::Path("/orders/3".into()),
            NavTarget::External {
                origin: "https://other.test".into(),
                path: "/a?b=1".into()
            },
            NavTarget::External {
                origin: "http://localhost:3000".into(),
                path: "/dev".into()
            },
        ]
    );
    for (id, why) in [
        ("plain", "is plain HTTP"),
        ("script", "is not an http(s) URL"),
    ] {
        assert!(run(click(&mut s.t, id)).is_empty());
        let text = status(&mut s.t);
        assert!(text.contains(why), "{id}: {text}");
    }
    assert!(h.take_navigation_requests().is_empty());

    // A request made by a page the tab has since left is dropped.
    assert!(run(click(&mut s.t, "path")).is_empty());
    let other = page("Navigator", &[]);
    load(&mut s, "/elsewhere", Capability::Navigator, &other);
    assert!(h.take_navigation_requests().is_empty());
}

#[test]
fn clipboard_read_waits_for_the_answer_and_a_session_grant_carries_over() {
    let mut s = setup();
    *s.embedder.clipboard.borrow_mut() = "copied text".into();
    let read = "match c.read().await { Ok(t) => t, Err(e) => format!(\"err: {}\", e) }";
    let source = page("ClipboardRead", &[("read", read)]);
    load(&mut s, "/p", Capability::ClipboardRead, &source);

    // Asked as the page loads; the page renders meanwhile.
    let prompt = visible(&s.rt).expect("a prompt at load");
    assert_eq!(
        prompt.to_string(),
        "http://app.test wants to read your clipboard"
    );
    assert_eq!(status(&mut s.t), "idle");
    let mut tasks = click(&mut s.t, "read");
    waits(&mut tasks);
    assert_eq!(s.embedder.clipboard_reads.get(), 0);
    assert!(s.rt.answer_prompt(prompt.id, Choice::AllowSession));
    assert!(
        !s.rt.answer_prompt(prompt.id, Choice::Deny),
        "answered once"
    );
    assert!(run(tasks).is_empty());
    assert_eq!(status(&mut s.t), "copied text");

    // Another page of the origin: granted for the session, nothing asked.
    load(&mut s, "/q", Capability::ClipboardRead, &source);
    assert!(visible(&s.rt).is_none());
    assert!(run(click(&mut s.t, "read")).is_empty());
    assert_eq!(status(&mut s.t), "copied text");

    // Revoked from the chrome: the token in hand stops working, the clipboard is not read.
    let reads = s.embedder.clipboard_reads.get();
    assert!(s.rt.revoke_grant(
        ORIGIN,
        &Ask {
            cap: Capability::ClipboardRead,
            target: None
        }
    ));
    assert!(run(click(&mut s.t, "read")).is_empty());
    assert_eq!(
        status(&mut s.t),
        "err: the `ClipboardRead` capability was revoked"
    );
    assert_eq!(s.embedder.clipboard_reads.get(), reads);
}

#[test]
fn a_denied_clipboard_read_is_an_err_and_reads_nothing() {
    let mut s = setup();
    let read = "match c.read().await { Ok(t) => t, Err(e) => format!(\"err: {}\", e) }";
    load(
        &mut s,
        "/p",
        Capability::ClipboardRead,
        &page("ClipboardRead", &[("read", read)]),
    );
    let prompt = visible(&s.rt).unwrap();
    assert!(s.rt.answer_prompt(prompt.id, Choice::Deny));
    assert!(run(click(&mut s.t, "read")).is_empty());
    assert_eq!(
        status(&mut s.t),
        "err: the `ClipboardRead` capability was not granted"
    );
    assert_eq!(s.embedder.clipboard_reads.get(), 0);
}

#[test]
fn file_picker_read_picks_after_the_user_allows() {
    let mut s = setup();
    let pick = "match c.pick().await { Ok(Some((name, text))) => format!(\"{}: {}\", name, text), Ok(None) => \"cancelled\".to_string(), Err(e) => format!(\"err: {}\", e) }";
    load(
        &mut s,
        "/p",
        Capability::FilePickerRead,
        &page("FilePickerRead", &[("pick", pick)]),
    );
    let prompt = visible(&s.rt).unwrap();
    assert_eq!(
        prompt.to_string(),
        "http://app.test wants to read files you pick"
    );
    assert!(s.rt.answer_prompt(prompt.id, Choice::AllowPage));
    assert!(run(click(&mut s.t, "pick")).is_empty());
    assert_eq!(status(&mut s.t), "notes.txt: picked text");
    assert_eq!(s.embedder.picks.get(), 1);

    // Granted for that page only: the next page asks again, and denied it picks nothing.
    load(
        &mut s,
        "/q",
        Capability::FilePickerRead,
        &page("FilePickerRead", &[("pick", pick)]),
    );
    let prompt = visible(&s.rt).expect("asked again");
    assert!(s.rt.answer_prompt(prompt.id, Choice::Deny));
    assert!(run(click(&mut s.t, "pick")).is_empty());
    assert_eq!(
        status(&mut s.t),
        "err: the `FilePickerRead` capability was not granted"
    );
    assert_eq!(s.embedder.picks.get(), 1);
}

#[test]
fn a_prompt_of_a_page_left_behind_is_dropped_and_its_answer_ignored() {
    let mut s = setup();
    let read = "match c.read().await { Ok(t) => t, Err(e) => format!(\"err: {}\", e) }";
    load(
        &mut s,
        "/p",
        Capability::ClipboardRead,
        &page("ClipboardRead", &[("read", read)]),
    );
    let prompt = visible(&s.rt).unwrap();
    let mut tasks = click(&mut s.t, "read");
    waits(&mut tasks);

    // The tab moves on before the user answers.
    load(
        &mut s,
        "/other",
        Capability::OriginHttp,
        &page("OriginHttp", &[]),
    );
    assert!(visible(&s.rt).is_none(), "the prompt went with its page");
    assert!(!s.rt.answer_prompt(prompt.id, Choice::AllowSession));
    // The waiting task of the old page ends, without reading the clipboard.
    let _ = run(tasks);
    assert_eq!(s.embedder.clipboard_reads.get(), 0);
    assert!(
        s.rt.grants()
            .granted(ORIGIN, s.t.handle().context().tab)
            .is_empty(),
        "the stale answer granted nothing"
    );
}

#[test]
fn a_second_request_queues_behind_the_visible_prompt() {
    let mut s = setup();
    let write = "match c.write(\"hello\") { Ok(_) => \"wrote\".to_string(), Err(e) => format!(\"err: {}\", e) }";
    load(
        &mut s,
        "/p",
        Capability::ClipboardWrite,
        &page("ClipboardWrite", &[("write", write)]),
    );
    let first = visible(&s.rt).unwrap();
    // A synchronous use cannot wait: it answers that the user is being asked.
    assert!(run(click(&mut s.t, "write")).is_empty());
    assert_eq!(
        status(&mut s.t),
        "err: the user has not answered the `ClipboardWrite` permission prompt yet"
    );
    // A second tab of the origin asks too: queued behind, the visible prompt unchanged.
    let mut t2 = s.rt.open_tree_tab(ORIGIN).unwrap();
    std::mem::swap(&mut s.t, &mut t2);
    load(
        &mut s,
        "/p",
        Capability::ClipboardWrite,
        &page("ClipboardWrite", &[("write", write)]),
    );
    std::mem::swap(&mut s.t, &mut t2);
    assert_eq!(visible(&s.rt).unwrap().id, first.id);
    assert_eq!(s.rt.grants().prompts().count(), 2);
    // Allowed for the session, the queued request of the same origin is answered with it.
    assert!(s.rt.answer_prompt(first.id, Choice::AllowSession));
    assert!(visible(&s.rt).is_none());
    assert!(run(click(&mut t2, "write")).is_empty());
    assert_eq!(*s.embedder.clipboard.borrow(), "hello");
    // Closing a tab revokes what it held.
    s.t.handle().close();
    t2.handle().close();
    assert!(
        s.rt.grants()
            .iter()
            .all(|g| g.state == rweb_runtime::caps::GrantState::Revoked)
    );
}
