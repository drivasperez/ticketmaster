//! A folder of tickets: reading them, and every change tk makes to it.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use anyhow::{Context, bail};
use serde::Serialize;

use crate::config::Config;
use crate::id;
use crate::note;

/// A ticket as read from its note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Ticket {
    /// Its name, such as `DCV-kqzv` (or an older `DCV-42`).
    pub id: String,
    pub title: String,
    pub status: Option<String>,
    pub kind: Option<String>,
    /// Its priority, in a folder that has priorities.
    pub priority: Option<String>,
    /// When it was created, as written in front matter.
    pub created: Option<String>,
    /// The name of the ticket this one is part of, from front matter's
    /// `parent`, which is usually a link such as `"[[DCV-kqzv Title]]"`.
    pub parent: Option<String>,
    /// The names of the tickets that must close before this one can start,
    /// from front matter's `blocked_by` links.
    pub blocked_by: Vec<String>,
    /// Who has claimed it, or did the work once it's closed.
    pub assignee: Option<String>,
    /// When it was claimed, as `tk claim` wrote it.
    pub claimed: Option<String>,
    /// Its place in its assignee's queue, 1 first, while it's offered to
    /// them: front matter's `queue`.
    pub queue: Option<u32>,
    pub path: PathBuf,
}

/// The front-matter field holding a ticket's place in its assignee's queue.
pub const QUEUE: &str = "queue";

/// What a note without an author is told.
pub const NOTE_AUTHOR: &str = "say who is writing the note with --as NAME or TK_AS";

/// The front-matter field listing a ticket's blockers.
pub const BLOCKED_BY: &str = "blocked_by";

/// Whether `claim` may take a ticket another agent holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Steal {
    No,
    Yes,
}

/// Whether `claim` may take a ticket that waits on an open blocker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blockers {
    Refuse,
    Ignore,
}

/// Where `enqueue` puts tickets in a queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// After everything already queued.
    End,
    /// At this place, 1 first; past the end means at the end.
    At(usize),
}

/// Whether `claim` may take a ticket offered to another agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offers {
    Respect,
    Ignore,
}

/// Why `claim` turned a ticket down when another one should be picked
/// instead: someone else holds it, or it waits on an open blocker. `tk`
/// exits with `REFUSED_EXIT` for it, so an agent can tell it from a mistake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

/// The exit code for a claim `Refused`.
pub const REFUSED_EXIT: u8 = 3;

/// What `release` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Released {
    pub ticket: Ticket,
    /// Who held it.
    pub from: String,
}

/// What `claim` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Claimed {
    pub ticket: Ticket,
    /// Who held it before, when it was stolen.
    pub from: Option<String>,
}

/// An open ticket someone has claimed, as `tk claims` shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Claim {
    pub ticket: Ticket,
    /// The last note's first line, such as `2026-12-04 15:20Z claude-2: Found it.`
    pub last_note: Option<String>,
    /// Whether it has gone longer than `stale_claim` without a note.
    pub stale: bool,
}

/// A markdown note in the folder that isn't a ticket, because it has no id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Stray {
    pub path: PathBuf,
}

/// A markdown note in the folder that couldn't be read, such as one that
/// isn't UTF-8. It's left out of every list rather than failing the read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unreadable {
    pub path: PathBuf,
    /// Why it couldn't be read.
    pub error: String,
}

/// What reading the folder found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scan {
    pub tickets: Vec<Ticket>,
    /// Notes with no id.
    pub strays: Vec<Stray>,
    /// Notes that couldn't be read.
    pub unreadable: Vec<Unreadable>,
}

pub struct Folder {
    pub dir: PathBuf,
    pub config: Config,
}

/// What `tk new` is asked to make.
pub struct NewTicket<'a> {
    pub title: &'a str,
    pub kind: &'a str,
    pub status: Option<&'a str>,
    /// Default: the folder's new_priority, if it has one.
    pub priority: Option<&'a str>,
    pub tags: &'a [String],
    pub body: &'a str,
    /// A ticket this one is part of, named any way `find` accepts.
    pub parent: Option<&'a str>,
}

/// Whether a new ticket starts from its kind's template, or gets only the
/// body, as a kind with no template does. The folder's footer goes in
/// either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Template {
    Use,
    Skip,
}

/// Where a folder keeps its templates, one `<kind>.md` per kind.
pub const TEMPLATES: &str = ".tk/templates";

/// Which tickets `list` gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Open,
    All,
}

/// Whether `doctor` only reports, or also fixes what it can.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fix {
    Report,
    Apply,
}

/// Something wrong in the folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "problem", rename_all = "snake_case")]
pub enum Problem {
    /// Several notes have the same id.
    Duplicate {
        id: String,
        paths: Vec<PathBuf>,
    },
    /// A note in the folder has no id.
    NoId {
        path: PathBuf,
    },
    /// A note in the folder can't be read, so it's left out of every list.
    Unreadable {
        path: PathBuf,
        error: String,
    },
    UnknownStatus {
        path: PathBuf,
        status: String,
    },
    NoStatus {
        path: PathBuf,
    },
    UnknownKind {
        path: PathBuf,
        kind: String,
    },
    UnknownPriority {
        path: PathBuf,
        priority: String,
    },
    /// A `[[link]]` names a ticket no note in the folder has.
    BrokenLink {
        path: PathBuf,
        target: String,
    },
    /// A ticket's `parent` names no ticket in the folder.
    MissingParent {
        path: PathBuf,
        parent: String,
    },
    /// A ticket's `blocked_by` names no ticket in the folder.
    MissingBlocker {
        path: PathBuf,
        blocker: String,
    },
    /// Tickets that block each other round in a circle, so none can start.
    BlockerCycle {
        ids: Vec<String>,
    },
    /// A note iCloud has evicted to save space, so tk can't read it: only
    /// its placeholder, `.Name.md.icloud`, is in the folder.
    NotDownloaded {
        path: PathBuf,
    },
    /// A claim with no claim or note for longer than `stale_claim`.
    StaleClaim {
        path: PathBuf,
        assignee: String,
        /// When it was last touched: claimed or noted.
        since: String,
    },
    /// An offer (an `assignee` without `claimed`) nobody has taken, with no
    /// change to the note for longer than `stale_claim`.
    StaleOffer {
        path: PathBuf,
        assignee: String,
        /// When the note last changed.
        since: String,
    },
    /// A closed ticket that still has `claimed`, which closing it should
    /// have cleared. `tk doctor --fix` clears it.
    ClosedClaim {
        path: PathBuf,
        status: String,
    },
    /// A ticket with a place in a queue that isn't offered to anyone: it's
    /// claimed, closed or has no assignee, so the place means nothing.
    StrayQueue {
        path: PathBuf,
        queue: String,
    },
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = |p: &PathBuf| {
            p.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        };
        match self {
            Problem::Duplicate { id, paths } => write!(
                f,
                "{id} is used by {}",
                paths.iter().map(name).collect::<Vec<_>>().join(" and ")
            ),
            Problem::NoId { path } => write!(f, "{}: no id", name(path)),
            Problem::Unreadable { path, error } => {
                write!(f, "{}: can't be read ({error})", name(path))
            }
            Problem::UnknownStatus { path, status } => {
                write!(f, "{}: status {status:?} isn't in the config", name(path))
            }
            Problem::NoStatus { path } => write!(f, "{}: no status", name(path)),
            Problem::UnknownKind { path, kind } => {
                write!(f, "{}: kind {kind:?} isn't in the config", name(path))
            }
            Problem::UnknownPriority { path, priority } => {
                write!(
                    f,
                    "{}: priority {priority:?} isn't in the config",
                    name(path)
                )
            }
            Problem::BrokenLink { path, target } => {
                write!(f, "{}: [[{target}]] names no ticket here", name(path))
            }
            Problem::MissingParent { path, parent } => {
                write!(f, "{}: parent {parent} names no ticket here", name(path))
            }
            Problem::MissingBlocker { path, blocker } => {
                write!(f, "{}: blocker {blocker} names no ticket here", name(path))
            }
            Problem::BlockerCycle { ids } => {
                let mut round = ids.clone();
                round.extend(ids.first().cloned());
                write!(
                    f,
                    "{} block each other in a circle: {}",
                    ids.join(", "),
                    round.join(" ← ")
                )
            }
            Problem::NotDownloaded { path } => write!(
                f,
                "{}.md isn't downloaded from iCloud, so tk can't read it; run `brctl download {:?}`",
                evicted_name(path).unwrap_or_default(),
                path.display().to_string()
            ),
            Problem::StaleClaim {
                path,
                assignee,
                since,
            } => write!(
                f,
                "{}: claimed by {assignee} with nothing since {since}; probably abandoned (`tk release` or `tk claim --steal`)",
                name(path)
            ),
            Problem::StaleOffer {
                path,
                assignee,
                since,
            } => write!(
                f,
                "{}: offered to {assignee} and not taken since {since} (`tk release` withdraws the offer)",
                name(path)
            ),
            Problem::ClosedClaim { path, status } => write!(
                f,
                "{}: {status} but still has `claimed` (`tk doctor --fix` clears it)",
                name(path)
            ),
            Problem::StrayQueue { path, queue } => write!(
                f,
                "{}: has queue {queue} but isn't offered to anyone (`tk set ID queue=` removes it)",
                name(path)
            ),
        }
    }
}

/// What `set` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Set {
    pub ticket: Ticket,
    pub changes: Vec<FieldChange>,
}

/// One field `set` changed, and what it was before (if it was there).
/// `to` is `None` when the field was removed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FieldChange {
    pub field: String,
    pub from: Option<String>,
    pub to: Option<String>,
}

/// What `doctor --fix` did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Fixed {
    /// Notes given a new name.
    pub renamed: Vec<Renamed>,
    /// Closed tickets whose leftover `claimed` was cleared.
    pub unclaimed: Vec<PathBuf>,
}

/// A note `doctor --fix` renamed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Renamed {
    pub from: PathBuf,
    pub to: PathBuf,
    pub id: String,
}

/// Something that draws the random part of an id. Tests pass their own.
pub type Draw<'a> = &'a mut dyn FnMut() -> String;

impl Folder {
    pub fn open(dir: &Path) -> anyhow::Result<Folder> {
        Ok(Folder {
            dir: dir.to_owned(),
            config: Config::read(dir)?,
        })
    }

    /// The markdown notes directly in the folder (not below it).
    fn notes(&self) -> anyhow::Result<Vec<PathBuf>> {
        let mut out = Vec::new();
        let entries = fs::read_dir(&self.dir)
            .with_context(|| format!("can't read {}", self.dir.display()))?;
        for entry in entries {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == "md") && path.is_file() {
                out.push(path);
            }
        }
        out.sort();
        Ok(out)
    }

    /// The placeholders of notes iCloud has evicted (`.Name.md.icloud`),
    /// which tk can't read until they're downloaded.
    fn evicted(&self) -> anyhow::Result<Vec<PathBuf>> {
        let mut out = Vec::new();
        let entries = fs::read_dir(&self.dir)
            .with_context(|| format!("can't read {}", self.dir.display()))?;
        for entry in entries {
            let path = entry?.path();
            if evicted_name(&path).is_some() && path.is_file() {
                out.push(path);
            }
        }
        out.sort();
        Ok(out)
    }

    /// The first word of each evicted note's name, lowercased: the ticket
    /// name it most likely has.
    fn evicted_ids(&self) -> anyhow::Result<Vec<String>> {
        Ok(self
            .evicted()?
            .iter()
            .filter_map(|p| evicted_name(p))
            .filter_map(|n| n.split(' ').next().map(str::to_ascii_lowercase))
            .collect())
    }

    /// Every ticket, every note that has no id, and every note that can't be
    /// read. One bad note (renamed away mid-read, mid-sync, not UTF-8)
    /// doesn't fail the rest: a note that's gone is left out, and one that
    /// can't be read is reported.
    pub fn scan(&self) -> anyhow::Result<Scan> {
        let mut scan = Scan::default();
        for path in self.notes()? {
            let text = match fs::read_to_string(&path) {
                Ok(text) => text,
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) => {
                    scan.unreadable.push(Unreadable {
                        path,
                        error: e.to_string(),
                    });
                    continue;
                }
            };
            match read_ticket(&path, &text) {
                Some(t) => scan.tickets.push(t),
                None => scan.strays.push(Stray { path }),
            }
        }
        Ok(scan)
    }

    /// Tickets in list order: by status as the config orders them, then by
    /// priority, most important first, then oldest first.
    pub fn list(&self, scope: Scope) -> anyhow::Result<Vec<Ticket>> {
        let mut tickets = self.scan()?.tickets;
        if scope == Scope::Open {
            tickets.retain(|t| !self.config.is_closed(t.status.as_deref()));
        }
        self.sort(&mut tickets);
        Ok(tickets)
    }

    /// Puts tickets in list order, as `list` gives them.
    pub fn sort(&self, tickets: &mut [Ticket]) {
        tickets.sort_by(|a, b| {
            let key = |t: &Ticket| {
                (
                    self.config.status_rank(t.status.as_deref()),
                    self.config.priority_rank(t.priority.as_deref()),
                    t.created.clone(),
                )
            };
            key(a)
                .cmp(&key(b))
                .then_with(|| id::natural(&a.id).cmp(&id::natural(&b.id)))
        });
    }

    /// The ticket a reference names: its full id, or the part after the
    /// prefix, in any case, or a prefix of that part that no other ticket
    /// shares (`kq` for `DCV-kqzv`), or no other open ticket shares when
    /// the ticket is open. A whole name wins over a prefix. Numbered names
    /// match only whole.
    pub fn find(&self, reference: &str) -> anyhow::Result<Ticket> {
        let tickets = self.scan()?.tickets;
        let want = id::suffix(&self.config.prefix, reference).to_ascii_lowercase();
        let how = |t: &Ticket| {
            id::matches(
                &want,
                &id::suffix(&self.config.prefix, &t.id).to_ascii_lowercase(),
            )
        };
        let (whole, mut prefixed): (Vec<_>, Vec<_>) = tickets
            .into_iter()
            .filter(|t| how(t) != id::Match::None)
            .partition(|t| how(t) == id::Match::Whole);
        if !whole.is_empty() {
            return match whole.len() {
                1 => Ok(whole.into_iter().next().unwrap()),
                n => bail!(
                    "{reference} names {n} tickets; run `tk doctor` to sort out the duplicate"
                ),
            };
        }
        // As jj passes over hidden commits, a prefix several tickets share
        // names the one that's open when the others are closed.
        let open: Vec<usize> = (0..prefixed.len())
            .filter(|&i| !self.config.is_closed(prefixed[i].status.as_deref()))
            .collect();
        match prefixed.len() {
            0 => {
                let evicted = self.evicted()?.into_iter().find(|p| {
                    evicted_name(p)
                        .and_then(|n| n.split(' ').next().map(str::to_owned))
                        .is_some_and(|w| {
                            id::suffix(&self.config.prefix, &w).to_ascii_lowercase() == want
                        })
                });
                match evicted {
                    Some(p) => bail!(
                        "{} may be {}.md, which isn't downloaded from iCloud; run `brctl download {:?}` and try again",
                        self.config.bare(reference),
                        evicted_name(&p).unwrap_or_default(),
                        p.display().to_string()
                    ),
                    None => bail!(
                        "no ticket {} in {}",
                        self.config.bare(reference),
                        self.dir.display()
                    ),
                }
            }
            1 => Ok(prefixed.remove(0)),
            _ if open.len() == 1 => Ok(prefixed.remove(open[0])),
            n => {
                prefixed.sort_by_key(|t| id::natural(&t.id));
                let candidates: Vec<String> = prefixed
                    .iter()
                    .map(|t| format!("  {} {}", self.config.bare(&t.id), t.title))
                    .collect();
                bail!(
                    "{reference} could be any of {n} tickets; type more of the name:\n{}",
                    candidates.join("\n")
                )
            }
        }
    }

    /// Makes a new ticket from its kind's template and returns it.
    pub fn create(&self, new: &NewTicket, draw: Draw) -> anyhow::Result<Ticket> {
        self.create_with(new, Template::Use, draw)
    }

    /// The template for a kind: `.tk/templates/<kind>.md` if there is one,
    /// else the config's `[templates]` entry.
    pub fn template(&self, kind: &str) -> anyhow::Result<Option<String>> {
        let path = self.dir.join(TEMPLATES).join(format!("{kind}.md"));
        match fs::read_to_string(&path) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == ErrorKind::NotFound => {
                Ok(self.config.templates.get(kind).cloned())
            }
            Err(e) => Err(e).with_context(|| format!("can't read {}", path.display())),
        }
    }

    /// Makes a new ticket and returns it, using its kind's template or not.
    pub fn create_with(
        &self,
        new: &NewTicket,
        template: Template,
        draw: Draw,
    ) -> anyhow::Result<Ticket> {
        self.config.check_kind(new.kind)?;
        let status = new.status.unwrap_or(&self.config.new_status);
        self.config.check_status(status)?;
        let priority = new.priority.or(self.config.new_priority.as_deref());
        if let Some(p) = priority {
            self.config.check_priority(p)?;
        }
        let title = id::file_title(new.title);
        if title.is_empty() {
            bail!("the title is empty");
        }
        let parent = new.parent.map(|p| self.find(p)).transpose()?;
        let mut tags = self.config.tags.clone();
        for tag in new.tags {
            note::check_value(tag).map_err(anyhow::Error::msg)?;
            if !tags.contains(tag) {
                tags.push(tag.clone());
            }
        }
        let template = match template {
            Template::Use => self.template(new.kind)?,
            Template::Skip => None,
        };
        let _lock = Lock::take(&self.dir)?;
        let taken = self.taken()?;
        let name = self.fresh_id(&taken, draw);
        let mut text = String::from("---\n");
        text.push_str(&format!("id: {name}\n"));
        text.push_str(&format!("status: {}\n", note::quote(status)));
        text.push_str(&format!("kind: {}\n", note::quote(new.kind)));
        if let Some(p) = priority {
            text.push_str(&format!("priority: {}\n", note::quote(p)));
        }
        text.push_str(&format!("created: {}\n", now()));
        if let Some(p) = &parent {
            text.push_str(&format!("parent: {}\n", note::quote(&parent_link(p))));
        }
        if !tags.is_empty() {
            text.push_str("tags:\n");
            for tag in &tags {
                text.push_str(&format!("  - {}\n", note::quote(tag)));
            }
        }
        text.push_str("---\n");
        text.push_str(&fill(
            template.as_deref(),
            new.body,
            self.config.footer.as_deref(),
        ));
        let path = self.dir.join(format!("{name} {title}.md"));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .with_context(|| format!("can't create {}", path.display()))?;
        file.write_all(text.as_bytes())?;
        Ok(read_ticket(&path, &text).expect("a new ticket has an id"))
    }

    /// The ids in use, lowercased, and the names of every note.
    fn taken(&self) -> anyhow::Result<Vec<String>> {
        let Scan {
            tickets,
            strays,
            unreadable,
        } = self.scan()?;
        let mut taken: Vec<String> = tickets.iter().map(|t| t.id.to_ascii_lowercase()).collect();
        // A stray named like a ticket holds that name too, so adopting it
        // later can keep it, as does a note that can't be read, which may
        // well be a ticket.
        let paths = strays
            .into_iter()
            .map(|s| s.path)
            .chain(unreadable.into_iter().map(|u| u.path));
        for path in paths {
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                && let Some(word) = stem.split(' ').next()
            {
                taken.push(word.to_ascii_lowercase());
            }
        }
        // So does a note iCloud has evicted, which tk can't read.
        taken.extend(self.evicted_ids()?);
        Ok(taken)
    }

    fn fresh_id(&self, taken: &[String], draw: Draw) -> String {
        loop {
            let name = id::join(&self.config.prefix, &draw());
            if !taken.contains(&name.to_ascii_lowercase()) {
                return name;
            }
        }
    }

    /// Sets front-matter fields on a ticket, checking status and kind, and
    /// says what each was before.
    pub fn set(&self, reference: &str, fields: &[(String, String)]) -> anyhow::Result<Set> {
        let _lock = Lock::take(&self.dir)?;
        let ticket = self.find(reference)?;
        let mut text = fs::read_to_string(&ticket.path)?;
        let mut changes = Vec::new();
        for (key, value) in fields {
            note::check_value(value).map_err(anyhow::Error::msg)?;
            changes.push(FieldChange {
                field: key.clone(),
                from: match key.as_str() {
                    "tags" => Some(note::list(&text, key).join(", ")).filter(|t| !t.is_empty()),
                    _ => note::field(&text, key),
                },
                to: Some(value.clone()),
            });
            match key.as_str() {
                "id" => bail!("a ticket's id doesn't change; `tk doctor --fix` renames duplicates"),
                "created" => bail!("created records when the ticket was made"),
                BLOCKED_BY => bail!("use `tk block` and `tk unblock` to change blocked_by"),
                "status" | "kind" if value.is_empty() => {
                    bail!("every ticket needs a {key}, so it can't be removed")
                }
                "tags" => {}
                _ if value.is_empty() => {
                    check_field_name(key)?;
                    changes.last_mut().expect("pushed above").to = None;
                    text = note::remove_field(&text, key);
                    continue;
                }
                _ => {}
            }
            match key.as_str() {
                "status" => self.config.check_status(value)?,
                "kind" => self.config.check_kind(value)?,
                "priority" => self.config.check_priority(value)?,
                QUEUE if !value.parse::<u32>().is_ok_and(|n| n > 0) => {
                    bail!("queue is a place in a queue, 1 first, not {value:?}")
                }
                "parent" => {
                    let link = self.parent_value(&ticket, value)?;
                    changes.last_mut().expect("pushed above").to = Some(link.clone());
                    text = note::set_field(&text, key, &link);
                    continue;
                }
                "tags" => {
                    let tags: Vec<String> = value
                        .split(',')
                        .map(|t| t.trim().to_owned())
                        .filter(|t| !t.is_empty())
                        .collect();
                    text = note::set_list(&text, key, &tags);
                    continue;
                }
                _ => check_field_name(key)?,
            }
            text = note::set_field(&text, key, value);
        }
        // Closing a ticket ends its claim and takes it out of its queue;
        // `assignee` stays as a record of who did the work.
        let closed = fields.iter().any(|(k, _)| k == "status")
            && self
                .config
                .is_closed(note::field(&text, "status").as_deref());
        if closed && let Some(claimed) = note::field(&text, "claimed") {
            text = note::remove_field(&text, "claimed");
            changes.push(FieldChange {
                field: "claimed".into(),
                from: Some(claimed),
                to: None,
            });
        }
        // A place in one agent's queue means nothing in another's, so
        // handing the ticket to someone else, unless the same call places
        // it, takes it out.
        let reassigned = note::field(&text, "assignee") != ticket.assignee
            && !fields.iter().any(|(k, _)| k == QUEUE);
        if (closed || reassigned)
            && let Some(place) = note::field(&text, QUEUE)
        {
            text = note::remove_field(&text, QUEUE);
            changes.push(FieldChange {
                field: QUEUE.into(),
                from: Some(place),
                to: None,
            });
        }
        replace_note(&ticket.path, &text)?;
        Ok(Set {
            ticket: read_ticket(&ticket.path, &text).expect("setting fields keeps the id"),
            changes,
        })
    }

    /// Adds a note by `author`, stamped `stamp`, to a ticket's `## Notes`
    /// section, making the section above the footer's heading if it's
    /// missing. Only that section changes.
    pub fn note(
        &self,
        reference: &str,
        author: &str,
        text: &str,
        stamp: &str,
    ) -> anyhow::Result<Ticket> {
        let author = signer(author, NOTE_AUTHOR)?;
        if text.trim().is_empty() {
            bail!("the note is empty");
        }
        let _lock = Lock::take(&self.dir)?;
        let ticket = self.find(reference)?;
        let before = fs::read_to_string(&ticket.path)?;
        let entry = note::note_entry(stamp, author, text);
        let after = note::add_note(&before, &entry, &self.footer_heading());
        replace_note(&ticket.path, &after)?;
        Ok(ticket)
    }

    /// The first line of the folder's footer when it's a heading, such as
    /// `## Related`, which is also what a footer-less folder assumes.
    fn footer_heading(&self) -> String {
        self.config
            .footer
            .as_deref()
            .and_then(|f| f.lines().find(|l| !l.trim().is_empty()))
            .filter(|l| l.starts_with('#'))
            .unwrap_or("## Related")
            .trim()
            .to_owned()
    }

    /// What `set` writes for `parent=value`: a link to the ticket `value`
    /// names. (An empty value removes the field before this.) A ticket can't be its own parent, or its own parent's.
    fn parent_value(&self, ticket: &Ticket, value: &str) -> anyhow::Result<String> {
        let parent = self.find(value)?;
        let tickets = self.scan()?.tickets;
        let mut up = Some(parent.id.clone());
        let mut steps = 0;
        while let Some(id) = up {
            if id.eq_ignore_ascii_case(&ticket.id) {
                bail!(
                    "{} is part of {}, so it can't be its parent",
                    self.config.bare(&parent.id),
                    self.config.bare(&ticket.id)
                );
            }
            steps += 1;
            if steps > tickets.len() {
                break;
            }
            up = tickets
                .iter()
                .find(|t| t.id.eq_ignore_ascii_case(&id))
                .and_then(|t| t.parent.clone());
        }
        Ok(parent_link(&parent))
    }

    /// The tickets whose parent is `id`, open or not, in list order.
    pub fn children(&self, id: &str) -> anyhow::Result<Vec<Ticket>> {
        Ok(self
            .list(Scope::All)?
            .into_iter()
            .filter(|t| {
                t.parent
                    .as_ref()
                    .is_some_and(|p| p.eq_ignore_ascii_case(id))
            })
            .collect())
    }

    /// Everything wrong in the folder.
    pub fn problems(&self) -> anyhow::Result<Vec<Problem>> {
        self.problems_at(jiff::Timestamp::now())
    }

    /// Everything wrong in the folder, judging claims as stale at `now`.
    pub fn problems_at(&self, now: jiff::Timestamp) -> anyhow::Result<Vec<Problem>> {
        let Scan {
            tickets,
            strays,
            unreadable,
        } = self.scan()?;
        let mut problems = Vec::new();
        let mut by_id: Vec<(String, Vec<PathBuf>)> = Vec::new();
        for t in &tickets {
            let key = t.id.to_ascii_lowercase();
            match by_id.iter_mut().find(|(k, _)| *k == key) {
                Some((_, paths)) => paths.push(t.path.clone()),
                None => by_id.push((key, vec![t.path.clone()])),
            }
        }
        for (_, paths) in by_id.into_iter().filter(|(_, p)| p.len() > 1) {
            let id = tickets
                .iter()
                .find(|t| t.path == paths[0])
                .unwrap()
                .id
                .clone();
            problems.push(Problem::Duplicate { id, paths });
        }
        for stray in strays {
            problems.push(Problem::NoId { path: stray.path });
        }
        for u in unreadable {
            problems.push(Problem::Unreadable {
                path: u.path,
                error: u.error,
            });
        }
        let evicted = self.evicted()?;
        for path in &evicted {
            problems.push(Problem::NotDownloaded { path: path.clone() });
        }
        // An evicted note is probably a ticket; links to it aren't broken.
        let evicted_ids = self.evicted_ids()?;
        let known = |name: &str| {
            tickets.iter().any(|o| o.id.eq_ignore_ascii_case(name))
                || evicted_ids.contains(&name.to_ascii_lowercase())
        };
        for t in &tickets {
            match &t.status {
                None => problems.push(Problem::NoStatus {
                    path: t.path.clone(),
                }),
                Some(s) if self.config.check_status(s).is_err() => {
                    problems.push(Problem::UnknownStatus {
                        path: t.path.clone(),
                        status: s.clone(),
                    })
                }
                Some(_) => {}
            }
            if let Some(k) = &t.kind
                && self.config.check_kind(k).is_err()
            {
                problems.push(Problem::UnknownKind {
                    path: t.path.clone(),
                    kind: k.clone(),
                });
            }
            // A folder without priorities leaves the field alone.
            if let Some(p) = &t.priority
                && !self.config.priorities.is_empty()
                && self.config.check_priority(p).is_err()
            {
                problems.push(Problem::UnknownPriority {
                    path: t.path.clone(),
                    priority: p.clone(),
                });
            }
        }
        // Obsidian matches link targets in any case.
        let stems: Vec<String> = self
            .notes()?
            .iter()
            .filter_map(|p| p.file_stem().and_then(|s| s.to_str()).map(str::to_owned))
            .chain(evicted.iter().filter_map(|p| evicted_name(p)))
            .map(|s| s.to_lowercase())
            .collect();
        for t in &tickets {
            // A parent that names no ticket is reported once, as that.
            let missing_parent = t.parent.as_ref().filter(|p| !known(p));
            if let Some(parent) = missing_parent {
                problems.push(Problem::MissingParent {
                    path: t.path.clone(),
                    parent: parent.clone(),
                });
            }
            // So is a blocker that names no ticket.
            let missing_blockers: Vec<&String> =
                t.blocked_by.iter().filter(|b| !known(b)).collect();
            for blocker in &missing_blockers {
                problems.push(Problem::MissingBlocker {
                    path: t.path.clone(),
                    blocker: (*blocker).clone(),
                });
            }
            let text = fs::read_to_string(&t.path)?;
            for target in note::links(&text) {
                let first = target.split(' ').next();
                if missing_parent.is_some_and(|p| first == Some(p))
                    || missing_blockers.iter().any(|b| first == Some(b.as_str()))
                {
                    continue;
                }
                if first.is_some_and(|w| id::is_name(&self.config.prefix, w))
                    && !stems.iter().any(|s| *s == target.to_lowercase())
                {
                    problems.push(Problem::BrokenLink {
                        path: t.path.clone(),
                        target: target.to_owned(),
                    });
                }
            }
        }
        for ids in blocker_cycles(&tickets) {
            problems.push(Problem::BlockerCycle { ids });
        }
        let stale = self.config.stale_claim()?;
        for t in tickets.iter().filter(|t| self.is_claimed(t)) {
            let since = last_touched(t)?;
            if now.duration_since(since) > stale {
                problems.push(Problem::StaleClaim {
                    path: t.path.clone(),
                    assignee: t.assignee.clone().unwrap_or_default(),
                    since: since.round(jiff::Unit::Second)?.to_string(),
                });
            }
        }
        for t in tickets.iter().filter(|t| self.is_offered(t)) {
            let since = offered_since(t);
            if now.duration_since(since) > stale {
                problems.push(Problem::StaleOffer {
                    path: t.path.clone(),
                    assignee: t.assignee.clone().unwrap_or_default(),
                    since: since.round(jiff::Unit::Second)?.to_string(),
                });
            }
        }
        for t in tickets.iter().filter(|t| self.is_closed_but_claimed(t)) {
            problems.push(Problem::ClosedClaim {
                path: t.path.clone(),
                status: t.status.clone().unwrap_or_default(),
            });
        }
        for t in tickets.iter().filter(|t| !self.is_offered(t)) {
            let text = fs::read_to_string(&t.path)?;
            if let Some(queue) = note::field(&text, QUEUE) {
                problems.push(Problem::StrayQueue {
                    path: t.path.clone(),
                    queue,
                });
            }
        }
        problems.sort_by_key(|p| match p {
            Problem::Duplicate { .. } => 0,
            Problem::NoId { .. } | Problem::Unreadable { .. } => 1,
            _ => 2,
        });
        Ok(problems)
    }

    /// Fixes what can be fixed without judgement: notes with no id get one,
    /// and of tickets sharing an id, all but the oldest get new ones. Links
    /// to a renamed note in the folder are rewritten. Closed tickets lose a
    /// leftover `claimed`.
    pub fn fix(&self, draw: Draw) -> anyhow::Result<Fixed> {
        let _lock = Lock::take(&self.dir)?;
        let mut renamed = Vec::new();
        let mut unclaimed = Vec::new();
        let Scan {
            tickets,
            strays,
            unreadable,
        } = self.scan()?;
        let mut taken: Vec<String> = tickets.iter().map(|t| t.id.to_ascii_lowercase()).collect();
        // A note that can't be read may well be a ticket, so its name stays
        // taken, as `taken` keeps it for new tickets.
        for u in &unreadable {
            if let Some(word) = stem(&u.path).split(' ').next() {
                taken.push(word.to_ascii_lowercase());
            }
        }
        taken.extend(self.evicted_ids()?);

        // Duplicates: the oldest keeps the id, by created, then by when the
        // file was last changed, then by name, so every machine agrees.
        let mut groups: Vec<Vec<&Ticket>> = Vec::new();
        for t in &tickets {
            match groups
                .iter_mut()
                .find(|g| g[0].id.eq_ignore_ascii_case(&t.id))
            {
                Some(g) => g.push(t),
                None => groups.push(vec![t]),
            }
        }
        for mut group in groups.into_iter().filter(|g| g.len() > 1) {
            group.sort_by_key(|t| (t.created.clone(), modified(&t.path), t.path.clone()));
            for t in &group[1..] {
                let name = self.fresh_id(&taken, draw);
                taken.push(name.to_ascii_lowercase());
                let text = fs::read_to_string(&t.path)?;
                renamed.push(self.rename(&t.path, &t.id, &name, &text)?);
            }
        }

        for stray in strays {
            let text = fs::read_to_string(&stray.path)?;
            let stem = stem(&stray.path);
            // A note already named like a ticket keeps that name if it's free.
            let named = stem
                .split(' ')
                .next()
                .filter(|w| id::is_name(&self.config.prefix, w))
                .filter(|w| !taken.contains(&w.to_ascii_lowercase()))
                .map(str::to_owned);
            let name = named.unwrap_or_else(|| self.fresh_id(&taken, draw));
            taken.push(name.to_ascii_lowercase());
            let mut text = note::set_field(&text, "id", &name);
            if note::field(&text, "status").is_none() {
                text = note::set_field(&text, "status", &self.config.new_status);
            }
            if note::field(&text, "created").is_none() {
                text = note::set_field(&text, "created", &now());
            }
            text = self.with_config_tags(&text);
            renamed.push(self.rename(&stray.path, &name, &name, &text)?);
        }

        // Renames above keep front matter, so read each note afresh at its
        // current path.
        for t in self.scan()?.tickets {
            if self.is_closed_but_claimed(&t) {
                let text = fs::read_to_string(&t.path)?;
                replace_note(&t.path, &note::remove_field(&text, "claimed"))?;
                unclaimed.push(t.path);
            }
        }
        Ok(Fixed { renamed, unclaimed })
    }

    /// Whether a closed ticket still has `claimed`, which closing it clears.
    fn is_closed_but_claimed(&self, t: &Ticket) -> bool {
        t.claimed.is_some() && self.config.is_closed(t.status.as_deref())
    }

    /// Moves a note from elsewhere into the folder as a ticket.
    pub fn adopt(&self, path: &Path, kind: Option<&str>, draw: Draw) -> anyhow::Result<Ticket> {
        if let Some(k) = kind {
            self.config.check_kind(k)?;
        }
        let text =
            fs::read_to_string(path).with_context(|| format!("can't read {}", path.display()))?;
        let _lock = Lock::take(&self.dir)?;
        let taken = self.taken()?;
        let name = self.fresh_id(&taken, draw);
        let mut text = note::set_field(&text, "id", &name);
        match note::field(&text, "status") {
            Some(s) => self.config.check_status(&s)?,
            None => text = note::set_field(&text, "status", &self.config.new_status),
        }
        if let Some(k) = kind {
            text = note::set_field(&text, "kind", k);
        }
        if note::field(&text, "created").is_none() {
            text = note::set_field(&text, "created", &now());
        }
        text = self.with_config_tags(&text);
        let title = id::file_title(strip_name(&stem(path), &self.config.prefix));
        let target = self.dir.join(format!("{name} {title}.md"));
        if target.exists() {
            bail!("{} already exists", target.display());
        }
        replace_note(&target, &text)?;
        fs::remove_file(path)?;
        Ok(read_ticket(&target, &text).expect("an adopted note has an id"))
    }

    fn with_config_tags(&self, text: &str) -> String {
        let mut tags = note::list(text, "tags");
        let before = tags.len();
        for tag in &self.config.tags {
            if !tags.contains(tag) {
                tags.push(tag.clone());
            }
        }
        if tags.len() == before {
            text.to_owned()
        } else {
            note::set_list(text, "tags", &tags)
        }
    }

    /// Gives the note at `path`, whose new text is `text`, the id `name`:
    /// sets it in front matter, renames the file so it starts with the name,
    /// and rewrites links to it from the folder's other notes. If the new
    /// file name is taken, it fails before writing anything, so the id and
    /// the file name never disagree.
    fn rename(&self, path: &Path, old: &str, name: &str, text: &str) -> anyhow::Result<Renamed> {
        let old_stem = stem(path);
        let title = strip_name(&old_stem, &self.config.prefix);
        let title = if title.is_empty() || title == old {
            String::new()
        } else {
            format!(" {title}")
        };
        let new_stem = format!("{name}{title}");
        let to = path.with_file_name(format!("{new_stem}.md"));
        if to != path && to.exists() {
            bail!("{} already exists", to.display());
        }
        replace_note(path, &note::set_field(text, "id", name))?;
        if to != path {
            fs::rename(path, &to)?;
            for other in self.notes()? {
                // A note that can't be read (gone, not UTF-8) has no links
                // tk could rewrite, and mustn't stop the rename half done.
                let Ok(text) = fs::read_to_string(&other) else {
                    continue;
                };
                let new = note::rewrite_links(&text, &old_stem, &new_stem);
                if new != text {
                    replace_note(&other, &new)?;
                }
            }
        }
        Ok(Renamed {
            from: path.to_owned(),
            to,
            id: name.to_owned(),
        })
    }
}

/// Dependencies and claims: what can start, and who is on what.
impl Folder {
    /// Whether someone holds the ticket: it's open and has an assignee and
    /// `claimed`. A closed ticket keeps its assignee as a record of who did
    /// it.
    pub fn is_claimed(&self, t: &Ticket) -> bool {
        t.assignee.is_some() && t.claimed.is_some() && !self.config.is_closed(t.status.as_deref())
    }

    /// Whether the ticket is offered to an agent: it's open and has an
    /// assignee but no `claimed`. The agent takes it with `claim`; others
    /// can't, and `ready` leaves it out for them.
    pub fn is_offered(&self, t: &Ticket) -> bool {
        t.assignee.is_some() && t.claimed.is_none() && !self.config.is_closed(t.status.as_deref())
    }

    /// The blockers of `t` that are still open, by name. A blocker that
    /// names no ticket counts as open, since nothing says it's done.
    pub fn open_blockers(&self, t: &Ticket, tickets: &[Ticket]) -> Vec<String> {
        t.blocked_by
            .iter()
            .filter(|b| {
                tickets
                    .iter()
                    .find(|o| o.id.eq_ignore_ascii_case(b))
                    .is_none_or(|o| !self.config.is_closed(o.status.as_deref()))
            })
            .cloned()
            .collect()
    }

    /// Whether an agent can pick `t` up now, judged among `all` the
    /// folder's tickets: it's open, its status isn't before `new_status`
    /// (so not a draft), nobody holds it and it isn't in the claimed
    /// status, its blockers are all closed, and it has no open children (a
    /// parent with open children is an umbrella, not work).
    pub fn is_ready(&self, t: &Ticket, all: &[Ticket]) -> bool {
        self.is_ready_for(t, all, None)
    }

    /// Whether `me` can pick `t` up now: as `is_ready`, but a ticket offered
    /// to `me` counts too.
    pub fn is_ready_for(&self, t: &Ticket, all: &[Ticket], me: Option<&str>) -> bool {
        let c = &self.config;
        let mine = me.is_some_and(|me| self.is_offered(t) && t.assignee.as_deref() == Some(me));
        let status = t.status.as_deref();
        let claimed = c.claimed_status();
        !c.is_closed(status)
            && c.status_rank(status) >= c.status_rank(Some(&c.new_status))
            && (t.assignee.is_none() || mine)
            // A folder whose only open status is new_status claims into it.
            && (claimed == c.new_status || status != Some(claimed))
            && self.open_blockers(t, all).is_empty()
            && !all.iter().any(|o| {
                o.parent.as_ref().is_some_and(|p| p.eq_ignore_ascii_case(&t.id))
                    && !c.is_closed(o.status.as_deref())
            })
    }

    /// The tickets `is_ready` accepts, in list order: what an agent can
    /// pick up now.
    pub fn ready(&self) -> anyhow::Result<Vec<Ticket>> {
        self.ready_for(None)
    }

    /// The tickets `is_ready_for` accepts for `me`, in list order: what's
    /// unassigned and ready, and what's offered to `me`.
    /// `me`'s queue comes first, in its order.
    pub fn ready_for(&self, me: Option<&str>) -> anyhow::Result<Vec<Ticket>> {
        let all = self.list(Scope::All)?;
        let mut ready: Vec<Ticket> = all
            .iter()
            .filter(|t| self.is_ready_for(t, &all, me))
            .cloned()
            .collect();
        if let Some(me) = me {
            self.mine_first(&mut ready, me);
        }
        Ok(ready)
    }

    /// Moves `me`'s tickets to the front of `tickets`, which are in list
    /// order: those `me` holds, then `me`'s queue in its order, then the
    /// rest as they were.
    pub fn mine_first(&self, tickets: &mut [Ticket], me: &str) {
        tickets.sort_by_key(|t| self.mine_rank(t, me));
    }

    /// Where `mine_first` puts a ticket: what `me` holds, then `me`'s
    /// queue by place, those with no place (offered with `tk set`) last,
    /// then everything else.
    pub fn mine_rank(&self, t: &Ticket, me: &str) -> (u8, u32) {
        if t.assignee.as_deref() != Some(me) {
            (3, 0)
        } else if self.is_claimed(t) {
            (0, 0)
        } else if self.is_offered(t) {
            t.queue.map_or((2, 0), |n| (1, n))
        } else {
            (3, 0)
        }
    }

    /// `name`'s queue: the open tickets offered to `name`, by place, then
    /// those with no place in list order.
    pub fn queue_of(&self, name: &str) -> anyhow::Result<Vec<Ticket>> {
        let mut queue: Vec<Ticket> = self
            .list(Scope::Open)?
            .into_iter()
            .filter(|t| self.is_offered(t) && t.assignee.as_deref() == Some(name))
            .collect();
        self.mine_first(&mut queue, name);
        Ok(queue)
    }

    /// Puts tickets in `name`'s queue at `place`, in the order given,
    /// moving any already there, and numbers the whole queue from 1 again.
    /// A ticket that isn't offered to `name` yet is offered to them. Fails,
    /// changing nothing, if a ticket is closed or `name` holds it, and
    /// with `Refused` if someone else holds it or it's offered to someone
    /// else. Returns the queue.
    pub fn enqueue(
        &self,
        references: &[String],
        name: &str,
        place: Place,
    ) -> anyhow::Result<Vec<Ticket>> {
        let name = signer(name, "say whose queue it is with --as NAME or TK_AS")?;
        let _lock = Lock::take(&self.dir)?;
        let mut picked: Vec<Ticket> = Vec::new();
        for reference in references {
            let t = self.find(reference)?;
            let bare = self.config.bare(&t.id);
            if self.config.is_closed(t.status.as_deref()) {
                bail!(
                    "{bare} is {}; only open tickets can be queued",
                    t.status.as_deref().unwrap_or("closed")
                );
            }
            match t.assignee.as_deref() {
                Some(holder) if self.is_claimed(&t) && holder == name => {
                    bail!(
                        "{bare} is already claimed by {name}; a queue holds what you'll take next"
                    )
                }
                Some(holder) if self.is_claimed(&t) => {
                    return Err(Refused(format!(
                        "{bare} is claimed by {holder}; pick another with `tk ready`"
                    ))
                    .into());
                }
                Some(offered) if offered != name => {
                    return Err(Refused(format!(
                        "{bare} is offered to {offered}; pick another with `tk ready`"
                    ))
                    .into());
                }
                _ => {}
            }
            if !picked.iter().any(|p| p.id == t.id) {
                picked.push(t);
            }
        }
        let mut queue = self.queue_of(name)?;
        queue.retain(|t| !picked.iter().any(|p| p.id == t.id));
        let at = match place {
            Place::End => queue.len(),
            Place::At(n) => n.saturating_sub(1).min(queue.len()),
        };
        queue.splice(at..at, picked);
        for (n, t) in queue.iter().enumerate() {
            let n = u32::try_from(n + 1)?;
            if t.assignee.as_deref() == Some(name) && t.queue == Some(n) {
                continue;
            }
            let mut text = fs::read_to_string(&t.path)?;
            text = note::set_field(&text, "assignee", name);
            text = note::set_field(&text, QUEUE, &n.to_string());
            replace_note(&t.path, &text)?;
        }
        self.queue_of(name)
    }

    /// Open tickets with an open blocker, each with those blockers.
    pub fn blocked(&self) -> anyhow::Result<Vec<(Ticket, Vec<String>)>> {
        let all = self.list(Scope::All)?;
        Ok(all
            .iter()
            .filter(|t| !self.config.is_closed(t.status.as_deref()))
            .map(|t| (t.clone(), self.open_blockers(t, &all)))
            .filter(|(_, b)| !b.is_empty())
            .collect())
    }

    /// The tickets `id` blocks, open or not, in list order.
    pub fn blocks(&self, id: &str) -> anyhow::Result<Vec<Ticket>> {
        Ok(self
            .list(Scope::All)?
            .into_iter()
            .filter(|t| t.blocked_by.iter().any(|b| b.eq_ignore_ascii_case(id)))
            .collect())
    }

    /// Records that `blocker` must close before the ticket can start, as a
    /// link in its `blocked_by`. Refuses a ticket blocking itself, directly
    /// or round a circle. Blocking twice changes nothing.
    pub fn block(&self, reference: &str, blocker: &str) -> anyhow::Result<Ticket> {
        let _lock = Lock::take(&self.dir)?;
        let ticket = self.find(reference)?;
        let blocker = self.find(blocker)?;
        if ticket.id.eq_ignore_ascii_case(&blocker.id) {
            bail!("{} can't block itself", self.config.bare(&ticket.id));
        }
        let tickets = self.scan()?.tickets;
        // Walk what the blocker waits on; reaching the ticket is a circle.
        let mut todo = vec![blocker.id.clone()];
        let mut seen: Vec<String> = Vec::new();
        while let Some(id) = todo.pop() {
            if id.eq_ignore_ascii_case(&ticket.id) {
                bail!(
                    "{} already waits on {}, so it can't block it",
                    self.config.bare(&blocker.id),
                    self.config.bare(&ticket.id)
                );
            }
            if seen.iter().any(|s| s.eq_ignore_ascii_case(&id)) {
                continue;
            }
            seen.push(id.clone());
            if let Some(t) = tickets.iter().find(|t| t.id.eq_ignore_ascii_case(&id)) {
                todo.extend(t.blocked_by.iter().cloned());
            }
        }
        if ticket
            .blocked_by
            .iter()
            .any(|b| b.eq_ignore_ascii_case(&blocker.id))
        {
            return Ok(ticket);
        }
        let text = fs::read_to_string(&ticket.path)?;
        let mut items = note::list(&text, BLOCKED_BY);
        items.push(parent_link(&blocker));
        let text = note::set_list(&text, BLOCKED_BY, &items);
        replace_note(&ticket.path, &text)?;
        Ok(read_ticket(&ticket.path, &text).expect("blocking keeps the id"))
    }

    /// Takes `blocker` out of the ticket's `blocked_by`, and the field with
    /// it when it was the last. `blocker` may name a ticket that's gone.
    pub fn unblock(&self, reference: &str, blocker: &str) -> anyhow::Result<Ticket> {
        let _lock = Lock::take(&self.dir)?;
        let ticket = self.find(reference)?;
        let name = match self.find(blocker) {
            Ok(b) => b.id,
            Err(_) => blocker.to_owned(),
        };
        let text = fs::read_to_string(&ticket.path)?;
        let items = note::list(&text, BLOCKED_BY);
        let kept: Vec<String> = items
            .iter()
            .filter(|i| !parent_name(i).is_some_and(|n| n.eq_ignore_ascii_case(&name)))
            .cloned()
            .collect();
        if kept.len() == items.len() {
            bail!(
                "{} isn't blocked by {}",
                self.config.bare(&ticket.id),
                self.config.bare(&name)
            );
        }
        let text = if kept.is_empty() {
            note::remove_field(&text, BLOCKED_BY)
        } else {
            note::set_list(&text, BLOCKED_BY, &kept)
        };
        replace_note(&ticket.path, &text)?;
        Ok(read_ticket(&ticket.path, &text).expect("unblocking keeps the id"))
    }

    /// Claims an open ticket for `name`: sets its status to the config's
    /// claimed status, `assignee` to `name` and `claimed` to now, all under
    /// the folder's lock. Fails if someone else holds it, unless stealing,
    /// which records whom it was taken from in a note stamped `stamp`. Fails
    /// if it's offered to someone else, unless `offers` is `Ignore`, and if
    /// it waits on an open blocker, unless `blockers` is `Ignore`.
    #[allow(clippy::too_many_arguments)]
    pub fn claim(
        &self,
        reference: &str,
        name: &str,
        steal: Steal,
        blockers: Blockers,
        offers: Offers,
        stamp: &str,
    ) -> anyhow::Result<Claimed> {
        let name = signer(name, "say who is claiming it with --as NAME or TK_AS")?;
        let _lock = Lock::take(&self.dir)?;
        let ticket = self.find(reference)?;
        if self.config.is_closed(ticket.status.as_deref()) {
            bail!(
                "{} is {}; only open tickets can be claimed",
                self.config.bare(&ticket.id),
                ticket.status.as_deref().unwrap_or("closed")
            );
        }
        if let Some(offered) = ticket.assignee.as_deref()
            && offered != name
            && self.is_offered(&ticket)
            && offers == Offers::Respect
        {
            return Err(Refused(format!(
                "{} is offered to {offered}; pick another with `tk ready`, or take it anyway with --force",
                self.config.bare(&ticket.id)
            ))
            .into());
        }
        let from = match &ticket.assignee {
            Some(holder) if holder != name && ticket.claimed.is_some() => match steal {
                Steal::No => {
                    return Err(Refused(format!(
                        "{} is claimed by {holder}{}; pick another with `tk ready`, or take it with `tk claim --steal` if it was abandoned",
                        self.config.bare(&ticket.id),
                        ticket
                            .claimed
                            .as_deref()
                            .map(|c| format!(" since {c}"))
                            .unwrap_or_default()
                    ))
                    .into());
                }
                Steal::Yes => Some(holder.clone()),
            },
            _ => None,
        };
        if blockers == Blockers::Refuse {
            let tickets = self.scan()?.tickets;
            let open = self.open_blockers(&ticket, &tickets);
            if !open.is_empty() {
                return Err(Refused(format!(
                    "{} waits on {}, still open; pick another with `tk ready`, or claim it anyway with --force",
                    self.config.bare(&ticket.id),
                    self.config.bare_list(&open)
                ))
                .into());
            }
        }
        let mut text = fs::read_to_string(&ticket.path)?;
        text = note::set_field(&text, "status", self.config.claimed_status());
        text = note::set_field(&text, "assignee", name);
        text = note::set_field(&text, "claimed", &now());
        text = note::remove_field(&text, QUEUE);
        if let Some(holder) = &from {
            let entry = note::note_entry(stamp, name, &format!("Took this over from {holder}."));
            text = note::add_note(&text, &entry, &self.footer_heading());
        }
        replace_note(&ticket.path, &text)?;
        Ok(Claimed {
            ticket: read_ticket(&ticket.path, &text).expect("claiming keeps the id"),
            from,
        })
    }

    /// Lets go of a claim on behalf of `by`, who needn't be the holder (an
    /// agent that died can't release its own): clears `assignee` and
    /// `claimed`, puts the status back to `new_status` if it's the claimed
    /// status, and notes who released it from whom, stamped `stamp`. Fails,
    /// changing nothing, on a ticket nobody holds.
    pub fn release(&self, reference: &str, by: &str, stamp: &str) -> anyhow::Result<Released> {
        let by = signer(by, "say who is releasing it with --as NAME or TK_AS")?;
        let _lock = Lock::take(&self.dir)?;
        let ticket = self.find(reference)?;
        if self.config.is_closed(ticket.status.as_deref()) {
            bail!(
                "{} is closed; its assignee stays as a record of who did it",
                self.config.bare(&ticket.id)
            );
        }
        let Some(holder) = ticket.assignee.clone() else {
            bail!("{} isn't claimed", self.config.bare(&ticket.id));
        };
        let mut text = fs::read_to_string(&ticket.path)?;
        if ticket.status.as_deref() == Some(self.config.claimed_status()) {
            text = note::set_field(&text, "status", &self.config.new_status);
        }
        text = note::remove_field(&text, "assignee");
        text = note::remove_field(&text, "claimed");
        text = note::remove_field(&text, QUEUE);
        let what = if self.is_offered(&ticket) {
            format!("Offer to {holder} withdrawn by {by}.")
        } else {
            let since = ticket
                .claimed
                .as_deref()
                .map(|c| format!(" since {c}"))
                .unwrap_or_default();
            format!("Released by {by} (held by {holder}{since}).")
        };
        let entry = note::note_entry(stamp, by, &what);
        text = note::add_note(&text, &entry, &self.footer_heading());
        replace_note(&ticket.path, &text)?;
        Ok(Released {
            ticket: read_ticket(&ticket.path, &text).expect("releasing keeps the id"),
            from: holder,
        })
    }

    /// Open claimed tickets in list order, with each one's last note and
    /// whether it looks abandoned at `now`.
    pub fn claims_at(&self, now: jiff::Timestamp) -> anyhow::Result<Vec<Claim>> {
        let stale = self.config.stale_claim()?;
        let mut out = Vec::new();
        for t in self.list(Scope::Open)? {
            if !self.is_claimed(&t) {
                continue;
            }
            let text = fs::read_to_string(&t.path)?;
            out.push(Claim {
                last_note: note::last_note(&text),
                stale: now.duration_since(last_touched(&t)?) > stale,
                ticket: t,
            });
        }
        Ok(out)
    }

    pub fn claims(&self) -> anyhow::Result<Vec<Claim>> {
        self.claims_at(jiff::Timestamp::now())
    }
}

/// When a claimed ticket was last touched: the later of when it was claimed
/// and its last note, or when its file changed if it has neither.
fn last_touched(t: &Ticket) -> anyhow::Result<jiff::Timestamp> {
    let text = fs::read_to_string(&t.path)?;
    let claimed = t
        .claimed
        .as_deref()
        .and_then(|c| c.parse::<jiff::Timestamp>().ok());
    let noted = note::last_note(&text).and_then(|n| note_time(&n));
    Ok(claimed
        .into_iter()
        .chain(noted)
        .max()
        .or_else(|| modified(&t.path).and_then(|m| jiff::Timestamp::try_from(m).ok()))
        .unwrap_or_else(jiff::Timestamp::now))
}

/// When an offer was made, as near as the notes tell: when its note last
/// changed, since setting `assignee` leaves no other record.
fn offered_since(t: &Ticket) -> jiff::Timestamp {
    modified(&t.path)
        .and_then(|m| jiff::Timestamp::try_from(m).ok())
        .unwrap_or_else(jiff::Timestamp::now)
}

/// The name `--as` or `TK_AS` gave, trimmed, for signing a note or a claim.
/// Fails with `missing` when it's blank, and when it has a line break, which
/// would split the note's `- STAMP NAME: text` line or start a new key in
/// front matter.
fn signer<'a>(name: &'a str, missing: &str) -> anyhow::Result<&'a str> {
    let name = name.trim();
    if name.is_empty() {
        bail!("{missing}");
    }
    if name.contains(['\n', '\r']) {
        bail!("{name:?} has a line break; a name is one line");
    }
    Ok(name)
}

/// The time a note entry was stamped: UTC when the stamp ends in `Z`, as
/// `note_stamp` writes it, or else local time, as older notes have it.
fn note_time(entry: &str) -> Option<jiff::Timestamp> {
    let stamp = entry.get(..16)?;
    let civil = jiff::civil::DateTime::strptime("%Y-%m-%d %H:%M", stamp).ok()?;
    let zone = if entry[16..].starts_with('Z') {
        jiff::tz::TimeZone::UTC
    } else {
        jiff::tz::TimeZone::system()
    };
    civil.to_zoned_datetime(zone).ok().map(|z| z.timestamp())
}

/// Every circle of blockers, each once, as names starting from the
/// smallest: `[A, B]` means A waits on B and B waits on A.
fn blocker_cycles(tickets: &[Ticket]) -> Vec<Vec<String>> {
    let index = |name: &str| tickets.iter().position(|t| t.id.eq_ignore_ascii_case(name));
    let edges: Vec<Vec<usize>> = tickets
        .iter()
        .map(|t| t.blocked_by.iter().filter_map(|b| index(b)).collect())
        .collect();
    #[derive(Clone, Copy, PartialEq)]
    enum Seen {
        Not,
        OnPath,
        Done,
    }
    let mut seen = vec![Seen::Not; tickets.len()];
    let mut cycles: Vec<Vec<String>> = Vec::new();
    for start in 0..tickets.len() {
        if seen[start] != Seen::Not {
            continue;
        }
        seen[start] = Seen::OnPath;
        // Each step on the path, with the next of its edges to follow.
        let mut path: Vec<(usize, usize)> = vec![(start, 0)];
        while let Some(top) = path.last_mut() {
            let node = top.0;
            let Some(&to) = edges[node].get(top.1) else {
                seen[node] = Seen::Done;
                path.pop();
                continue;
            };
            top.1 += 1;
            match seen[to] {
                Seen::Not => {
                    seen[to] = Seen::OnPath;
                    path.push((to, 0));
                }
                Seen::OnPath => {
                    let from = path.iter().position(|(n, _)| *n == to).unwrap_or(0);
                    let mut ids: Vec<String> = path[from..]
                        .iter()
                        .map(|(n, _)| tickets[*n].id.clone())
                        .collect();
                    let first = (0..ids.len()).min_by_key(|&i| &ids[i]).unwrap_or(0);
                    ids.rotate_left(first);
                    if !cycles.contains(&ids) {
                        cycles.push(ids);
                    }
                }
                Seen::Done => {}
            }
        }
    }
    cycles
}

/// The ticket a note is, if its front matter gives it an id. The title is
/// front matter's `title`, or else the file's name with the id taken off.
pub fn read_ticket(path: &Path, text: &str) -> Option<Ticket> {
    let id = note::field(text, "id")?;
    let stem = stem(path);
    let title = note::field(text, "title").unwrap_or_else(|| {
        stem.strip_prefix(&id)
            .unwrap_or(&stem)
            .trim_start_matches([' ', '-', ':'])
            .to_owned()
    });
    Some(Ticket {
        id,
        title,
        status: note::field(text, "status"),
        kind: note::field(text, "kind"),
        priority: note::field(text, "priority"),
        created: note::field(text, "created"),
        parent: note::field(text, "parent").and_then(|p| parent_name(&p)),
        blocked_by: note::list(text, BLOCKED_BY)
            .iter()
            .filter_map(|b| parent_name(b))
            .collect(),
        assignee: note::field(text, "assignee"),
        claimed: note::field(text, "claimed"),
        queue: note::field(text, QUEUE).and_then(|q| q.parse().ok()),
        path: path.to_owned(),
    })
}

/// The ticket name in a `parent` value: the first word of its link, or of
/// the value itself when it isn't a link.
fn parent_name(value: &str) -> Option<String> {
    let target = note::links(value).into_iter().next().unwrap_or(value);
    target.split_whitespace().next().map(str::to_owned)
}

/// The link a child's `parent` holds: `[[DCV-kqzv Title]]`, naming the
/// parent's note.
fn parent_link(parent: &Ticket) -> String {
    format!("[[{}]]", stem(&parent.path))
}

/// The name of the note an iCloud placeholder stands for: `DCV-kqzv Title`
/// for `.DCV-kqzv Title.md.icloud`.
fn evicted_name(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    let name = name.strip_prefix('.')?.strip_suffix(".md.icloud")?;
    (!name.is_empty()).then(|| name.to_owned())
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_owned()
}

/// A note's name without a leading ticket name: `DCV-37 Review mode` gives
/// `Review mode`.
fn strip_name<'a>(stem: &'a str, prefix: &str) -> &'a str {
    match stem.split_once(' ') {
        Some((first, rest)) if id::is_name(prefix, first) => rest.trim(),
        None if id::is_name(prefix, stem) => "",
        _ => stem,
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// The time in UTC to the minute, as notes are stamped: `2026-12-04 15:20Z`.
pub fn note_stamp() -> String {
    stamp_of(jiff::Timestamp::now())
}

/// A note stamp for `t`.
pub fn stamp_of(t: jiff::Timestamp) -> String {
    t.strftime("%Y-%m-%d %H:%MZ").to_string()
}

fn now() -> String {
    jiff::Timestamp::now()
        .round(jiff::Unit::Second)
        .unwrap_or_else(|_| jiff::Timestamp::now())
        .to_string()
}

/// Fails unless `key` could be a front-matter field's name.
fn check_field_name(key: &str) -> anyhow::Result<()> {
    if key.is_empty()
        || !key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        bail!("{key:?} isn't a field name");
    }
    Ok(())
}

/// Held while tk changes the folder, so two tk processes don't hand out the
/// same id or lose each other's edits: an OS advisory lock on `.tk.lock`.
/// The file stays; the lock goes when the `Lock` drops or the process dies,
/// so a crashed tk never leaves the folder locked.
struct Lock {
    _file: File,
}

const LOCK: &str = ".tk.lock";
const WAIT: Duration = Duration::from_secs(5);

impl Lock {
    fn take(dir: &Path) -> anyhow::Result<Lock> {
        let path = dir.join(LOCK);
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .with_context(|| format!("can't open {}", path.display()))?;
        let start = std::time::Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Lock { _file: file }),
                Err(TryLockError::WouldBlock) => {
                    if start.elapsed() > WAIT {
                        bail!(
                            "another tk is changing {} (it holds {})",
                            dir.display(),
                            path.display()
                        );
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(TryLockError::Error(e)) => {
                    return Err(e).with_context(|| format!("can't lock {}", path.display()));
                }
            }
        }
    }
}

/// Replaces the note at `path` with `text` all at once: writes a temporary
/// file beside it (a dotfile not ending in `.md`, so scans pass it by) and
/// renames it over the note. A reader sees the old note or the new one,
/// never half of either. Callers hold the folder's lock.
fn replace_note(path: &Path, text: &str) -> anyhow::Result<()> {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let tmp = dir.join(format!(
        ".{name}.{}-{}.tk-tmp",
        std::process::id(),
        COUNT.fetch_add(1, Ordering::Relaxed)
    ));
    let write = || -> std::io::Result<()> {
        let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        file.write_all(text.as_bytes())?;
        if let Ok(meta) = fs::metadata(path) {
            file.set_permissions(meta.permissions())?;
        }
        file.sync_all()?;
        fs::rename(&tmp, path)
    };
    write().map_err(|e| {
        let _ = fs::remove_file(&tmp);
        anyhow::Error::new(e).context(format!("can't write {}", path.display()))
    })
}

/// A new ticket's text below its front matter: the template with `{body}`
/// replaced by the body (only the first marker), or the body then the
/// template when it has no marker, and then the folder's footer. The
/// template holds what's specific to the kind; the footer is what every
/// ticket gets.
fn fill(template: Option<&str>, body: &str, footer: Option<&str>) -> String {
    const MARKER: &str = "{body}";
    let body = body.trim();
    let text = match template {
        Some(t) if t.contains(MARKER) => t.replacen(MARKER, body, 1),
        Some(t) if !body.is_empty() => format!("{body}\n\n{}", t.trim_start_matches('\n')),
        Some(t) => t.to_owned(),
        None => body.to_owned(),
    };
    let text = text.trim_start_matches('\n').trim_end();
    let footer = footer.unwrap_or("").trim_start_matches('\n').trim_end();
    let text = match (text.is_empty(), footer.is_empty()) {
        (true, true) => return String::new(),
        (false, true) => text.to_owned(),
        (true, false) => footer.to_owned(),
        (false, false) => format!("{text}\n\n{footer}"),
    };
    format!("{text}\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder() -> (tempfile::TempDir, Folder) {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::starter("DCV");
        config.tags = vec!["dcv/ticket".into()];
        config.footer = Some("## Related\n\n- [[dcv]]".into());
        std::fs::write(
            dir.path().join(crate::config::FILE),
            toml::to_string(&config).unwrap(),
        )
        .unwrap();
        let folder = Folder::open(dir.path()).unwrap();
        (dir, folder)
    }

    /// Draws the given strings in turn.
    fn draws(names: &[&str]) -> impl FnMut() -> String {
        let mut names: Vec<String> = names.iter().rev().map(|s| s.to_string()).collect();
        move || names.pop().expect("drew more than expected")
    }

    fn new<'a>(title: &'a str, kind: &'a str) -> NewTicket<'a> {
        NewTicket {
            title,
            kind,
            status: None,
            priority: None,
            tags: &[],
            body: "",
            parent: None,
        }
    }

    #[test]
    fn a_new_ticket_is_a_note_named_by_its_id() {
        let (_d, folder) = folder();
        let tags = ["ai-written".to_string()];
        let t = folder
            .create(
                &NewTicket {
                    title: "Fix: the thing/other",
                    kind: "bug",
                    status: None,
                    priority: None,
                    tags: &tags,
                    body: "It breaks.\n",
                    parent: None,
                },
                &mut draws(&["kqzv"]),
            )
            .unwrap();
        assert_eq!(t.id, "DCV-kqzv");
        assert_eq!(t.status.as_deref(), Some("todo"));
        assert_eq!(t.title, "Fix - the thing-other");
        assert_eq!(
            t.path.file_name().unwrap(),
            "DCV-kqzv Fix - the thing-other.md"
        );
        let text = fs::read_to_string(&t.path).unwrap();
        assert!(text.starts_with("---\nid: DCV-kqzv\nstatus: todo\nkind: bug\ncreated: "));
        assert!(text.contains(
            "tags:\n  - dcv/ticket\n  - ai-written\n---\nIt breaks.\n\n## Related\n\n- [[dcv]]\n"
        ));
    }

    #[test]
    fn the_body_fills_the_first_marker_or_goes_first() {
        let t = "## Steps\n\n{body}\n\n## Expected\n\n{body}\n";
        assert_eq!(
            fill(Some(t), "Click.\n", None),
            "## Steps\n\nClick.\n\n## Expected\n\n{body}\n"
        );
        assert_eq!(
            fill(Some("{body}\n\n## Related\n"), "", None),
            "## Related\n"
        );
        assert_eq!(
            fill(Some("## Related\n\n- [[dcv]]"), "It breaks.", None),
            "It breaks.\n\n## Related\n\n- [[dcv]]\n"
        );
        assert_eq!(fill(Some("## Related\n"), "", None), "## Related\n");
        assert_eq!(fill(None, " It breaks. \n", None), "It breaks.\n");
        assert_eq!(fill(None, "", None), "");
    }

    #[test]
    fn the_footer_comes_after_the_template_and_the_body() {
        let footer = Some("\n## Related\n\n- [[dcv]]\n\n");
        assert_eq!(
            fill(
                Some("## Steps\n\n{body}\n\n## Expected\n"),
                "Click.",
                footer
            ),
            "## Steps\n\nClick.\n\n## Expected\n\n## Related\n\n- [[dcv]]\n"
        );
        assert_eq!(
            fill(Some("A design doc first."), "A page.", footer),
            "A page.\n\nA design doc first.\n\n## Related\n\n- [[dcv]]\n"
        );
        assert_eq!(
            fill(None, "It breaks.", footer),
            "It breaks.\n\n## Related\n\n- [[dcv]]\n"
        );
        assert_eq!(fill(None, "", footer), "## Related\n\n- [[dcv]]\n");
        assert_eq!(fill(None, "", Some("  \n")), "");
    }

    #[test]
    fn a_new_ticket_starts_from_its_kinds_template() {
        let (_d, mut folder) = folder();
        fs::create_dir_all(folder.dir.join(TEMPLATES)).unwrap();
        fs::write(
            folder.dir.join(TEMPLATES).join("bug.md"),
            "## Steps\n\n{body}\n\n## Expected\n\n## Actual\n",
        )
        .unwrap();
        folder.config.templates.insert(
            "design".into(),
            "The first deliverable is a design doc.".into(),
        );
        let text = |t: Ticket| {
            let text = fs::read_to_string(&t.path).unwrap();
            text.split_once("\n---\n").unwrap().1.to_owned()
        };

        let bug = NewTicket {
            body: "Open the page.",
            ..new("Broken", "bug")
        };
        // The template comes first, then the folder's footer.
        let t = folder.create(&bug, &mut draws(&["aaaa"])).unwrap();
        assert_eq!(
            text(t),
            "## Steps\n\nOpen the page.\n\n## Expected\n\n## Actual\n\n## Related\n\n- [[dcv]]\n"
        );

        let design = NewTicket {
            body: "A new page.",
            ..new("Page", "design")
        };
        let t = folder.create(&design, &mut draws(&["bbbb"])).unwrap();
        assert_eq!(
            text(t),
            "A new page.\n\nThe first deliverable is a design doc.\n\n## Related\n\n- [[dcv]]\n"
        );

        // A kind with no template gets only the footer, and so does skipping
        // the template.
        let feature = NewTicket {
            body: "Wanted.",
            ..new("Thing", "feature")
        };
        let t = folder.create(&feature, &mut draws(&["cccc"])).unwrap();
        assert_eq!(text(t), "Wanted.\n\n## Related\n\n- [[dcv]]\n");
        let t = folder
            .create_with(&bug, Template::Skip, &mut draws(&["dddd"]))
            .unwrap();
        assert_eq!(text(t), "Open the page.\n\n## Related\n\n- [[dcv]]\n");
    }

    #[test]
    fn a_new_ticket_draws_again_when_its_id_is_taken() {
        let (_d, folder) = folder();
        folder
            .create(&new("One", "bug"), &mut draws(&["kqzv"]))
            .unwrap();
        // An older numbered ticket and a stray named like a ticket count too.
        fs::write(
            folder.dir.join("DCV-mmmm Old.md"),
            "---\nid: DCV-mmmm\nstatus: done\n---\n",
        )
        .unwrap();
        fs::write(
            folder.dir.join("DCV-nnnn From the phone.md"),
            "No front matter\n",
        )
        .unwrap();
        let t = folder
            .create(
                &new("Two", "bug"),
                &mut draws(&["KQZV", "mmmm", "nnnn", "lxyz"]),
            )
            .unwrap();
        assert_eq!(t.id, "DCV-lxyz");
    }

    #[test]
    fn new_tickets_made_at_once_get_different_ids() {
        let (_d, folder) = folder();
        let folder = std::sync::Arc::new(folder);
        // Every thread draws the same ids in the same order, so only the
        // lock keeps them apart.
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let folder = folder.clone();
                std::thread::spawn(move || {
                    let title = format!("Ticket {i}");
                    let mut d = draws(&[
                        "kkkk", "llll", "mmmm", "nnnn", "oooo", "pppp", "qqqq", "rrrr",
                    ]);
                    folder.create(&new(&title, "bug"), &mut d).unwrap().id
                })
            })
            .collect();
        let mut ids: Vec<String> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 8);
    }

    #[test]
    fn status_and_kind_must_be_in_the_config() {
        let (_d, folder) = folder();
        let err = folder
            .create(&new("X", "chore"), &mut draws(&["kqzv"]))
            .unwrap_err();
        assert!(err.to_string().contains("bug, feature, design"), "{err}");
        let t = folder
            .create(&new("X", "bug"), &mut draws(&["kqzv"]))
            .unwrap();
        let err = folder
            .set(&t.id, &[("status".into(), "in-progress".into())])
            .unwrap_err();
        assert!(
            err.to_string().contains("draft, todo, doing, done"),
            "{err}"
        );
    }

    #[test]
    fn set_changes_front_matter_and_leaves_the_prose() {
        let (_d, folder) = folder();
        let t = folder
            .create(
                &NewTicket {
                    body: "Line one.\nstatus: not front matter\n",
                    ..new("X", "bug")
                },
                &mut draws(&["kqzv"]),
            )
            .unwrap();
        let before = fs::read_to_string(&t.path).unwrap();
        let t = folder
            .set(
                "kqzv",
                &[
                    ("status".into(), "doing".into()),
                    ("threads".into(), "t31".into()),
                ],
            )
            .unwrap();
        // It says what each field was, so a mistake is easy to reverse.
        let was: Vec<_> = t
            .changes
            .iter()
            .map(|c| (c.field.as_str(), c.from.as_deref()))
            .collect();
        assert_eq!(was, [("status", Some("todo")), ("threads", None)]);
        let t = t.ticket;
        assert_eq!(t.status.as_deref(), Some("doing"));
        let after = fs::read_to_string(&t.path).unwrap();
        assert_eq!(
            after,
            before
                .replace("status: todo", "status: doing")
                .replace("  - dcv/ticket\n---", "  - dcv/ticket\nthreads: t31\n---")
        );
    }

    #[test]
    fn an_empty_value_removes_the_field_and_leaves_every_other_byte() {
        let (_d, folder) = folder();
        let front = "kind: bug\nparent: \"[[DCV-mmmm Big]]\"\nthreads:  t31 \r\npriority: p1\n";
        ticket(&folder, "DCV-kkkk Job", "todo", front);
        let path = folder.find("kkkk").unwrap().path;
        let before = fs::read_to_string(&path).unwrap();
        let set = folder
            .set(
                "kkkk",
                &[
                    ("parent".into(), String::new()),
                    ("threads".into(), String::new()),
                    ("missing".into(), String::new()),
                ],
            )
            .unwrap();
        let after = fs::read_to_string(&path).unwrap();
        assert_eq!(
            after,
            before
                .replace("parent: \"[[DCV-mmmm Big]]\"\n", "")
                .replace("threads:  t31 \r\n", "")
        );
        assert_eq!(set.ticket.parent, None);
        // Each removal says what was there, and that it's gone.
        let changes: Vec<_> = set
            .changes
            .iter()
            .map(|c| (c.field.as_str(), c.from.as_deref(), c.to.as_deref()))
            .collect();
        assert_eq!(
            changes,
            [
                ("parent", Some("[[DCV-mmmm Big]]"), None),
                ("threads", Some("t31"), None),
                ("missing", None, None),
            ]
        );
    }

    #[test]
    fn fields_a_ticket_needs_refuse_to_be_removed() {
        let (_d, folder) = folder();
        ticket(
            &folder,
            "DCV-kkkk Job",
            "todo",
            "kind: bug\ncreated: 2026-12-01T00:00:00Z\n",
        );
        let path = folder.find("kkkk").unwrap().path;
        let before = fs::read_to_string(&path).unwrap();
        for field in ["id", "status", "kind", "created", BLOCKED_BY] {
            // Even alongside a field that could go, nothing is written.
            let err = folder
                .set(
                    "kkkk",
                    &[("kind".into(), "bug".into()), (field.into(), String::new())],
                )
                .unwrap_err();
            assert!(!err.to_string().is_empty(), "{field}");
            assert_eq!(fs::read_to_string(&path).unwrap(), before, "{field}");
        }
    }

    #[test]
    fn empty_tags_stay_as_an_empty_list() {
        let (_d, folder) = folder();
        let t = folder
            .create(&new("X", "bug"), &mut draws(&["kqzv"]))
            .unwrap();
        let before = fs::read_to_string(&t.path).unwrap();
        let set = folder
            .set("kqzv", &[("tags".into(), String::new())])
            .unwrap();
        assert_eq!(set.changes[0].to.as_deref(), Some(""));
        let after = fs::read_to_string(&t.path).unwrap();
        assert_eq!(
            after,
            before.replace("tags:\n  - dcv/ticket\n", "tags: []\n")
        );
        assert!(note::list(&after, "tags").is_empty());
    }

    #[test]
    fn a_ticket_is_found_by_any_form_of_its_name() {
        let (_d, folder) = folder();
        folder
            .create(&new("X", "bug"), &mut draws(&["kqzv"]))
            .unwrap();
        fs::write(
            folder.dir.join("DCV-42 Old.md"),
            "---\nid: DCV-42\nstatus: done\n---\n",
        )
        .unwrap();
        for r in ["DCV-kqzv", "dcv-KQZV", "kqzv"] {
            assert_eq!(folder.find(r).unwrap().id, "DCV-kqzv");
        }
        assert_eq!(folder.find("42").unwrap().title, "Old");
        assert!(folder.find("zzzz").is_err());
    }

    #[test]
    fn a_unique_prefix_finds_a_ticket() {
        let (_d, folder) = folder();
        folder
            .create(&new("One", "bug"), &mut draws(&["kqzv"]))
            .unwrap();
        folder
            .create(&new("Two", "bug"), &mut draws(&["kxyz"]))
            .unwrap();
        for r in ["kq", "KQ", "DCV-kq", "dcv-kqz"] {
            assert_eq!(folder.find(r).unwrap().title, "One", "{r}");
        }
        assert_eq!(folder.find("kx").unwrap().title, "Two");
        assert!(folder.find("kqa").is_err());
        assert!(folder.find("").is_err());
        assert!(folder.find("DCV-").is_err());
    }

    #[test]
    fn an_ambiguous_prefix_lists_the_candidates() {
        let (_d, folder) = folder();
        folder
            .create(&new("One", "bug"), &mut draws(&["kqzv"]))
            .unwrap();
        folder
            .create(&new("Two", "bug"), &mut draws(&["kqab"]))
            .unwrap();
        let e = folder.find("kq").unwrap_err().to_string();
        assert!(e.contains("could be any of 2"), "{e}");
        assert!(e.contains("\n  kqab Two"), "{e}");
        assert!(e.contains("\n  kqzv One"), "{e}");
    }

    #[test]
    fn a_prefix_shared_with_closed_tickets_names_the_open_one() {
        let (_d, folder) = folder();
        ticket(&folder, "DCV-kqzv Open", "todo", "");
        ticket(&folder, "DCV-kqab Closed", "done", "");
        ticket(&folder, "DCV-kqcd Also closed", "done", "");
        assert_eq!(folder.find("kq").unwrap().title, "Open");
        // The highlight agrees: as the one open ticket, k is all it needs.
        let shorts = crate::short::Shorts::of(&folder).unwrap();
        assert_eq!(shorts.short("DCV-kqzv"), Some("k"));
        assert_eq!(folder.find("k").unwrap().title, "Open");
        assert_eq!(
            folder
                .find(shorts.short("DCV-kqab").unwrap())
                .unwrap()
                .title,
            "Closed"
        );
        // Two open ones are still ambiguous, and every candidate is listed.
        ticket(&folder, "DCV-kqef Also open", "draft", "");
        let e = folder.find("kq").unwrap_err().to_string();
        assert!(e.contains("could be any of 4"), "{e}");
        assert!(e.contains("\n  kqab Closed"), "{e}");
        // So are closed ones alone.
        assert!(folder.find("kqa").is_ok());
        let (_d2, folder) = self::folder();
        ticket(&folder, "DCV-kqab Closed", "done", "");
        ticket(&folder, "DCV-kqcd Also closed", "done", "");
        assert!(folder.find("kq").is_err());
    }

    #[test]
    fn a_whole_name_wins_over_an_open_ticket_it_starts() {
        let (_d, folder) = folder();
        ticket(&folder, "DCV-kq Short", "done", "");
        ticket(&folder, "DCV-kqzv Long", "todo", "");
        assert_eq!(folder.find("kq").unwrap().title, "Short");
    }

    #[test]
    fn a_number_matches_only_whole() {
        let (_d, folder) = folder();
        fs::write(
            folder.dir.join("DCV-42 Old.md"),
            "---\nid: DCV-42\nstatus: done\n---\n",
        )
        .unwrap();
        assert!(folder.find("4").is_err());
        assert!(folder.find("DCV-4").is_err());
        assert_eq!(folder.find("42").unwrap().title, "Old");
    }

    #[test]
    fn a_whole_name_wins_over_a_longer_one_it_starts() {
        let (_d, folder) = folder();
        for (name, title) in [("DCV-kq", "Short"), ("DCV-kqzv", "Long")] {
            fs::write(
                folder.dir.join(format!("{name} {title}.md")),
                format!("---\nid: {name}\nstatus: todo\n---\n"),
            )
            .unwrap();
        }
        assert_eq!(folder.find("kq").unwrap().title, "Short");
        assert_eq!(folder.find("kqz").unwrap().title, "Long");
    }

    #[test]
    fn list_leaves_out_closed_tickets_and_orders_by_status() {
        let (_d, folder) = folder();
        let a = folder
            .create(&new("A", "bug"), &mut draws(&["kkkk"]))
            .unwrap();
        let b = folder
            .create(&new("B", "bug"), &mut draws(&["llll"]))
            .unwrap();
        folder
            .create(&new("C", "bug"), &mut draws(&["mmmm"]))
            .unwrap();
        folder
            .set(&a.id, &[("status".into(), "done".into())])
            .unwrap();
        folder
            .set(&b.id, &[("status".into(), "draft".into())])
            .unwrap();
        let open: Vec<_> = folder
            .list(Scope::Open)
            .unwrap()
            .into_iter()
            .map(|t| t.title)
            .collect();
        assert_eq!(open, ["B", "C"]);
        assert_eq!(folder.list(Scope::All).unwrap().len(), 3);
    }

    /// A folder with priorities p0 to p3, new tickets getting p2.
    fn folder_with_priorities() -> (tempfile::TempDir, Folder) {
        let (d, mut folder) = folder();
        folder.config.priorities = ["p0", "p1", "p2", "p3"].map(String::from).to_vec();
        folder.config.new_priority = Some("p2".into());
        (d, folder)
    }

    #[test]
    fn a_new_ticket_gets_the_priority_given_or_the_folders_default() {
        let (_d, folder) = folder_with_priorities();
        let t = folder
            .create(&new("A", "bug"), &mut draws(&["kkkk"]))
            .unwrap();
        assert_eq!(t.priority.as_deref(), Some("p2"));
        let text = fs::read_to_string(&t.path).unwrap();
        assert!(
            text.contains("kind: bug\npriority: p2\ncreated: "),
            "{text}"
        );
        let t = folder
            .create(
                &NewTicket {
                    priority: Some("p0"),
                    ..new("B", "bug")
                },
                &mut draws(&["llll"]),
            )
            .unwrap();
        assert_eq!(t.priority.as_deref(), Some("p0"));
    }

    #[test]
    fn an_unknown_priority_is_refused() {
        let (_d, folder) = folder_with_priorities();
        let err = folder
            .create(
                &NewTicket {
                    priority: Some("urgent"),
                    ..new("A", "bug")
                },
                &mut draws(&["kkkk"]),
            )
            .unwrap_err();
        assert!(err.to_string().contains("p0, p1, p2, p3"), "{err}");
        let t = folder
            .create(&new("A", "bug"), &mut draws(&["kkkk"]))
            .unwrap();
        let before = fs::read_to_string(&t.path).unwrap();
        assert!(
            folder
                .set(&t.id, &[("priority".into(), "p9".into())])
                .is_err()
        );
        assert_eq!(fs::read_to_string(&t.path).unwrap(), before);
        let set = folder
            .set(&t.id, &[("priority".into(), "p1".into())])
            .unwrap();
        assert_eq!(set.changes[0].from.as_deref(), Some("p2"));
        assert_eq!(set.ticket.priority.as_deref(), Some("p1"));
        assert_eq!(
            fs::read_to_string(&t.path).unwrap(),
            before.replace("priority: p2", "priority: p1")
        );

        // A folder without priorities refuses them, and writes none.
        let (_d2, plain) = self::folder();
        assert!(
            plain
                .create(
                    &NewTicket {
                        priority: Some("p1"),
                        ..new("A", "bug")
                    },
                    &mut draws(&["kkkk"]),
                )
                .is_err()
        );
        let t = plain
            .create(&new("A", "bug"), &mut draws(&["kkkk"]))
            .unwrap();
        assert!(!fs::read_to_string(&t.path).unwrap().contains("priority"));
        assert!(
            plain
                .set(&t.id, &[("priority".into(), "p1".into())])
                .is_err()
        );
    }

    #[test]
    fn lists_sort_by_status_then_priority_then_age() {
        let (_d, folder) = folder_with_priorities();
        for (name, title, priority) in [
            ("kkkk", "Old p2", None),
            ("llll", "New p0", Some("p0")),
            ("mmmm", "Doing p3", Some("p3")),
            ("nnnn", "Mid p1", Some("p1")),
        ] {
            folder
                .create(
                    &NewTicket {
                        priority,
                        ..new(title, "bug")
                    },
                    &mut draws(&[name]),
                )
                .unwrap();
        }
        folder
            .set("mmmm", &[("status".into(), "doing".into())])
            .unwrap();
        // One with no priority goes after those with one.
        fs::write(
            folder.dir.join("DCV-oooo None.md"),
            "---\nid: DCV-oooo\nstatus: todo\ncreated: 2000-01-01T00:00:00Z\n---\n",
        )
        .unwrap();
        let titles: Vec<_> = folder
            .list(Scope::All)
            .unwrap()
            .into_iter()
            .map(|t| t.title)
            .collect();
        assert_eq!(titles, ["New p0", "Mid p1", "Old p2", "None", "Doing p3"]);
    }

    #[test]
    fn a_folder_without_priorities_sorts_by_status_then_age() {
        let (_d, folder) = folder();
        // Priority fields written by hand don't change the order there.
        fs::write(
            folder.dir.join("DCV-kkkk Old.md"),
            "---\nid: DCV-kkkk\nstatus: todo\npriority: p3\ncreated: 2026-01-01T00:00:00Z\n---\n",
        )
        .unwrap();
        fs::write(
            folder.dir.join("DCV-llll New.md"),
            "---\nid: DCV-llll\nstatus: todo\npriority: p0\ncreated: 2026-02-01T00:00:00Z\n---\n",
        )
        .unwrap();
        let titles: Vec<_> = folder
            .list(Scope::All)
            .unwrap()
            .into_iter()
            .map(|t| t.title)
            .collect();
        assert_eq!(titles, ["Old", "New"]);
        assert!(folder.problems().unwrap().is_empty());
    }

    #[test]
    fn doctor_finds_an_unknown_priority() {
        let (_d, folder) = folder_with_priorities();
        fs::write(
            folder.dir.join("DCV-kkkk Old.md"),
            "---\nid: DCV-kkkk\nstatus: todo\npriority: urgent\n---\n",
        )
        .unwrap();
        let shown: Vec<String> = folder
            .problems()
            .unwrap()
            .iter()
            .map(|p| p.to_string())
            .collect();
        assert_eq!(
            shown,
            ["DCV-kkkk Old.md: priority \"urgent\" isn't in the config"]
        );
    }

    #[test]
    fn a_note_that_cant_be_read_is_skipped_and_doctor_reports_it() {
        // Regression: one unreadable note (here not UTF-8) failed every
        // command that read the folder.
        let (d, folder) = folder();
        let t = folder
            .create(&new("Fine", "bug"), &mut draws(&["kqzv"]))
            .unwrap();
        let bad = d.path().join("DCV-abcd Broken.md");
        fs::write(&bad, b"---\nid: DCV-abcd\ntitle: \xff\n---\n").unwrap();
        let scan = folder.scan().unwrap();
        assert_eq!(scan.tickets, std::slice::from_ref(&t));
        assert_eq!(scan.unreadable.len(), 1);
        assert_eq!(scan.unreadable[0].path, bad);
        assert_eq!(folder.list(Scope::All).unwrap(), std::slice::from_ref(&t));
        assert_eq!(folder.find("kqzv").unwrap(), t);
        let problems = folder.problems().unwrap();
        assert!(
            problems
                .iter()
                .any(|p| matches!(p, Problem::Unreadable { path, .. } if *path == bad)),
            "{problems:?}"
        );
        assert!(
            problems.iter().any(|p| p
                .to_string()
                .starts_with("DCV-abcd Broken.md: can't be read")),
            "{problems:?}"
        );
        // Its name stays taken, as it may well be a ticket.
        let next = folder
            .create(&new("Next", "bug"), &mut draws(&["abcd", "wxyz"]))
            .unwrap();
        assert_eq!(next.id, "DCV-wxyz");
    }

    #[test]
    fn doctor_finds_what_is_wrong() {
        let (_d, folder) = folder();
        let d = &folder.dir;
        fs::write(
            d.join("DCV-42 One.md"),
            "---\nid: DCV-42\nstatus: todo\n---\nSee [[DCV-43 Gone]].\n",
        )
        .unwrap();
        fs::write(
            d.join("DCV-42 Two.md"),
            "---\nid: DCV-42\nstatus: in-progress\nkind: chore\n---\n",
        )
        .unwrap();
        fs::write(d.join("Stray.md"), "Hello\n").unwrap();
        let problems = folder.problems().unwrap();
        let shown: Vec<String> = problems.iter().map(|p| p.to_string()).collect();
        assert_eq!(
            shown,
            [
                "DCV-42 is used by DCV-42 One.md and DCV-42 Two.md",
                "Stray.md: no id",
                "DCV-42 Two.md: status \"in-progress\" isn't in the config",
                "DCV-42 Two.md: kind \"chore\" isn't in the config",
                "DCV-42 One.md: [[DCV-43 Gone]] names no ticket here",
            ]
        );
    }

    #[test]
    fn doctor_fix_renames_the_newer_duplicate_and_its_links() {
        let (_d, folder) = folder();
        let d = &folder.dir;
        fs::write(
            d.join("DCV-42 Older.md"),
            "---\nid: DCV-42\nstatus: todo\ncreated: 2026-12-01T00:00:00Z\n---\n",
        )
        .unwrap();
        fs::write(
            d.join("DCV-42 Newer.md"),
            "---\nid: DCV-42\nstatus: todo\ncreated: 2026-12-02T00:00:00Z\n---\n",
        )
        .unwrap();
        fs::write(
            d.join("DCV-50 Linker.md"),
            "---\nid: DCV-50\nstatus: todo\n---\n[[DCV-42 Newer]] and [[DCV-42 Older|old]]\n",
        )
        .unwrap();
        let renamed = folder.fix(&mut draws(&["kqzv"])).unwrap().renamed;
        assert_eq!(renamed.len(), 1);
        assert_eq!(renamed[0].to.file_name().unwrap(), "DCV-kqzv Newer.md");
        assert_eq!(folder.find("kqzv").unwrap().title, "Newer");
        assert_eq!(folder.find("42").unwrap().title, "Older");
        let linker = fs::read_to_string(d.join("DCV-50 Linker.md")).unwrap();
        assert!(
            linker.ends_with("[[DCV-kqzv Newer]] and [[DCV-42 Older|old]]\n"),
            "{linker}"
        );
        assert!(folder.problems().unwrap().is_empty());
    }

    #[test]
    fn doctor_fix_keeps_the_name_of_a_note_that_cant_be_read() {
        // Regression: fix drew new names for duplicates without counting an
        // unreadable note's name as taken, so a duplicate could take it, and
        // rewriting links failed on the unreadable note after the rename.
        let (_d, folder) = folder();
        let d = &folder.dir;
        fs::write(
            d.join("DCV-42 Older.md"),
            "---\nid: DCV-42\nstatus: todo\ncreated: 2026-12-01T00:00:00Z\n---\n",
        )
        .unwrap();
        fs::write(
            d.join("DCV-42 Newer.md"),
            "---\nid: DCV-42\nstatus: todo\ncreated: 2026-12-02T00:00:00Z\n---\n",
        )
        .unwrap();
        fs::write(d.join("DCV-abcd Broken.md"), b"---\nid: \xff\n---\n").unwrap();
        let renamed = folder.fix(&mut draws(&["abcd", "kqzv"])).unwrap().renamed;
        assert_eq!(renamed.len(), 1);
        assert_eq!(renamed[0].to.file_name().unwrap(), "DCV-kqzv Newer.md");
        assert_eq!(
            fs::read(d.join("DCV-abcd Broken.md")).unwrap(),
            b"---\nid: \xff\n---\n"
        );
    }

    #[test]
    fn doctor_fix_names_strays_keeping_a_free_name_they_already_have() {
        let (_d, folder) = folder();
        let d = &folder.dir;
        fs::write(d.join("DCV-37 Review Mode.md"), "Batch sending.\n").unwrap();
        fs::write(d.join("Idea.md"), "---\nkind: feature\n---\nAn idea.\n").unwrap();
        let mut renamed = folder.fix(&mut draws(&["kqzv"])).unwrap().renamed;
        renamed.sort_by(|a, b| a.to.cmp(&b.to));
        let names: Vec<_> = renamed
            .iter()
            .map(|r| r.to.file_name().unwrap().to_owned())
            .collect();
        assert_eq!(names, ["DCV-37 Review Mode.md", "DCV-kqzv Idea.md"]);
        let idea = folder.find("kqzv").unwrap();
        assert_eq!(idea.status.as_deref(), Some("todo"));
        assert_eq!(idea.kind.as_deref(), Some("feature"));
        let text = fs::read_to_string(&idea.path).unwrap();
        assert!(text.contains("tags:\n  - dcv/ticket\n"), "{text}");
        assert!(text.ends_with("---\nAn idea.\n"));
        assert!(folder.problems().unwrap().is_empty());
    }

    #[test]
    fn a_folder_without_a_prefix_makes_finds_links_and_fixes_bare_names() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(crate::config::FILE),
            toml::to_string(&Config::starter("")).unwrap(),
        )
        .unwrap();
        let folder = Folder::open(dir.path()).unwrap();
        let base = folder
            .create(&new("Base", "bug"), &mut draws(&["kqzv"]))
            .unwrap();
        assert_eq!(base.id, "kqzv");
        assert_eq!(base.title, "Base");
        assert_eq!(base.path.file_name().unwrap(), "kqzv Base.md");
        let top = folder
            .create(
                &NewTicket {
                    parent: Some("kq"),
                    ..new("Top", "feature")
                },
                &mut draws(&["lmno"]),
            )
            .unwrap();
        assert_eq!(top.parent.as_deref(), Some("kqzv"));
        assert_eq!(folder.find("KQZV").unwrap().id, "kqzv");
        assert_eq!(folder.find("l").unwrap().id, "lmno");
        folder.block("lmno", "kqzv").unwrap();
        assert_eq!(folder.find("lmno").unwrap().blocked_by, ["kqzv"]);
        assert_eq!(folder.blocked().unwrap()[0].0.id, "lmno");
        assert_eq!(folder.problems().unwrap(), []);

        // A broken link to a bare name is reported, and a link to a
        // note that isn't a ticket is left alone.
        fs::write(
            dir.path().join("mmmm Linker.md"),
            "---\nid: mmmm\nstatus: todo\nkind: bug\n---\nSee [[nnnn Gone]] and [[Post mortem]].\n",
        )
        .unwrap();
        let problems = folder.problems().unwrap();
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            matches!(&problems[0], Problem::BrokenLink { target, .. } if target == "nnnn Gone")
        );
        fs::remove_file(dir.path().join("mmmm Linker.md")).unwrap();

        // Strays: one named like a ticket keeps its name, one titled with
        // a word that isn't a name gets a fresh one and keeps its title.
        fs::write(dir.path().join("pppp Named.md"), "Text.\n").unwrap();
        fs::write(dir.path().join("Post mortem.md"), "Text.\n").unwrap();
        folder.fix(&mut draws(&["qqqq"])).unwrap();
        assert!(dir.path().join("pppp Named.md").exists());
        assert!(dir.path().join("qqqq Post mortem.md").exists());
        assert_eq!(folder.problems().unwrap(), []);

        // Adopting a note named for another folder keeps its title.
        let elsewhere = tempfile::tempdir().unwrap();
        let stray = elsewhere.path().join("rrrr Review Mode.md");
        fs::write(&stray, "Batch sending.\n").unwrap();
        let t = folder
            .adopt(&stray, Some("feature"), &mut draws(&["ssss"]))
            .unwrap();
        assert_eq!(t.id, "ssss");
        assert_eq!(t.path.file_name().unwrap(), "ssss Review Mode.md");
        assert_eq!(folder.problems().unwrap(), []);
    }

    #[test]
    fn adopt_moves_a_note_in_and_names_it() {
        let (_d, folder) = folder();
        let elsewhere = tempfile::tempdir().unwrap();
        let stray = elsewhere.path().join("DCV-37 Review Mode.md");
        fs::write(&stray, "---\ntags:\n  - mine\n---\nBatch sending.\n").unwrap();
        let t = folder
            .adopt(&stray, Some("feature"), &mut draws(&["kqzv"]))
            .unwrap();
        assert!(!stray.exists());
        assert_eq!(t.path.file_name().unwrap(), "DCV-kqzv Review Mode.md");
        assert_eq!(t.kind.as_deref(), Some("feature"));
        let text = fs::read_to_string(&t.path).unwrap();
        assert_eq!(note::list(&text, "tags"), ["mine", "dcv/ticket"]);
        assert!(text.ends_with("Batch sending.\n"));
    }

    #[test]
    fn a_parent_is_written_as_a_link_and_read_back_as_a_name() {
        let (_d, folder) = folder();
        let review = folder
            .create(&new("Code review", "feature"), &mut draws(&["kqzv"]))
            .unwrap();
        let page = folder
            .create(
                &NewTicket {
                    parent: Some("KQZV"),
                    ..new("Review page", "feature")
                },
                &mut draws(&["llll"]),
            )
            .unwrap();
        assert_eq!(page.parent.as_deref(), Some("DCV-kqzv"));
        let text = fs::read_to_string(&page.path).unwrap();
        assert!(
            text.contains("created: ")
                && text.contains("\nparent: \"[[DCV-kqzv Code review]]\"\ntags:\n"),
            "{text}"
        );
        // Setting it writes the link too, and says so.
        let threads = folder
            .create(&new("Threads", "feature"), &mut draws(&["mmmm"]))
            .unwrap();
        let before = fs::read_to_string(&threads.path).unwrap();
        let set = folder
            .set("mmmm", &[("parent".into(), review.id.clone())])
            .unwrap();
        assert_eq!(
            set.changes[0].to.as_deref(),
            Some("[[DCV-kqzv Code review]]")
        );
        assert_eq!(set.ticket.parent.as_deref(), Some("DCV-kqzv"));
        let after = fs::read_to_string(&threads.path).unwrap();
        assert_eq!(
            after,
            before.replace(
                "  - dcv/ticket\n---",
                "  - dcv/ticket\nparent: \"[[DCV-kqzv Code review]]\"\n---"
            )
        );
        // An empty value takes the parent away.
        let set = folder
            .set("mmmm", &[("parent".into(), String::new())])
            .unwrap();
        assert_eq!(set.ticket.parent, None);
        // A parent that names no ticket is refused.
        assert!(
            folder
                .set("mmmm", &[("parent".into(), "zzzz".into())])
                .is_err()
        );
    }

    #[test]
    fn a_ticket_cannot_be_its_own_ancestor() {
        let (_d, folder) = folder();
        folder
            .create(&new("A", "feature"), &mut draws(&["kkkk"]))
            .unwrap();
        folder
            .create(
                &NewTicket {
                    parent: Some("kkkk"),
                    ..new("B", "feature")
                },
                &mut draws(&["llll"]),
            )
            .unwrap();
        for (child, parent) in [("kkkk", "kkkk"), ("kkkk", "llll")] {
            let err = folder
                .set(child, &[("parent".into(), parent.into())])
                .unwrap_err();
            assert!(err.to_string().contains("can't be its parent"), "{err}");
        }
    }

    #[test]
    fn children_are_the_tickets_naming_a_parent() {
        let (_d, folder) = folder();
        let d = &folder.dir;
        fs::write(
            d.join("DCV-kkkk Parent.md"),
            "---\nid: DCV-kkkk\nstatus: todo\n---\n",
        )
        .unwrap();
        // A link, a link with an alias, a bare name, and a done child.
        fs::write(
            d.join("DCV-llll One.md"),
            "---\nid: DCV-llll\nstatus: todo\ncreated: 2026-12-01T00:00:00Z\nparent: \"[[DCV-kkkk Parent]]\"\n---\n",
        )
        .unwrap();
        fs::write(
            d.join("DCV-mmmm Two.md"),
            "---\nid: DCV-mmmm\nstatus: done\ncreated: 2026-12-02T00:00:00Z\nparent: \"[[DCV-kkkk Parent|the parent]]\"\n---\n",
        )
        .unwrap();
        fs::write(
            d.join("DCV-nnnn Three.md"),
            "---\nid: DCV-nnnn\nstatus: todo\ncreated: 2026-12-03T00:00:00Z\nparent: dcv-kkkk\n---\n",
        )
        .unwrap();
        let kids: Vec<_> = folder
            .children("DCV-kkkk")
            .unwrap()
            .into_iter()
            .map(|t| (t.id, t.status.unwrap()))
            .collect();
        assert_eq!(
            kids,
            [
                ("DCV-llll".to_string(), "todo".to_string()),
                ("DCV-nnnn".into(), "todo".into()),
                ("DCV-mmmm".into(), "done".into()),
            ]
        );
        assert!(folder.children("DCV-llll").unwrap().is_empty());
        assert!(folder.problems().unwrap().is_empty());
    }

    #[test]
    fn doctor_reports_a_parent_that_names_no_ticket() {
        let (_d, folder) = folder();
        fs::write(
            folder.dir.join("DCV-llll Orphan.md"),
            "---\nid: DCV-llll\nstatus: todo\nparent: \"[[DCV-kqzv Gone]]\"\n---\nSee [[DCV-mmmm Also gone]].\n",
        )
        .unwrap();
        let shown: Vec<String> = folder
            .problems()
            .unwrap()
            .iter()
            .map(|p| p.to_string())
            .collect();
        // Once as a missing parent, not again as a broken link; other
        // broken links are still reported.
        assert_eq!(
            shown,
            [
                "DCV-llll Orphan.md: parent DCV-kqzv names no ticket here",
                "DCV-llll Orphan.md: [[DCV-mmmm Also gone]] names no ticket here",
            ]
        );
    }

    #[test]
    fn a_second_taker_waits_until_the_first_lets_go() {
        let (_d, folder) = folder();
        let first = Lock::take(&folder.dir).unwrap();
        let dir = folder.dir.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let second = std::thread::spawn(move || {
            let lock = Lock::take(&dir).unwrap();
            tx.send(std::time::Instant::now()).unwrap();
            drop(lock);
        });
        // The second taker is still waiting while the first holds it.
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        let released = std::time::Instant::now();
        drop(first);
        let taken = rx.recv_timeout(WAIT).unwrap();
        second.join().unwrap();
        assert!(taken >= released);
        // The lock file stays, and the next taker gets it at once.
        assert!(folder.dir.join(LOCK).exists());
        drop(Lock::take(&folder.dir).unwrap());
    }

    #[test]
    fn concurrent_sets_and_notes_lose_nothing() {
        let (_d, folder) = folder();
        let t = folder
            .create(&new("Busy", "bug"), &mut draws(&["kqzv"]))
            .unwrap();
        let folder = std::sync::Arc::new(folder);
        const THREADS: usize = 8;
        const EACH: usize = 10;
        let handles: Vec<_> = (0..THREADS)
            .map(|i| {
                let folder = folder.clone();
                std::thread::spawn(move || {
                    for j in 0..EACH {
                        if i % 2 == 0 {
                            folder
                                .set("kqzv", &[(format!("f{i}x{j}"), "v".into())])
                                .unwrap();
                        } else {
                            folder
                                .note("kqzv", "agent", &format!("n{i}x{j}"), "T")
                                .unwrap();
                        }
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let text = fs::read_to_string(&t.path).unwrap();
        let read = read_ticket(&t.path, &text).expect("the ticket keeps its id");
        assert_eq!(read.id, "DCV-kqzv");
        assert_eq!(read.status.as_deref(), Some("todo"));
        for i in 0..THREADS {
            for j in 0..EACH {
                if i % 2 == 0 {
                    assert_eq!(
                        note::field(&text, &format!("f{i}x{j}")).as_deref(),
                        Some("v")
                    );
                } else {
                    assert!(text.contains(&format!("- T agent: n{i}x{j}\n")), "{text}");
                }
            }
        }
        // No temporary files are left behind.
        let left: Vec<_> = fs::read_dir(&folder.dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tk-tmp"))
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn notes_go_above_the_footer_and_append_in_order() {
        let (_d, folder) = folder();
        let t = folder
            .create(
                &NewTicket {
                    body: "Prose.\n",
                    ..new("Noted", "bug")
                },
                &mut draws(&["kqzv"]),
            )
            .unwrap();
        let before = fs::read_to_string(&t.path).unwrap();
        folder
            .note("kqzv", "claude-2", "Found it.", "2026-12-04 15:20Z")
            .unwrap();
        folder
            .note(
                "DCV-kqzv",
                "claude-3",
                "Fixed in note.rs.\n",
                "2026-12-04 15:25Z",
            )
            .unwrap();
        let after = fs::read_to_string(&t.path).unwrap();
        assert_eq!(
            after,
            before.replace(
                "## Related",
                "## Notes\n\n- 2026-12-04 15:20Z claude-2: Found it.\n- 2026-12-04 15:25Z claude-3: Fixed in note.rs.\n\n## Related"
            )
        );
        assert!(folder.note("kqzv", "a", "  \n", "T").is_err());
        // A note must say who wrote it, and nothing changes without one.
        let err = folder.note("kqzv", " ", "Anonymous.", "T").unwrap_err();
        assert!(err.to_string().contains("--as NAME or TK_AS"), "{err}");
        assert_eq!(fs::read_to_string(&t.path).unwrap(), after);
    }

    #[test]
    fn note_release_and_claim_refuse_an_author_with_a_line_break() {
        // Regression: the author went raw into the `- STAMP AUTHOR: text`
        // line, so its second half landed in the body as a stray line.
        let (_d, folder) = folder();
        let t = folder
            .create(&new("Job", "bug"), &mut draws(&["kkkk"]))
            .unwrap();
        folder
            .claim(
                "kkkk",
                "a",
                Steal::No,
                Blockers::Refuse,
                Offers::Respect,
                "T",
            )
            .unwrap();
        let before = fs::read_to_string(&t.path).unwrap();
        for author in ["a\nb", "a\rb", "a\r\n## Heading"] {
            let err = folder.note("kkkk", author, "Hi.", "T").unwrap_err();
            assert!(err.to_string().contains("line break"), "{err}");
            let err = folder.release("kkkk", author, "T").unwrap_err();
            assert!(err.to_string().contains("line break"), "{err}");
            let err = folder
                .claim(
                    "kkkk",
                    author,
                    Steal::Yes,
                    Blockers::Refuse,
                    Offers::Respect,
                    "T",
                )
                .unwrap_err();
            assert!(err.to_string().contains("line break"), "{err}");
            assert_eq!(fs::read_to_string(&t.path).unwrap(), before);
        }
        // A line break at either end is only whitespace, trimmed as before.
        folder.note("kkkk", "b\n", "Hi.", "S").unwrap();
        assert!(
            fs::read_to_string(&t.path)
                .unwrap()
                .contains("- S b: Hi.\n")
        );
    }

    /// Writes a ticket by hand with the given extra front matter.
    fn ticket(folder: &Folder, name: &str, status: &str, front: &str) {
        let id = name.split(' ').next().unwrap();
        fs::write(
            folder.dir.join(format!("{name}.md")),
            format!("---\nid: {id}\nstatus: {status}\n{front}---\nProse.\n"),
        )
        .unwrap();
    }

    fn names(tickets: &[Ticket]) -> Vec<&str> {
        tickets.iter().map(|t| t.id.as_str()).collect()
    }

    #[test]
    fn ready_waits_for_open_blockers_to_close() {
        let (_d, folder) = folder();
        ticket(&folder, "DCV-kkkk Base", "todo", "");
        ticket(
            &folder,
            "DCV-llll On top",
            "todo",
            "blocked_by:\n  - \"[[DCV-kkkk Base]]\"\n",
        );
        assert_eq!(names(&folder.ready().unwrap()), ["DCV-kkkk"]);
        let blocked = folder.blocked().unwrap();
        assert_eq!(blocked.len(), 1);
        assert_eq!(blocked[0].0.id, "DCV-llll");
        assert_eq!(blocked[0].1, ["DCV-kkkk"]);
        assert_eq!(names(&folder.blocks("DCV-kkkk").unwrap()), ["DCV-llll"]);
        folder
            .set("kkkk", &[("status".into(), "done".into())])
            .unwrap();
        assert_eq!(names(&folder.ready().unwrap()), ["DCV-llll"]);
        assert!(folder.blocked().unwrap().is_empty());
    }

    #[test]
    fn block_and_unblock_write_the_link_and_leave_the_prose() {
        let (_d, folder) = folder();
        let base = folder
            .create(&new("Base", "bug"), &mut draws(&["kkkk"]))
            .unwrap();
        folder
            .create(&new("Other", "bug"), &mut draws(&["mmmm"]))
            .unwrap();
        let top = folder
            .create(
                &NewTicket {
                    body: "Line.\nblocked_by: not front matter\n",
                    ..new("Top", "bug")
                },
                &mut draws(&["llll"]),
            )
            .unwrap();
        let before = fs::read_to_string(&top.path).unwrap();
        let t = folder.block("ll", "kk").unwrap();
        assert_eq!(t.blocked_by, ["DCV-kkkk"]);
        let once = fs::read_to_string(&top.path).unwrap();
        assert_eq!(
            once,
            before.replace(
                "  - dcv/ticket\n---",
                "  - dcv/ticket\nblocked_by:\n  - \"[[DCV-kkkk Base]]\"\n---"
            )
        );
        // Blocking twice changes nothing; a second blocker is added.
        folder.block("llll", "DCV-kkkk").unwrap();
        assert_eq!(fs::read_to_string(&top.path).unwrap(), once);
        let t = folder.block("llll", "mmmm").unwrap();
        assert_eq!(t.blocked_by, ["DCV-kkkk", "DCV-mmmm"]);
        let t = folder.unblock("llll", "mmmm").unwrap();
        assert_eq!(t.blocked_by, ["DCV-kkkk"]);
        assert_eq!(fs::read_to_string(&top.path).unwrap(), once);
        let t = folder.unblock("llll", &base.id).unwrap();
        assert!(t.blocked_by.is_empty());
        assert_eq!(fs::read_to_string(&top.path).unwrap(), before);
        assert!(folder.unblock("llll", "kkkk").is_err());
        // set won't write blocked_by as a scalar.
        assert!(
            folder
                .set("llll", &[("blocked_by".into(), "kkkk".into())])
                .is_err()
        );
    }

    #[test]
    fn block_refuses_a_ticket_waiting_on_itself() {
        let (_d, folder) = folder();
        ticket(&folder, "DCV-kkkk A", "todo", "");
        ticket(
            &folder,
            "DCV-llll B",
            "todo",
            "blocked_by: \"[[DCV-kkkk A]]\"\n",
        );
        ticket(
            &folder,
            "DCV-mmmm C",
            "todo",
            "blocked_by: [\"[[DCV-llll B]]\"]\n",
        );
        let err = folder.block("kkkk", "kkkk").unwrap_err();
        assert!(err.to_string().contains("can't block itself"), "{err}");
        let err = folder.block("kkkk", "mmmm").unwrap_err();
        assert!(err.to_string().contains("already waits on"), "{err}");
        // A blocker that's gone can still be taken off.
        ticket(
            &folder,
            "DCV-nnnn D",
            "todo",
            "blocked_by:\n  - \"[[DCV-zzzz Gone]]\"\n",
        );
        assert!(
            folder
                .unblock("nnnn", "DCV-zzzz")
                .unwrap()
                .blocked_by
                .is_empty()
        );
    }

    #[test]
    fn doctor_reports_a_missing_blocker_and_a_circle() {
        let (_d, folder) = folder();
        ticket(
            &folder,
            "DCV-kkkk A",
            "todo",
            "blocked_by:\n  - \"[[DCV-llll B]]\"\n  - \"[[DCV-zzzz Gone]]\"\n",
        );
        ticket(
            &folder,
            "DCV-llll B",
            "todo",
            "blocked_by:\n  - \"[[DCV-mmmm C]]\"\n",
        );
        ticket(
            &folder,
            "DCV-mmmm C",
            "todo",
            "blocked_by:\n  - \"[[DCV-kkkk A]]\"\n",
        );
        let shown: Vec<String> = folder
            .problems()
            .unwrap()
            .iter()
            .map(|p| p.to_string())
            .collect();
        // The missing blocker once, not again as a broken link.
        assert_eq!(
            shown,
            [
                "DCV-kkkk A.md: blocker DCV-zzzz names no ticket here",
                "DCV-kkkk, DCV-llll, DCV-mmmm block each other in a circle: DCV-kkkk ← DCV-llll ← DCV-mmmm ← DCV-kkkk",
            ]
        );
        // Nothing in the circle is ready, and a missing blocker counts as open.
        assert!(folder.ready().unwrap().is_empty());
    }

    #[test]
    fn two_claims_racing_for_one_ticket_one_wins() {
        let (_d, folder) = folder();
        folder
            .create(&new("Contested", "bug"), &mut draws(&["kkkk"]))
            .unwrap();
        let folder = std::sync::Arc::new(folder);
        let handles: Vec<_> = (0..6)
            .map(|i| {
                let folder = folder.clone();
                std::thread::spawn(move || {
                    folder.claim(
                        "kkkk",
                        &format!("agent-{i}"),
                        Steal::No,
                        Blockers::Refuse,
                        Offers::Respect,
                        "T",
                    )
                })
            })
            .collect();
        let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let winners: Vec<_> = results.iter().filter_map(|r| r.as_ref().ok()).collect();
        assert_eq!(winners.len(), 1);
        let winner = winners[0].ticket.assignee.clone().unwrap();
        for e in results.iter().filter_map(|r| r.as_ref().err()) {
            assert!(
                e.to_string().contains(&format!("claimed by {winner}")),
                "{e}"
            );
        }
        let t = folder.find("kkkk").unwrap();
        assert_eq!(t.status.as_deref(), Some("doing"));
        assert!(t.claimed.is_some());
        // Claiming again as the holder is fine.
        assert!(
            folder
                .claim(
                    "kkkk",
                    &winner,
                    Steal::No,
                    Blockers::Refuse,
                    Offers::Respect,
                    "T"
                )
                .is_ok()
        );
    }

    #[test]
    fn release_makes_a_ticket_claimable_again() {
        let (_d, folder) = folder();
        let t = folder
            .create(&new("Job", "bug"), &mut draws(&["kkkk"]))
            .unwrap();
        let before = fs::read_to_string(&t.path).unwrap();
        folder
            .claim(
                "kkkk",
                "a",
                Steal::No,
                Blockers::Refuse,
                Offers::Respect,
                "T",
            )
            .unwrap();
        assert!(folder.ready().unwrap().is_empty());
        assert_eq!(folder.claims().unwrap().len(), 1);
        let claimed = folder.find("kkkk").unwrap().claimed.unwrap();
        // Anyone may release it, and the note says who and from whom.
        let r = folder.release("kkkk", "b", "2026-12-04 15:20Z").unwrap();
        assert_eq!(r.from, "a");
        let t = r.ticket;
        assert_eq!(t.assignee, None);
        assert_eq!(t.status.as_deref(), Some("todo"));
        // Back where it started but for the note.
        assert_eq!(
            fs::read_to_string(&t.path).unwrap(),
            before.replace(
                "## Related",
                &format!(
                    "\n## Notes\n\n- 2026-12-04 15:20Z b: Released by b (held by a since {claimed}).\n\n## Related"
                )
            )
        );
        assert_eq!(names(&folder.ready().unwrap()), ["DCV-kkkk"]);
        assert_eq!(
            folder
                .claim(
                    "kkkk",
                    "b",
                    Steal::No,
                    Blockers::Refuse,
                    Offers::Respect,
                    "T"
                )
                .unwrap()
                .ticket
                .assignee
                .as_deref(),
            Some("b")
        );
    }

    #[test]
    fn releasing_an_unclaimed_ticket_fails_and_changes_nothing() {
        let (_d, folder) = folder();
        let t = folder
            .create(&new("Job", "bug"), &mut draws(&["kkkk"]))
            .unwrap();
        let before = fs::read_to_string(&t.path).unwrap();
        let err = folder.release("kkkk", "a", "T").unwrap_err();
        assert!(err.to_string().contains("kkkk isn't claimed"), "{err}");
        assert_eq!(fs::read_to_string(&t.path).unwrap(), before);
        // Releasing needs a name too.
        folder
            .claim(
                "kkkk",
                "a",
                Steal::No,
                Blockers::Refuse,
                Offers::Respect,
                "T",
            )
            .unwrap();
        assert!(folder.release("kkkk", " ", "T").is_err());
    }

    #[test]
    fn release_resets_only_the_claimed_status() {
        let (_d, folder) = folder();
        // Claimed, then moved on to a status past the claimed one by hand.
        ticket(
            &folder,
            "DCV-kkkk Job",
            "draft",
            "assignee: a\nclaimed: 2026-12-01T00:00:00Z\n",
        );
        let r = folder.release("kkkk", "a", "T").unwrap();
        assert_eq!(r.ticket.status.as_deref(), Some("draft"));
        assert_eq!(r.ticket.assignee, None);
        assert_eq!(r.ticket.claimed, None);
        let text = fs::read_to_string(&r.ticket.path).unwrap();
        assert!(
            text.contains("- T a: Released by a (held by a since 2026-12-01T00:00:00Z).\n"),
            "{text}"
        );
    }

    #[test]
    fn claim_refuses_a_ticket_with_open_blockers_unless_forced() {
        let (_d, folder) = folder();
        ticket(&folder, "DCV-kkkk Base", "todo", "");
        ticket(&folder, "DCV-mmmm Other", "done", "");
        ticket(
            &folder,
            "DCV-llll Top",
            "todo",
            "blocked_by:\n  - \"[[DCV-kkkk Base]]\"\n  - \"[[DCV-mmmm Other]]\"\n",
        );
        let path = folder.find("llll").unwrap().path;
        let before = fs::read_to_string(&path).unwrap();
        let err = folder
            .claim(
                "llll",
                "a",
                Steal::No,
                Blockers::Refuse,
                Offers::Respect,
                "T",
            )
            .unwrap_err()
            .to_string();
        // It names the open blocker only.
        assert!(err.contains("llll waits on kkkk, still open"), "{err}");
        assert!(!err.contains("DCV-mmmm"), "{err}");
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
        let c = folder
            .claim(
                "llll",
                "a",
                Steal::No,
                Blockers::Ignore,
                Offers::Respect,
                "T",
            )
            .unwrap();
        assert_eq!(c.ticket.assignee.as_deref(), Some("a"));
        // Once the blocker closes, no force is needed.
        folder
            .set("kkkk", &[("status".into(), "done".into())])
            .unwrap();
        folder.release("llll", "a", "T").unwrap();
        assert!(
            folder
                .claim(
                    "llll",
                    "b",
                    Steal::No,
                    Blockers::Refuse,
                    Offers::Respect,
                    "T"
                )
                .is_ok()
        );
    }

    #[test]
    fn ready_leaves_out_drafts_claims_umbrellas_and_the_claimed_status() {
        let (_d, folder) = folder();
        ticket(&folder, "DCV-kkkk Draft", "draft", "");
        ticket(&folder, "DCV-llll Plain", "todo", "");
        // Assigned without the claimed status, and the claimed status
        // without an assignee: neither is free to pick up.
        ticket(&folder, "DCV-mmmm Assigned", "todo", "assignee: a\n");
        ticket(&folder, "DCV-nnnn Doing", "doing", "");
        // An umbrella with an open child, and one whose children are done.
        ticket(&folder, "DCV-oooo Umbrella", "todo", "");
        ticket(
            &folder,
            "DCV-pppp Part",
            "draft",
            "parent: \"[[DCV-oooo Umbrella]]\"\n",
        );
        ticket(&folder, "DCV-qqqq Finished parent", "todo", "");
        ticket(
            &folder,
            "DCV-rrrr Done part",
            "done",
            "parent: \"[[DCV-qqqq Finished parent]]\"\n",
        );
        let mut ready = names(&folder.ready().unwrap())
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        ready.sort();
        assert_eq!(ready, ["DCV-llll", "DCV-qqqq"]);
    }

    #[test]
    fn a_folder_whose_only_open_status_is_new_has_ready_tickets() {
        let (_d, mut folder) = folder();
        folder.config.statuses = vec!["todo".into(), "done".into()];
        assert_eq!(folder.config.claimed_status(), "todo");
        ticket(&folder, "DCV-kkkk Job", "todo", "");
        assert_eq!(names(&folder.ready().unwrap()), ["DCV-kkkk"]);
        folder
            .claim(
                "kkkk",
                "a",
                Steal::No,
                Blockers::Refuse,
                Offers::Respect,
                "T",
            )
            .unwrap();
        assert!(folder.ready().unwrap().is_empty());
    }

    #[test]
    fn note_times_are_utc_when_stamped_so() {
        let t: jiff::Timestamp = "2026-12-04T15:20:00Z".parse().unwrap();
        assert_eq!(stamp_of(t), "2026-12-04 15:20Z");
        assert_eq!(note_time("2026-12-04 15:20Z claude-2: Hi."), Some(t));
        // Older notes, stamped without a Z, were local time.
        let local = t
            .to_zoned_datetime(jiff::tz::TimeZone::system())
            .strftime("%Y-%m-%d %H:%M")
            .to_string();
        assert_eq!(note_time(&format!("{local} claude-2: Hi.")), Some(t));
    }

    #[test]
    fn closing_a_claimed_ticket_clears_claimed_and_keeps_assignee() {
        let (_d, folder) = folder();
        ticket(
            &folder,
            "DCV-kkkk Job",
            "doing",
            "assignee: a\nclaimed: 2026-12-01T00:00:00Z\nkind: bug\n",
        );
        let set = folder
            .set("kkkk", &[("status".into(), "done".into())])
            .unwrap();
        assert_eq!(
            set.changes.last(),
            Some(&FieldChange {
                field: "claimed".into(),
                from: Some("2026-12-01T00:00:00Z".into()),
                to: None,
            })
        );
        let t = folder.find("kkkk").unwrap();
        assert_eq!(t.claimed, None);
        assert_eq!(t.assignee.as_deref(), Some("a"));
        assert_eq!(
            fs::read_to_string(&t.path).unwrap(),
            "---\nid: DCV-kkkk\nstatus: done\nassignee: a\nkind: bug\n---\nProse.\n"
        );
        assert!(folder.problems().unwrap().is_empty());
    }

    #[test]
    fn moving_between_open_statuses_or_setting_other_fields_keeps_claimed() {
        let (_d, folder) = folder();
        let front = "assignee: a\nclaimed: 2026-12-01T00:00:00Z\n";
        ticket(&folder, "DCV-kkkk Job", "doing", front);
        folder
            .set("kkkk", &[("status".into(), "todo".into())])
            .unwrap();
        assert!(folder.find("kkkk").unwrap().claimed.is_some());
        // A closed ticket's other fields can change without the claim going,
        // so doctor still sees it.
        ticket(&folder, "DCV-llll Old", "done", front);
        folder
            .set("llll", &[("kind".into(), "bug".into())])
            .unwrap();
        assert!(folder.find("llll").unwrap().claimed.is_some());
    }

    #[test]
    fn doctor_reports_a_closed_ticket_still_claimed_and_fix_clears_only_that() {
        let (_d, folder) = folder();
        // Odd spacing, a comment and CRLF prose all stay byte for byte.
        let before = "---\nid: DCV-kkkk\nstatus: done\nassignee:  a\nclaimed: 2026-12-01T00:00:00Z\n# keep me\nkind: bug\n---\nProse.\r\n\n## Notes\n\n- 2026-12-01 10:00Z a: Done.\n";
        let path = folder.dir.join("DCV-kkkk Old.md");
        fs::write(&path, before).unwrap();
        // An open claim is no problem.
        ticket(
            &folder,
            "DCV-llll Live",
            "doing",
            "assignee: b\nclaimed: 2099-01-01T00:00:00Z\n",
        );
        let problems = folder.problems().unwrap();
        assert_eq!(
            problems,
            [Problem::ClosedClaim {
                path: path.clone(),
                status: "done".into()
            }]
        );
        assert_eq!(
            problems[0].to_string(),
            "DCV-kkkk Old.md: done but still has `claimed` (`tk doctor --fix` clears it)"
        );
        let fixed = folder.fix(&mut draws(&[])).unwrap();
        assert!(fixed.renamed.is_empty());
        assert_eq!(fixed.unclaimed, std::slice::from_ref(&path));
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            before.replace("claimed: 2026-12-01T00:00:00Z\n", "")
        );
        assert!(folder.find("llll").unwrap().claimed.is_some());
        assert!(folder.problems().unwrap().is_empty());
    }

    #[test]
    fn closed_tickets_cannot_be_claimed_and_keep_their_assignee() {
        let (_d, folder) = folder();
        folder
            .create(&new("Job", "bug"), &mut draws(&["kkkk"]))
            .unwrap();
        folder
            .claim(
                "kkkk",
                "a",
                Steal::No,
                Blockers::Refuse,
                Offers::Respect,
                "T",
            )
            .unwrap();
        folder
            .set("kkkk", &[("status".into(), "done".into())])
            .unwrap();
        let t = folder.find("kkkk").unwrap();
        assert_eq!(t.assignee.as_deref(), Some("a"));
        assert!(!folder.is_claimed(&t));
        assert!(folder.claims().unwrap().is_empty());
        let err = folder
            .claim(
                "kkkk",
                "b",
                Steal::Yes,
                Blockers::Refuse,
                Offers::Respect,
                "T",
            )
            .unwrap_err();
        assert!(err.to_string().contains("only open tickets"), "{err}");
        assert!(folder.release("kkkk", "b", "T").is_err());
        assert!(
            folder
                .claim(
                    "kkkk",
                    " ",
                    Steal::No,
                    Blockers::Refuse,
                    Offers::Respect,
                    "T"
                )
                .is_err()
        );
    }

    #[test]
    fn doctor_reports_a_claim_gone_quiet_and_steal_takes_it() {
        let (_d, folder) = folder();
        ticket(
            &folder,
            "DCV-kkkk Old",
            "doing",
            "assignee: a\nclaimed: 2026-12-01T00:00:00Z\n",
        );
        ticket(
            &folder,
            "DCV-llll Busy",
            "doing",
            "assignee: b\nclaimed: 2026-12-01T00:00:00Z\n",
        );
        // b noted recently, which keeps its claim alive.
        let now: jiff::Timestamp = "2026-12-04T12:00:00Z".parse().unwrap();
        folder
            .note("llll", "b", "Still going.", &stamp_of(now))
            .unwrap();
        let shown: Vec<String> = folder
            .problems_at(now)
            .unwrap()
            .iter()
            .map(|p| p.to_string())
            .collect();
        assert_eq!(
            shown,
            [
                "DCV-kkkk Old.md: claimed by a with nothing since 2026-12-01T00:00:00Z; probably abandoned (`tk release` or `tk claim --steal`)"
            ]
        );
        let claims = folder.claims_at(now).unwrap();
        let stale: Vec<_> = claims
            .iter()
            .map(|c| (c.ticket.id.as_str(), c.stale))
            .collect();
        assert_eq!(stale, [("DCV-kkkk", true), ("DCV-llll", false)]);
        assert!(
            claims[1]
                .last_note
                .as_deref()
                .unwrap()
                .ends_with("b: Still going.")
        );

        let err = folder
            .claim(
                "kkkk",
                "c",
                Steal::No,
                Blockers::Refuse,
                Offers::Respect,
                "T",
            )
            .unwrap_err();
        assert!(
            err.to_string().contains("claimed by a since 2026-12-01"),
            "{err}"
        );
        let taken = folder
            .claim(
                "kkkk",
                "c",
                Steal::Yes,
                Blockers::Refuse,
                Offers::Respect,
                "2026-12-04 12:00",
            )
            .unwrap();
        assert_eq!(taken.from.as_deref(), Some("a"));
        assert_eq!(taken.ticket.assignee.as_deref(), Some("c"));
        let text = fs::read_to_string(&taken.ticket.path).unwrap();
        assert!(
            text.contains("## Notes\n\n- 2026-12-04 12:00 c: Took this over from a.\n"),
            "{text}"
        );
    }

    #[test]
    fn set_round_trips_quotes_and_refuses_line_breaks() {
        let (_d, folder) = folder();
        folder
            .create(&new("Quoted", "bug"), &mut draws(&["kkkk"]))
            .unwrap();
        let title = r#"say "hi": now \o/"#;
        folder
            .set("kkkk", &[("title".into(), title.into())])
            .unwrap();
        assert_eq!(folder.find("kkkk").unwrap().title, title);
        // Regression: a line break was written raw and read as a new key.
        let before = fs::read_to_string(folder.find("kkkk").unwrap().path).unwrap();
        let err = folder
            .set("kkkk", &[("title".into(), "one\nstatus: done".into())])
            .unwrap_err();
        assert!(err.to_string().contains("line break"), "{err}");
        let after = fs::read_to_string(folder.find("kkkk").unwrap().path).unwrap();
        assert_eq!(before, after);
        let tags = ["a\nb".to_owned()];
        let mut bad = new("Tagged", "bug");
        bad.tags = &tags;
        assert!(folder.create(&bad, &mut draws(&["llll"])).is_err());
    }

    #[test]
    fn a_rename_onto_a_taken_name_changes_nothing() {
        // Regression: the new id was written before the file name was
        // checked, so a failure left them disagreeing.
        let (_d, folder) = folder();
        let d = &folder.dir;
        let text = "---\nid: DCV-42\nstatus: todo\n---\nBody.\n";
        let path = d.join("DCV-42 Same.md");
        fs::write(&path, text).unwrap();
        fs::write(d.join("DCV-kqzv Same.md"), "Already here.\n").unwrap();
        let err = folder
            .rename(&path, "DCV-42", "DCV-kqzv", text)
            .unwrap_err();
        assert!(err.to_string().contains("already exists"), "{err}");
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        assert_eq!(
            fs::read_to_string(d.join("DCV-kqzv Same.md")).unwrap(),
            "Already here.\n"
        );
    }

    #[test]
    fn crlf_tickets_are_tickets_and_keep_their_endings() {
        // Regression: a CRLF note wasn't seen as having front matter, and
        // doctor --fix prepended a second block.
        let (_d, folder) = folder();
        let path = folder.dir.join("DCV-kkkk Windows.md");
        let text = "---\r\nid: DCV-kkkk\r\nstatus: todo\r\nkind: bug\r\ntags:\r\n  - dcv/ticket\r\n---\r\nBody.\r\n\r\n## Related\r\n\r\n- [[dcv]]\r\n";
        fs::write(&path, text).unwrap();
        assert!(folder.problems().unwrap().is_empty());
        assert!(folder.fix(&mut draws(&[])).unwrap().renamed.is_empty());
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        folder
            .claim(
                "kkkk",
                "agent",
                Steal::No,
                Blockers::Refuse,
                Offers::Respect,
                "T",
            )
            .unwrap();
        folder.note("kkkk", "agent", "Started.", "T").unwrap();
        let after = fs::read_to_string(&path).unwrap();
        assert!(!after.replace("\r\n", "").contains('\n'), "{after:?}");
        assert!(after.contains("assignee: agent\r\n"));
        assert!(after.contains("## Notes\r\n\r\n- T agent: Started.\r\n\r\n## Related"));
    }

    #[test]
    fn notes_icloud_has_evicted_still_hold_their_names() {
        // Regression: `.Name.md.icloud` placeholders were skipped, so their
        // ids could be handed out again and links to them looked broken.
        let (_d, folder) = folder();
        let d = &folder.dir;
        fs::write(d.join(".DCV-kkkk Away.md.icloud"), b"bplist").unwrap();
        fs::write(
            d.join("DCV-llll Here.md"),
            "---\nid: DCV-llll\nstatus: todo\nblocked_by:\n  - \"[[DCV-kkkk Away]]\"\n---\nSee [[DCV-kkkk Away]].\n",
        )
        .unwrap();
        let t = folder
            .create(&new("New", "bug"), &mut draws(&["kkkk", "mmmm"]))
            .unwrap();
        assert_eq!(t.id, "DCV-mmmm");
        let err = folder.find("kkkk").unwrap_err().to_string();
        assert!(err.contains("isn't downloaded from iCloud"), "{err}");
        assert!(err.contains("brctl download"), "{err}");
        let problems = folder.problems().unwrap();
        assert_eq!(
            problems,
            [Problem::NotDownloaded {
                path: d.join(".DCV-kkkk Away.md.icloud")
            }]
        );
        assert!(
            problems[0]
                .to_string()
                .starts_with("DCV-kkkk Away.md isn't downloaded")
        );
    }

    #[test]
    fn fix_does_not_give_a_stray_the_name_of_an_evicted_note() {
        // Regression: doctor --fix counted only readable tickets as taken,
        // so a stray named like an evicted note kept that name.
        let (_d, folder) = folder();
        let d = &folder.dir;
        fs::write(d.join(".DCV-kkkk Away.md.icloud"), b"bplist").unwrap();
        fs::write(d.join("DCV-kkkk Stray.md"), "Some notes.\n").unwrap();
        let renamed = folder.fix(&mut draws(&["kkkk", "mmmm"])).unwrap().renamed;
        assert_eq!(renamed.len(), 1);
        assert_eq!(renamed[0].id, "DCV-mmmm");
        assert!(d.join("DCV-mmmm Stray.md").exists());
    }

    #[test]
    fn links_match_note_names_in_any_case() {
        let (_d, folder) = folder();
        let d = &folder.dir;
        fs::write(
            d.join("DCV-kkkk Target.md"),
            "---\nid: DCV-kkkk\nstatus: todo\n---\n",
        )
        .unwrap();
        fs::write(
            d.join("DCV-llll Linker.md"),
            "---\nid: DCV-llll\nstatus: todo\n---\n[[DCV-kkkk target]]\n",
        )
        .unwrap();
        assert!(folder.problems().unwrap().is_empty());
    }

    #[test]
    fn an_offer_is_hidden_from_others_ready_and_listed_in_mine() {
        let (_d, folder) = folder();
        ticket(&folder, "DCV-kkkk Free", "todo", "");
        ticket(&folder, "DCV-llll Offered", "todo", "assignee: w2\n");
        ticket(&folder, "DCV-mmmm For another", "todo", "assignee: w3\n");
        // Held, not offered: nobody's ready lists it.
        ticket(
            &folder,
            "DCV-nnnn Held",
            "todo",
            "assignee: w2\nclaimed: 2026-12-04T00:00:00Z\n",
        );
        assert_eq!(names(&folder.ready().unwrap()), ["DCV-kkkk"]);
        assert_eq!(names(&folder.ready_for(Some("w1")).unwrap()), ["DCV-kkkk"]);
        // What's offered to w2 comes first: it's w2's queue.
        assert_eq!(
            names(&folder.ready_for(Some("w2")).unwrap()),
            ["DCV-llll", "DCV-kkkk"]
        );
        let t = folder.find("llll").unwrap();
        assert!(folder.is_offered(&t) && !folder.is_claimed(&t));
        let claims = folder.claims().unwrap();
        let held: Vec<&str> = claims.iter().map(|c| c.ticket.id.as_str()).collect();
        assert_eq!(held, ["DCV-nnnn"]);
    }

    #[test]
    fn enqueue_offers_tickets_in_order_and_moves_queued_ones() {
        let (_d, folder) = folder();
        for name in ["DCV-kkkk K", "DCV-llll L", "DCV-mmmm M", "DCV-nnnn N"] {
            ticket(&folder, name, "todo", "");
        }
        let q = |refs: &[&str], place| {
            let refs: Vec<String> = refs.iter().map(|r| r.to_string()).collect();
            let queue = folder.enqueue(&refs, "w1", place).unwrap();
            queue.into_iter().map(|t| t.id).collect::<Vec<_>>()
        };
        assert_eq!(q(&["mm", "kk"], Place::End), ["DCV-mmmm", "DCV-kkkk"]);
        assert_eq!(
            q(&["nn"], Place::At(1)),
            ["DCV-nnnn", "DCV-mmmm", "DCV-kkkk"]
        );
        // Queueing one already there moves it; a place past the end is the
        // end; a ticket named twice goes in once.
        assert_eq!(
            q(&["nn", "ll", "nn"], Place::At(9)),
            ["DCV-mmmm", "DCV-kkkk", "DCV-nnnn", "DCV-llll"]
        );
        let t = folder.find("nnnn").unwrap();
        assert_eq!((t.assignee.as_deref(), t.queue), (Some("w1"), Some(3)));
        assert!(folder.is_offered(&t));
        // Only the queue's front-matter lines change.
        let text = fs::read_to_string(&t.path).unwrap();
        assert!(text.contains("assignee: w1\nqueue: 3\n"), "{text}");
        assert_eq!(
            names(&folder.queue_of("w1").unwrap()),
            ["DCV-mmmm", "DCV-kkkk", "DCV-nnnn", "DCV-llll"]
        );
        // Others don't see w1's queue as ready; w1 sees it first, in order.
        assert!(folder.ready_for(Some("w2")).unwrap().is_empty());
        assert_eq!(
            names(&folder.ready_for(Some("w1")).unwrap()),
            ["DCV-mmmm", "DCV-kkkk", "DCV-nnnn", "DCV-llll"]
        );
    }

    #[test]
    fn enqueue_refuses_what_others_have_and_changes_nothing() {
        let (_d, folder) = folder();
        ticket(&folder, "DCV-kkkk Free", "todo", "");
        ticket(&folder, "DCV-llll Offered", "todo", "assignee: w2\n");
        ticket(
            &folder,
            "DCV-mmmm Held",
            "doing",
            "assignee: w2\nclaimed: 2026-12-04T00:00:00Z\n",
        );
        ticket(&folder, "DCV-nnnn Done", "done", "");
        let before = fs::read_to_string(folder.find("kkkk").unwrap().path).unwrap();
        for (other, says) in [("ll", "offered to w2"), ("mm", "claimed by w2")] {
            let err = folder
                .enqueue(&["kk".into(), other.into()], "w1", Place::End)
                .unwrap_err();
            assert!(err.downcast_ref::<Refused>().is_some(), "{err}");
            assert!(err.to_string().contains(says), "{err}");
        }
        let err = folder
            .enqueue(&["nn".into()], "w1", Place::End)
            .unwrap_err();
        assert!(err.downcast_ref::<Refused>().is_none(), "{err}");
        assert!(err.to_string().contains("only open tickets"), "{err}");
        let err = folder
            .enqueue(&["mm".into()], "w2", Place::End)
            .unwrap_err();
        assert!(err.to_string().contains("already claimed by w2"), "{err}");
        let after = fs::read_to_string(folder.find("kkkk").unwrap().path).unwrap();
        assert_eq!(before, after);
        // An offer made with `tk set` is in the queue, after placed ones,
        // and gets a place when the queue is numbered again.
        assert_eq!(
            names(&folder.enqueue(&["kk".into()], "w2", Place::End).unwrap()),
            ["DCV-llll", "DCV-kkkk"]
        );
        assert_eq!(folder.find("llll").unwrap().queue, Some(1));
    }

    #[test]
    fn claiming_releasing_closing_or_reassigning_leaves_the_queue() {
        let (_d, folder) = folder();
        for name in ["DCV-kkkk K", "DCV-llll L", "DCV-mmmm M", "DCV-nnnn N"] {
            ticket(&folder, name, "todo", "");
        }
        let all = ["kk", "ll", "mm", "nn"].map(String::from);
        folder.enqueue(&all, "w1", Place::End).unwrap();
        folder
            .claim(
                "kk",
                "w1",
                Steal::No,
                Blockers::Refuse,
                Offers::Respect,
                "T",
            )
            .unwrap();
        folder.release("ll", "w1", "T").unwrap();
        folder
            .set("mm", &[("status".into(), "done".into())])
            .unwrap();
        let set = folder
            .set("nn", &[("assignee".into(), "w2".into())])
            .unwrap();
        assert!(
            set.changes
                .iter()
                .any(|c| c.field == QUEUE && c.to.is_none())
        );
        for t in ["kk", "ll", "mm", "nn"] {
            let t = folder.find(t).unwrap();
            let text = fs::read_to_string(&t.path).unwrap();
            assert!(!text.contains("queue:"), "{text}");
        }
        assert!(folder.queue_of("w1").unwrap().is_empty());
        assert!(
            folder
                .problems()
                .unwrap()
                .iter()
                .all(|p| !matches!(p, Problem::StrayQueue { .. }))
        );
    }

    #[test]
    fn set_checks_a_queue_place_and_doctor_reports_a_stray_one() {
        let (_d, folder) = folder();
        ticket(&folder, "DCV-kkkk Offered", "todo", "assignee: w1\n");
        ticket(&folder, "DCV-llll Unassigned", "todo", "queue: 2\n");
        for bad in ["0", "first", "-1"] {
            let err = folder.set("kk", &[(QUEUE.into(), bad.into())]).unwrap_err();
            assert!(err.to_string().contains("place in a queue"), "{err}");
        }
        folder.set("kk", &[(QUEUE.into(), "4".into())]).unwrap();
        assert_eq!(folder.find("kk").unwrap().queue, Some(4));
        let stray: Vec<String> = folder
            .problems()
            .unwrap()
            .iter()
            .filter(|p| matches!(p, Problem::StrayQueue { .. }))
            .map(|p| p.to_string())
            .collect();
        assert_eq!(
            stray,
            [
                "DCV-llll Unassigned.md: has queue 2 but isn't offered to anyone (`tk set ID queue=` removes it)"
            ]
        );
    }

    #[test]
    fn only_the_offered_agent_claims_an_offer_without_force() {
        let (_d, folder) = folder();
        ticket(&folder, "DCV-kkkk Offered", "todo", "assignee: w2\n");
        let err = folder
            .claim(
                "kkkk",
                "w1",
                Steal::No,
                Blockers::Refuse,
                Offers::Respect,
                "T",
            )
            .unwrap_err();
        assert!(err.downcast_ref::<Refused>().is_some(), "{err}");
        assert!(err.to_string().contains("offered to w2"), "{err}");
        // --steal is for a held ticket; an offer needs --force.
        assert!(
            folder
                .claim(
                    "kkkk",
                    "w1",
                    Steal::Yes,
                    Blockers::Refuse,
                    Offers::Respect,
                    "T"
                )
                .is_err()
        );
        let c = folder
            .claim(
                "kkkk",
                "w2",
                Steal::No,
                Blockers::Refuse,
                Offers::Respect,
                "T",
            )
            .unwrap();
        assert_eq!(c.ticket.assignee.as_deref(), Some("w2"));
        assert!(c.ticket.claimed.is_some() && c.from.is_none());
        assert!(folder.is_claimed(&c.ticket));
        // Forced, another agent takes an offer.
        ticket(&folder, "DCV-llll Offered too", "todo", "assignee: w2\n");
        let c = folder
            .claim(
                "llll",
                "w1",
                Steal::No,
                Blockers::Ignore,
                Offers::Ignore,
                "T",
            )
            .unwrap();
        assert_eq!(c.ticket.assignee.as_deref(), Some("w1"));
    }

    #[test]
    fn release_withdraws_an_offer() {
        let (_d, folder) = folder();
        ticket(&folder, "DCV-kkkk Offered", "todo", "assignee: w2\n");
        let r = folder
            .release("kkkk", "triage", "2026-12-04 15:00Z")
            .unwrap();
        assert_eq!(r.from, "w2");
        assert_eq!(r.ticket.assignee, None);
        assert_eq!(r.ticket.status.as_deref(), Some("todo"));
        let text = fs::read_to_string(&r.ticket.path).unwrap();
        assert!(
            text.contains("2026-12-04 15:00Z triage: Offer to w2 withdrawn by triage."),
            "{text}"
        );
        assert_eq!(names(&folder.ready().unwrap()), ["DCV-kkkk"]);
    }

    #[test]
    fn doctor_reports_an_offer_nobody_took() {
        let (_d, folder) = folder();
        ticket(&folder, "DCV-kkkk Offered", "todo", "assignee: w2\n");
        assert!(folder.problems().unwrap().is_empty());
        let later = jiff::Timestamp::now() + jiff::SignedDuration::from_hours(48);
        let shown: Vec<String> = folder
            .problems_at(later)
            .unwrap()
            .iter()
            .map(|p| p.to_string())
            .collect();
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert!(
            shown[0].starts_with("DCV-kkkk Offered.md: offered to w2 and not taken since "),
            "{shown:?}"
        );
        assert!(shown[0].ends_with("(`tk release` withdraws the offer)"));
        // Once claimed, it's a claim, judged as claims are.
        folder
            .claim(
                "kkkk",
                "w2",
                Steal::No,
                Blockers::Refuse,
                Offers::Respect,
                "T",
            )
            .unwrap();
        assert!(folder.problems().unwrap().is_empty());
    }

    #[test]
    fn a_refused_claim_is_its_own_error() {
        let (_d, folder) = folder();
        folder
            .create(&new("Held", "bug"), &mut draws(&["kkkk"]))
            .unwrap();
        folder
            .create(&new("Waits", "bug"), &mut draws(&["llll"]))
            .unwrap();
        folder.block("llll", "kkkk").unwrap();
        folder
            .claim(
                "kkkk",
                "a",
                Steal::No,
                Blockers::Refuse,
                Offers::Respect,
                "T",
            )
            .unwrap();
        let held = folder
            .claim(
                "kkkk",
                "b",
                Steal::No,
                Blockers::Refuse,
                Offers::Respect,
                "T",
            )
            .unwrap_err();
        assert!(held.downcast_ref::<Refused>().is_some(), "{held}");
        let waits = folder
            .claim(
                "llll",
                "b",
                Steal::No,
                Blockers::Refuse,
                Offers::Respect,
                "T",
            )
            .unwrap_err();
        assert!(waits.downcast_ref::<Refused>().is_some(), "{waits}");
        // Other failures are ordinary errors.
        let missing = folder
            .claim(
                "zzzz",
                "b",
                Steal::No,
                Blockers::Refuse,
                Offers::Respect,
                "T",
            )
            .unwrap_err();
        assert!(missing.downcast_ref::<Refused>().is_none());
    }

    #[test]
    fn ticket_json_always_has_its_optional_fields() {
        let (_d, folder) = folder();
        let t = folder
            .create(&new("Bare", "bug"), &mut draws(&["kkkk"]))
            .unwrap();
        let v = serde_json::to_value(&t).unwrap();
        for key in ["assignee", "priority", "claimed", "parent"] {
            assert_eq!(v[key], serde_json::Value::Null, "{key}");
        }
        assert_eq!(v["blocked_by"], serde_json::json!([]));
    }
}
