//! Measurements of the document view, printed and never asserted. Run in release:
//!
//! ```text
//! cargo bench -p rweb-flow                           # HarfRust shaper
//! cargo +stable bench -p rweb-flow --features gpui   # also GPUI's platform text system
//! ```

use std::hint::black_box;
use std::time::{Duration, Instant};

use rweb::doc::Document;
use rweb_flow::fenwick::HeightTree;
use rweb_flow::find::{CaseMode, FindOptions, Finder, search};
use rweb_flow::flat::DocIndex;
use rweb_flow::flow::{Flow, Painter};
use rweb_flow::paragraph::Glyph;
use rweb_flow::shaper::Shaper;
use rweb_flow::testing::{article, harfrust_shaper, word_count};
use rweb_flow::theme::{Color, Theme};
use rweb_flow::units::{Lu, Rect};

#[derive(Default)]
struct Counter(usize);

impl Painter for Counter {
    fn quad(&mut self, _: Rect, _: Color) {
        self.0 += 1;
    }
    fn glyph(&mut self, _: Lu, _: Lu, _: &Glyph, _: Lu, _: Color) {
        self.0 += 1;
    }
    fn image(&mut self, _: Rect, _: &str) {}
}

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

fn time<R>(f: impl FnOnce() -> R) -> (Duration, R) {
    let t = Instant::now();
    let r = f();
    (t.elapsed(), r)
}

fn heights() {
    const N: usize = 100_000;
    let mut seed = 1u64;
    let mut rand = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let hs: Vec<Lu> = (0..N)
        .map(|_| Lu::whole_px(20 + (rand() % 200) as i64))
        .collect();
    let (build, mut tree) = time(|| HeightTree::from_heights(hs.iter().copied()));
    let total = tree.total().0 as u64;
    let probes: Vec<Lu> = (0..1_000_000)
        .map(|_| Lu((rand() % total) as i64))
        .collect();
    let (t, _) = time(|| {
        for y in &probes {
            black_box(tree.find_block_at_offset(*y));
        }
    });
    println!("heights, {N} blocks: build {}", per(build, 1));
    println!(
        "  find_block_at_offset: {} (target < 200 ns)",
        per(t, probes.len())
    );
    let blocks: Vec<usize> = (0..1_000_000)
        .map(|_| (rand() % N as u64) as usize)
        .collect();
    let (t, _) = time(|| {
        for b in &blocks {
            black_box(tree.prefix_sum(*b));
        }
    });
    println!("  prefix_sum: {}", per(t, blocks.len()));
    let (t, _) = time(|| {
        for (i, b) in blocks.iter().enumerate() {
            tree.set(*b, Lu::whole_px(10 + (i % 300) as i64));
        }
    });
    println!("  set (point update): {}", per(t, blocks.len()));
    let (t, _) = time(|| {
        for i in 0..100 {
            tree.splice(i * 10..i * 10 + 1, [Lu(64), Lu(128)]);
        }
    });
    println!("  splice changing the count (rebuild): {}", per(t, 100));
}

fn flow_bench<S: Shaper>(name: &str, make: impl Fn() -> S, doc: &Document) {
    println!(
        "\n{name} shaper, {} words, {} blocks",
        word_count(doc),
        doc.blocks.len()
    );
    // Cold: a new flow (empty cache), document set, first screen laid out.
    let (t, mut f) = time(|| {
        let mut f = Flow::new(make(), Theme::default());
        f.set_viewport(Lu::whole_px(900), Lu::whole_px(700));
        f.set_document(doc.clone());
        f.prepare();
        f
    });
    println!(
        "  cold first screen (index + estimates + visible layout): {}",
        per(t, 1)
    );
    let (t, _) = time(|| {
        for b in 0..f.block_count() {
            f.layout(b);
        }
    });
    println!("  cold layout of every block: {}", per(t, 1));
    let s = f.stats();
    println!(
        "    cache after: {} KiB, {} shaped + {} line entries",
        s.cache.bytes >> 10,
        s.cache.shaped_entries,
        s.cache.lines_entries
    );

    // Warm: a new width reuses tier 1.
    let (t, _) = time(|| {
        f.set_viewport(Lu::whole_px(700), Lu::whole_px(700));
        f.prepare();
    });
    println!("  warm first screen after a width change: {}", per(t, 1));
    let before = f.stats().cache;
    let (t, _) = time(|| {
        for b in 0..f.block_count() {
            f.layout(b);
        }
    });
    let after = f.stats().cache;
    println!(
        "  warm re-layout of every block after a width change: {} (tier 1 hits {}, misses {})",
        per(t, 1),
        after.shaped_hits - before.shaped_hits,
        after.shaped_misses - before.shaped_misses
    );

    // Steady scroll: 8 px a frame from the top to the bottom of a fresh view with an empty
    // cache (each block is shaped as it comes into view), prepare + paint each frame.
    let mut f = Flow::new(make(), Theme::default());
    f.set_viewport(Lu::whole_px(900), Lu::whole_px(700));
    f.set_document(doc.clone());
    f.prepare();
    let mut frames = 0usize;
    let mut worst = Duration::ZERO;
    let mut painted = 0usize;
    let start = Instant::now();
    while f.scroll_offset() < f.virtualizer().max_scroll() && frames < 20_000 {
        let t = Instant::now();
        f.scroll_by(Lu::whole_px(8));
        f.prepare();
        let mut c = Counter::default();
        f.paint(&mut c);
        painted += c.0;
        worst = worst.max(t.elapsed());
        frames += 1;
    }
    let total = start.elapsed();
    let mean = total / frames as u32;
    println!(
        "  steady scroll, 8 px/frame, {frames} frames: mean {} worst {} per frame ({:.1} items painted/frame)",
        per(mean, 1),
        per(worst, 1),
        painted as f64 / frames as f64
    );
    println!(
        "    = {:.2}% of one core at 60 Hz, {:.2}% at 120 Hz (target < 8%)",
        mean.as_secs_f64() / (1.0 / 60.0) * 100.0,
        mean.as_secs_f64() / (1.0 / 120.0) * 100.0
    );
    let s = f.stats();
    println!(
        "  memory after scrolling the whole document: cache {} KiB of {} KiB ({} evictions), retained layouts {} ({} KiB), text index {} KiB",
        s.cache.bytes >> 10,
        f.cache_mut().budget() >> 10,
        s.cache.evictions,
        s.retained_layouts,
        s.retained_bytes >> 10,
        s.index_bytes >> 10
    );
}

fn find_bench(doc: &Document) {
    let index = DocIndex::new(&doc.blocks);
    println!("\nfind over {} words", word_count(doc));
    for (case, q) in [
        (CaseMode::Sensitive, "order"),
        (CaseMode::Sensitive, "carrier label"),
        (CaseMode::AsciiInsensitive, "ORDER"),
        (CaseMode::UnicodeInsensitive, "Order"),
    ] {
        let mut finder = Finder::new();
        let t0 = finder.begin(q, FindOptions { case }, 1).unwrap();
        let (cold, r) = time(|| search(&index, &t0));
        let n = r.matches.len();
        let runs = 50;
        let (t, _) = time(|| {
            for _ in 0..runs {
                black_box(search(&index, &t0));
            }
        });
        println!(
            "  {case:?} {q:?}: {n} matches, first run {} (folds the text when insensitive), then {} (target < 0.5 ms)",
            per(cold, 1),
            per(t, runs)
        );
    }
    // Incremental: typing "carrier" one letter at a time.
    let mut finder = Finder::new();
    let mut q = String::new();
    let mut total = Duration::ZERO;
    for c in "carrier".chars() {
        q.push(c);
        let ticket = finder.begin(&q, FindOptions::default(), 1).unwrap();
        let (t, r) = time(|| search(&index, &ticket));
        total += t;
        finder.apply(r, 0).unwrap();
    }
    println!(
        "  typing \"carrier\" (refining each step): {} per keystroke",
        per(total, 7)
    );
}

fn main() {
    heights();
    let doc = article(25_000);
    find_bench(&doc);
    flow_bench("HarfRust", harfrust_shaper, &doc);
    #[cfg(feature = "gpui")]
    gpui::run(&doc);
}

#[cfg(feature = "gpui")]
mod gpui {
    use std::rc::Rc;
    use std::sync::Arc;

    use gpui_kit::{TextSystem, WindowTextSystem};
    use rweb::doc::Document;
    use rweb_flow::gpui::GpuiShaper;

    pub fn run(doc: &Document) {
        let platform = gpui_kit::platform::current_platform(true);
        let text = Rc::new(WindowTextSystem::new(Arc::new(TextSystem::new(
            platform.text_system(),
        ))));
        super::flow_bench(
            "GPUI (platform text system)",
            || GpuiShaper::from_text_system(text.clone()),
            doc,
        );
    }
}
