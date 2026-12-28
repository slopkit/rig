//! Which tool calls may have changed what a look finds.
//!
//! What counts is everything that ran at any time between the start of the look
//! before and the end of this one: a file can change while it is being read. To
//! name one call too many costs the origin of some lines; to leave one out gives
//! them to the wrong one.

use std::collections::{BTreeSet, HashMap};

use serde::Deserialize;

use crate::edits::Wrote;

/// What the runtime says of a tool call. Only the id is always there.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Heard {
    pub tool_call_id: String,
    pub status: Option<String>,
    pub diffs: Option<Vec<Diff>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Diff {
    path: String,
    #[serde(default)]
    old_text: Option<String>,
    #[serde(default)]
    new_text: Option<String>,
}

#[derive(Debug, Default)]
struct Call {
    started: bool,
    wrote: Vec<Wrote>,
}

#[derive(Debug, Default)]
pub struct Calls {
    /// Announced and not over.
    open: HashMap<String, Call>,
    over: BTreeSet<String>,
    /// Ran at some time since the last look began.
    ran: BTreeSet<String>,
    wrote: Vec<(String, Wrote)>,
    /// The harness says when a call starts to run. Many announce it as pending
    /// and say nothing more until it is over.
    says_start: Option<bool>,
    /// A call was over after the last look began.
    pub due: bool,
    pub ended: bool,
}

impl Calls {
    pub fn hear(&mut self, heard: Heard) {
        let id = heard.tool_call_id;
        if id.is_empty() || self.over.contains(&id) {
            return;
        }
        let call = self.open.entry(id.clone()).or_default();
        if let Some(diffs) = heard.diffs {
            // The last word counts: some announce an edit and then say what
            // became of it.
            call.wrote = diffs
                .into_iter()
                .map(|d| Wrote { path: d.path, old: d.old_text.unwrap_or_default(), new: d.new_text.unwrap_or_default() })
                .collect();
        }
        match heard.status.as_deref() {
            Some(status @ ("completed" | "failed")) => {
                if !call.started && self.says_start == Some(true) {
                    self.says_start = Some(false);
                }
                let call = self.open.remove(&id).unwrap_or_default();
                if status == "completed" {
                    self.wrote.extend(call.wrote.into_iter().map(|w| (id.clone(), w)));
                }
                self.ran.insert(id.clone());
                self.over.insert(id);
                self.due = true;
            }
            Some("in_progress") => {
                call.started = true;
                self.says_start.get_or_insert(true);
                self.ran.insert(id);
            }
            _ => {
                if self.says_start != Some(true) {
                    self.ran.insert(id);
                }
            }
        }
    }

    /// Whether a call ran in this Turn.
    pub fn any(&self) -> bool {
        !self.over.is_empty() || !self.ran.is_empty()
    }

    /// A look begins.
    pub fn begin(&mut self) -> Before {
        self.due = false;
        let still = self.open.iter().filter(|(_, c)| c.started || self.says_start != Some(true)).map(|(id, _)| id.clone()).collect();
        Before { ran: std::mem::replace(&mut self.ran, still), wrote: std::mem::take(&mut self.wrote) }
    }

    /// It is over: which calls can have done what it found.
    pub fn end(&self, before: BTreeSet<String>) -> BTreeSet<String> {
        before.union(&self.ran).cloned().collect()
    }
}

/// What was known when a look began.
#[derive(Debug, Default)]
pub struct Before {
    pub ran: BTreeSet<String>,
    pub wrote: Vec<(String, Wrote)>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn say(c: &mut Calls, id: &str, status: &str) {
        c.hear(Heard { tool_call_id: id.into(), status: Some(status.into()), diffs: None });
    }

    fn look(c: &mut Calls) -> String {
        let b = c.begin();
        c.end(b.ran).into_iter().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn one_call_after_the_other() {
        let mut c = Calls::default();
        assert_eq!(look(&mut c), "");
        for id in ["a", "b"] {
            say(&mut c, id, "pending");
            say(&mut c, id, "in_progress");
            assert!(!c.due);
            say(&mut c, id, "completed");
            assert!(c.due);
            assert_eq!(look(&mut c), id);
        }
        assert_eq!(look(&mut c), "");
    }

    #[test]
    fn a_call_that_starts_during_a_look_is_in_it_and_in_the_next() {
        let mut c = Calls::default();
        say(&mut c, "a", "in_progress");
        say(&mut c, "a", "completed");
        let b = c.begin();
        say(&mut c, "b", "in_progress");
        assert_eq!(c.end(b.ran).len(), 2);
        say(&mut c, "b", "completed");
        assert_eq!(look(&mut c), "b");
    }

    #[test]
    fn a_pending_call_counts_until_the_harness_says_when_calls_start() {
        let mut c = Calls::default();
        say(&mut c, "a", "pending");
        assert_eq!(look(&mut c), "a", "it may run already");
        say(&mut c, "a", "in_progress");
        say(&mut c, "a", "completed");
        assert_eq!(look(&mut c), "a");
        say(&mut c, "b", "pending");
        assert_eq!(look(&mut c), "", "it would have said so");
        // It did not, so its word is worth nothing from now on.
        say(&mut c, "b", "completed");
        assert_eq!(look(&mut c), "b");
        say(&mut c, "c", "pending");
        assert_eq!(look(&mut c), "c");
    }

    #[test]
    fn a_tool_wrote_what_it_said_last_and_only_when_it_worked() {
        let mut c = Calls::default();
        let diff = |new: &str| Some(vec![Diff { path: "f".into(), old_text: None, new_text: Some(new.into()) }]);
        c.hear(Heard { tool_call_id: "a".into(), status: Some("pending".into()), diffs: diff("first") });
        c.hear(Heard { tool_call_id: "a".into(), status: None, diffs: diff("last") });
        c.hear(Heard { tool_call_id: "b".into(), status: Some("pending".into()), diffs: diff("no") });
        say(&mut c, "a", "completed");
        say(&mut c, "b", "failed");
        let wrote = c.begin().wrote;
        assert_eq!(wrote.iter().map(|(id, w)| (id.as_str(), w.new.as_str())).collect::<Vec<_>>(), [("a", "last")]);
    }
}
