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
