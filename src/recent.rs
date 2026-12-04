//! What changed between two reads of a folder, and how long ago, for the
//! viewer's dashboard: `tk ui` compares each reload with the last and marks
//! the tickets that changed.

use jiff::{SignedDuration, Timestamp};

use crate::folder::Ticket;

/// How long a change stays marked in the viewer.
pub const FADE: SignedDuration = SignedDuration::from_secs(5 * 60);

/// How long a change counts as fresh, before its mark dims.
pub const FRESH: SignedDuration = SignedDuration::from_secs(60);

/// Where the viewer gets the time, so tests can set it.
pub type Clock = Box<dyn Fn() -> Timestamp>;

/// The system's clock.
pub fn system_clock() -> Clock {
    Box::new(Timestamp::now)
}

/// A change to one ticket the viewer noticed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub id: String,
    /// What changed, such as `todo → doing, claimed by claude-2`.
    pub what: String,
    /// When the viewer noticed it.
    pub at: Timestamp,
}

/// How a change's mark looks, by its age.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fade {
    /// Under a minute old.
    Fresh,
    /// Older, but within `FADE`.
    Fading,
    /// Older than `FADE`: no mark.
    Gone,
}

impl Fade {
    pub fn of(age: SignedDuration) -> Fade {
        if age < FRESH {
            Fade::Fresh
        } else if age < FADE {
            Fade::Fading
        } else {
            Fade::Gone
        }
    }
}

/// The changes from `old` to `new`, each ticket's whole note text beside it
/// (`old_texts`, `new_texts`), as (name, what changed), in `new`'s order
/// with removed tickets last.
///
/// A ticket is paired with the one at the same path, so notes that share an
/// id (a duplicate, an iCloud conflict copy) are each compared with
/// themselves. A ticket whose path is new is then paired with an unpaired
/// one of the same id, so a renamed note is a change rather than a removal
/// and an addition.
pub fn changes(
    old: &[Ticket],
    old_texts: &[String],
    new: &[Ticket],
    new_texts: &[String],
) -> Vec<(String, String)> {
    let mut pair: Vec<Option<usize>> = new
        .iter()
        .map(|t| old.iter().position(|o| o.path == t.path))
        .collect();
    let mut taken = vec![false; old.len()];
    for o in pair.iter().flatten() {
        taken[*o] = true;
    }
    for (n, t) in new.iter().enumerate() {
        if pair[n].is_none()
            && let Some(o) = (0..old.len()).find(|&o| !taken[o] && old[o].id == t.id)
        {
            pair[n] = Some(o);
            taken[o] = true;
        }
    }
    let mut out = Vec::new();
    for (n, t) in new.iter().enumerate() {
        let what = match pair[n] {
            None => Some(match &t.status {
                Some(s) => format!("new, {s}"),
                None => "new".to_owned(),
            }),
            Some(o) => describe(&old[o], t, old_texts.get(o) != new_texts.get(n)),
        };
        if let Some(what) = what {
            out.push((t.id.clone(), what));
        }
    }
    for (o, t) in old.iter().enumerate() {
        if !taken[o] {
            out.push((t.id.clone(), "removed".to_owned()));
        }
    }
    out
}

/// What changed in one ticket, if anything. `text_changed` says whether its
/// note's text changed at all, which is reported as an edit when no field
/// that's described did.
fn describe(old: &Ticket, new: &Ticket, text_changed: bool) -> Option<String> {
    let show = |v: &Option<String>| v.clone().unwrap_or_else(|| "-".to_owned());
    let mut parts = Vec::new();
    if old.status != new.status {
        parts.push(format!("{} → {}", show(&old.status), show(&new.status)));
    }
    if old.assignee != new.assignee {
        parts.push(match &new.assignee {
            Some(a) => format!("claimed by {a}"),
            None => "released".to_owned(),
        });
    }
    if old.priority != new.priority {
        parts.push(format!(
            "priority {} → {}",
            show(&old.priority),
            show(&new.priority)
        ));
    }
    if old.title != new.title {
        parts.push("renamed".to_owned());
    }
    if old.blocked_by != new.blocked_by {
        parts.push("blockers changed".to_owned());
    }
    if old.parent != new.parent {
        parts.push("parent changed".to_owned());
    }
    if parts.is_empty() && text_changed {
        parts.push("edited".to_owned());
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// A duration as a person says it: `20s ago`, `3m ago`, `2h ago`, `4d ago`.
/// A negative one, from a clock behind a file's time, is `0s ago`.
pub fn ago(age: SignedDuration) -> String {
    let s = age.as_secs().max(0);
    let (n, unit) = match s {
        0..60 => (s, "s"),
        60..3600 => (s / 60, "m"),
        3600..86400 => (s / 3600, "h"),
        _ => (s / 86400, "d"),
    };
    format!("{n}{unit} ago")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn ticket(id: &str, status: &str) -> Ticket {
        Ticket {
            id: id.into(),
            title: "T".into(),
            status: Some(status.into()),
            kind: Some("bug".into()),
            priority: None,
            created: None,
            parent: None,
            blocked_by: vec![],
            assignee: None,
            claimed: None,
            queue: None,
            path: PathBuf::from(format!("{id}.md")),
        }
    }

    #[test]
    fn changes_name_status_claims_new_and_removed_tickets() {
        let a = ticket("DCV-a", "todo");
        let b = ticket("DCV-b", "todo");
        let c = ticket("DCV-c", "todo");
        let mut a2 = a.clone();
        a2.status = Some("doing".into());
        a2.assignee = Some("claude-2".into());
        let d = ticket("DCV-d", "draft");
        let texts = |n: usize| vec![String::new(); n];
        let got = changes(&[a, b.clone(), c], &texts(3), &[a2, b, d], &texts(3));
        assert_eq!(
            got,
            [
                ("DCV-a".into(), "todo → doing, claimed by claude-2".into()),
                ("DCV-d".into(), "new, draft".into()),
                ("DCV-c".into(), "removed".into()),
            ]
        );
    }

    #[test]
    fn a_change_to_the_text_alone_is_an_edit() {
        let a = ticket("DCV-a", "todo");
        let mut p = a.clone();
        p.priority = Some("p0".into());
        let same = vec!["x".to_owned()];
        let other = vec!["y".to_owned()];
        assert!(
            changes(
                std::slice::from_ref(&a),
                &same,
                std::slice::from_ref(&a),
                &same
            )
            .is_empty()
        );
        assert_eq!(
            changes(
                std::slice::from_ref(&a),
                &same,
                std::slice::from_ref(&a),
                &other
            ),
            [("DCV-a".into(), "edited".into())]
        );
        // A field that changed is named rather than called an edit.
        assert_eq!(
            changes(&[a], &same, &[p], &other),
            [("DCV-a".into(), "priority - → p0".into())]
        );
    }

    #[test]
    fn notes_sharing_an_id_are_each_compared_with_themselves() {
        // Regression: tickets were paired by id, so a duplicate was compared
        // with the original on every reload and stayed marked as changed.
        let a = ticket("DCV-a", "todo");
        let mut copy = ticket("DCV-a", "doing");
        copy.path = PathBuf::from("DCV-a (conflict).md");
        let both = [a.clone(), copy.clone()];
        let texts = vec!["one".to_owned(), "two".to_owned()];
        assert!(changes(&both, &texts, &both, &texts).is_empty());
        // A change to the copy is the copy's alone.
        let mut copy2 = copy.clone();
        copy2.status = Some("done".into());
        assert_eq!(
            changes(&both, &texts, &[a, copy2], &texts),
            [("DCV-a".into(), "doing → done".into())]
        );
    }

    #[test]
    fn a_renamed_note_is_a_change_not_a_removal() {
        let a = ticket("DCV-a", "todo");
        let mut moved = a.clone();
        moved.path = PathBuf::from("DCV-a New name.md");
        moved.title = "New name".into();
        let texts = vec![String::new()];
        assert_eq!(
            changes(&[a], &texts, &[moved], &texts),
            [("DCV-a".into(), "renamed".into())]
        );
    }

    #[test]
    fn ages_read_as_a_person_says_them() {
        let s = SignedDuration::from_secs;
        assert_eq!(ago(s(-3)), "0s ago");
        assert_eq!(ago(s(20)), "20s ago");
        assert_eq!(ago(s(61)), "1m ago");
        assert_eq!(ago(s(7300)), "2h ago");
        assert_eq!(ago(s(3 * 86400 + 5)), "3d ago");
    }

    #[test]
    fn marks_fade_after_a_minute_and_go_after_five() {
        let s = SignedDuration::from_secs;
        assert_eq!(Fade::of(s(0)), Fade::Fresh);
        assert_eq!(Fade::of(s(59)), Fade::Fresh);
        assert_eq!(Fade::of(s(60)), Fade::Fading);
        assert_eq!(Fade::of(s(299)), Fade::Fading);
        assert_eq!(Fade::of(s(300)), Fade::Gone);
    }
}
