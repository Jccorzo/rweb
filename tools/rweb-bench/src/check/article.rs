//! Pages that are read, in a real browser: a text is the elements HTML has for it, whole, and
//! nothing runs it or is loaded for it, though the server has the shell's files. So is a page
//! that shows a 3D scene to a browser that draws one: here it is the same in words.

use std::time::{Duration, Instant};

use crate::chrome::Chrome;
use crate::error::Result;

use super::{DOCUMENT, Outcome, WAIT, expect, load, outcome};

/// The TypeScript example's article.
const GUIDE: &str = "/guide";
/// The TypeScript example's long article, which its server sends in parts.
const LONG: &str = "/handbook/1500";
/// The TypeScript example's 3D page.
const SHOWROOM: &str = "/showroom";

/// Loads the text at `url`, which no script may run and nothing else may be loaded for.
fn read(c: &mut Chrome, url: &str, guard: Duration) -> Result<()> {
    load(c, url, guard)?;
    expect(
        &c.evaluate(
            "document.scripts.length === 0 \
             && document.querySelector('link[rel$=preload]') === null \
             && performance.getEntriesByType('resource').length === 0",
            Instant::now() + WAIT,
        )?,
        || "it has a script, or something was loaded for it".into(),
    )
}

/// Fails with the first of `selectors` that no element of the page's text matches.
fn has(c: &mut Chrome, selectors: &[&str]) -> Result<()> {
    for selector in selectors {
        let there = format!("document.querySelector('main > article {selector}') !== null");
        expect(&c.evaluate(&there, Instant::now() + WAIT)?, || {
            format!("nothing is `{selector}`")
        })?;
    }
    Ok(())
}

/// The orders example's document page.
pub fn document(c: &mut Chrome, base: &str, guard: Duration) -> Outcome {
    let checked = (|| {
        read(c, &format!("{base}{DOCUMENT}"), guard)?;
        has(c, &["> h1", "> h2", "> p > a[href]", "> ul > li > p"])
    })();
    outcome(
        "a document page is the elements of its text, and nothing is loaded for it",
        checked,
    )
}

/// The TypeScript example's articles, and the words of its 3D page.
pub fn article(c: &mut Chrome, base: &str, guard: Duration) -> Vec<Outcome> {
    let short = (|| {
        read(c, &format!("{base}{GUIDE}"), guard)?;
        has(
            c,
            &[
                "> h1",
                "> p > strong",
                "> p > a[href=\"/basket\"]",
                "> ul > li > ol > li",
                "> ul > li s",
                "> blockquote > p > em",
                "> table th[scope=col]",
                "> table td",
                "> pre > code.language-ini",
                "> hr",
            ],
        )?;
        expect(
            &c.evaluate(
                "document.title === 'How we pack an order' \
                 && document.querySelector('pre').textContent \
                    === 'to=Ada Lovelace\\nbox=small\\n  fragile=yes\\n' \
                 && getComputedStyle(document.querySelector('td:nth-child(2)')).textAlign \
                    === 'right'",
                Instant::now() + WAIT,
            )?,
            || "its title, its code or its table is not as it was written".into(),
        )
    })();
    let long = (|| {
        read(c, &format!("{base}{LONG}"), guard)?;
        expect(
            &c.evaluate(
                "document.querySelectorAll('main > article > h2').length === 1500 \
                 && document.querySelector('main > article').lastElementChild.textContent \
                    === 'The end of the handbook.'",
                Instant::now() + WAIT,
            )?,
            || "not all of it is there".into(),
        )
    })();
    let scene = (|| {
        read(c, &format!("{base}{SHOWROOM}"), guard)?;
        has(c, &["> h1", "> ol > li:nth-child(5) > p", "> p > a[href]"])?;
        expect(
            &c.evaluate(
                "document.title === 'The showroom' && document.querySelector('canvas') === null",
                Instant::now() + WAIT,
            )?,
            || "it is not the page in words".into(),
        )
    })();
    vec![
        outcome(
            "an article of a server in TypeScript is the elements of its text, and nothing is \
             loaded for it",
            short,
        ),
        outcome("a long article is whole when its last part is in", long),
        outcome(
            "a 3D page of a server in TypeScript is what its scene shows, in words, and nothing \
             is loaded for it",
            scene,
        ),
    ]
}
