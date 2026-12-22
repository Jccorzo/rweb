//! The order pages and their server functions.

#[cfg(feature = "ssr")]
use crate::db;
use crate::models::{Delivery, DeliveryAnswer, Order, OrderList, OrderStatus, WINDOWS, money};
use rweb::prelude::*;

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
