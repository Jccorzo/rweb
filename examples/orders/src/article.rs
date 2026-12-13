//! A long page: a generated handbook of about 25,000 words, for the document view's
//! virtualization, selection and find.

use crate::models::Handbook;
use rweb::prelude::*;

/// The handbook's loader: it runs on the server only.
#[cfg(feature = "ssr")]
async fn load_handbook() -> Result<Handbook, RpcError> {
    Ok(handbook(25_000))
}

/// The handbook.
#[page("/handbook", loader = load_handbook)]
pub fn handbook_page(book: &Handbook) -> Document {
    let mut doc = Document::new()
        .title(book.title.clone())
        .block(DocBlock::heading(1, book.title.clone()));
    for section in &book.sections {
        doc = doc.block(DocBlock::heading(2, section.heading.clone()));
        let mut first = true;
        for text in &section.paragraphs {
            if first {
                doc = doc.block(DocBlock::paragraph([
                    InlineSpan::text(text.clone()),
                    InlineSpan::text(" See "),
                    InlineSpan::link(section.link.clone(), "the related order"),
                    InlineSpan::text("."),
                ]));
                first = false;
            } else {
                doc = doc.block(DocBlock::text(text.clone()));
            }
        }
        if !section.checklist.is_empty() {
            doc = doc.block(ListBlock::bulleted(section.checklist.clone()).into());
        }
    }
    doc
}

/// Words the generated text is made of.
#[cfg(feature = "ssr")]
const WORDS: &str = "the order ships from a warehouse near the river and every card payment \
    settles after review of each line item customer notes travel with the parcel carrier label \
    prints invoice total includes tax refund window closes support answers questions about \
    delivery address changes before dispatch stock levels update at night returns are sorted \
    by reason fragile goods get padding";

/// A deterministic handbook of about `words` words.
#[cfg(feature = "ssr")]
pub fn handbook(words: usize) -> Handbook {
    use crate::models::HandbookSection;
    let vocabulary: Vec<&str> = WORDS.split_whitespace().collect();
    let mut state: u64 = 0x5EED;
    let mut next = move |n: usize| -> usize {
        // SplitMix64.
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % n as u64) as usize
    };
    let sentence = |n: usize, next: &mut dyn FnMut(usize) -> usize| -> String {
        let mut s = String::new();
        for i in 0..n {
            let w = vocabulary[next(vocabulary.len())];
            if i == 0 {
                s.push_str(&w[..1].to_ascii_uppercase());
                s.push_str(&w[1..]);
            } else {
                s.push(' ');
                s.push_str(w);
            }
        }
        s.push('.');
        s
    };
    let mut sections = Vec::new();
    let mut count = 1;
    while count < words {
        let number = sections.len() + 1;
        let heading = format!("{number}. {}", sentence(3, &mut next).trim_end_matches('.'));
        count += 4;
        let mut paragraphs = Vec::new();
        for _ in 0..4 {
            let mut p = Vec::new();
            for _ in 0..5 {
                let n = 8 + next(10);
                count += n;
                p.push(sentence(n, &mut next));
            }
            paragraphs.push(p.join(" "));
        }
        let checklist = if number % 3 == 0 {
            count += 15;
            (0..3).map(|_| sentence(5, &mut next)).collect()
        } else {
            Vec::new()
        };
        count += 3;
        sections.push(HandbookSection {
            heading,
            paragraphs,
            checklist,
            link: format!("/orders/{}", 1 + number % 3),
        });
    }
    Handbook {
        title: "The shipping handbook".to_owned(),
        sections,
    }
}
