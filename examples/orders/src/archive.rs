//! The archive: more orders than a page could hold, as a long list whose rows are drawn as the
//! user scrolls to them, and each order as a page of its own. The orders are generated from
//! their numbers, so nothing is loaded for them.

use crate::models::money;
use rweb::prelude::*;

/// How many orders the archive has.
pub const ARCHIVED: u32 = 12_000;

/// About how high a row of the list is, in pixels.
pub const ROW_HEIGHT: u32 = 42;

/// How many rows the list holds before the browser said which it needs.
pub const FIRST_ROWS: u32 = 50;

/// How many orders one of the pages that list them all has.
pub const PER_PAGE: u32 = 200;

/// An order of the archive.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Archived {
    /// Its number.
    pub number: u32,
    /// Who ordered.
    pub customer: String,
    /// What it cost, in cents.
    pub total_cents: u64,
    /// Whether some of it came back.
    pub returned: bool,
}

impl Archived {
    /// Order `number`.
    pub fn new(number: u32) -> Self {
        const FIRST: [&str; 8] = [
            "Ada", "Bruno", "Chen", "Dora", "Emil", "Fatima", "Goran", "Hana",
        ];
        const LAST: [&str; 7] = ["Lovelace", "Costa", "Wei", "Maar", "Post", "Haddad", "Kos"];
        let pick = |of: &[&str], by: u32| of[(number / by) as usize % of.len()].to_owned();
        Self {
            number,
            customer: format!("{} {}", pick(&FIRST, 1), pick(&LAST, 3)),
            total_cents: 500 + u64::from(number) * 7_919 % 90_000,
            returned: number.is_multiple_of(9),
        }
    }

    /// The order at `row` of the archive, counted from 0: the newest is first.
    pub fn at(row: u32) -> Self {
        Self::new(ARCHIVED - row)
    }
}

/// Every order of the archive, newest first. Its list holds only the rows the browser says it
/// needs, which are drawn from their numbers; with no script, or a browser that does not know
/// long lists, it holds the first ones and leads to the pages that list them all.
#[page("/archive")]
pub fn archive(window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state("rows", cx, |_, _| ViewportEvent::start(FIRST_ROWS));
    let rows = state.read(cx).rows(ARCHIVED);
    let needed = state.clone();
    v_flex()
        .id("archive")
        .gap_2()
        .child(heading(1).id("title").child("The archive"))
        .child(paragraph().child(format!("{ARCHIVED} orders, the newest first.")))
        .child(
            list(ARCHIVED, ROW_HEIGHT)
                .id("orders")
                .aria_label("Archived orders")
                .more("/archive/pages/1", "Read them page by page.")
                .on_viewport(move |e, _, cx| {
                    let e = *e;
                    needed.update(cx, |rows, cx| {
                        *rows = e;
                        cx.notify();
                    });
                })
                .children(rows.map(archive_row)),
        )
        .child(
            paragraph()
                .id("end")
                .child("Older orders are on paper. ")
                .child(link("/orders", "The open orders").id("open"))
                .child(" are kept elsewhere."),
        )
}

/// Row `index` of the archive's list: a link to the order, and what became of it.
fn archive_row(index: u32) -> Div {
    let order = Archived::at(index);
    let number = order.number;
    let line = row(index).id(format!("row-{number}")).p_2().child(
        paragraph()
            .child(
                link(format!("/archive/{number}"), format!("Order #{number}"))
                    .id(format!("order-{number}")),
            )
            .child(format!(
                " by {}, {}",
                order.customer,
                money(order.total_cents)
            )),
    );
    if order.returned {
        line.child(paragraph().child("Returned in part, and paid back."))
    } else {
        line
    }
}

/// Loads one order of the archive.
#[cfg(feature = "ssr")]
async fn load_archived(number: u32) -> Result<Archived, RpcError> {
    if !(1..=ARCHIVED).contains(&number) {
        return Err(RpcError::Server {
            status: 404,
            message: format!("there is no order {number} in the archive"),
        });
    }
    Ok(Archived::new(number))
}

/// One order of the archive.
#[page("/archive/{number}", loader = load_archived)]
pub fn archived_order(order: &Archived) -> Document {
    let title = format!("Archived order #{}", order.number);
    let mut doc = Document::new()
        .title(title.clone())
        .block(DocBlock::heading(1, title))
        .block(DocBlock::text(format!(
            "{} paid {}.",
            order.customer,
            money(order.total_cents)
        )));
    if order.returned {
        doc = doc.block(DocBlock::text("Some of it was returned."));
    }
    doc.block(DocBlock::paragraph([InlineSpan::link(
        "/archive",
        "The archive",
    )]))
}

/// One page of the orders, for a reader that takes them page by page.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ArchivePage {
    /// Which page, counted from 1.
    pub page: u32,
    /// Its orders.
    pub orders: Vec<Archived>,
}

/// Loads page `page` of the archive.
#[cfg(feature = "ssr")]
async fn load_archive_page(page: u32) -> Result<ArchivePage, RpcError> {
    let first = page.checked_sub(1).and_then(|p| p.checked_mul(PER_PAGE));
    let Some(first) = first.filter(|f| *f < ARCHIVED) else {
        return Err(RpcError::Server {
            status: 404,
            message: format!("the archive has no page {page}"),
        });
    };
    Ok(ArchivePage {
        page,
        orders: (first..(first + PER_PAGE).min(ARCHIVED))
            .map(Archived::at)
            .collect(),
    })
}

/// A page of the archive as a document.
#[page("/archive/pages/{page}", loader = load_archive_page)]
pub fn archive_page(part: &ArchivePage) -> Document {
    let pages = ARCHIVED.div_ceil(PER_PAGE);
    let title = format!("The archive, page {} of {pages}", part.page);
    let mut doc = Document::new()
        .title(title.clone())
        .block(DocBlock::heading(1, title));
    for order in &part.orders {
        doc = doc.block(DocBlock::paragraph([
            InlineSpan::link(
                format!("/archive/{}", order.number),
                format!("Order #{}", order.number),
            ),
            InlineSpan::text(format!(
                " by {}, {}",
                order.customer,
                money(order.total_cents)
            )),
        ]));
    }
    if part.page < pages {
        doc = doc.block(DocBlock::paragraph([InlineSpan::link(
            format!("/archive/pages/{}", part.page + 1),
            "The next page",
        )]));
    }
    doc
}
