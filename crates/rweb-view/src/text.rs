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
    let mut before = *after_space;
    let space = |c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{0C}');
    // Most text is as it will be shown.
    let same = text.chars().all(|c| {
        let kept = !space(c) || c == ' ' && !before;
        before = space(c);
        kept
    });
    if same {
        *after_space = before;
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
