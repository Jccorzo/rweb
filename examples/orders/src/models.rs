//! The types pages and server functions share.

use serde::{Deserialize, Serialize};

/// Where an order is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum OrderStatus {
    /// Waiting to ship.
    Open,
    /// On its way.
    Shipped {
        /// The carrier's tracking number.
        tracking: String,
    },
    /// Cancelled before it shipped.
    Cancelled,
}

/// One line of an order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OrderLine {
    /// What.
    pub sku: String,
    /// How many.
    pub quantity: u32,
    /// The price of one, in cents.
    pub unit_cents: u64,
}

/// An order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Order {
    /// Its number.
    pub id: u64,
    /// Who ordered.
    pub customer: String,
    /// Where it is.
    pub status: OrderStatus,
    /// What was ordered.
    pub lines: Vec<OrderLine>,
}

impl Order {
    /// What the order costs, in cents.
    pub fn total_cents(&self) -> u64 {
        let mut total = 0;
        for line in &self.lines {
            total += line.unit_cents * line.quantity as u64;
        }
        total
    }
}

/// An order as the list shows it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OrderSummary {
    /// Its number.
    pub id: u64,
    /// Who ordered.
    pub customer: String,
    /// What it costs, in cents.
    pub total_cents: u64,
    /// Whether it is still open.
    pub open: bool,
}

/// The props of the list page.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OrderList {
    /// The orders, by number.
    pub orders: Vec<OrderSummary>,
}

/// How far an order's parcel is. It only moves on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Step {
    /// Nobody has packed it yet.
    Waiting,
    /// In its box.
    Packed,
    /// Somebody carries it.
    Sent,
    /// There.
    Delivered,
}

impl Step {
    /// The step after it; none after the last.
    pub fn next(self) -> Option<Self> {
        match self {
            Self::Waiting => Some(Self::Packed),
            Self::Packed => Some(Self::Sent),
            Self::Sent => Some(Self::Delivered),
            Self::Delivered => None,
        }
    }

    /// What a page says of it.
    pub fn says(self) -> &'static str {
        match self {
            Self::Waiting => "Waiting to be packed.",
            Self::Packed => "Packed.",
            Self::Sent => "On its way.",
            Self::Delivered => "Delivered.",
        }
    }
}

/// An order's parcel, as its page starts with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Parcel {
    /// The order's number.
    pub id: u64,
    /// How far it is.
    pub step: Step,
}

/// Cents as dollars: `1250` is `$12.50`.
pub fn money(cents: u64) -> String {
    format!("${}.{:02}", cents / 100, cents % 100)
}

/// A long generated text, for the document view.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Handbook {
    /// Its title.
    pub title: String,
    /// Its sections.
    pub sections: Vec<HandbookSection>,
}

/// One section of the handbook.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HandbookSection {
    /// The section's heading.
    pub heading: String,
    /// Its paragraphs.
    pub paragraphs: Vec<String>,
    /// A checklist after the paragraphs (often empty).
    pub checklist: Vec<String>,
    /// An order the section links to.
    pub link: String,
}

/// Where and how an order is delivered: what the delivery form submits.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Delivery {
    /// Who receives it.
    pub recipient: String,
    /// A note for the courier.
    pub note: String,
    /// Whether it is gift-wrapped.
    pub gift: bool,
    /// The delivery window: `morning`, `afternoon` or `evening`.
    pub window: String,
}

/// The delivery windows, as the form offers them: value and label.
pub const WINDOWS: [(&str, &str); 3] = [
    ("morning", "Morning"),
    ("afternoon", "Afternoon"),
    ("evening", "Evening"),
];

/// The most characters a courier's note may have.
pub const MAX_NOTE_CHARS: usize = 200;

/// What the server says about a delivery: saved, or what is wrong with it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum DeliveryAnswer {
    /// Saved.
    Saved(Delivery),
    /// Not saved: each problem, as shown.
    Problems(Vec<String>),
}

impl Delivery {
    /// What is wrong with it, as the server checks it. Empty when nothing is.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.recipient.trim().is_empty() {
            out.push("Say who receives the order.".to_owned());
        }
        if self.note.chars().count() > MAX_NOTE_CHARS {
            out.push(format!("Keep the note to {MAX_NOTE_CHARS} characters."));
        }
        if !WINDOWS.iter().any(|(v, _)| *v == self.window) {
            out.push("Choose a delivery window.".to_owned());
        }
        out
    }
}
