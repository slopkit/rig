//! Which lines an edit tool wrote.

use std::time::Duration;

use similar::{ChangeTag, TextDiff};

/// What a tool said it changed in one file: `old` is empty for a new file. A
/// harness gives the whole file or only the piece it replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wrote {
    pub path: String,
    pub old: String,
    pub new: String,
}

/// Whole lines that were not there before, together with their place when
/// `now`, the file as it is, shows it.
///
/// Lines around them stay out: another call may have written those.
pub fn lines(wrote: &Wrote, now: Option<&str>) -> Vec<(Option<u32>, String)> {
    if wrote.new.is_empty() {
        return Vec::new();
    }
    // A piece can begin and end in the middle of a line. In the file it has a
    // place, unless it is there twice or was changed again.
    let place = now.and_then(|now| {
        let mut all = now.match_indices(wrote.new.as_str());
        let (at, _) = all.next()?;
        all.next().is_none().then(|| (now, format!("{}{}{}", &now[..at], wrote.old, &now[at + wrote.new.len()..])))
    });
    let (new, old) = place.as_ref().map_or((wrote.new.as_str(), wrote.old.as_str()), |(new, old)| (*new, old.as_str()));
    let diff = TextDiff::configure().timeout(Duration::from_millis(500)).diff_lines(old, new);
    let mut out: Vec<(usize, String)> = Vec::new();
    let mut after = None;
    for change in diff.iter_all_changes().filter(|c| c.tag() == ChangeTag::Insert) {
        let Some(at) = change.new_index() else { continue };
        match out.last_mut() {
            Some((_, text)) if after == Some(at) => text.push_str(change.value()),
            _ => out.push((at, change.value().to_owned())),
        }
        after = Some(at + 1);
    }
    out.into_iter().map(|(at, text)| (place.is_some().then(|| u32::try_from(at + 1).ok()).flatten(), text)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wrote(old: &str, new: &str) -> Wrote {
        Wrote { path: "a".into(), old: old.into(), new: new.into() }
    }

    #[test]
    fn only_lines_that_are_new_and_where_they_are() {
        // The whole file.
        assert_eq!(
            lines(&wrote("a\nb\nc\nd\n", "a\nB\nc\nd\ne\n"), Some("a\nB\nc\nd\ne\n")),
            [(Some(2), "B\n".into()), (Some(5), "e\n".into())]
        );
        assert_eq!(lines(&wrote("", "a\nb\n"), Some("a\nb\n")), [(Some(1), "a\nb\n".into())]);
        // A piece in the middle of a line gives the whole line.
        assert_eq!(lines(&wrote("one", "two"), Some("x\nlet a = two;\ny\n")), [(Some(2), "let a = two;\n".into())]);
        // Taken out: nothing is new.
        assert_eq!(lines(&wrote("a\nb\n", "a\n"), Some("a\n")), []);
        assert_eq!(lines(&wrote("a\n", ""), Some("")), []);
    }

    #[test]
    fn without_a_sure_place_only_the_lines() {
        for now in [None, Some("two\ntwo\n"), Some("changed again\n")] {
            assert_eq!(lines(&wrote("one\n", "two\n"), now), [(None, "two\n".into())]);
        }
    }
}
