//! The text of a paragraph or heading as a reader shows it (`docs/VIEW.md`, section 15): one
//! rule for every reader that draws text itself, where a web browser has its own.

use std::borrow::Cow;

use crate::{NodeId, Tree};

/// Each run of paragraph or heading `id` with its text, in order. White space is collapsed over
/// the whole text, as HTML collapses it: any stretch of it is one space, and none is at the
/// beginning. In a text that is `as_written` it is all kept, line breaks too.
pub fn runs(tree: &Tree, id: NodeId) -> Vec<(NodeId, Cow<'_, str>)> {
    let Some(text) = tree.get(id) else {
        return Vec::new();
    };
    let as_written = text.props().as_written() == Some(true);
    let mut after_space = true;
    let run = |&node: &NodeId| {
        let text = tree.get(node)?.text().unwrap_or("");
        Some((
            node,
            if as_written {
                Cow::Borrowed(text)
            } else {
                collapsed(text, &mut after_space)
            },
        ))
    };
    text.children().iter().filter_map(run).collect()
}

/// Whether showing `text`, the whole of a paragraph, with its white space collapsed changes it:
/// then it has to be `as_written`.
pub fn collapses(text: &str) -> bool {
    text.ends_with(' ') || collapsed(text, &mut true) != text
}

fn collapsed<'a>(text: &'a str, after_space: &mut bool) -> Cow<'a, str> {
    let space = |c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{0C}');
    if is_collapsed(text.as_bytes(), *after_space) {
        *after_space = text.chars().next_back().map_or(*after_space, space);
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if !(space(c) && *after_space) {
            out.push(if space(c) { ' ' } else { c });
        }
        *after_space = space(c);
    }
    Cow::Owned(out)
}

/// Whether `text`, which comes after a space or not, has no white space but single spaces. Most text
/// is as it will be shown, and all of a long page's is looked at here, so this is written for a
/// compiler to take many bytes at a time: no step depends on the one before.
fn is_collapsed(text: &[u8], after_space: bool) -> bool {
    let other = |found, b: &u8| found | matches!(b, b'\t' | b'\n' | b'\r' | 0x0C);
    let twice = |found, (a, b): (&u8, &u8)| found | (*a == b' ' && *b == b' ');
    !(after_space && text.first() == Some(&b' '))
        && !text.iter().fold(false, other)
        && !text.iter().zip(text.iter().skip(1)).fold(false, twice)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Limits, encode, parse_ops};

    fn shown(set: &str, runs_of: [&str; 3]) -> Vec<String> {
        let mut ops = format!("create 1 paragraph fallback=box\n{set}root 1\n");
        for (i, text) in runs_of.iter().enumerate() {
            ops += &format!(
                "create {0} text\ntext {0} {text:?}\ninsert 1 {i} {0}\n",
                i + 2
            );
        }
        let mut t = Tree::new();
        t.apply_snapshot(&encode(&parse_ops(&ops).unwrap()), &Limits::DEFAULT)
            .unwrap();
        runs(&t, t.root().unwrap())
            .into_iter()
            .map(|(_, text)| text.into_owned())
            .collect()
    }

    /// The rule, said one character at a time.
    fn by_the_rule(text: &str, mut after_space: bool) -> (String, bool) {
        let mut out = String::new();
        for c in text.chars() {
            let space = matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{0C}');
            if !(space && after_space) {
                out.push(if space { ' ' } else { c });
            }
            after_space = space;
        }
        (out, after_space)
    }

    #[test]
    fn white_space_is_found_wherever_it_is_in_a_long_text() {
        let words = "é every word of a long text is here 😀".repeat(3);
        let places = words.char_indices().map(|(i, _)| i).chain([words.len()]);
        for at in places {
            for space in [
                "", " ", "  ", "\t", "\n", "\r", "\u{0C}", "\u{0B}", "\u{a0}",
            ] {
                let mut text = words.clone();
                text.insert_str(at, space);
                for before in [false, true] {
                    let mut after = before;
                    let shown = collapsed(&text, &mut after).into_owned();
                    assert_eq!((shown, after), by_the_rule(&text, before), "{text:?}");
                }
            }
        }
        assert_eq!(collapsed("", &mut true), "");
    }

    #[test]
    fn white_space_is_one_space_over_the_whole_text_unless_it_is_as_written() {
        let text = ["  a \n", "\tb\u{a0} ", "c  d "];
        assert_eq!(shown("", text), ["a ", "b\u{a0} ", "c d "]);
        assert_eq!(shown("set 1 as_written=false\n", text), shown("", text));
        assert_eq!(shown("set 1 as_written=true\n", text), text);
    }

    #[test]
    fn a_text_that_would_change_is_told() {
        for same in ["", "a", "a b", "a\u{a0}\u{a0}b"] {
            assert!(!collapses(same), "{same:?}");
        }
        for other in [" a", "a ", "a  b", "a\nb", "a\tb", " "] {
            assert!(collapses(other), "{other:?}");
        }
    }
}
