//! What is kept of the desks and tabs from one run of the browser to the next, as the text of a file
//! ([`crate::session_file`]): [`to_text`] writes it, and [`from_text`] reads whatever stands there.
//!
//! It is JSON:
//!
//! ```json
//! {
//!   "version": 1,
//!   "front": 0,
//!   "desks": [{
//!     "active": 1,
//!     "stage": {"split": "row", "ratio": 0.44, "first": 0, "second": 1},
//!     "tabs": [
//!       {
//!         "at": 1,
//!         "pages": [
//!           {
//!             "address": "https://a.test/?q=tide", "search": "asked",
//!             "block": 12, "offset": 640, "text_size": 90, "text_of": [2, 3]
//!           },
//!           {"address": "https://b.test/", "x": 0.0, "y": 812.5}
//!         ],
//!         "title": "The B",
//!         "locked": true,
//!         "text_size": 125,
//!         "leaves_out": [1]
//!       },
//!       {"service": "claude", "question": "When is high tide?", "text_of": [0, 2]},
//!       {}
//!     ]
//!   }],
//!   "closed": [{"locked": true}]
//! }
//! ```
//!
//! - `front` is the desk in front, by its place in `desks`.
//! - Of a desk: its tabs in the bar's order, which of them is `active`, and how its `stage` is split. That
//!   is the place of a tab for a square, or a split in a `row` or a `column`, with the share the first half
//!   has, whose halves are the same again. A desk with an empty stage has none.
//! - Of a tab with pages: where it was, oldest first, and which of them it is `at`. Each has the place it
//!   was scrolled to, where that is known: `block` and `offset`, in sixty-fourths of a pixel
//!   ([`ScrollAnchor`]), with the `text_size` it was left at, or `x` and `y`, in pixels, of an HTML page
//!   ([`Scroll`]). A `search` was `asked` for it, whatever its address is, or its results for a passage
//!   `led_on` to it. The `title` is what the page it is at calls itself ([`crate::title`]).
//! - Of a conversation: the `service`, and its first `question`.
//! - A tab with neither was nowhere yet.
//! - Of any tab: whether it is `locked`, how large its texts are, in percent (`text_size`, as that of a place,
//!   which can be another one), and which tabs it `leaves_out`, by their numbers through all desks
//!   ([`crate::desks::DescribedTab`]).
//! - Of a page that is the results for a passage, and of a conversation: the tabs it has text of (`text_of`),
//!   by their numbers too ([`crate::desks::TextOf`]). Of a page that such results led on to these are the tabs
//!   it comes from (`led_from`).
//! - `closed` are tabs that are not there any more and that something here has text of: nothing is said of one
//!   but whether it was `locked`. Their numbers go on after those of the others
//!   ([`crate::desks::Described::closed`]).
//!
//! Nothing else is in it: nothing else of what a page shows or was given, no answer, no question but the first
//! and nothing that went with it. What was looked for is in the address of its results.
//!
//! What is read may be anything. A field that makes no sense is as one that is not there, but for `locked`,
//! which locks the tab whatever it says except `false`. What is left says what it says; fields nobody knows are
//! passed over. A tab of which nothing makes sense is left out, as if it had been closed.
//!
//! The text has at most [`MOST_BYTES`]. What does not fit is left out before it is written ([`fitting`]).

use std::collections::BTreeSet;
use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use rweb_flow::fenwick::ScrollAnchor;
use rweb_flow::units::Lu;
use rweb_webview::surface::Scroll;
use serde_json::{Map, Value, json};

use crate::address::Address;
use crate::ai::MAX_TURN_BYTES;
use crate::bsp::{BspNode, MAX_STAGE_TILES, SplitAxis};
use crate::desks::{Described, DescribedDesk, DescribedTab, MAX_DESCRIBED, MAX_DESKS, TextOf};
use crate::history::{Earlier, Entry, History, OfSearch, Place};
use crate::providers::ProviderId;
use crate::tab::shown_title;
use crate::tabs::Holds;
use crate::text_size::TextSize;
use crate::web::TabKey;

/// The most bytes the text has.
pub const MOST_BYTES: usize = 4 * 1024 * 1024;

/// The version of the text that is written here, and the last one that is read.
const VERSION: u64 = 1;

/// The names of the services a conversation can be with. They stay as they are, whatever a service is
/// called on the screen.
const SERVICES: [(ProviderId, &str); 4] = [
    (ProviderId::Claude, "claude"),
    (ProviderId::Gemini, "gemini"),
    (ProviderId::ChatGpt, "chatgpt"),
    (ProviderId::Local, "local"),
];

/// The names of the ways a stage is split.
const SPLITS: [(SplitAxis, &str); 2] = [(SplitAxis::Row, "row"), (SplitAxis::Col, "column")];

/// The highest number a block or an offset into one is believed to have: far more than any page has blocks,
/// and more sixty-fourths of a pixel than any is long. A page adds an offset to the height of all that is
/// above it, in a number of 64 bits, and this is less than a thousandth of the largest of these. Any program
/// reads a whole number up to here as it was written.
const FURTHEST: i64 = 1 << 53;

/// The furthest an HTML page is believed to be scrolled, in pixels, either way: to the left counts down from
/// zero in a page that is read from the right. No engine lays out a page that is longer.
const FURTHEST_PX: f64 = (1u32 << 30) as f64;

/// Why a text says nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unread {
    /// A newer browser wrote it, in this version: that one can read it.
    Newer(u64),
    /// It is none of the browser's: how.
    Broken(String),
}

impl fmt::Display for Unread {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Newer(version) => write!(f, "a newer rweb wrote it, in version {version}"),
            Self::Broken(how) => f.write_str(how),
        }
    }
}

impl std::error::Error for Unread {}

// --- What makes sense, written or read ---------------------------------------------------------------

/// Whether a page can be scrolled there.
fn is_place(place: &Place) -> bool {
    match place {
        Place::Document(ScrollAnchor { block, offset }, _) => {
            let block = i64::try_from(*block);
            block.is_ok_and(|block| block <= FURTHEST) && (0..=FURTHEST).contains(&offset.0)
        }
        // What is no number is no further than anything, nor nearer.
        Place::Web(Scroll { x, y }) => x.abs() <= FURTHEST_PX && y.abs() <= FURTHEST_PX,
    }
}

/// `title` as the browser shows it, if there is something to show.
fn title_of(title: &str) -> Option<String> {
    Some(shown_title(title)).filter(|title| !title.is_empty())
}

/// What the page is called that `history` is at, by the `title` it has now. When that page does not come back
/// the tab is at another one, which is not called so.
fn title_at(history: &History, title: Option<&str>) -> Option<String> {
    let title = title.filter(|_| current(history) == history.cursor());
    title.and_then(title_of)
}

/// Whether it can have been asked.
fn is_question(question: &str) -> bool {
    !question.trim().is_empty() && question.len() <= MAX_TURN_BYTES
}

/// Whether the browser opens `address` as it reads it, and no other. One that is too long for that is not
/// to be had again.
fn comes_back(address: &Address) -> bool {
    Address::parse(&address.url()).is_ok_and(|same| same == *address)
}

/// Which of `len` pages a tab is at that was at the one at `at`, when only those are left that are `there`:
/// at the nearest one before it, where it is not there itself, else at the first.
fn nearest(len: usize, at: usize, there: impl Fn(&usize) -> bool) -> Option<usize> {
    let to_it = 0..len.min(at.saturating_add(1));
    to_it.rev().find(&there).or_else(|| (0..len).find(there))
}

/// The entry of `history` that is the current one of those that come back.
fn current(history: &History) -> Option<usize> {
    let entries = history.entries();
    let there = |n: &usize| comes_back(entries[*n].kept(None).0);
    nearest(entries.len(), history.cursor()?, there)
}

// --- Writing -----------------------------------------------------------------------------------------

/// The text that says `described`. Of a page it says where that is scrolled to now.
pub fn to_text(described: &Described<Holds>) -> String {
    let desks: Vec<Value> = described.desks.iter().map(desk_says).collect();
    let mut says = json!({ "version": VERSION, "front": described.front, "desks": desks });
    if !described.closed.is_empty() {
        let closed = described.closed.iter().map(|was_locked| match was_locked {
            true => json!({ "locked": true }),
            false => json!({}),
        });
        says["closed"] = closed.collect();
    }
    says.to_string()
}

fn desk_says(desk: &DescribedDesk<Holds>) -> Value {
    let mut says = Map::new();
    let mut say = |name: &str, value: Value| says.insert(name.to_owned(), value);
    say("tabs", desk.tabs.iter().map(tab_says).collect());
    if let Some(active) = desk.active {
        say("active", active.into());
    }
    if let Some(tree) = &desk.tree {
        say("stage", stage_says(tree));
    }
    says.into()
}

fn stage_says(tree: &BspNode) -> Value {
    match tree {
        BspNode::Leaf(tab) => (*tab).into(),
        BspNode::Split { axis, ratio, a, b } => {
            let split = SPLITS.iter().find(|(split, _)| split == axis);
            json!({
                "split": split.map(|(_, name)| name),
                "ratio": ratio,
                "first": stage_says(a),
                "second": stage_says(b),
            })
        }
    }
}

fn tab_says(tab: &DescribedTab<Holds>) -> Value {
    let mut says = Map::new();
    let mut say = |name: &str, value: Value| says.insert(name.to_owned(), value);
    match &tab.holds {
        Holds::Nothing => {}
        Holds::Page {
            history,
            now,
            title,
        } => {
            let at = current(history);
            let mut pages: Vec<Value> = Vec::with_capacity(history.entries().len());
            for (n, entry) in history.entries().iter().enumerate() {
                if at == Some(n) {
                    say("at", pages.len().into());
                }
                let now = now.filter(|(of, _)| *of == n);
                let (address, place) = entry.kept(now.map(|(_, place)| place));
                if comes_back(address) {
                    let mut page = page_says(address, place, entry.search_to_keep());
                    say_text_of(&mut page, tab, n);
                    pages.push(page.into());
                }
            }
            say("pages", pages.into());
            if let Some(title) = title_at(history, title.as_deref()) {
                say("title", title.into());
            }
        }
        Holds::Conversation { service, question } => {
            let service = SERVICES.iter().find(|(id, _)| id == service);
            say("service", json!(service.map(|(_, name)| name)));
            if let Some(question) = question.as_deref().filter(|q| is_question(q)) {
                say("question", question.into());
            }
        }
    }
    if tab.locked {
        say("locked", true.into());
    }
    if let Some(size) = text_size_says(tab.text_size) {
        say("text_size", size);
    }
    if !tab.leaves_out.is_empty() {
        say("leaves_out", json!(*tab.leaves_out));
    }
    if matches!(tab.holds, Holds::Conversation { .. }) {
        say_text_of(&mut says, tab, 0);
    }
    says.into()
}

/// Whether results for a passage only led on to a page, and what that is called where it says of which tabs.
const TEXT_OF: [(bool, &str); 2] = [(false, "text_of"), (true, "led_from")];

/// Has page `page` of `tab`, or its conversation, that `says` this say which tabs it has text of, if there are
/// some.
fn say_text_of(says: &mut Map<String, Value>, tab: &DescribedTab<Holds>, page: usize) {
    for (is_led_to, name) in TEXT_OF {
        let of = tab.text_of.iter();
        let of = of.filter(|of| of.page == page && of.is_led_to == is_led_to);
        let tabs: BTreeSet<usize> = of.flat_map(|of| of.tabs.iter().copied()).collect();
        if !tabs.is_empty() {
            says.insert(name.to_owned(), json!(tabs));
        }
    }
}

/// What says how large texts are, in percent, where that is not as usual.
fn text_size_says(size: TextSize) -> Option<Value> {
    (!size.is_normal()).then(|| size.percent().into())
}

/// What is said of a search that has something to do with a page.
const SEARCHES: [(OfSearch, &str); 2] =
    [(OfSearch::LedThere, "asked"), (OfSearch::LedOn, "led_on")];

fn page_says(address: &Address, place: Option<Place>, search: OfSearch) -> Map<String, Value> {
    let mut says = Map::new();
    let mut say = |name: &str, value: Value| says.insert(name.to_owned(), value);
    say("address", address.url().into());
    if let Some((_, how)) = SEARCHES.iter().find(|(of, _)| *of == search) {
        say("search", (*how).into());
    }
    match place.filter(is_place) {
        None => {}
        Some(Place::Document(ScrollAnchor { block, offset }, size)) => {
            say("block", block.into());
            say("offset", offset.0.into());
            if let Some(size) = text_size_says(size) {
                say("text_size", size);
            }
        }
        Some(Place::Web(Scroll { x, y })) => {
            // As exact as a document's place. With all the digits a number can have it might not be read as
            // it was written, and nobody sees the difference.
            let exact = |px: f64| (px * Lu::PER_PX as f64).round() / Lu::PER_PX as f64;
            say("x", exact(x).into());
            say("y", exact(y).into());
        }
    }
    says
}

// --- What there is room for --------------------------------------------------------------------------

/// No less than the bytes that stand around the address of a page: its place, that it is a search, and the
/// names of all that.
const PAGE_BYTES: usize = 142;

/// No less than the bytes that stand around what is counted of a tab, of a desk and of the whole, and than
/// those of a square with its split.
const FRAME_BYTES: usize = 120;

/// The bytes of a closed tab: all that were locked are one, and those of that are counted with the whole.
const CLOSED_BYTES: usize = 3;

/// The bytes of `text` in the text.
fn bytes_of(text: &str) -> usize {
    let bytes = text.bytes().map(|b| match b {
        b'"' | b'\\' => 2,
        ..b' ' => 6,
        _ => 1,
    });
    2 + bytes.sum::<usize>()
}

/// No less than the bytes of the page of `entry`, without the numbers of the tabs it has text of.
fn page_bytes(entry: &Entry) -> usize {
    let (address, _) = entry.kept(None);
    PAGE_BYTES + bytes_of(&address.origin) + bytes_of(&address.path)
}

/// No less than the bytes that these numbers of tabs take, also when one of the tabs is left out and counts
/// among those that are closed.
fn bytes_of_numbers(numbers: impl Iterator<Item = usize>) -> usize {
    let digits = |n: usize| n.checked_ilog10().unwrap_or(0) as usize + 1;
    let most = digits(2 * MAX_DESCRIBED);
    numbers.map(|n| digits(n).max(most) + 1).sum()
}

/// What stays of a tab: these entries of its history, or none where it has no history. `None` when the tab
/// is left out.
type Stays = Option<Range<usize>>;

/// What stays of `tab` at least, and no less than the bytes that takes: of a history the page it is at.
fn alone(tab: &DescribedTab<Holds>) -> Option<(Range<usize>, usize)> {
    let around = FRAME_BYTES + bytes_of_numbers(tab.leaves_out.iter().copied());
    let text_of = |page| bytes_of_numbers(tab.has_text_of(page));
    let bytes_of = |text: Option<&str>| text.map_or(0, bytes_of);
    match &tab.holds {
        Holds::Nothing => Some((0..0, around)),
        Holds::Conversation { question, .. } => {
            Some((0..0, around + bytes_of(question.as_deref()) + text_of(0)))
        }
        Holds::Page { history, title, .. } => {
            let at = current(history)?;
            let title = title_at(history, title.as_deref());
            let page = page_bytes(&history.entries()[at]) + bytes_of(title.as_deref());
            Some((at..at + 1, around + page + text_of(at)))
        }
    }
}

/// The numbers of the tabs, those first that are to be kept before all others: the squares of the desk in
/// front.
fn in_order(described: &Described<Holds>) -> Vec<usize> {
    let before = described.desks.iter().take(described.front);
    let before: usize = before.map(|desk| desk.tabs.len()).sum();
    let front = described.desks.get(described.front);
    let tree = front.and_then(|desk| desk.tree.as_ref());
    let squares = tree.map(BspNode::leaves).unwrap_or_default();
    let is_square = |n: &usize| {
        let place = n.checked_sub(before);
        place.is_some_and(|place| squares.contains(&(place as TabKey)))
    };
    let mut order: Vec<usize> = (0..described.len()).collect();
    order.sort_by_key(|n| !is_square(n));
    order
}

/// What stays of each tab in a text of `most` bytes when each has no more than it has to, by the numbers of
/// the tabs, in the order `order` says; and how many bytes are left then.
fn each_alone(described: &Described<Holds>, order: &[usize], most: usize) -> (Vec<Stays>, usize) {
    let squares = |desk: &DescribedDesk<Holds>| desk.tree.as_ref().map_or(0, |t| t.leaves().len());
    let desks = described.desks.iter().map(|desk| 1 + squares(desk));
    let around = FRAME_BYTES * (1 + desks.sum::<usize>());
    // Each that has no room can be a closed one.
    let closed = CLOSED_BYTES * (described.closed.len() + described.len());
    let mut left = most.saturating_sub(around + closed);
    let tabs: Vec<_> = described.tabs().collect();
    let mut stays = vec![None; tabs.len()];
    for n in order {
        if let Some((pages, bytes)) = alone(tabs[*n])
            && let Some(less) = left.checked_sub(bytes)
        {
            (stays[*n], left) = (Some(pages), less);
        }
    }
    (stays, left)
}

/// `described` without what there is no room for in the text ([`MOST_BYTES`]). A window has to have hundreds
/// of tabs with long histories for that to be anything. First each tab has the page it is at, or its
/// question: those that are squares on the desk in front, then the others in their order. One that does not
/// fit is left out. Then each gets the pages around that one, all of them one step back and one forward at a
/// time, as long as they fit.
pub fn fitting(described: Described<Holds>) -> Described<Holds> {
    fitting_in(described, MOST_BYTES)
}

fn fitting_in(described: Described<Holds>, most: usize) -> Described<Holds> {
    let mut growing = in_order(&described);
    let (mut stays, mut left) = each_alone(&described, &growing, most);
    let tabs: Vec<_> = described.tabs().collect();
    while !growing.is_empty() {
        growing.retain(|n| {
            let (Some(stays), Holds::Page { history, .. }) = (&mut stays[*n], &tabs[*n].holds)
            else {
                return false;
            };
            let mut takes = |page: Option<usize>| {
                let entry = page.and_then(|page| Some((page, history.entries().get(page)?)));
                let less = entry.and_then(|(page, entry)| {
                    let left = left.checked_sub(page_bytes(entry))?;
                    left.checked_sub(bytes_of_numbers(tabs[*n].has_text_of(page)))
                });
                left = less.unwrap_or(left);
                less.is_some()
            };
            let (back, forward) = (takes(stays.start.checked_sub(1)), takes(Some(stays.end)));
            stays.start -= usize::from(back);
            stays.end += usize::from(forward);
            back || forward
        });
    }
    let mut stays = stays.into_iter();
    described.pick_tabs(|tab| stays.next().flatten().map(|stays| cut(tab, stays)))
}

/// `tab` with the entries of its history that `stays` says.
fn cut(mut tab: DescribedTab<Holds>, stays: Range<usize>) -> DescribedTab<Holds> {
    let Holds::Page {
        history,
        now,
        title,
    } = &mut tab.holds
    else {
        return tab;
    };
    if stays.len() == history.entries().len() {
        return tab;
    }
    let at = current(history).unwrap_or(stays.start);
    *title = title_at(history, title.as_deref());
    let pages = history.entries()[stays.clone()].iter();
    let pages = pages.map(|entry| entry.as_earlier(None));
    *history = History::earlier(pages, at - stays.start);
    let page = |before: usize| stays.contains(&before).then(|| before - stays.start);
    *now = now.and_then(|(of, place)| Some((page(of)?, place)));
    let text_of = std::mem::take(&mut tab.text_of).into_iter();
    let text_of = text_of.filter_map(|of| {
        let page = page(of.page)?;
        Some(TextOf { page, ..of })
    });
    tab.text_of = text_of.collect();
    tab
}

/// How many tabs that hold something the text of `described` does not have: there is no room for them, or where
/// they are cannot be opened again.
pub fn lost(described: &Described<Holds>) -> usize {
    lost_in(described, MOST_BYTES)
}

fn lost_in(described: &Described<Holds>, most: usize) -> usize {
    let (stays, _) = each_alone(described, &in_order(described), most);
    let lost = described.tabs().zip(stays);
    let lost = lost.filter(|(tab, stays)| stays.is_none() && is_something(&tab.holds));
    lost.count()
}

/// Whether the user would miss it ([`crate::tab::BrowserTab::holds_something`]).
fn is_something(holds: &Holds) -> bool {
    match holds {
        Holds::Nothing => false,
        Holds::Page { .. } => true,
        Holds::Conversation { question, .. } => question.is_some(),
    }
}

// --- Reading -----------------------------------------------------------------------------------------

/// What the text says whose bytes are `text`; or why it says nothing. See the module documentation.
///
/// Whatever it says is within the bounds each part has by itself. Whether the parts go together, such as
/// squares that are there twice, is for who makes desks of it.
pub fn from_text(text: &[u8]) -> Result<Described<Holds>, Unread> {
    let broken = |how: &str| Unread::Broken(how.to_owned());
    let said: Value = serde_json::from_slice(text).map_err(|e| broken(&e.to_string()))?;
    if !said.is_object() {
        return Err(broken("it is no JSON object"));
    }
    match said.get("version").and_then(Value::as_u64) {
        Some(VERSION) => {}
        None | Some(0) => return Err(broken("it does not say its version")),
        Some(newer) => return Err(Unread::Newer(newer)),
    }
    let desks = said.get("desks").and_then(Value::as_array);
    let desks = desks.ok_or_else(|| broken("it has no desks"))?;
    // Of what is over it is only read which tabs are locked: they are counted before those that are closed, and as
    // such ones.
    let mut room = MAX_DESCRIBED;
    let mut closed = Vec::new();
    let (there, over) = desks.split_at(desks.len().min(MAX_DESKS));
    let desks = there.iter().map(|desk| {
        let (there, over) = list(desk, "tabs").split_at(list(desk, "tabs").len().min(room));
        let tabs: Vec<_> = there.iter().map(tab).collect();
        room -= tabs.len();
        closed.extend(over.iter().map(is_locked));
        DescribedDesk {
            tabs,
            tree: desk.get("stage").and_then(stage),
            active: number(desk, "active"),
        }
    });
    let desks = desks.collect();
    let over = over.iter().flat_map(|desk| list(desk, "tabs"));
    let over = over.chain(list(&said, "closed"));
    closed.extend(over.map(is_locked));
    let described = Described {
        desks,
        front: number(&said, "front").unwrap_or(0),
        closed,
    };
    Ok(described.pick_tabs(|tab| tab.with(|holds| holds)))
}

/// The list that `said` has as its field `name`, and an empty one when that is none.
fn list<'a>(said: &'a Value, name: &str) -> &'a [Value] {
    let list = said.get(name).and_then(Value::as_array);
    list.map_or(&[], Vec::as_slice)
}

/// The place or number `said` has as its field `name`.
fn number(said: &Value, name: &str) -> Option<usize> {
    said.get(name).and_then(whole)
}

fn whole(said: &Value) -> Option<usize> {
    said.as_u64().and_then(|n| usize::try_from(n).ok())
}

/// Whether the tab that `said` says something of is locked. Whoever wrote something there did not mean that
/// anybody may read it.
fn is_locked(said: &Value) -> bool {
    !matches!(said.get("locked"), None | Some(Value::Bool(false)))
}

/// The numbers of tabs that `said` lists in its field `name`: each once, in their order. Some may be of no tab.
fn numbers(said: &Value, name: &str) -> Vec<usize> {
    let numbers = list(said, name).iter().filter_map(whole);
    let numbers: BTreeSet<usize> = numbers.collect();
    numbers.into_iter().collect()
}

/// What `said`, the page `page` of a tab or its conversation, has text of, if it has of some.
fn text_of(said: &Value, page: usize) -> impl Iterator<Item = TextOf> + '_ {
    let all = TEXT_OF.iter().map(move |(is_led_to, name)| TextOf {
        page,
        tabs: Arc::new(numbers(said, name)),
        is_led_to: *is_led_to,
    });
    all.filter(|of| !of.tabs.is_empty())
}

/// A tab, with nothing in it when it is to be left out: the numbers of the others count it all the same.
fn tab(said: &Value) -> DescribedTab<Option<Holds>> {
    let (holds, text_of) = holds(said).unzip();
    DescribedTab {
        holds,
        locked: is_locked(said),
        text_size: text_size(said),
        leaves_out: Arc::new(numbers(said, "leaves_out")),
        text_of: text_of.unwrap_or_default(),
    }
}

/// What is in a tab, and what of that has text of which tabs.
fn holds(said: &Value) -> Option<(Holds, Vec<TextOf>)> {
    let fields = said.as_object()?;
    let text = |name| said.get(name).and_then(Value::as_str);
    if let Some(service) = fields.get("service") {
        let (service, _) = SERVICES.iter().find(|(_, name)| service == name)?;
        let question = text("question").filter(|q| is_question(q));
        let holds = Holds::Conversation {
            service: *service,
            question: question.map(str::to_owned),
        };
        // Nothing leads on to a conversation.
        let of = text_of(said, 0).filter(|of| !of.is_led_to);
        return Some((holds, of.collect()));
    }
    if !fields.contains_key("pages") {
        return Some((Holds::Nothing, Vec::new()));
    }
    let pages = list(said, "pages").iter();
    let pages: Vec<_> = pages.map(|said| Some((said, page(said)?))).collect();
    // Of one that does not say where it is, the page it came to last.
    let said_at = number(said, "at").unwrap_or(usize::MAX);
    let at = nearest(pages.len(), said_at, |n| pages[*n].is_some())?;
    let before = pages[..at].iter().flatten().count();
    // It is what the page is called that the tab was at.
    let title = text("title").filter(|_| at == said_at);
    let pages: Vec<_> = pages.into_iter().flatten().collect();
    // Of those that are over nothing more is read.
    let around = History::around(pages.len(), before);
    let kept = (0..).zip(&pages[around.clone()]);
    let text_of = kept.flat_map(|(n, (said, _))| text_of(said, n)).collect();
    let pages = pages.into_iter().map(|(_, page)| page);
    let holds = Holds::Page {
        history: History::earlier(pages, before),
        now: None,
        title: title.and_then(title_of),
    };
    Some((holds, text_of))
}

fn page(said: &Value) -> Option<Earlier> {
    let address = said.get("address").and_then(Value::as_str)?;
    Some(Earlier {
        address: Address::parse(address).ok()?,
        place: place(said),
        search: SEARCHES
            .iter()
            .find(|(_, how)| said.get("search").is_some_and(|said| said == how))
            .map_or(OfSearch::Nothing, |(search, _)| *search),
    })
}

/// How large `said` has its texts: as usual, where it says nothing of that or no size there is.
fn text_size(said: &Value) -> TextSize {
    let percent = number(said, "text_size").and_then(|percent| u16::try_from(percent).ok());
    let size = percent.and_then(TextSize::of_percent);
    size.unwrap_or_default()
}

fn place(said: &Value) -> Option<Place> {
    let place = if let (Some(block), Some(offset)) = (number(said, "block"), said.get("offset")) {
        let offset = Lu(offset.as_i64()?);
        Place::Document(ScrollAnchor { block, offset }, text_size(said))
    } else {
        let px = |name| said.get(name).and_then(Value::as_f64);
        Place::Web(Scroll {
            x: px("x")?,
            y: px("y")?,
        })
    };
    Some(place).filter(is_place)
}

/// How a stage is split, by the places of the tabs. One with more splits in each other than there can be is
/// none.
fn stage(said: &Value) -> Option<BspNode> {
    /// There are more.
    struct TooDeep;

    fn node(said: &Value, splits: usize) -> Result<Option<BspNode>, TooDeep> {
        if !said.is_object() {
            return Ok(whole(said).map(|tab| BspNode::Leaf(tab as TabKey)));
        }
        let splits = splits.checked_sub(1).ok_or(TooDeep)?;
        let half = |name| said.get(name).map_or(Ok(None), |half| node(half, splits));
        Ok(match (half("first")?, half("second")?) {
            (Some(a), Some(b)) => {
                let split = said.get("split");
                let axis = SPLITS
                    .iter()
                    .find(|(_, name)| split.is_some_and(|s| s == name));
                let ratio = said.get("ratio").and_then(Value::as_f64);
                let ratio = ratio.map_or(0.5, |ratio| ratio as f32);
                Some(BspNode::split(
                    axis.map_or(SplitAxis::Row, |(axis, _)| *axis),
                    ratio,
                    a,
                    b,
                ))
            }
            (a, b) => a.or(b),
        })
    }

    // Each split adds one square to the first.
    node(said, MAX_STAGE_TILES - 1).ok().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    use rweb_runtime::{PageId, TabId};

    use crate::ai::{AiConversation, AiEvent, AiPrompt, Ending, PromptSource};
    use crate::history::{LeftAt, MAX_ENTRIES};
    use crate::providers::{ProviderClass, ProviderRegistry, Secret, SecretLookup};

    /// What the module documentation shows.
    const SHOWN: &str = r#"{
        "version": 1,
        "front": 0,
        "desks": [{
            "active": 1,
            "stage": {"split": "row", "ratio": 0.44, "first": 0, "second": 1},
            "tabs": [
                {
                    "at": 1,
                    "pages": [
                        {
                            "address": "https://a.test/?q=tide", "search": "asked",
                            "block": 12, "offset": 640, "text_size": 90, "text_of": [2, 3]
                        },
                        {"address": "https://b.test/", "x": 0.0, "y": 812.5}
                    ],
                    "title": "The B",
                    "locked": true,
                    "text_size": 125,
                    "leaves_out": [1]
                },
                {"service": "claude", "question": "When is high tide?", "text_of": [0, 2]},
                {}
            ]
        }],
        "closed": [{"locked": true}]
    }"#;

    fn address(url: &str) -> Address {
        Address::parse(url).expect(url)
    }

    fn at_block(block: usize, offset: i64) -> Place {
        let offset = Lu(offset);
        Place::Document(ScrollAnchor { block, offset }, TextSize::NORMAL)
    }

    /// `place` with texts that were `percent` of their usual size.
    fn at_size(place: Place, percent: u16) -> Place {
        match place {
            Place::Document(anchor, _) => {
                Place::Document(anchor, TextSize::of_percent(percent).unwrap())
            }
            Place::Web(_) => place,
        }
    }

    fn at_px(x: f64, y: f64) -> Place {
        Place::Web(Scroll { x, y })
    }

    fn tab_with(holds: Holds) -> DescribedTab<Holds> {
        DescribedTab {
            holds,
            locked: false,
            text_size: TextSize::NORMAL,
            leaves_out: Arc::default(),
            text_of: Vec::new(),
        }
    }

    /// A tab with these `pages`, of which those that say `?q=` are searches.
    fn page_tab(pages: &[(&str, Option<Place>)], cursor: usize) -> Holds {
        let pages = pages.iter().map(|(url, place)| Earlier {
            address: address(url),
            place: *place,
            search: match url.contains("?q=") {
                true => OfSearch::LedThere,
                false => OfSearch::Nothing,
            },
        });
        Holds::Page {
            history: History::earlier(pages, cursor),
            now: None,
            title: None,
        }
    }

    /// What says that page `page` was led to from the results for a passage of `tabs`.
    fn led_from(page: usize, tabs: impl IntoIterator<Item = usize>) -> TextOf {
        TextOf {
            is_led_to: true,
            ..of(page, tabs)
        }
    }

    /// Page `page` has text of `tabs`.
    fn of(page: usize, tabs: impl IntoIterator<Item = usize>) -> TextOf {
        let tabs = Arc::new(tabs.into_iter().collect());
        TextOf {
            page,
            tabs,
            is_led_to: false,
        }
    }

    /// One desk with `tabs` and an empty stage.
    fn desk(tabs: impl IntoIterator<Item = Holds>) -> Described<Holds> {
        Described {
            desks: vec![DescribedDesk {
                tabs: tabs.into_iter().map(tab_with).collect(),
                tree: None,
                active: None,
            }],
            front: 0,
            closed: Vec::new(),
        }
    }

    /// What [`SHOWN`] says.
    fn shown() -> Described<Holds> {
        let pages = [
            (
                "https://a.test/?q=tide",
                Some(at_size(at_block(12, 640), 90)),
            ),
            ("https://b.test/", Some(at_px(0.0, 812.5))),
        ];
        let mut first = tab_with(page_tab(&pages, 1));
        if let Holds::Page { title, .. } = &mut first.holds {
            *title = Some("The B".to_owned());
        }
        first.locked = true;
        first.text_size = TextSize::of_percent(125).unwrap();
        (first.leaves_out, first.text_of) = (vec![1].into(), vec![of(0, [2, 3])]);
        let asked = Holds::Conversation {
            service: ProviderId::Claude,
            question: Some("When is high tide?".to_owned()),
        };
        let mut asked = tab_with(asked);
        asked.text_of = vec![of(0, [0, 2])];
        let (a, b) = (BspNode::Leaf(0), BspNode::Leaf(1));
        Described {
            desks: vec![DescribedDesk {
                tabs: vec![first, asked, tab_with(Holds::Nothing)],
                tree: Some(BspNode::split(SplitAxis::Row, 0.44, a, b)),
                active: Some(1),
            }],
            front: 0,
            closed: vec![true],
        }
    }

    fn read(text: &str) -> Described<Holds> {
        from_text(text.as_bytes()).unwrap_or_else(|e| panic!("{e}: {text:.200}"))
    }

    /// [`SHOWN`] with `value` at `path`, which is there.
    fn shown_with(path: &str, value: Value) -> Value {
        let mut said: Value = serde_json::from_str(SHOWN).unwrap();
        *said.pointer_mut(path).expect(path) = value;
        said
    }

    /// The first tab, as text that says `value` at `path` of it.
    fn first_with(path: &str, value: Value) -> Option<DescribedTab<Holds>> {
        let read = read(&shown_with(&format!("/desks/0/tabs/0{path}"), value).to_string());
        assert_eq!(read.desks[0].tabs.last(), shown().desks[0].tabs.last());
        let is_there = read.len() == 3;
        read.desks
            .into_iter()
            .flat_map(|desk| desk.tabs)
            .next()
            .filter(|_| is_there)
    }

    /// Any numbers, the same ones for the same seed.
    struct Any(u64);

    impl Any {
        fn below(&mut self, n: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 33) as usize % n
        }

        fn is(&mut self, one_in: usize) -> bool {
            self.below(one_in) == 0
        }

        fn size(&mut self) -> TextSize {
            let sizes: Vec<_> = TextSize::all().collect();
            sizes[self.below(sizes.len())]
        }

        fn at_block(&mut self) -> Place {
            let anchor = ScrollAnchor {
                block: self.below(5000),
                offset: Lu(self.below(100_000) as i64),
            };
            Place::Document(anchor, self.size())
        }

        fn px(&mut self) -> f64 {
            (self.below(2_000_000) as f64 - 1_000_000.0) / 64.0
        }

        /// A history as one comes to be: with pages that show and some that never came.
        fn history(&mut self) -> History {
            let mut history = History::new();
            for n in 0..=self.below(8) {
                let host = ["a.test", "b.test:8443", "[::1]", "127.0.0.1:3000"][self.below(4)];
                let path = ["", "/", "/x?a=\"b\"&c", "/é/%20", "?q=1"][self.below(5)];
                history.push(address(&format!("{host}{path}")));
                if self.is(4) {
                    let searches = [OfSearch::Asked, OfSearch::LedThere, OfSearch::LedOn];
                    history.is_of(searches[self.below(3)]);
                }
                match self.below(3) {
                    0 => {}
                    1 => {
                        let (tab, page) = (TabId(1), PageId(n as u64));
                        history.shown_by(tab, page);
                        if self.is(2)
                            && let Place::Document(anchor, text_size) = self.at_block()
                        {
                            let left = LeftAt {
                                anchor,
                                text_size,
                                spot: None,
                            };
                            history.note_scroll(tab, page, left);
                        }
                    }
                    _ => {
                        history.shown_on_web();
                        let (x, y) = (self.px(), self.px());
                        history.note_web_scroll(Scroll { x, y });
                    }
                }
            }
            history.go(-(self.below(9) as isize));
            history
        }

        fn holds(&mut self) -> Holds {
            match self.below(4) {
                0 => Holds::Nothing,
                1 => Holds::Conversation {
                    service: SERVICES[self.below(SERVICES.len())].0,
                    question: match self.below(3) {
                        0 => None,
                        1 => Some("Why?".to_owned()),
                        _ => Some(" \"Two\"\nlines\t\\ \u{7}é ".repeat(self.below(30) + 1)),
                    },
                },
                _ => {
                    let history = self.history();
                    let of = self.below(history.entries().len());
                    let now = self.is(2).then(|| (of, self.at_block()));
                    let titles = [None, Some("The \"B\""), Some("Ü"), Some("a\\b")];
                    Holds::Page {
                        history,
                        now,
                        title: titles[self.below(4)].map(str::to_owned),
                    }
                }
            }
        }

        fn tree(&mut self, tabs: usize) -> Option<BspNode> {
            let mut left: Vec<usize> = (0..tabs).collect();
            let squares = self.below(tabs.min(MAX_STAGE_TILES) + 1);
            let mut nodes: Vec<BspNode> = (0..squares)
                .map(|_| BspNode::Leaf(left.swap_remove(self.below(left.len())) as TabKey))
                .collect();
            while nodes.len() > 1 {
                let a = nodes.swap_remove(self.below(nodes.len()));
                let b = nodes.swap_remove(self.below(nodes.len()));
                let axis = SPLITS[self.below(2)].0;
                let ratio = self.below(1000) as f32 / 1000.0;
                nodes.push(BspNode::split(axis, ratio, a, b));
            }
            nodes.pop()
        }

        /// The desks of a window, as one can be.
        fn described(&mut self) -> Described<Holds> {
            let mut desks = Vec::new();
            for _ in 0..=self.below(MAX_DESKS) {
                let tabs = self.below(7);
                let holds: Vec<_> = (0..tabs).map(|_| tab_with(self.holds())).collect();
                desks.push(DescribedDesk {
                    tabs: holds,
                    tree: self.tree(tabs),
                    active: (tabs > 0).then(|| self.below(tabs)),
                });
            }
            let front = self.below(desks.len());
            let closed = (0..self.below(4)).map(|_| self.is(2)).collect();
            let mut described = Described {
                desks,
                front,
                closed,
            };
            // Some numbers are of no tab.
            let all = described.len() + described.closed.len() + 1;
            for tab in described.desks.iter_mut().flat_map(|desk| &mut desk.tabs) {
                tab.locked = self.is(3);
                tab.text_size = self.size();
                tab.leaves_out = Arc::new((0..all).filter(|_| self.is(9)).collect());
                let (pages, kinds) = match &tab.holds {
                    Holds::Nothing => (0, 0),
                    Holds::Page { history, .. } => (history.entries().len(), 2),
                    Holds::Conversation { .. } => (1, 1),
                };
                let of_tabs = |n: usize| TextOf {
                    is_led_to: n % kinds == 1,
                    ..of(n / kinds, (0..all).filter(|_| self.is(9)))
                };
                tab.text_of = (0..pages * kinds).map(of_tabs).collect();
                tab.text_of.retain(|of| !of.tabs.is_empty());
            }
            // As it is written, without what refers to nothing.
            described.pick(Some)
        }
    }

    /// `described` as the next run has it: where each page is now is where it was left, and nobody was heard
    /// from yet.
    fn left(described: Described<Holds>) -> Described<Holds> {
        described.pick(|holds| {
            let Holds::Page {
                history,
                now,
                title,
            } = holds
            else {
                return Some(holds);
            };
            let place = |(n, entry): (usize, &Entry)| match now {
                Some((of, place)) if of == n => Some(place),
                _ => entry.place(),
            };
            let pages = history.entries().iter().enumerate();
            let pages = pages.map(|entry| Earlier {
                address: entry.1.address.clone(),
                place: place(entry),
                search: entry.1.search_to_keep(),
            });
            Some(Holds::Page {
                history: History::earlier(pages, history.cursor().unwrap()),
                now: None,
                title,
            })
        })
    }

    #[test]
    fn it_is_written_as_the_documentation_says_and_read_as_that() {
        let says: Value = serde_json::from_str(SHOWN).unwrap();
        let text = to_text(&shown());
        assert_eq!(read(SHOWN), shown());
        assert_eq!(read(&text), shown());
        let mut written: Value = serde_json::from_str(&text).unwrap();
        // A share has as many digits as it takes.
        let ratio = written.pointer_mut("/desks/0/stage/ratio").unwrap();
        assert_eq!(ratio.as_f64().map(|ratio| ratio as f32), Some(0.44));
        *ratio = json!(0.44);
        assert_eq!(written, says);
        assert!(!text.contains(['\n', '\t']), "{text}");
    }

    #[test]
    fn whatever_the_desks_are_they_are_read_as_they_were_written() {
        let mut tabs = 0;
        for seed in 1..=400 {
            let described = Any(seed).described();
            tabs += described.len();
            let text = to_text(&described);
            let read = read(&text);
            assert_eq!(read, left(described.clone()), "{seed}: {text}");
            assert_eq!(to_text(&read), text, "{seed}");
            // Nothing of it is left out for room.
            assert_eq!(
                (fitting(described.clone()), lost(&described)),
                (described, 0)
            );
        }
        assert!(tabs > 2000, "{tabs}");
    }

    #[test]
    fn every_ai_service_and_every_way_to_split_has_a_name_of_its_own() {
        for id in ProviderId::ALL {
            let is_ai = id.class() != ProviderClass::Web;
            let asked = desk([Holds::Conversation {
                service: id,
                question: None,
            }]);
            let read = read(&to_text(&asked));
            // With a web search there is no conversation.
            assert_eq!(read == asked, is_ai, "{id:?}");
            assert_eq!(read.len(), usize::from(is_ai));
        }
        for axis in [SplitAxis::Row, SplitAxis::Col] {
            let mut two = shown();
            let (a, b) = (BspNode::Leaf(2), BspNode::Leaf(0));
            two.desks[0].tree = Some(BspNode::split(axis, 0.3, a, b));
            assert_eq!(read(&to_text(&two)), two);
        }
    }

    #[test]
    fn a_field_that_makes_no_sense_is_as_none_and_the_others_stand() {
        let nonsense = [
            json!(null),
            json!("x"),
            json!(""),
            json!({ "a": 1 }),
            json!({}),
            json!([[], {}, null, "0", -1, 0.5]),
            json!([]),
            json!(true),
            json!(-3),
            json!(0.5),
            json!(1e300),
            json!(u64::MAX),
        ];
        for value in nonsense {
            let says = format!("{value}");
            let read_with = |path: &str| read(&shown_with(path, value.clone()).to_string());
            // Of the whole and of the desk.
            let mut front = shown();
            front.front = whole(&value).unwrap_or(0);
            assert_eq!(read_with("/front"), front, "{says}");
            let mut none = shown();
            none.desks[0].active = None;
            assert_eq!(read_with("/desks/0/active"), none, "{says}");
            let mut none = shown();
            none.desks[0].tree = None;
            assert_eq!(read_with("/desks/0/stage"), none, "{says}");
            // Of a split: the half that is left has all the room.
            let mut half = shown();
            half.desks[0].tree = Some(BspNode::Leaf(1));
            assert_eq!(read_with("/desks/0/stage/first"), half, "{says}");
            half.desks[0].tree = Some(BspNode::Leaf(0));
            assert_eq!(read_with("/desks/0/stage/second"), half, "{says}");
            let split = |ratio| {
                let mut split = shown();
                let (a, b) = (BspNode::Leaf(0), BspNode::Leaf(1));
                split.desks[0].tree = Some(BspNode::split(SplitAxis::Row, ratio, a, b));
                split
            };
            assert_eq!(read_with("/desks/0/stage/split"), split(0.44), "{says}");
            // Whatever number it is, it is a share a half can have.
            let ratio = value.as_f64().map_or(0.5, |ratio| ratio as f32);
            assert_eq!(read_with("/desks/0/stage/ratio"), split(ratio), "{says}");

            // Of a tab with pages.
            let first = &shown().desks[0].tabs[0];
            let with = |change: &dyn Fn(&mut DescribedTab<Holds>)| {
                let mut tab = first.clone();
                change(&mut tab);
                Some(tab)
            };
            let locked = with(&|tab| tab.locked = value != json!(false));
            assert_eq!(first_with("/locked", value.clone()), locked, "{says}");
            let none = with(&|tab| tab.leaves_out = Arc::default());
            assert_eq!(first_with("/leaves_out", value.clone()), none, "{says}");
            let none = with(&|tab| tab.text_of.clear());
            let read = first_with("/pages/0/text_of", value.clone());
            assert_eq!(read, none, "{says}");
            let mut of_none = shown();
            of_none.desks[0].tabs[1].text_of.clear();
            assert_eq!(read_with("/desks/0/tabs/1/text_of"), of_none, "{says}");
            let title = with(&|tab| {
                if let Holds::Page { title, .. } = &mut tab.holds {
                    *title = (value == json!("x")).then(|| "x".to_owned());
                }
            });
            assert_eq!(first_with("/title", value.clone()), title, "{says}");
            // It is at the last page, which is not said to be called so.
            let untitled = with(&|tab| {
                if let Holds::Page { title, .. } = &mut tab.holds {
                    *title = None;
                }
            });
            assert_eq!(first_with("/at", value.clone()), untitled, "{says}");
            assert_eq!(first_with("/pages", value.clone()), None, "{says}");
            // Of a page: without a place, or none.
            let pages = |pages: &[(&str, Option<Place>)], at| {
                with(&|tab| {
                    let is_there = pages.len() == 2;
                    let called = is_there.then(|| "The B".to_owned());
                    tab.holds = page_tab(pages, at);
                    if let Holds::Page { title, .. } = &mut tab.holds {
                        *title = called;
                    }
                })
            };
            let (a, b) = ("https://a.test/?q=tide", "https://b.test/");
            let in_b = Some(at_px(0.0, 812.5));
            let in_a = |percent| Some(at_size(at_block(12, 640), percent));
            // Of a size there is not it is as usual, there as well as of the tab.
            let size = value.as_u64().and_then(|n| u16::try_from(n).ok());
            let size = size.and_then(TextSize::of_percent);
            let size = size.unwrap_or_default();
            let read = first_with("/pages/0/text_size", value.clone());
            assert_eq!(
                read,
                pages(&[(a, in_a(size.percent())), (b, in_b)], 1),
                "{says}"
            );
            let read = first_with("/text_size", value.clone());
            assert_eq!(read.map(|tab| tab.text_size), Some(size), "{says}");
            let in_a = in_a(90);
            for path in ["/pages/0/block", "/pages/0/offset"] {
                let read = first_with(path, value.clone());
                assert_eq!(read, pages(&[(a, None), (b, in_b)], 1), "{path}: {says}");
            }
            for path in ["/pages/1/x", "/pages/1/y"] {
                let sound = value.as_f64().filter(|px| px.abs() <= FURTHEST_PX);
                let place = sound.map(|px| match path.ends_with('x') {
                    true => at_px(px, 812.5),
                    false => at_px(0.0, px),
                });
                let read = first_with(path, value.clone());
                assert_eq!(read, pages(&[(a, in_a), (b, place)], 1), "{path}: {says}");
            }
            // The text "x" would be the name of a host.
            if value != json!("x") {
                for path in ["/pages/1", "/pages/1/address"] {
                    let read = first_with(path, value.clone());
                    assert_eq!(read, pages(&[(a, in_a)], 0), "{path}: {says}");
                }
            }

            // Of a conversation: it is with nobody then, or about nothing.
            let read = read_with("/desks/0/tabs/1/service");
            assert_eq!(read, without_the_second(), "{says}");
            let mut asked = shown();
            asked.desks[0].tabs[1].holds = Holds::Conversation {
                service: ProviderId::Claude,
                question: (value == json!("x")).then(|| "x".to_owned()),
            };
            assert_eq!(read_with("/desks/0/tabs/1/question"), asked, "{says}");
            // What is no tab.
            if !value.is_object() {
                assert_eq!(read_with("/desks/0/tabs/1"), without_the_second(), "{says}");
            }
            // A desk without a tab is one all the same. The blank tab in one of the lists is where the second
            // one was.
            assert_eq!(read_with("/desks/0"), desk([]), "{says}");
            let mut blank = desk(value.get(1).map(|_| Holds::Nothing));
            if !blank.is_empty() {
                blank.desks[0].active = Some(0);
                blank.desks[0].tree = Some(BspNode::Leaf(0));
            }
            assert_eq!(read_with("/desks/0/tabs"), blank, "{says}");
            let said = shown_with("/desks", value.clone()).to_string();
            assert_eq!(
                from_text(said.as_bytes()).is_ok(),
                value.is_array(),
                "{says}"
            );
        }
    }

    /// [`shown`] when its second tab, a square that the first one leaves out, was closed.
    fn without_the_second() -> Described<Holds> {
        let mut left = shown();
        let desk = &mut left.desks[0];
        desk.tabs.remove(1);
        (desk.tabs[0].leaves_out, desk.tabs[0].text_of) = (Arc::default(), vec![of(0, [1, 2])]);
        (desk.tree, desk.active) = (Some(BspNode::Leaf(0)), None);
        left
    }

    #[test]
    fn what_is_not_known_is_passed_over() {
        let mut said: Value = serde_json::from_str(SHOWN).unwrap();
        for path in [
            "",
            "/desks/0",
            "/desks/0/stage",
            "/desks/0/tabs/0",
            "/desks/0/tabs/0/pages/0",
            "/desks/0/tabs/1",
            "/desks/0/tabs/2",
        ] {
            let there = said.pointer_mut(path).unwrap().as_object_mut().unwrap();
            there.insert("zoom".to_owned(), json!({ "tabs": [1.5] }));
        }
        assert_eq!(read(&said.to_string()), shown());
    }

    #[test]
    fn a_text_that_is_none_of_the_browser_s_says_why() {
        let deep = |open: &str, close: &str| {
            let n = 20_000;
            format!(
                "{{\"version\": 1, \"desks\": [{}1{}]}}",
                open.repeat(n),
                close.repeat(n)
            )
            .into_bytes()
        };
        let texts: [(&str, Vec<u8>); 23] = [
            ("EOF", Vec::new()),
            ("EOF", b"\n".to_vec()),
            ("expected value", vec![0; 4096]),
            ("EOF", b"{".to_vec()),
            (
                "trailing",
                b"{\"version\": 1, \"desks\": []} and more".to_vec(),
            ),
            ("object", b"[]".to_vec()),
            ("object", b"null".to_vec()),
            ("object", b"1".to_vec()),
            ("version", b"{}".to_vec()),
            ("version", b"{\"desks\": []}".to_vec()),
            ("version", b"{\"version\": 0, \"desks\": []}".to_vec()),
            ("version", b"{\"version\": -1, \"desks\": []}".to_vec()),
            ("version", b"{\"version\": 1.0, \"desks\": []}".to_vec()),
            ("version", b"{\"version\": \"1\", \"desks\": []}".to_vec()),
            ("version", b"{\"version\": null, \"desks\": []}".to_vec()),
            ("desks", b"{\"version\": 1}".to_vec()),
            ("desks", b"{\"version\": 1, \"desks\": {}}".to_vec()),
            (
                "",
                b"{\"version\": 1, \"desks\": [], \"front\": 1e999}".to_vec(),
            ),
            ("", b"{\"version\": 1, \"desks\": [\"\xff\xfe\"]}".to_vec()),
            ("", b"{\"version\": 1, \"desks\": [\"\\ud800\"]}".to_vec()),
            ("recursion", deep("[", "]")),
            ("recursion", deep("{\"first\":", "}")),
            ("recursion", vec![b'['; MOST_BYTES]),
        ];
        for (why, text) in texts {
            let start = String::from_utf8_lossy(&text[..text.len().min(40)]).into_owned();
            match from_text(&text) {
                Err(Unread::Broken(how)) => {
                    assert!(how.contains(why) && !how.contains('\n'), "{start:?}: {how}");
                }
                read => panic!("{start:?} is {read:?}"),
            }
        }
    }

    #[test]
    fn what_a_newer_browser_wrote_is_told_from_what_is_broken() {
        for text in ["{\"version\": 2}", "{\"version\": 2, \"desks\": [{}]}"] {
            let read = from_text(text.as_bytes());
            assert_eq!(read, Err(Unread::Newer(2)));
            assert_eq!(
                read.unwrap_err().to_string(),
                "a newer rweb wrote it, in version 2"
            );
        }
        let last = format!("{{\"version\": {}}}", u64::MAX);
        assert_eq!(from_text(last.as_bytes()), Err(Unread::Newer(u64::MAX)));
    }

    /// Lists as long as the text can have them, and of two fields with the same name the last.
    #[test]
    fn what_is_over_the_bounds_is_not_there() {
        let all = |one: &str| {
            let (from, to) = ("{\"version\": 1, \"desks\": [", "]}");
            let n = (MOST_BYTES - from.len() - to.len() + 1) / (one.len() + 1);
            format!("{from}{}{to}", vec![one; n].join(","))
        };
        let desks = read(&all("{}"));
        assert_eq!((desks.desks.len(), desks.len()), (MAX_DESKS, 0));
        assert_eq!(read(&all("[]")), desks);
        let one = all("{}").replacen("[", "[{\"tabs\": [", 1);
        let one = one.replace("]}", "]}, {\"tabs\": [{}], \"active\": 0, \"stage\": 0}]}");
        let tabs = read(&one);
        assert_eq!((tabs.desks.len(), tabs.len()), (2, MAX_DESCRIBED));
        // Nothing refers to those that are not there.
        assert_eq!((tabs.desks[1].active, &tabs.desks[1].tree), (None, &None));
        // Of a long history what is around the page it is at.
        let pages: Vec<_> = (0..5000)
            .map(|n| json!({ "address": format!("https://a.test/{n}") }))
            .collect();
        let read = first_with("/pages", json!(pages)).unwrap();
        let Holds::Page { history, .. } = read.holds else {
            panic!("no page");
        };
        assert_eq!(history.entries().len(), MAX_ENTRIES);
        assert_eq!(history.current().unwrap().address.path, "/1");

        let twice = "{\"version\": 2, \"version\": 1, \"desks\": 1, \"desks\": [{}]}";
        assert_eq!(super::tests::read(twice).desks.len(), 1);
    }

    #[test]
    fn a_tab_that_is_left_out_still_counts_for_the_numbers() {
        let page =
            |url: &str| json!({ "pages": [{ "address": url }], "leaves_out": [0, 1, 2, 3, 4] });
        let said = json!({
            "version": 1,
            "front": 1,
            "desks": [
                { "tabs": [page("https://a.test/0"), 7, page("https://a.test/2")], "active": 2 },
                {
                    "tabs": [{ "service": "oracle" }, page("https://a.test/4")],
                    "active": 0,
                    "stage": { "split": "column", "ratio": 0.3, "first": 0, "second": 1 },
                },
            ],
        });
        let read = read(&said.to_string());
        let paths = read.tabs().map(|tab| match &tab.holds {
            Holds::Page { history, .. } => history.current().unwrap().address.path.clone(),
            _ => panic!("{tab:?}"),
        });
        assert_eq!(paths.collect::<Vec<_>>(), ["/0", "/2", "/4"]);
        assert!(read.tabs().all(|tab| *tab.leaves_out == [0, 1, 2]));
        let [first, second] = &read.desks[..] else {
            panic!("{read:?}");
        };
        assert_eq!(
            (first.active, second.active, read.front),
            (Some(1), None, 1)
        );
        assert_eq!(second.tree, Some(BspNode::Leaf(0)));
    }

    #[test]
    fn the_numbers_of_tabs_are_read_in_order_and_each_once() {
        let last = MAX_DESCRIBED - 1;
        // The first of these has none, and the others are of closed tabs, of which there is one.
        let gone = [usize::MAX, 2 * MAX_DESCRIBED, MAX_DESCRIBED + 1];
        let many = [&[5, 0, 5, 3, last, MAX_DESCRIBED, 0], &gone[..]].concat();
        let mut said: Value = serde_json::from_str(SHOWN).unwrap();
        let tabs = said.pointer_mut("/desks/0/tabs").unwrap();
        for _ in 3..MAX_DESCRIBED {
            tabs.as_array_mut().unwrap().push(json!({}));
        }
        tabs[0]["leaves_out"] = json!(many);
        tabs[0]["pages"][1]["text_of"] = json!(many);
        tabs[0]["pages"][1]["led_from"] = json!([3, 1, 1]);
        tabs[1]["text_of"] = json!(many);
        tabs[1]["led_from"] = json!(many);
        said["closed"] = json!([{}]);
        let read = read(&said.to_string());
        let there = [0, 3, 5, last, MAX_DESCRIBED];
        let with_gone = [
            &there[..],
            &[MAX_DESCRIBED + 1, 2 * MAX_DESCRIBED, usize::MAX],
        ]
        .concat();
        assert_eq!(numbers(&json!({ "of": many }), "of"), with_gone);
        let [first, second] = &read.desks[0].tabs[..2] else {
            panic!("two tabs");
        };
        assert_eq!(*first.leaves_out, there);
        let led = led_from(1, [1, 3]);
        assert_eq!(first.text_of, [of(0, [2, 3]), of(1, there), led]);
        assert!(to_text(&read).contains(r#""led_from":[1,3]"#));
        // Nothing leads on to a conversation.
        assert_eq!(second.text_of, [of(0, there)]);
        // As long a list as the text can have costs no more than that, however often it is there.
        let long = vec![0; 1000];
        let pages: Vec<_> = (0..400)
            .map(|n| json!({ "address": format!("https://a.test/{n}"), "text_of": long }))
            .collect();
        let read = first_with("/pages", json!(pages)).unwrap();
        // Those of a long history that is cut go with its pages.
        assert_eq!(read.text_of.len(), MAX_ENTRIES);
        assert!(
            read.text_of
                .iter()
                .zip(0..)
                .all(|(is, n)| *is == of(n, [0]))
        );
    }

    /// Whoever writes more than is read counts all of it, and what has text of a locked tab is to be off limits
    /// also when that one is not read.
    #[test]
    fn the_closed_tabs_are_counted_after_all_there_are_in_the_file() {
        let page = |of: usize| json!({ "pages": [{ "address": "https://a.test/?q=tide", "text_of": [of] }] });
        for (desks, tabs) in [
            (1, 7),
            (MAX_DESKS, 1),
            (MAX_DESKS + 2, 2),
            (1, MAX_DESCRIBED + 5),
        ] {
            // The last two of all tabs are over, where there are that many. One of them is locked, and so is the
            // first closed one.
            let all = 4 + desks * tabs;
            let locked = json!({ "locked": true });
            let first = [all - 2, all - 1, all, all + 1].map(page);
            let mut said = vec![json!({}); desks * tabs];
            said[desks * tabs - 2] = locked.clone();
            let mut said: Vec<Value> = said
                .chunks(tabs)
                .map(|tabs| json!({ "tabs": tabs }))
                .collect();
            let of_first = said[0]["tabs"].as_array_mut().unwrap();
            of_first.splice(0..0, first);
            let said = json!({ "version": 1, "desks": said, "closed": [locked, {}] });
            let read = read(&said.to_string());
            assert!(read.len() <= MAX_DESCRIBED && read.desks.len() <= MAX_DESKS);
            // Whether each page has text of a locked tab.
            let is_locked = |of: &usize| match of.checked_sub(read.len()) {
                None => read.tabs().nth(*of).unwrap().locked,
                Some(closed) => read.closed[closed],
            };
            let of = |tab: &DescribedTab<Holds>| tab.has_text_of(0).any(|of| is_locked(&of));
            let of_locked: Vec<bool> = read.tabs().take(4).map(of).collect();
            assert_eq!(of_locked, [true, false, true, false], "{desks} of {tabs}");
        }
    }

    #[test]
    fn what_has_text_of_other_tabs_is_cut_with_its_page() {
        // Each page has text of the tab whose number it has, and so has the one after.
        let mut long = tab_with(long(9, 100, 4));
        long.text_of = (0..9).map(|n| of(n, [n, n + 1])).collect();
        let mut described = desk((0..10).map(|_| Holds::Nothing));
        described.desks[0].tabs.push(long);
        // Room for each tab as it is, and for some more pages.
        let alone = |described: &Described<Holds>| -> usize {
            let tabs = described.tabs().map(|tab| alone(tab).unwrap().1);
            2 * FRAME_BYTES + CLOSED_BYTES * described.len() + tabs.sum::<usize>()
        };
        let most = alone(&described) + 1000;
        let fit = fitting_in(described.clone(), most);
        let cut = &fit.desks[0].tabs[10];
        let Holds::Page { history, .. } = &cut.holds else {
            panic!("a page");
        };
        let there = history.entries().iter();
        let there = there.map(|e| e.address.path.rsplit('/').next().unwrap().parse().unwrap());
        let there: Vec<usize> = there.collect();
        assert!(there.contains(&4) && there.len() < 9, "{there:?}");
        let expected = there.iter().zip(0..).map(|(n, page)| of(page, [*n, n + 1]));
        assert_eq!(cut.text_of, expected.collect::<Vec<_>>());
        assert_eq!(read(&to_text(&fit)), left(fit));
        // It takes room.
        for of in &mut described.desks[0].tabs[10].text_of {
            of.tabs = Arc::new((0..11).cycle().take(200).collect());
        }
        let most = alone(&described) + 1000;
        let fewer = fitting_in(described, most);
        assert!(stays(&fewer)[10].as_ref().unwrap().0.len() < there.len());
    }

    #[test]
    fn a_stage_split_more_often_than_it_can_be_is_none() {
        let node = |mut node: Value, splits: usize, left: bool| {
            for _ in 0..splits {
                node = match left {
                    true => json!({ "split": "row", "first": node, "second": 1 }),
                    false => json!({ "split": "column", "first": 1, "second": node }),
                };
            }
            read(&shown_with("/desks/0/stage", node).to_string())
                .desks
                .remove(0)
                .tree
        };
        for left in [true, false] {
            let most = MAX_STAGE_TILES - 1;
            let tree = node(json!(0), most, left).expect("a stage");
            assert_eq!(tree.leaves().len(), MAX_STAGE_TILES);
            assert_eq!(node(json!(0), most + 1, left), None);
            assert_eq!(node(json!(0), 100, left), None);
        }
        // One tab in each of its corners, and a place that is no tab.
        let twice = json!({ "first": 0, "second": { "first": 0, "second": 3 } });
        let (a, b) = (BspNode::Leaf(0), BspNode::Leaf(0));
        let twice = node(twice, 0, true);
        assert_eq!(twice, Some(BspNode::split(SplitAxis::Row, 0.5, a, b)));
    }

    #[test]
    fn an_address_the_browser_does_not_open_is_left_out() {
        let read_of = |urls: &[&str], at: usize| {
            let pages: Vec<_> = urls.iter().map(|url| json!({ "address": url })).collect();
            let tab = json!({ "pages": pages, "at": at, "title": "Its name" });
            let said = json!({ "version": 1, "desks": [{ "tabs": [tab] }] });
            let read = read(&said.to_string()).desks.remove(0).tabs.pop()?;
            let Holds::Page { history, title, .. } = read.holds else {
                panic!("no page");
            };
            let urls = history.entries().iter().map(|e| e.address.url());
            Some((urls.collect::<Vec<_>>(), history.cursor()?, title.is_some()))
        };
        let long = format!("https://a.test/{}", "a".repeat(9000));
        for bad in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "http://bank.test/",
            "https://user:pw@bank.test/",
            "https://user@bank.test/",
            "data:text/html,x",
            "https://b\u{e4}nk.test/",
            "https://bank.test/a b",
            "https://bank.test/a\nb",
            "https://bank.test:99999/",
            "",
            "  ",
            &long,
        ] {
            assert_eq!(read_of(&[bad], 0), None, "{bad}");
            let (one, two) = ("https://a.test/1", "https://a.test/2");
            let both = vec![one.to_owned(), two.to_owned()];
            // The tab is at the nearest one before it, else at the first; that has another title.
            assert_eq!(
                read_of(&[one, bad, two], 1),
                Some((both.clone(), 0, false)),
                "{bad}"
            );
            assert_eq!(read_of(&[bad, one, two], 0), Some((both.clone(), 0, false)));
            assert_eq!(read_of(&[one, two, bad], 2), Some((both.clone(), 1, false)));
            // Where it is itself it is still there, whatever is before it.
            assert_eq!(
                read_of(&[one, bad, bad, two], 3),
                Some((both.clone(), 1, true))
            );
            assert_eq!(read_of(&[bad, one, two], 9), Some((both, 1, false)));
        }
    }

    /// Such as one with what a page asks for in it, after its host: each of the two is short enough alone.
    #[test]
    fn an_address_that_would_not_come_back_is_not_written() {
        let long = Address {
            origin: "https://a.test".to_owned(),
            path: format!("/{}", "a".repeat(8191)),
        };
        assert!(!comes_back(&long));
        let of = |pages: Vec<Address>, back: isize| {
            let mut history = History::new();
            pages.into_iter().for_each(|page| history.push(page));
            history.go(back);
            let now = history.cursor().map(|at| (at, at_block(0, 0)));
            desk([Holds::Page {
                history,
                now,
                title: Some("Its name".to_owned()),
            }])
        };
        let (one, two) = (address("https://a.test/1"), address("https://a.test/2"));
        for (pages, back, at) in [
            (vec![one.clone(), long.clone(), two.clone()], -1, 0),
            (vec![long.clone(), one.clone(), two.clone()], -2, 0),
            (vec![one.clone(), two.clone(), long.clone()], 0, 1),
        ] {
            let described = of(pages, back);
            let text = to_text(&described);
            assert!(!text.contains("aaa") && !text.contains("title"), "{text}");
            let urls = ["https://a.test/1", "https://a.test/2"].map(|url| (url, None));
            assert_eq!(read(&text), desk([page_tab(&urls, at)]));
            assert_eq!(lost(&described), 0);
            // Also where there is no room for more than one of them.
            let cut = fitting_in(described, 600);
            let one = page_tab(&urls[at..at + 1], 0);
            assert_eq!(read(&to_text(&cut)), desk([one]));
        }
        // With no other there is nothing to open again.
        let gone = of(vec![long], 0);
        assert_eq!((read(&to_text(&gone)).len(), lost(&gone)), (0, 1));
        assert!(fitting(gone).is_empty());
        let titled = of(vec![one], 0);
        assert!(to_text(&titled).contains("Its name"));
    }

    #[test]
    fn a_place_no_page_has_is_none() {
        let first = |pages: Value| {
            let page = first_with("/pages/0", pages)?;
            match page.holds {
                Holds::Page { history, .. } => Some(history.entries()[0].place()),
                _ => None,
            }
        };
        let of = |name: &str, value: Value| {
            let mut page = json!({ "address": "https://a.test/x", "block": 3, "offset": 7 });
            if name == "x" || name == "y" {
                page = json!({ "address": "https://a.test/x", "x": 3, "y": 7 });
            }
            page[name] = value;
            first(page).expect("a page")
        };
        let most = usize::try_from(FURTHEST).unwrap();
        assert_eq!(of("block", json!(FURTHEST)), Some(at_block(most, 7)));
        assert_eq!(of("offset", json!(FURTHEST)), Some(at_block(3, FURTHEST)));
        assert_eq!(of("x", json!(-FURTHEST_PX)), Some(at_px(-FURTHEST_PX, 7.0)));
        assert_eq!(of("y", json!(FURTHEST_PX)), Some(at_px(3.0, FURTHEST_PX)));
        for (name, value) in [
            ("block", json!(FURTHEST + 1)),
            ("block", json!(-1)),
            ("offset", json!(FURTHEST + 1)),
            ("offset", json!(i64::MAX)),
            ("offset", json!(u64::MAX)),
            ("offset", json!(-1)),
            ("x", json!(FURTHEST_PX + 1.0)),
            ("y", json!(-FURTHEST_PX - 1.0)),
            ("y", json!(f64::MAX)),
        ] {
            assert_eq!(of(name, value.clone()), None, "{name}: {value}");
        }
        // Nor is it written, wherever it comes from.
        for place in [
            at_block(usize::MAX, 0),
            at_block(0, i64::MAX),
            at_block(0, -1),
            at_px(f64::NAN, 0.0),
            at_px(0.0, f64::INFINITY),
            at_px(f64::NEG_INFINITY, 0.0),
        ] {
            let url = "https://a.test/x";
            let text = to_text(&desk([page_tab(&[(url, Some(place))], 0)]));
            assert_eq!(read(&text), desk([page_tab(&[(url, None)], 0)]), "{text}");
        }
        // What no screen shows of a place is not said.
        let thirds = at_px(100.0 / 3.0, -1e-9);
        let text = to_text(&desk([page_tab(&[("https://a.test/x", Some(thirds))], 0)]));
        assert!(text.contains("\"x\":33.328125,\"y\":-0.0"), "{text}");
    }

    #[test]
    fn a_page_can_be_at_the_furthest_place() {
        use rweb_flow::fenwick::Virtualizer;
        use rweb_view::list::{Landmark, RowHeights, UNITS};
        let most = usize::try_from(FURTHEST).unwrap();
        for block in [0, 1, 2, most] {
            let furthest = ScrollAnchor {
                block,
                offset: Lu(FURTHEST),
            };
            // Of a page that is as long itself.
            let mut page = Virtualizer::new([Lu(FURTHEST), Lu(FURTHEST)]);
            page.set_viewport_height(Lu::whole_px(600));
            page.set_anchor(furthest);
            assert!(page.scroll_offset() <= page.max_scroll());
            let mut scrolls = crate::scroll::Scrolls::new();
            scrolls.restore(furthest);
            assert_eq!(scrolls.offset(crate::scroll::AreaId::Page), Lu::ZERO);
        }
        // Below the longest list there is, of the highest rows.
        let limits = rweb_view::Limits::DEFAULT;
        let mut list = RowHeights::new();
        list.declare(
            limits.max_total_rows,
            i64::from(limits.max_row_height) * UNITS,
        );
        for row in [None, Some(0)] {
            let below = FURTHEST;
            assert!(list.place(Landmark { row, below }) >= 0);
            assert!(list.place_among(&[0], Landmark { row, below }) >= 0);
        }
    }

    #[test]
    fn a_title_is_one_short_line_that_turns_nothing_round() {
        let titled = |raw: &str| {
            let tab = first_with("/title", json!(raw)).unwrap();
            let Holds::Page { title, .. } = &tab.holds else {
                panic!("no page");
            };
            let title = title.clone();
            // It is written as it is read.
            let mut raw_one = desk([tab.holds]);
            if let Holds::Page { title, .. } = &mut raw_one.desks[0].tabs[0].holds {
                *title = Some(raw.to_owned());
            }
            let written = read(&to_text(&raw_one)).desks.remove(0).tabs.remove(0);
            let Holds::Page { title: again, .. } = written.holds else {
                panic!("no page");
            };
            assert_eq!(again, title, "{raw:?}");
            title
        };
        assert_eq!(titled("a\r\n\u{0}\tb").as_deref(), Some("a b"));
        assert_eq!(
            titled("a\u{202e}b\u{200b}\u{2066}c").as_deref(),
            Some("abc")
        );
        for nothing in ["", " ", "\u{0}\n", "\u{202e}", "\u{200d}"] {
            assert_eq!(titled(nothing), None, "{nothing:?}");
        }
        let long = titled(&"é\"\\".repeat(5000)).unwrap();
        assert!(long.starts_with("é\"\\") && long.len() <= crate::ai::MAX_TITLE_BYTES);
    }

    #[test]
    fn a_question_nobody_can_have_asked_is_none() {
        let asked = |question: String| {
            desk([Holds::Conversation {
                service: ProviderId::Local,
                question: Some(question),
            }])
        };
        let is_kept = |question: &str| {
            let asked = asked(question.to_owned());
            // Whoever wrote it: the browser does not.
            let said = json!({ "service": "local", "question": question });
            let said = json!({ "version": 1, "desks": [{ "tabs": [said] }] });
            let read = [read(&said.to_string()), read(&to_text(&asked))];
            assert_eq!(read[0], read[1]);
            assert_eq!(read[0].len(), 1);
            read[0] == asked
        };
        assert!(is_kept("Why?") && is_kept(" Two\n\nlines \u{202e}\u{0}"));
        assert!(is_kept(&"a".repeat(MAX_TURN_BYTES)));
        assert!(!is_kept(&"a".repeat(MAX_TURN_BYTES + 1)));
        assert!(!is_kept("") && !is_kept(" \n "));
    }

    /// The words of a question's passage, of the pages that went with it, of an answer and of a question after
    /// it are in none of the text; nor is the name of the key or of the model.
    #[test]
    fn nothing_is_in_it_but_what_is_kept() {
        struct Key;
        impl SecretLookup for Key {
            fn secret(&self, _name: &str) -> Option<Secret> {
                Some(Secret::new("sk-hidden-key"))
            }
        }
        let services = ProviderRegistry::default();
        let service = services.get(ProviderId::Claude).unwrap().ai().unwrap();
        let mut talk = AiConversation::new(service);
        let source = |of: &str| PromptSource {
            title: format!("hidden-title-{of}"),
            url: format!("https://hidden-{of}.test/"),
            text: format!("hidden-text-{of}"),
            ..PromptSource::default()
        };
        let mut ask = |prompt: AiPrompt, answer: &str| {
            let ask = talk.ask(prompt, &Key, &|_| false).unwrap();
            let generation = ask.generation();
            let text = answer.to_owned();
            assert!(talk.apply(AiEvent::Text { generation, text }));
            let ending = Ending::Whole;
            assert!(!talk.apply(AiEvent::Ended { generation, ending }));
        };
        let first = AiPrompt::new("What of these hats?").about(source("passage"));
        ask(first.with(vec![source("page")]), "hidden-answer");
        ask(AiPrompt::new("hidden-question"), "hidden-too");
        assert_eq!(talk.turns().len(), 4);
        let mut described = shown();
        described.desks[0].tabs[1].holds = Holds::Conversation {
            service: talk.provider(),
            question: talk.query().map(str::to_owned),
        };
        let text = to_text(&described);
        assert!(text.contains("What of these hats?"));
        for hidden in ["hidden", "sk-", "claude-", "ANTHROPIC", "api."] {
            assert!(!text.contains(hidden), "{hidden}: {text}");
        }
        // Whatever the desks are, it has no other fields, and says nothing in its own words but these.
        fn fields(said: &Value, of: &str, all: &mut std::collections::BTreeSet<String>) {
            match said {
                Value::Object(there) => {
                    for (name, said) in there {
                        all.insert(format!("{of}.{name}"));
                        fields(said, name, all);
                    }
                }
                Value::Array(there) => there.iter().for_each(|said| fields(said, of, all)),
                _ => {}
            }
        }
        let mut all = std::collections::BTreeSet::new();
        for seed in 1..200 {
            let said = serde_json::from_str(&to_text(&Any(seed).described())).unwrap();
            fields(&said, "", &mut all);
        }
        let stage =
            |of: &str| ["first", "ratio", "second", "split"].map(|name| format!("{of}.{name}"));
        let mut expected: std::collections::BTreeSet<String> = [
            ".closed",
            ".desks",
            ".front",
            ".version",
            "closed.locked",
            "desks.active",
            "desks.stage",
            "desks.tabs",
            "pages.address",
            "pages.block",
            "pages.led_from",
            "pages.offset",
            "pages.search",
            "pages.text_of",
            "pages.text_size",
            "pages.x",
            "pages.y",
            "tabs.at",
            "tabs.leaves_out",
            "tabs.text_of",
            "tabs.text_size",
            "tabs.locked",
            "tabs.pages",
            "tabs.question",
            "tabs.service",
            "tabs.title",
        ]
        .map(str::to_owned)
        .into();
        expected.extend(["stage", "first", "second"].iter().flat_map(|of| stage(of)));
        assert_eq!(all, expected);
    }

    // --- Room --------------------------------------------------------------------------------------------

    /// The pages of each tab that stay, by the numbers in their paths; `None` for what has none.
    fn stays(described: &Described<Holds>) -> Vec<Option<(Vec<usize>, usize)>> {
        let tabs = described.tabs().map(|tab| match &tab.holds {
            Holds::Page { history, .. } => {
                let number = |e: &Entry| e.address.path.rsplit('/').next()?.parse().ok();
                let pages = history.entries().iter().map(|e| number(e).unwrap());
                Some((pages.collect(), history.cursor().unwrap()))
            }
            _ => None,
        });
        tabs.collect()
    }

    /// A tab with `n` pages of about `bytes` each, at the one at `cursor`.
    fn long(n: usize, bytes: usize, cursor: usize) -> Holds {
        let url = |n| format!("https://a.test/{}/{n}", "\"".repeat(bytes / 2));
        let pages = (0..n).map(|n| (address(&url(n)), Some(at_block(n, FURTHEST))));
        Holds::Page {
            history: History::earlier(pages, cursor),
            now: Some((cursor, at_block(0, 0))),
            title: Some("\"".repeat(5000)),
        }
    }

    /// How many tabs hold something.
    fn held(described: &Described<Holds>) -> usize {
        let of = |tab: &&DescribedTab<Holds>| match &tab.holds {
            Holds::Nothing => false,
            Holds::Page { .. } => true,
            Holds::Conversation { question, .. } => question.is_some(),
        };
        described.tabs().filter(of).count()
    }

    #[test]
    fn whatever_the_desks_are_the_text_has_no_more_bytes_than_there_is_room_for() {
        let (mut cut, mut left_out) = (0, 0);
        for seed in 1..=300 {
            let described = Any(seed).described();
            let all = to_text(&described).len();
            let frame = FRAME_BYTES * (1 + 5 * described.desks.len());
            for part in 1..=8 {
                let most = frame + all * part / 6;
                let fit = fitting_in(described.clone(), most);
                let text = to_text(&fit);
                assert!(text.len() <= most, "{seed}: {} of {most}", text.len());
                // Of what is left out that is counted which held something.
                assert_eq!(held(&described) - held(&fit), lost_in(&described, most));
                assert_eq!(read(&text), left(fit.clone()));
                left_out += described.len() - fit.len();
                cut += usize::from(fit.len() == described.len() && text.len() < all);
            }
        }
        assert!(cut > 100 && left_out > 1000, "{cut} {left_out}");
    }

    #[test]
    fn the_most_a_part_can_have_is_counted() {
        let most = usize::try_from(FURTHEST).unwrap();
        let offset = Lu(FURTHEST);
        let furthest = ScrollAnchor {
            block: most,
            offset,
        };
        let largest = TextSize::all().next_back().unwrap();
        for place in [
            at_block(most, FURTHEST),
            Place::Document(furthest, largest),
            at_px(-FURTHEST_PX + 0.015625, -FURTHEST_PX + 0.015625),
            at_px(-0.015625, -0.0),
        ] {
            let history = History::earlier([(address("https://a.test/\"\"/é"), Some(place))], 0);
            let entry = &history.entries()[0];
            let (address, place) = entry.kept(None);
            for others in [vec![], vec![0], vec![9, 10, 99, 100, 999, usize::MAX]] {
                let mut says = page_says(address, place, OfSearch::LedOn);
                let mut tab = tab_with(page_tab(&[("https://a.test/", None)], 0));
                tab.text_of = vec![of(0, others.clone()), led_from(0, others.clone())];
                say_text_of(&mut says, &tab, 0);
                let says = Value::from(says).to_string();
                let bytes = page_bytes(entry) + bytes_of_numbers(tab.has_text_of(0));
                assert!(says.len() + 1 < bytes, "{says}");
            }
        }
        let (a, b) = (BspNode::Leaf(TabKey::MAX), BspNode::Leaf(TabKey::MAX));
        let (axis, ratio) = (SplitAxis::Col, 0.18);
        let split = stage_says(&BspNode::split(axis, ratio, a, b)).to_string();
        assert!(split.len() + 1 < 2 * FRAME_BYTES, "{split}");
        for text in [
            "",
            "\"",
            "\\",
            "/",
            "\n",
            "\u{0}",
            "\u{1f}",
            "\u{7f}é\u{2028}😀",
        ] {
            assert!(json!(text).to_string().len() <= bytes_of(text), "{text:?}");
        }
        let mut described = desk([Holds::Conversation {
            service: ProviderId::ChatGpt,
            question: Some("\u{1}".repeat(900)),
        }]);
        let tab = &mut described.desks[0].tabs[0];
        // A few others, and so many that what stands around them does not matter.
        let few = vec![0, 9, 10, 99, 100, 999, usize::MAX];
        let page = page_tab(&[("https://a.test/", None)], 0);
        let both = [tab.holds.clone(), page];
        for others in [few, (0..5000).collect()] {
            for holds in &both {
                tab.holds = holds.clone();
                (tab.locked, tab.text_size) = (true, largest);
                tab.leaves_out = others.clone().into();
                tab.text_of = vec![of(0, others.iter().copied())];
                let (_, bytes) = alone(tab).unwrap();
                assert!(tab_says(tab).to_string().len() + 1 < bytes);
            }
        }
        (described.front, described.desks[0].active) = (usize::MAX, Some(usize::MAX));
        described.desks[0].tabs.clear();
        assert!(to_text(&described).len() < 2 * FRAME_BYTES);
    }

    #[test]
    fn a_window_with_many_tabs_keeps_all_of_them_and_where_they_were() {
        let tabs = (0..200).map(|n| long(30, 60, n % 30));
        let described = desk(tabs);
        assert_eq!(lost(&described), 0);
        assert_eq!(fitting(described.clone()), described);
    }

    #[test]
    fn far_more_than_there_is_room_for_is_cut_to_it() {
        // Of long histories each tab keeps what is around the page it is at.
        let described = desk((0..MAX_DESCRIBED).map(|n| long(MAX_ENTRIES, 200, n % MAX_ENTRIES)));
        assert!(to_text(&described).len() > 4 * MOST_BYTES);
        assert_eq!(lost(&described), 0);
        let fit = fitting(described);
        let text = to_text(&fit);
        assert!(text.len() <= MOST_BYTES && text.len() > MOST_BYTES / 2);
        assert_eq!(read(&text), left(fit.clone()));
        for (n, stays) in stays(&fit).into_iter().enumerate() {
            let ((pages, at), cursor) = (stays.unwrap(), n % MAX_ENTRIES);
            assert_eq!(pages[at], cursor);
            assert!(pages.windows(2).all(|two| two[0] + 1 == two[1]));
            let forward = pages.len() - 1 - at;
            assert!(at > 3 || at == cursor, "{n}: {at}");
            assert!(forward > 3 || cursor + forward == MAX_ENTRIES - 1, "{n}");
        }
        // Of long questions as many as there is room for.
        let question = |_| Holds::Conversation {
            service: ProviderId::Gemini,
            question: Some("a".repeat(MAX_TURN_BYTES)),
        };
        let described = desk((0..100).map(question));
        let fit = fitting(described.clone());
        assert_eq!((fit.len(), lost(&described)), (15, 85));
        let text = to_text(&fit);
        assert!(text.len() <= MOST_BYTES);
        assert_eq!(read(&text), fit);
    }

    #[test]
    fn the_squares_in_front_stay_first_and_then_each_tab_in_its_turn() {
        // Three desks with three tabs each, of which the last two are squares.
        let of_desk = |_| DescribedDesk {
            tabs: (0..3).map(|_| tab_with(long(9, 100, 4))).collect(),
            tree: Some(BspNode::split(
                SplitAxis::Row,
                0.5,
                BspNode::Leaf(2),
                BspNode::Leaf(1),
            )),
            active: Some(1),
        };
        let mut described = Described {
            desks: (0..3).map(of_desk).collect(),
            front: 1,
            closed: Vec::new(),
        };
        for (n, tab) in described
            .desks
            .iter_mut()
            .flat_map(|d| &mut d.tabs)
            .enumerate()
        {
            tab.locked = matches!(n, 4 | 5);
        }
        assert_eq!(in_order(&described), [4, 5, 0, 1, 2, 3, 6, 7, 8]);
        let (_, one) = alone(&described.desks[0].tabs[0]).unwrap();
        let more = match &described.desks[0].tabs[0].holds {
            Holds::Page { history, .. } => page_bytes(&history.entries()[0]),
            _ => 0,
        };
        let frame = FRAME_BYTES * (1 + 3 * 3) + CLOSED_BYTES * described.len();
        // Room for three: the squares, and the first tab of all.
        let fit = fitting_in(described.clone(), frame + 3 * one + more - 1);
        assert_eq!(
            fit.desks.iter().map(|d| d.tabs.len()).collect::<Vec<_>>(),
            [1, 2, 0]
        );
        assert_eq!(lost_in(&described, frame + 3 * one), 6);
        assert!(fit.desks[1].tabs.iter().all(|tab| tab.locked));
        let alone = Some((vec![4], 0));
        assert_eq!(stays(&fit), vec![alone.clone(); 3]);
        // The desks are still there, and what is left of a stage has its room.
        assert_eq!((fit.front, fit.desks[1].active), (1, Some(0)));
        assert_eq!(fit.desks[1].tree.as_ref().unwrap().leaves(), [1, 0]);
        assert_eq!((fit.desks[0].active, &fit.desks[0].tree), (None, &None));
        // Room for all, and for a step back of four and one forward of three.
        let fit = fitting_in(described.clone(), frame + 9 * one + 7 * more);
        let mut expected = vec![alone; 9];
        for n in [4, 5, 0] {
            expected[n] = Some((vec![3, 4, 5], 1));
        }
        expected[1] = Some((vec![3, 4], 1));
        assert_eq!(stays(&fit), expected);
        // A small one after a large one still has its place.
        let tabs = [long(1, 100, 0), long(1, 5000, 0), long(1, 100, 0)];
        let described = desk(tabs);
        assert_eq!(lost_in(&described, 3000), 1);
        assert_eq!(fitting_in(described, 3000).len(), 2);
    }
}
