//! Noticing that a folder changed, and `tk wait`: blocking until tickets
//! match a query. `tk ui` notices changes the same way, by comparing each
//! note's modification time with the last look's. The condition describes a
//! state, not an event, so nothing is missed between two waits: a ticket
//! that already matches makes `wait` return at once.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use anyhow::Context;

use crate::folder::{Folder, Scope, Ticket};

/// The exit code for a `tk wait` that gave up at its `--timeout`.
pub const TIMEOUT_EXIT: u8 = 4;

/// The folder's notes and when each last changed, to notice a change.
pub type Signature = Vec<(PathBuf, Option<SystemTime>)>;

/// The folder's notes and when each last changed.
pub fn signature(dir: &Path) -> Signature {
    let mut out: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "md"))
        .map(|p| {
            let m = std::fs::metadata(&p).and_then(|m| m.modified()).ok();
            (p, m)
        })
        .collect();
    out.sort();
    out
}

/// How often `wait` looks at the folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// How often it compares the folder's signature with the last one.
    pub poll: Duration,
    /// How often it reads the tickets again even when the signature hasn't
    /// changed, since iCloud doesn't always update a note's time when it
    /// syncs one.
    pub fallback: Duration,
}

impl Timing {
    /// What `tk wait` uses: the viewer's half second, and a full read every
    /// thirty seconds.
    pub const DEFAULT: Timing = Timing {
        poll: Duration::from_millis(500),
        fallback: Duration::from_secs(30),
    };
}

/// Says when a folder is worth reading again.
pub struct Watch {
    dir: PathBuf,
    seen: Option<Signature>,
    read: Instant,
    fallback: Duration,
}

impl Watch {
    pub fn new(dir: &Path, fallback: Duration) -> Watch {
        Watch {
            dir: dir.to_owned(),
            seen: None,
            read: Instant::now(),
            fallback,
        }
    }

    /// Whether to read the folder now: the first time, when a note was
    /// added, removed or changed since the last time this said so, or when
    /// `fallback` has passed since then.
    pub fn due(&mut self) -> bool {
        let now = signature(&self.dir);
        if self.seen.as_ref() == Some(&now) && self.read.elapsed() < self.fallback {
            return false;
        }
        self.seen = Some(now);
        self.read = Instant::now();
        true
    }

    /// Makes the next `due` say yes, after a read that failed.
    pub fn again(&mut self) {
        self.seen = None;
    }
}

/// Which tickets a query starts from, before its filters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Condition {
    /// What `tk list` gives: every ticket in the scope.
    Listed(Scope),
    /// What `tk ready` gives, with what's offered to `Query::mine`.
    Ready,
    /// Tickets nobody has triaged: in `new_status`, with no assignee, and
    /// with no priority in a folder that has priorities.
    New,
}

/// Whether a query keeps only tickets nobody has claimed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Claims {
    Any,
    Unclaimed,
}

/// Which tickets `tk list` and `tk wait` want.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    pub condition: Condition,
    /// Only these statuses, when any are given.
    pub statuses: Vec<String>,
    /// Only these kinds, when any are given.
    pub kinds: Vec<String>,
    /// Only these priorities, when any are given.
    pub priorities: Vec<String>,
    /// Only the children of this ticket, by full name.
    pub parent: Option<String>,
    /// Only tickets assigned to this name, held or offered. With
    /// `Condition::Ready` it adds what's offered to the name instead, as
    /// `tk ready --mine` does.
    pub mine: Option<String>,
    pub claims: Claims,
}

impl Query {
    /// A query for `condition` with no filters.
    pub fn new(condition: Condition) -> Query {
        Query {
            condition,
            statuses: vec![],
            kinds: vec![],
            priorities: vec![],
            parent: None,
            mine: None,
            claims: Claims::Any,
        }
    }

    /// The tickets in the folder that match, in list order but with
    /// `mine`'s first (as `Folder::mine_first` puts them). Notes that
    /// can't be read are skipped, as everywhere.
    pub fn matches(&self, folder: &Folder) -> anyhow::Result<Vec<Ticket>> {
        let all = folder.list(Scope::All)?;
        let c = &folder.config;
        let me = self.mine.as_deref();
        Ok(all
            .iter()
            .filter(|t| match self.condition {
                Condition::Listed(Scope::All) => true,
                Condition::Listed(Scope::Open) => !c.is_closed(t.status.as_deref()),
                Condition::Ready => folder.is_ready_for(t, &all, me),
                Condition::New => {
                    t.status.as_deref() == Some(c.new_status.as_str())
                        && t.assignee.is_none()
                        && (c.priorities.is_empty() || t.priority.is_none())
                }
            })
            .filter(|t| {
                self.statuses.is_empty()
                    || t.status.as_ref().is_some_and(|s| self.statuses.contains(s))
            })
            .filter(|t| {
                self.kinds.is_empty() || t.kind.as_ref().is_some_and(|k| self.kinds.contains(k))
            })
            .filter(|t| {
                self.priorities.is_empty()
                    || t.priority
                        .as_ref()
                        .is_some_and(|p| self.priorities.contains(p))
            })
            .filter(|t| {
                self.parent.as_ref().is_none_or(|p| {
                    t.parent
                        .as_ref()
                        .is_some_and(|tp| tp.eq_ignore_ascii_case(p))
                })
            })
            .filter(|t| {
                self.condition == Condition::Ready
                    || me.is_none_or(|me| t.assignee.as_deref() == Some(me))
            })
            .filter(|t| self.claims == Claims::Any || t.claimed.is_none())
            .cloned()
            .collect::<Vec<_>>())
        .map(|mut tickets| {
            if let Some(me) = me {
                folder.mine_first(&mut tickets, me);
            }
            tickets
        })
    }
}

/// Blocks until at least one ticket matches `query`, and returns them, or
/// returns `None` once `timeout` has passed. It checks at once, then again
/// whenever the folder changes (looking every `timing.poll`) and every
/// `timing.fallback` regardless. A failed first read is an error; a later
/// one, such as during a sync, is tried again on the next look.
pub fn wait(
    folder: &Folder,
    query: &Query,
    timeout: Option<Duration>,
    timing: Timing,
) -> anyhow::Result<Option<Vec<Ticket>>> {
    let start = Instant::now();
    let mut watch = Watch::new(&folder.dir, timing.fallback);
    let mut first = true;
    loop {
        if watch.due() {
            match query.matches(folder) {
                Ok(found) if !found.is_empty() => return Ok(Some(found)),
                Ok(_) => {}
                Err(e) if first => return Err(e),
                Err(_) => watch.again(),
            }
            first = false;
        }
        let nap = match timeout {
            Some(t) => match t.checked_sub(start.elapsed()) {
                Some(left) if !left.is_zero() => timing.poll.min(left),
                _ => return Ok(None),
            },
            None => timing.poll,
        };
        std::thread::sleep(nap);
    }
}

/// A duration as people write one, such as `30m`, `2h` or `1d`.
pub fn duration(text: &str) -> anyhow::Result<Duration> {
    let what = || format!("{text:?} isn't a duration such as \"30m\"");
    let span: jiff::Span = text.parse().with_context(what)?;
    let d = span
        .to_duration(jiff::SpanRelativeTo::days_are_24_hours())
        .with_context(what)?;
    Duration::try_from(d).with_context(what)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use std::fs;

    fn folder() -> (tempfile::TempDir, Folder) {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::starter("DCV");
        config.priorities = vec!["p0".into(), "p1".into()];
        fs::write(
            dir.path().join(crate::config::FILE),
            toml::to_string(&config).unwrap(),
        )
        .unwrap();
        let folder = Folder::open(dir.path()).unwrap();
        (dir, folder)
    }

    fn ticket(dir: &Path, name: &str, front: &str) {
        let id = name.split(' ').next().unwrap();
        fs::write(
            dir.join(format!("{name}.md")),
            format!("---\nid: {id}\nkind: bug\n{front}---\nProse.\n"),
        )
        .unwrap();
    }

    fn ids(tickets: &[Ticket]) -> Vec<&str> {
        tickets.iter().map(|t| t.id.as_str()).collect()
    }

    const FAST: Timing = Timing {
        poll: Duration::from_millis(5),
        fallback: Duration::from_millis(200),
    };

    #[test]
    fn it_returns_at_once_when_something_already_matches() {
        let (d, folder) = folder();
        ticket(d.path(), "DCV-kkkk Ready", "status: todo\n");
        let start = Instant::now();
        // Even a slow poll doesn't hold it up.
        let found = wait(
            &folder,
            &Query::new(Condition::Ready),
            None,
            Timing::DEFAULT,
        )
        .unwrap()
        .unwrap();
        assert_eq!(ids(&found), ["DCV-kkkk"]);
        assert!(start.elapsed() < Duration::from_millis(400));
    }

    #[test]
    fn it_gives_up_at_the_timeout() {
        let (d, folder) = folder();
        ticket(d.path(), "DCV-kkkk Draft", "status: draft\n");
        let start = Instant::now();
        let got = wait(
            &folder,
            &Query::new(Condition::Ready),
            Some(Duration::from_millis(50)),
            FAST,
        )
        .unwrap();
        assert_eq!(got, None);
        assert!(start.elapsed() >= Duration::from_millis(50));
    }

    #[test]
    fn it_returns_when_another_thread_makes_or_changes_a_ticket() {
        let (d, folder) = folder();
        ticket(d.path(), "DCV-kkkk Draft", "status: draft\n");
        let dir = d.path().to_owned();
        // Another agent makes a ticket while this one waits.
        let maker = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            let other = Folder::open(&dir).unwrap();
            other
                .create(
                    &crate::folder::NewTicket {
                        title: "Fresh",
                        kind: "bug",
                        status: None,
                        priority: Some("p1"),
                        tags: &[],
                        body: "",
                        parent: None,
                    },
                    &mut || "mmmm".to_owned(),
                )
                .unwrap();
        });
        let found = wait(
            &folder,
            &Query::new(Condition::Ready),
            Some(Duration::from_secs(10)),
            FAST,
        )
        .unwrap()
        .expect("the new ticket is ready");
        assert_eq!(ids(&found), ["DCV-mmmm"]);
        maker.join().unwrap();

        // And one that changes a ticket: the draft is offered to w1.
        let dir = d.path().to_owned();
        let mut mine = Query::new(Condition::Listed(Scope::Open));
        mine.mine = Some("w1".into());
        mine.claims = Claims::Unclaimed;
        let offerer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            Folder::open(&dir)
                .unwrap()
                .set("kkkk", &[("assignee".into(), "w1".into())])
                .unwrap();
        });
        let found = wait(&folder, &mine, Some(Duration::from_secs(10)), FAST)
            .unwrap()
            .expect("the offer arrives");
        assert_eq!(ids(&found), ["DCV-kkkk"]);
        offerer.join().unwrap();
    }

    #[test]
    fn mine_unclaimed_is_what_is_offered_to_me() {
        let (d, folder) = folder();
        ticket(d.path(), "DCV-kkkk Offered", "status: todo\nassignee: w1\n");
        ticket(d.path(), "DCV-llll Other's", "status: todo\nassignee: w2\n");
        ticket(
            d.path(),
            "DCV-mmmm Held",
            "status: doing\nassignee: w1\nclaimed: 2026-12-04T00:00:00Z\n",
        );
        ticket(d.path(), "DCV-nnnn Free", "status: todo\n");
        let mut q = Query::new(Condition::Listed(Scope::Open));
        q.mine = Some("w1".into());
        q.claims = Claims::Unclaimed;
        assert_eq!(ids(&q.matches(&folder).unwrap()), ["DCV-kkkk"]);
        // Ready with mine is what `tk ready --mine` lists.
        q.condition = Condition::Ready;
        assert_eq!(ids(&q.matches(&folder).unwrap()), ["DCV-kkkk", "DCV-nnnn"]);
    }

    #[test]
    fn ready_and_mine_put_my_queue_first_in_its_order() {
        let (d, folder) = folder();
        ticket(d.path(), "DCV-kkkk Free", "status: todo\n");
        ticket(
            d.path(),
            "DCV-llll Second",
            "status: todo\nassignee: w1\nqueue: 2\n",
        );
        ticket(
            d.path(),
            "DCV-mmmm First",
            "status: todo\nassignee: w1\nqueue: 1\n",
        );
        let mut q = Query::new(Condition::Ready);
        q.mine = Some("w1".into());
        assert_eq!(
            ids(&q.matches(&folder).unwrap()),
            ["DCV-mmmm", "DCV-llll", "DCV-kkkk"]
        );
        q.condition = Condition::Listed(Scope::Open);
        assert_eq!(ids(&q.matches(&folder).unwrap()), ["DCV-mmmm", "DCV-llll"]);
    }

    #[test]
    fn new_is_untriaged_tickets() {
        let (d, folder) = folder();
        ticket(d.path(), "DCV-kkkk Untouched", "status: todo\n");
        ticket(
            d.path(),
            "DCV-llll Prioritised",
            "status: todo\npriority: p1\n",
        );
        ticket(d.path(), "DCV-mmmm Offered", "status: todo\nassignee: w1\n");
        ticket(d.path(), "DCV-nnnn Draft", "status: draft\n");
        let q = Query::new(Condition::New);
        assert_eq!(ids(&q.matches(&folder).unwrap()), ["DCV-kkkk"]);
    }

    #[test]
    fn filters_narrow_any_condition() {
        let (d, folder) = folder();
        ticket(d.path(), "DCV-kkkk Parent", "status: draft\n");
        ticket(
            d.path(),
            "DCV-llll Child",
            "status: todo\npriority: p0\nparent: \"[[DCV-kkkk Parent]]\"\n",
        );
        ticket(d.path(), "DCV-mmmm Other", "status: todo\npriority: p1\n");
        let mut q = Query::new(Condition::Ready);
        assert_eq!(ids(&q.matches(&folder).unwrap()), ["DCV-llll", "DCV-mmmm"]);
        q.priorities = vec!["p1".into()];
        assert_eq!(ids(&q.matches(&folder).unwrap()), ["DCV-mmmm"]);
        q.priorities.clear();
        q.parent = Some("DCV-kkkk".into());
        assert_eq!(ids(&q.matches(&folder).unwrap()), ["DCV-llll"]);
        q.kinds = vec!["feature".into()];
        assert!(q.matches(&folder).unwrap().is_empty());
        // A wait whose filters match nothing times out rather than
        // returning what the condition alone would.
        assert_eq!(
            wait(&folder, &q, Some(Duration::from_millis(20)), FAST).unwrap(),
            None
        );
        let mut q = Query::new(Condition::Listed(Scope::All));
        q.statuses = vec!["draft".into()];
        assert_eq!(ids(&q.matches(&folder).unwrap()), ["DCV-kkkk"]);
    }

    #[test]
    fn the_fallback_reads_again_without_a_change() {
        let (d, _folder) = folder();
        let mut w = Watch::new(d.path(), Duration::from_millis(30));
        assert!(w.due());
        assert!(!w.due());
        std::thread::sleep(Duration::from_millis(40));
        assert!(w.due());
        ticket(d.path(), "DCV-kkkk New", "status: todo\n");
        assert!(w.due());
        assert!(!w.due());
        w.again();
        assert!(w.due());
    }

    #[test]
    fn durations_read_as_people_write_them() {
        assert_eq!(duration("30m").unwrap(), Duration::from_secs(1800));
        assert_eq!(duration("2h").unwrap(), Duration::from_secs(7200));
        assert_eq!(duration("1d").unwrap(), Duration::from_secs(86400));
        assert!(duration("soon").is_err());
        assert!(duration("-5m").is_err());
    }
}
