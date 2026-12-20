//! Measurements of the view format, printed and never asserted. Run in release:
//!
//! ```text
//! cargo bench -p rweb-view
//! ```
//!
//! For trees of about 2,000 and 20,000 nodes (a list of rows, each a keyed box with two texts
//! and a button): producing the first frame, encoding, decoding, applying it as a snapshot,
//! and producing and applying a patch for one changed text and for every tenth row changed.

use std::hint::black_box;
use std::time::{Duration, Instant};

use rweb_view::vocab::{Align, Cursor, Flow};
use rweb_view::{Color, Desc, Length, Limits, Producer, Props, Tree, decode};

fn per(d: Duration, n: usize) -> String {
    let ns = d.as_nanos() as f64 / n as f64;
    if ns < 1_000.0 {
        format!("{ns:.1} ns")
    } else if ns < 1_000_000.0 {
        format!("{:.2} us", ns / 1e3)
    } else {
        format!("{:.2} ms", ns / 1e6)
    }
}

/// The fastest of `runs` runs of `f`.
fn best<R>(runs: usize, mut f: impl FnMut() -> R) -> Duration {
    (0..runs)
        .map(|_| {
            let t = Instant::now();
            black_box(f());
            t.elapsed()
        })
        .min()
        .unwrap_or_default()
}

fn row(i: usize, changed: bool) -> Desc {
    let mut p = Props::new();
    p.set_key(format!("row-{i}"));
    p.set_flow(Flow::Row);
    p.set_align(Align::Center);
    p.set_gap(Length::whole_px(8));
    p.set_padding_top(Length::whole_px(4));
    p.set_padding_bottom(Length::whole_px(4));
    let mut button = Props::new();
    button.set_key(format!("open-{i}"));
    button.set_clickable(true);
    button.set_cursor(Cursor::Pointer);
    button.set_background(Color::from_rgba(0x3366_99ff));
    let status = if changed { "shipped" } else { "pending" };
    Desc::boxed(
        p,
        vec![
            Desc::text(format!("Order {i}")),
            Desc::text(status),
            Desc::boxed(button, vec![Desc::text("Open")]),
        ],
    )
}

/// A column of `rows` rows (5 nodes each, plus the column); `changed(i)` says which rows show
/// a different status.
fn list(rows: usize, changed: impl Fn(usize) -> bool) -> Desc {
    let mut p = Props::new();
    p.set_flow(Flow::Column);
    p.set_gap(Length::whole_px(4));
    Desc::boxed(p, (0..rows).map(|i| row(i, changed(i))).collect())
}

fn bench(rows: usize) {
    let limits = Limits::default();
    let runs = if rows > 1000 { 10 } else { 50 };
    let first = list(rows, |_| false);
    let one = list(rows, |i| i == rows / 2);
    let tenth = list(rows, |i| i % 10 == 0);

    let mut p = Producer::new(limits);
    let snapshot = p.render(&first).unwrap();
    let nodes = p.tree().len();
    let bytes = snapshot.encode();
    println!("\n{nodes} nodes, a snapshot of {} KiB", bytes.len() >> 10);

    let t = best(runs, || Producer::new(limits).render(&first).unwrap());
    println!("  produce the first frame: {}", per(t, 1));
    let t = best(runs, || snapshot.encode());
    println!("  encode: {}", per(t, 1));
    let t = best(runs, || decode(&bytes, &limits).unwrap());
    println!("  decode: {}", per(t, 1));
    let t = best(runs, || {
        let mut tree = Tree::new();
        tree.apply_snapshot(&bytes, &limits).unwrap();
        tree
    });
    println!("  decode and apply as a snapshot: {}", per(t, 1));
    let t = best(runs, || p.tree().snapshot());
    println!("  the tree's canonical snapshot: {}", per(t, 1));

    for (name, next) in [
        ("one text changed", &one),
        ("every tenth row changed", &tenth),
    ] {
        let mut patch_bytes = Vec::new();
        let t = best(runs, || {
            let mut q = p.clone();
            let out = q.render(next).unwrap();
            patch_bytes = out.encode();
            q
        });
        let mut reader = Tree::new();
        reader.apply_snapshot(&bytes, &limits).unwrap();
        let t_apply = best(runs, || {
            let mut r = reader.clone();
            r.apply_patch(&patch_bytes, &limits).unwrap();
            r
        });
        let t_clone = best(runs, || p.clone());
        let t_rclone = best(runs, || reader.clone());
        println!(
            "  {name}: produce a patch of {} bytes: {} (of which cloning the producer for the run: {}); apply it: {} (of which cloning the tree: {})",
            patch_bytes.len(),
            per(t, 1),
            per(t_clone, 1),
            per(t_apply, 1),
            per(t_rclone, 1)
        );
    }
    let t = best(runs, || {
        let mut q = p.clone();
        q.render(&first).unwrap()
    });
    println!(
        "  an unchanged render (empty patch), with the clone: {}",
        per(t, 1)
    );
}

fn main() {
    bench(400);
    bench(3_999);
}
