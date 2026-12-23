//! The order pages and their server functions.

use std::time::Duration;

#[cfg(feature = "ssr")]
use crate::db;
use crate::models::{
    Delivery, DeliveryAnswer, Order, OrderList, OrderStatus, Parcel, Step, WINDOWS, money,
};
use rweb::prelude::*;
use rweb::timer::{self, Every};

/// The key receipts are signed with. Only the server functions' bodies reach it, so it never
/// reaches a client.
#[cfg_attr(not(feature = "ssr"), allow(dead_code))]
const RECEIPT_KEY: &str = "rk_live_7Hq2M9vXc4";

/// A receipt's signature. Server-only, like the key: only a server function's body calls it.
#[cfg_attr(not(feature = "ssr"), allow(dead_code))]
fn receipt_signature(order: &Order) -> String {
    format!("{}:{}:{RECEIPT_KEY}", order.id, order.total_cents())
}

/// Loads one order. Idempotent: a client may repeat it after an update.
#[server(idempotent)]
pub async fn load_order(id: u64) -> Result<Order, RpcError> {
    db::find(id).ok_or_else(|| RpcError::Server {
        status: 404,
        message: format!("there is no order {id}"),
    })
}

/// Cancels an open order and returns it. Not idempotent: it changes the order.
#[server]
pub async fn cancel_order(id: u64) -> Result<Order, RpcError> {
    let order = db::cancel(id).map_err(|message| RpcError::Server {
        status: 409,
        message,
    })?;
    db::record_receipt(id, receipt_signature(&order));
    Ok(order)
}

/// Checks an order's delivery details and keeps them if nothing is wrong. What is wrong is
/// the answer, for the form to show: the server decides, whatever the client checked.
#[server]
pub async fn save_delivery(id: u64, delivery: Delivery) -> Result<DeliveryAnswer, RpcError> {
    let problems = delivery.problems();
    if !problems.is_empty() {
        return Ok(DeliveryAnswer::Problems(problems));
    }
    db::save_delivery(id, delivery)
        .await
        .map(DeliveryAnswer::Saved)
        .map_err(|message| RpcError::Server {
            status: 409,
            message,
        })
}

/// The list page's loader: it runs on the server only.
#[cfg(feature = "ssr")]
async fn list_orders() -> Result<OrderList, RpcError> {
    Ok(OrderList {
        orders: db::summaries(),
    })
}

/// Every order.
#[page("/orders", loader = list_orders)]
pub fn order_list(list: &OrderList) -> Document {
    let mut table = TableBlock::new(["Order", "Customer", "Total", "Status"]).align([
        Alignment::Left,
        Alignment::Left,
        Alignment::Right,
        Alignment::Left,
    ]);
    for order in &list.orders {
        let status = if order.open { "open" } else { "closed" };
        table = table.row([
            format!("#{}", order.id),
            order.customer.clone(),
            money(order.total_cents),
            status.to_string(),
        ]);
    }
    Document::new()
        .title("Orders")
        .block(DocBlock::heading(1, "Orders"))
        .block(DocBlock::text(format!("{} orders.", list.orders.len())))
        .block(table.into())
}

/// One order.
#[page("/orders/{id}", loader = load_order)]
pub fn order_detail(order: &Order) -> Document {
    let status = match &order.status {
        OrderStatus::Open => "Open".to_string(),
        OrderStatus::Shipped { tracking } => format!("Shipped, tracking {tracking}"),
        OrderStatus::Cancelled => "Cancelled".to_string(),
    };
    let mut lines = TableBlock::new(["Item", "Quantity", "Price"]).align([
        Alignment::Left,
        Alignment::Right,
        Alignment::Right,
    ]);
    for line in &order.lines {
        lines = lines.row([
            line.sku.clone(),
            format!("{}", line.quantity),
            money(line.unit_cents),
        ]);
    }
    Document::new()
        .title(format!("Order #{}", order.id))
        .block(DocBlock::heading(1, format!("Order #{}", order.id)))
        .block(DocBlock::paragraph([
            InlineSpan::text(format!("{} ordered this. ", order.customer)),
            InlineSpan::strong(status),
        ]))
        .block(lines.into())
        .block(DocBlock::text(format!(
            "Total: {}",
            money(order.total_cents())
        )))
        .block(DocBlock::paragraph([InlineSpan::link(
            "/orders",
            "All orders",
        )]))
}

/// What the actions page keeps between renders.
pub struct ActionsState {
    /// The last outcome, as shown.
    pub text: String,
    /// Whether a cancel is in flight: a second click waits for it.
    pub busy: bool,
    /// The order as last loaded.
    pub last: Option<Order>,
}

/// One order's actions: refresh it, or cancel it. Interactive, so it runs in the client.
#[page("/orders/{id}/actions")]
pub fn order_actions(id: u64, window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state("actions", cx, |_, _| ActionsState {
        text: format!("Order #{id}"),
        busy: false,
        last: None,
    });
    let shown = state.read(cx);
    let refresh = state.clone();
    let cancel = state.clone();
    v_flex()
        .id("actions")
        .gap_2()
        .child(div().id("status").child(shown.text.clone()))
        .child(
            div()
                .id("refresh")
                .aria_label("Refresh the order")
                .child("Refresh")
                .on_click(move |_, _, cx| {
                    let state = refresh.clone();
                    cx.spawn(async move |cx| {
                        let loaded = load_order(id).await;
                        state.update(cx, |s, cx| {
                            match loaded {
                                Ok(order) => {
                                    s.text = format!(
                                        "{}: {} for {}",
                                        order.customer,
                                        order.lines.len(),
                                        money(order.total_cents())
                                    );
                                    s.last = Some(order);
                                }
                                Err(e) => s.text = format!("Could not load: {e:?}"),
                            }
                            cx.notify();
                        });
                    })
                    .detach();
                }),
        )
        .child(
            div()
                .id("cancel")
                .aria_label("Cancel the order")
                .child("Cancel")
                .on_click(move |_, _, cx| {
                    let state = cancel.clone();
                    if state.read(cx).busy {
                        return;
                    }
                    state.update(cx, |s, cx| {
                        s.busy = true;
                        cx.notify();
                    });
                    cx.spawn(async move |cx| {
                        let text = match cancel_order(id).await {
                            Ok(order) => match order.status {
                                OrderStatus::Cancelled => format!("Order #{} cancelled", order.id),
                                _ => format!("Order #{} not cancelled", order.id),
                            },
                            Err(e) => format!("Could not cancel: {e:?}"),
                        };
                        state.update(cx, |s, cx| {
                            s.text = text;
                            s.busy = false;
                            cx.notify();
                        });
                    })
                    .detach();
                }),
        )
}

/// What the delivery form keeps between renders: what the user entered as the page last heard
/// it, and where the last save is.
pub struct DeliveryState {
    /// The recipient, as last reported (when the user leaves the field).
    pub recipient: String,
    /// The note, as last submitted.
    pub note: String,
    /// Whether to gift-wrap.
    pub gift: bool,
    /// The delivery window chosen.
    pub window: Option<String>,
    /// Where the last save is.
    pub save: Save,
}

/// Where a save of the delivery form is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Save {
    /// Nothing submitted yet.
    Idle,
    /// Submitted: the button is busy until the server answers.
    Pending,
    /// The server kept it.
    Saved,
    /// The server named what is wrong.
    Problems(Vec<String>),
    /// The call failed.
    Failed(String),
}

/// One order's delivery details: a form whose save runs on the server, which also checks it.
/// Interactive, so it runs in the client.
#[page("/orders/{id}/delivery")]
pub fn delivery_form(id: u64, window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state("delivery", cx, |_, _| DeliveryState {
        recipient: String::new(),
        note: String::new(),
        gift: false,
        window: None,
        save: Save::Idle,
    });
    let shown = state.read(cx);
    let (on_recipient, on_gift, on_window, on_submit) =
        (state.clone(), state.clone(), state.clone(), state.clone());
    let pending = shown.save == Save::Pending;
    let outcome = match &shown.save {
        Save::Idle => String::new(),
        Save::Pending => "Saving…".to_owned(),
        Save::Saved => "Saved.".to_owned(),
        Save::Problems(p) => p.join(" "),
        Save::Failed(e) => format!("Could not save: {e}"),
    };
    let mut windows = radio_group(shown.window.as_deref())
        .id("window")
        .name("window")
        .on_change(move |e, _, cx| {
            if let ChangeEvent::Chosen(w) = e {
                let w = w.clone();
                on_window.update(cx, |s, cx| {
                    s.window = w;
                    cx.notify();
                });
            }
        });
    for (value, label) in WINDOWS {
        windows = windows.option(value, label);
    }
    form()
        .id("delivery")
        .gap_2()
        .on_submit(move |e, _, cx| {
            let state = on_submit.clone();
            if state.read(cx).save == Save::Pending {
                return;
            }
            let delivery = Delivery {
                recipient: e.text("recipient").unwrap_or_default().to_owned(),
                note: e.text("note").unwrap_or_default().to_owned(),
                gift: e.checked("gift").unwrap_or(false),
                window: e.chosen("window").unwrap_or_default().to_owned(),
            };
            state.update(cx, |s, cx| {
                s.recipient = delivery.recipient.clone();
                s.note = delivery.note.clone();
                s.gift = delivery.gift;
                s.window = Some(delivery.window.clone()).filter(|w| !w.is_empty());
                s.save = Save::Pending;
                cx.notify();
            });
            cx.spawn(async move |cx| {
                let save = match save_delivery(id, delivery).await {
                    Ok(DeliveryAnswer::Saved(_)) => Save::Saved,
                    Ok(DeliveryAnswer::Problems(p)) => Save::Problems(p),
                    Err(e) => Save::Failed(format!("{e:?}")),
                };
                state.update(cx, |s, cx| {
                    s.save = save;
                    cx.notify();
                });
            })
            .detach();
        })
        .child(div().id("title").child(format!("Delivery of order #{id}")))
        .child(
            text_input(shown.recipient.clone())
                .id("recipient")
                .name("recipient")
                .aria_label("Recipient")
                .placeholder("Who receives it")
                .required()
                .max_length(80)
                .report(Report::Done)
                .on_input(move |e, _, cx| {
                    let value = e.value.clone();
                    on_recipient.update(cx, |s, cx| {
                        s.recipient = value;
                        cx.notify();
                    });
                }),
        )
        .child(
            text_area(shown.note.clone())
                .id("note")
                .name("note")
                .aria_label("Note for the courier")
                .placeholder("A note for the courier"),
        )
        .child(
            checkbox(shown.gift)
                .id("gift")
                .name("gift")
                .on_change(move |e, _, cx| {
                    if let ChangeEvent::Checked(c) = e {
                        let c = *c;
                        on_gift.update(cx, |s, cx| {
                            s.gift = c;
                            cx.notify();
                        });
                    }
                })
                .child("Gift wrap"),
        )
        .child(windows)
        .child(
            button()
                .id("save")
                .submit()
                .pending(pending)
                .child(if pending { "Saving" } else { "Save" }),
        )
        .child(div().id("outcome").child(outcome))
}

/// The picture of a parcel: where the server has it, and its width and height.
pub const PARCEL: (&str, u32, u32) = ("/images/parcel.png", 240, 150);

/// What the page about an order keeps between renders.
pub struct AboutState {
    /// How often the note was opened.
    pub opened: u32,
    /// Whether the packing details show.
    pub details: bool,
}

/// One order in words: text with links, a picture, and a card that leads to its delivery
/// details, beside a control and a box with a click handler. The links are the browser's to
/// follow: no code here runs for them, and they work in the page's HTML with no code at all.
#[page("/orders/{id}/about")]
pub fn order_about(id: u64, window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state("about", cx, |_, _| AboutState {
        opened: 0,
        details: false,
    });
    let shown = state.read(cx);
    let (note, toggle) = (state.clone(), state.clone());
    let (picture, width, height) = PARCEL;
    let mut page = v_flex()
        .id("about")
        .gap_2()
        .child(heading(1).id("title").child(format!("Order #{id}")))
        .child(
            paragraph()
                .id("words")
                .child("This order was packed by hand and is on its way to the river depot. ")
                .child(strong("Keep the box"))
                .child(": a return is ")
                .child(emphasis("free of charge"))
                .child(" while the label, ")
                .child(code(format!("RW-{id:04}")))
                .child(", can be read. The ")
                .child(link("/handbook", "handbook on packing and returns").id("handbook"))
                .child(" says how, and ")
                .child(link("https://carrier.example/", "the carrier").id("carrier"))
                .child(" where it is now."),
        )
        .child(
            image(
                picture,
                width,
                height,
                "A cardboard parcel, taped along its middle",
            )
            .id("picture"),
        )
        .child(
            div()
                .id("note")
                .aria_label("Open the note")
                .on_click(move |_, _, cx| {
                    note.update(cx, |s, cx| {
                        s.opened += 1;
                        cx.notify();
                    });
                })
                .child(
                    paragraph()
                        .child("A note is inside. See also ")
                        .child(link(format!("/orders/{id}"), "the order").id("order"))
                        .child("."),
                ),
        )
        .child(
            paragraph()
                .id("opened")
                .child(format!("Opened {} times.", shown.opened)),
        )
        .child(
            checkbox(shown.details)
                .id("details")
                .on_change(move |e, _, cx| {
                    if let ChangeEvent::Checked(c) = e {
                        let c = *c;
                        toggle.update(cx, |s, cx| {
                            s.details = c;
                            cx.notify();
                        });
                    }
                })
                .child("Show how it was packed"),
        );
    if shown.details {
        page = page
            .child(heading(2).id("packing").child("How it was packed"))
            .child(
                paragraph()
                    .child("In ")
                    .child(strong("one"))
                    .child(" box, with paper."),
            );
    }
    page.child(
        link_box(format!("/orders/{id}/delivery"))
            .id("card")
            .p_2()
            .border_1()
            .rounded_md()
            .child(heading(2).child("Delivery"))
            .child(paragraph().child("Say who receives it, and when.")),
    )
}

/// What is in every order of this example.
pub const ITEMS: [&str; 5] = [
    "Blue cup",
    "Blue plate",
    "Green bowl",
    "Red cup",
    "White jug",
];

/// How long the user must not have typed before the page looks for an item.
pub const QUIET: Duration = Duration::from_millis(300);

/// What the page of an order's items keeps between renders.
pub struct ItemsState {
    /// What the user looks for.
    pub wanted: String,
    /// How often the page looked.
    pub looked: u32,
    /// How many items are packed.
    pub packed: usize,
}

/// An order's items, to find and pack. Most of what makes it feel quick is declared here and
/// carried out by the browser, with no call of this code and no request: how a button looks under
/// the pointer, pressed, focused and disabled; the words on returns that a button shows and hides;
/// the wait until the user paused before the page looks for what they typed; and the keys that
/// press the buttons.
#[page("/orders/{id}/items")]
pub fn order_items(id: u64, window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state("items", cx, |_, _| ItemsState {
        wanted: String::new(),
        looked: 0,
        packed: 0,
    });
    let shown = state.read(cx);
    let wanted = shown.wanted.to_lowercase();
    let found = ITEMS.iter().filter(|i| i.to_lowercase().contains(&wanted));
    let look = state.clone();
    let pack = |id: &str, label: &str, key: &str, up_to: fn(usize) -> usize| {
        let state = state.clone();
        button()
            .id(id)
            .p_2()
            .border_1()
            .rounded_md()
            .disabled(shown.packed == ITEMS.len())
            .shortcut(key)
            .hover(|s| s.bg(rgb(0xe8f0fe)).border_color(rgb(0x1a73e8)))
            .focus(|s| s.border_color(rgb(0x1a73e8)))
            .pressed(|s| s.bg(rgb(0xc6dafc)))
            .when_disabled(|s| s.opacity(50))
            .on_click(move |_, _, cx| {
                state.update(cx, |s, cx| {
                    s.packed = up_to(s.packed).min(ITEMS.len());
                    cx.notify();
                });
            })
            .child(label)
    };
    v_flex()
        .id("items")
        .gap_2()
        .child(
            heading(1)
                .id("title")
                .child(format!("Items of order #{id}")),
        )
        .child(
            text_input(shown.wanted.clone())
                .id("find")
                .aria_label("Find an item")
                .placeholder("Find an item")
                .max_length(40)
                .report(Report::Edit)
                .quiet_time(QUIET)
                .on_input(move |e, _, cx| {
                    let value = e.value.clone();
                    look.update(cx, |s, cx| {
                        s.wanted = value;
                        s.looked += 1;
                        cx.notify();
                    });
                }),
        )
        .child(
            div()
                .id("looked")
                .child(format!("Looked {} times.", shown.looked)),
        )
        .child(
            v_flex()
                .id("found")
                .children(found.map(|item| div().child(*item))),
        )
        .child(
            div()
                .id("packed")
                .child(format!("Packed {} of {}.", shown.packed, ITEMS.len())),
        )
        .child(
            h_flex()
                .gap_2()
                .child(pack("pack", "Pack one (P)", "p", |n| n + 1))
                .child(pack(
                    "pack-all",
                    "Pack them all (Ctrl or Cmd and Enter)",
                    "secondary-enter",
                    |_| ITEMS.len(),
                )),
        )
        .child(
            disclosure("returns", false)
                .id("more")
                .child("How a return works"),
        )
        .child(
            div()
                .id("returns")
                .child(paragraph().child("Keep the box. A return is free of charge.")),
        )
}

/// What an order's parcel page keeps between renders.
pub struct ParcelState {
    /// How far the parcel is, as the page last heard.
    pub step: Step,
    /// Whether the page's one task waits for the parcel to move, or did until it was delivered.
    pub follows: bool,
}

/// The parcel page's loader: it runs on the server only.
#[cfg(feature = "ssr")]
async fn load_parcel(id: u64) -> Result<Parcel, RpcError> {
    let step = db::parcel(id).ok_or_else(|| no_order(id))?;
    Ok(Parcel { id, step })
}

#[cfg(feature = "ssr")]
fn no_order(id: u64) -> RpcError {
    RpcError::Server {
        status: 404,
        message: format!("there is no order {id}"),
    }
}

/// How far an order's parcel is once it is no longer at `seen`. The app does not list it among the
/// functions it serves: only a page that runs on the server calls it, and nobody can leave calls
/// here that wait for good.
#[server]
async fn parcel_after(id: u64, seen: Step) -> Result<Step, RpcError> {
    let step = rweb::watch(db::parcel_after(id, seen)).await;
    step.ok_or_else(|| no_order(id))
}

/// Moves an order's parcel one step on. Not listed either.
#[server]
async fn move_parcel(id: u64) -> Result<Step, RpcError> {
    db::move_parcel(id).ok_or_else(|| no_order(id))
}

/// Where an order's parcel is, for as long as somebody looks: when it moves on, whoever moves it,
/// every page that shows it changes by itself. It runs on the server, which is where the parcel
/// is. Its button stands in for the people who pack and carry.
#[page("/orders/{id}/parcel", loader = load_parcel, runs = server)]
pub fn order_parcel(parcel: &Parcel, window: &mut Window, cx: &mut App) -> Div {
    let Parcel { id, step } = *parcel;
    let state = window.use_keyed_state("parcel", cx, |_, _| ParcelState {
        step,
        follows: false,
    });
    if !state.update(cx, |s, _| std::mem::replace(&mut s.follows, true)) {
        let state = state.clone();
        cx.spawn(async move |cx| {
            let mut seen = step;
            // Nothing comes after the last step, so then the page waits for nothing.
            while seen.next().is_some() {
                let Ok(step) = parcel_after(id, seen).await else {
                    return;
                };
                seen = step;
                state.update(cx, |s, cx| {
                    if s.step != step {
                        s.step = step;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }
    let shown = state.read(cx).step;
    v_flex()
        .id("parcel")
        .p_4()
        .gap_2()
        .child(
            heading(1)
                .id("title")
                .child(format!("The parcel of order #{id}")),
        )
        .child(div().id("step").child(shown.says()))
        .child(
            button()
                .id("move")
                .disabled(shown.next().is_none())
                .child("Move it on")
                .on_click(move |_, _, cx| {
                    let state = state.clone();
                    cx.spawn(async move |cx| {
                        let Ok(step) = move_parcel(id).await else {
                            return;
                        };
                        state.update(cx, |s, cx| {
                            s.step = step;
                            cx.notify();
                        });
                    })
                    .detach();
                }),
        )
}

/// How often the page of an order's shipping counts, while the user follows the parcel.
pub const TICK: Duration = Duration::from_secs(1);

/// How long what that page said stays.
pub const SAID: Duration = Duration::from_secs(4);

/// What the page of an order's shipping keeps between renders.
#[derive(Default)]
pub struct ShippingState {
    /// Where the parcel is, as the user left it.
    pub place: Place,
    /// Whether the user wants a message when it is there.
    pub tell: bool,
    /// How many seconds the user followed it.
    pub followed: u32,
    /// What counts them, while the user does.
    ticks: Option<Every>,
    /// What the page said last, until it takes that away.
    pub said: Option<&'static str>,
    /// How often it said something: what it takes away is what it said that long ago, nothing newer.
    turn: u32,
}

/// Where a parcel is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Place {
    /// With the carrier.
    #[default]
    OnItsWay,
    /// Where the user fetches it.
    Held,
    /// With the carrier again, the other way.
    OnItsWayBack,
}

/// Says `what`, and takes it away after a while.
fn say(state: &Entity<ShippingState>, cx: &mut App, what: &'static str) {
    let turn = state.update(cx, |s, cx| {
        s.said = Some(what);
        s.turn += 1;
        cx.notify();
        s.turn
    });
    let state = state.clone();
    cx.spawn(async move |cx| {
        // A browser that keeps no time for the page leaves it there.
        if timer::after(SAID).await.is_ok() {
            state.update(cx, |s, cx| {
                if s.turn == turn {
                    s.said = None;
                    cx.notify();
                }
            });
        }
    })
    .detach();
}

/// How an order is shipped, and what can be done about it. The menu, the dialog that asks whether the
/// user is sure and the words on the carrier are declared here, with what opens and closes them;
/// the browser shows them over the page, moves the focus and hears the keys, with no call of this
/// code and no request, and so are the tooltips. What the user chose is a click like any other. The
/// seconds the user follows the parcel are counted by a timer, and another takes away what the page
/// said.
#[page("/orders/{id}/shipping")]
pub fn order_shipping(id: u64, window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state("shipping", cx, |_, _| ShippingState::default());
    let shown = state.read(cx);
    let send = |id: &str, place: Place, said: &'static str| {
        let state = state.clone();
        button().id(id).on_click(move |_, _, cx| {
            state.update(cx, |s, _| s.place = place);
            say(&state, cx, said);
        })
    };
    let (tell, follow) = (state.clone(), state.clone());
    let opens = |target: &str, id: &str| {
        disclosure(target, false)
            .id(id)
            .p_2()
            .border_1()
            .rounded_md()
            .hover(|s| s.bg(rgb(0xe8f0fe)))
    };
    v_flex()
        .id("shipping")
        .gap_2()
        .child(
            heading(1)
                .id("title")
                .child(format!("How order #{id} is shipped")),
        )
        .child(div().id("place").child(match shown.place {
            Place::OnItsWay => "It is on its way to you.",
            Place::Held => "It is held at the river depot.",
            Place::OnItsWayBack => "It is on its way back.",
        }))
        .child(
            h_flex()
                .gap_2()
                .child(opens("choices", "more").child("What to do with it"))
                .child(opens("carrier", "who").child("Who carries it?"))
                .child(
                    button()
                        .id("follow")
                        .tooltip("It counts the seconds until you stop it.")
                        .p_2()
                        .border_1()
                        .rounded_md()
                        .on_click(move |_, _, cx| {
                            let running = follow.update(cx, |s, cx| {
                                cx.notify();
                                s.ticks.take()
                            });
                            if let Some(ticks) = running {
                                ticks.stop();
                                return;
                            }
                            let ticks = timer::every(TICK);
                            follow.update(cx, |s, _| s.ticks = Some(ticks.clone()));
                            let state = follow.clone();
                            cx.spawn(async move |cx| {
                                while ticks.next().await.is_ok() {
                                    state.update(cx, |s, cx| {
                                        s.followed += 1;
                                        cx.notify();
                                    });
                                }
                            })
                            .detach();
                        })
                        .child(if shown.ticks.is_some() {
                            "Stop following it"
                        } else {
                            "Follow it"
                        }),
                ),
        )
        .child(
            div()
                .id("followed")
                .child(format!("Followed for {} s.", shown.followed)),
        )
        .child(div().id("said").child(shown.said.unwrap_or_default()))
        .child(
            menu()
                .id("choices")
                .aria_label("What to do with the parcel")
                .border_1()
                .rounded_md()
                .child(
                    send("hold", Place::Held, "The depot keeps it for a week.")
                        .tooltip("For a week, and for free.")
                        .p_2()
                        .child("Hold it at the depot"),
                )
                .child(
                    disclosure("sure", false)
                        .id("return")
                        .p_2()
                        .child("Send it back"),
                )
                .child(
                    checkbox(shown.tell)
                        .id("tell")
                        .p_2()
                        .on_change(move |e, _, cx| {
                            if let ChangeEvent::Checked(c) = e {
                                let c = *c;
                                tell.update(cx, |s, cx| {
                                    s.tell = c;
                                    cx.notify();
                                });
                            }
                        })
                        .child("Tell me when it is there"),
                )
                .child(
                    link_box(format!("/orders/{id}"))
                        .id("order")
                        .p_2()
                        .child("See the order"),
                ),
        )
        .child(
            popover()
                .id("carrier")
                .side(Side::Right)
                .p_2()
                .border_1()
                .rounded_md()
                .child(
                    paragraph()
                        .child("The river line, ")
                        .child(link("https://carrier.example/", "by boat").id("line"))
                        .child("."),
                ),
        )
        .child(
            dialog()
                .id("sure")
                .aria_label("Send the parcel back?")
                .gap_2()
                .p_4()
                .rounded_md()
                .child(heading(2).child("Send the parcel back?"))
                .child(paragraph().child("It is turned round where it is, and you pay nothing."))
                .child(
                    h_flex()
                        .gap_2()
                        .child(button().id("keep").p_2().closes().child("Keep it"))
                        .child(
                            send("back", Place::OnItsWayBack, "The carrier knows.")
                                .p_2()
                                .closes()
                                .child("Send it back"),
                        ),
                ),
        )
}
