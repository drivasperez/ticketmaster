//! A folder of tickets: reading them, and every change tk makes to it.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    /// When it was created, as written in front matter.
    pub created: Option<String>,
    /// The name of the ticket this one is part of, from front matter's
    /// `parent`, which is usually a link such as `"[[DCV-kqzv Title]]"`.
    pub parent: Option<String>,
    pub path: PathBuf,
}

/// A markdown note in the folder that isn't a ticket, because it has no id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Stray {
    pub path: PathBuf,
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
/// body and the folder's footer, as a kind with no template does.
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FieldChange {
    pub field: String,
    pub from: Option<String>,
    pub to: String,
}

/// What `doctor --fix` did.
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

    /// Every ticket, and every note that has no id.
    pub fn scan(&self) -> anyhow::Result<(Vec<Ticket>, Vec<Stray>)> {
        let mut tickets = Vec::new();
        let mut strays = Vec::new();
        for path in self.notes()? {
            let text = fs::read_to_string(&path)
                .with_context(|| format!("can't read {}", path.display()))?;
            match read_ticket(&path, &text) {
                Some(t) => tickets.push(t),
                None => strays.push(Stray { path }),
            }
        }
        Ok((tickets, strays))
    }

    /// Tickets in list order: by status as the config orders them, then by
    /// priority, most important first, then oldest first.
    pub fn list(&self, scope: Scope) -> anyhow::Result<Vec<Ticket>> {
        let (mut tickets, _) = self.scan()?;
        if scope == Scope::Open {
            tickets.retain(|t| !self.config.is_closed(t.status.as_deref()));
        }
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
        Ok(tickets)
    }

    /// The ticket a reference names: its full id, or the part after the
    /// prefix, in any case, or a prefix of that part that no other ticket
    /// shares (`kq` for `DCV-kqzv`). A whole name wins over a prefix.
    /// Numbered names match only whole.
    pub fn find(&self, reference: &str) -> anyhow::Result<Ticket> {
        let (tickets, _) = self.scan()?;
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
        match prefixed.len() {
            0 => bail!("no ticket {reference} in {}", self.dir.display()),
            1 => Ok(prefixed.remove(0)),
            n => {
                prefixed.sort_by_key(|t| id::natural(&t.id));
                let candidates: Vec<String> = prefixed
                    .iter()
                    .map(|t| format!("  {} {}", t.id, t.title))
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
            if !tags.contains(tag) {
                tags.push(tag.clone());
            }
        }
        let template = match template {
            Template::Use => self.template(new.kind)?,
            Template::Skip => None,
        }
        .or_else(|| self.config.footer.clone());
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
        text.push_str(&fill(template.as_deref(), new.body));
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
        let (tickets, strays) = self.scan()?;
        let mut taken: Vec<String> = tickets.iter().map(|t| t.id.to_ascii_lowercase()).collect();
        // A stray named like a ticket holds that name too, so adopting it
        // later can keep it.
        for stray in strays {
            if let Some(stem) = stray.path.file_stem().and_then(|s| s.to_str())
                && let Some(word) = stem.split(' ').next()
            {
                taken.push(word.to_ascii_lowercase());
            }
        }
        Ok(taken)
    }

    fn fresh_id(&self, taken: &[String], draw: Draw) -> String {
        loop {
            let name = format!("{}-{}", self.config.prefix, draw());
            if !taken.contains(&name.to_ascii_lowercase()) {
                return name;
            }
        }
    }

    /// Sets front-matter fields on a ticket, checking status and kind, and
    /// says what each was before.
    pub fn set(&self, reference: &str, fields: &[(String, String)]) -> anyhow::Result<Set> {
        let ticket = self.find(reference)?;
        let mut text = fs::read_to_string(&ticket.path)?;
        let mut changes = Vec::new();
        for (key, value) in fields {
            changes.push(FieldChange {
                field: key.clone(),
                from: match key.as_str() {
                    "tags" => Some(note::list(&text, key).join(", ")).filter(|t| !t.is_empty()),
                    _ => note::field(&text, key),
                },
                to: value.clone(),
            });
            match key.as_str() {
                "status" => self.config.check_status(value)?,
                "kind" => self.config.check_kind(value)?,
                "priority" => self.config.check_priority(value)?,
                "id" => bail!("a ticket's id doesn't change; `tk doctor --fix` renames duplicates"),
                "created" => bail!("created records when the ticket was made"),
                "parent" => {
                    let link = self.parent_value(&ticket, value)?;
                    changes.last_mut().expect("pushed above").to = link.clone();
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
                _ if key.is_empty()
                    || !key
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') =>
                {
                    bail!("{key:?} isn't a field name")
                }
                _ => {}
            }
            text = note::set_field(&text, key, value);
        }
        fs::write(&ticket.path, &text)?;
        Ok(Set {
            ticket: read_ticket(&ticket.path, &text).expect("setting fields keeps the id"),
            changes,
        })
    }

    /// Adds a timestamped note to a ticket's `## Notes` section, making the
    /// section above the footer's heading if it's missing. Only that section
    /// changes.
    pub fn note(
        &self,
        reference: &str,
        author: Option<&str>,
        text: &str,
        stamp: &str,
    ) -> anyhow::Result<Ticket> {
        if text.trim().is_empty() {
            bail!("the note is empty");
        }
        let _lock = Lock::take(&self.dir)?;
        let ticket = self.find(reference)?;
        let before = fs::read_to_string(&ticket.path)?;
        let entry = note::note_entry(stamp, author, text);
        let after = note::add_note(&before, &entry, &self.footer_heading());
        fs::write(&ticket.path, &after)?;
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
    /// names, or nothing when `value` is empty, which takes the parent away.
    /// A ticket can't be its own parent, or its own parent's.
    fn parent_value(&self, ticket: &Ticket, value: &str) -> anyhow::Result<String> {
        if value.is_empty() {
            return Ok(String::new());
        }
        let parent = self.find(value)?;
        let (tickets, _) = self.scan()?;
        let mut up = Some(parent.id.clone());
        let mut steps = 0;
        while let Some(id) = up {
            if id.eq_ignore_ascii_case(&ticket.id) {
                bail!(
                    "{} is part of {}, so it can't be its parent",
                    parent.id,
                    ticket.id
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
        let (tickets, strays) = self.scan()?;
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
        let stems: Vec<String> = self
            .notes()?
            .iter()
            .filter_map(|p| p.file_stem().and_then(|s| s.to_str()).map(str::to_owned))
            .collect();
        let ticket_link = format!("{}-", self.config.prefix);
        for t in &tickets {
            // A parent that names no ticket is reported once, as that.
            let missing_parent = t
                .parent
                .as_ref()
                .filter(|p| !tickets.iter().any(|o| o.id.eq_ignore_ascii_case(p)));
            if let Some(parent) = missing_parent {
                problems.push(Problem::MissingParent {
                    path: t.path.clone(),
                    parent: parent.clone(),
                });
            }
            let text = fs::read_to_string(&t.path)?;
            for target in note::links(&text) {
                if missing_parent.is_some_and(|p| target.split(' ').next() == Some(p)) {
                    continue;
                }
                if target.starts_with(&ticket_link) && !stems.iter().any(|s| s == target) {
                    problems.push(Problem::BrokenLink {
                        path: t.path.clone(),
                        target: target.to_owned(),
                    });
                }
            }
        }
        problems.sort_by_key(|p| match p {
            Problem::Duplicate { .. } => 0,
            Problem::NoId { .. } => 1,
            _ => 2,
        });
        Ok(problems)
    }

    /// Fixes what can be fixed without judgement: notes with no id get one,
    /// and of tickets sharing an id, all but the oldest get new ones. Links
    /// to a renamed note in the folder are rewritten.
    pub fn fix(&self, draw: Draw) -> anyhow::Result<Vec<Renamed>> {
        let _lock = Lock::take(&self.dir)?;
        let mut renamed = Vec::new();
        let (tickets, strays) = self.scan()?;
        let mut taken: Vec<String> = tickets.iter().map(|t| t.id.to_ascii_lowercase()).collect();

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
                renamed.push(self.rename(&t.path, &t.id, &name)?);
            }
        }

        for stray in strays {
            let text = fs::read_to_string(&stray.path)?;
            let stem = stem(&stray.path);
            // A note already named like a ticket keeps that name if it's free.
            let named = stem
                .split(' ')
                .next()
                .filter(|w| id::suffix(&self.config.prefix, w) != *w)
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
            fs::write(&stray.path, &text)?;
            renamed.push(self.rename(&stray.path, &name, &name)?);
        }
        Ok(renamed)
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
        fs::write(&target, &text)?;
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

    /// Gives the note at `path` the id `name`: sets it in front matter,
    /// renames the file so it starts with the name, and rewrites links to
    /// it from the folder's other notes.
    fn rename(&self, path: &Path, old: &str, name: &str) -> anyhow::Result<Renamed> {
        let text = fs::read_to_string(path)?;
        fs::write(path, note::set_field(&text, "id", name))?;
        let old_stem = stem(path);
        let title = strip_name(&old_stem, &self.config.prefix);
        let title = if title.is_empty() || title == old {
            String::new()
        } else {
            format!(" {title}")
        };
        let new_stem = format!("{name}{title}");
        let to = path.with_file_name(format!("{new_stem}.md"));
        if to != path {
            if to.exists() {
                bail!("{} already exists", to.display());
            }
            fs::rename(path, &to)?;
            for other in self.notes()? {
                let text = fs::read_to_string(&other)?;
                let new = note::rewrite_links(&text, &old_stem, &new_stem);
                if new != text {
                    fs::write(&other, new)?;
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
        Some((first, rest)) if id::suffix(prefix, first) != first => rest.trim(),
        None if id::suffix(prefix, stem) != stem => "",
        _ => stem,
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// The local time to the minute, as notes are stamped.
pub fn note_stamp() -> String {
    jiff::ZonedDateTime::now()
        .strftime("%Y-%m-%d %H:%M")
        .to_string()
}

fn now() -> String {
    jiff::Timestamp::now()
        .round(jiff::Unit::Second)
        .unwrap_or_else(|_| jiff::Timestamp::now())
        .to_string()
}

/// Held while tk changes the folder, so two tk processes don't hand out the
/// same id. A lock left by a process that died is taken over after a while.
struct Lock {
    path: PathBuf,
}

const LOCK: &str = ".tk.lock";
const STALE: Duration = Duration::from_secs(10);
const WAIT: Duration = Duration::from_secs(5);

impl Lock {
    fn take(dir: &Path) -> anyhow::Result<Lock> {
        let path = dir.join(LOCK);
        let start = std::time::Instant::now();
        loop {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut f) => {
                    let _ = write!(f, "{}", std::process::id());
                    return Ok(Lock { path });
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                    let age = modified(&path).and_then(|m| m.elapsed().ok());
                    if age.is_some_and(|a| a > STALE) {
                        let _ = fs::remove_file(&path);
                        continue;
                    }
                    if start.elapsed() > WAIT {
                        bail!(
                            "another tk is changing {} ({} exists)",
                            dir.display(),
                            path.display()
                        );
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => {
                    return Err(e).with_context(|| format!("can't create {}", path.display()));
                }
            }
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// A new ticket's text below its front matter: the template with `{body}`
/// replaced by the body (only the first marker), or the body then the
/// template when it has no marker.
fn fill(template: Option<&str>, body: &str) -> String {
    const MARKER: &str = "{body}";
    let body = body.trim();
    let text = match template {
        Some(t) if t.contains(MARKER) => t.replacen(MARKER, body, 1),
        Some(t) if !body.is_empty() => format!("{body}\n\n{}", t.trim_start_matches('\n')),
        Some(t) => t.to_owned(),
        None => body.to_owned(),
    };
    let text = text.trim_start_matches('\n').trim_end();
    if text.is_empty() {
        String::new()
    } else {
        format!("{text}\n")
    }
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
        // The lock is gone afterwards.
        assert!(!folder.dir.join(LOCK).exists());
    }

    #[test]
    fn the_body_fills_the_first_marker_or_goes_first() {
        let t = "## Steps\n\n{body}\n\n## Expected\n\n{body}\n";
        assert_eq!(
            fill(Some(t), "Click.\n"),
            "## Steps\n\nClick.\n\n## Expected\n\n{body}\n"
        );
        assert_eq!(fill(Some("{body}\n\n## Related\n"), ""), "## Related\n");
        assert_eq!(
            fill(Some("## Related\n\n- [[dcv]]"), "It breaks."),
            "It breaks.\n\n## Related\n\n- [[dcv]]\n"
        );
        assert_eq!(fill(Some("## Related\n"), ""), "## Related\n");
        assert_eq!(fill(None, " It breaks. \n"), "It breaks.\n");
        assert_eq!(fill(None, ""), "");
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
        let t = folder.create(&bug, &mut draws(&["aaaa"])).unwrap();
        assert_eq!(
            text(t),
            "## Steps\n\nOpen the page.\n\n## Expected\n\n## Actual\n"
        );

        let design = NewTicket {
            body: "A new page.",
            ..new("Page", "design")
        };
        let t = folder.create(&design, &mut draws(&["bbbb"])).unwrap();
        assert_eq!(
            text(t),
            "A new page.\n\nThe first deliverable is a design doc.\n"
        );

        // A kind with no template gets the footer, and so does skipping it.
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
        assert!(e.contains("DCV-kqab Two"), "{e}");
        assert!(e.contains("DCV-kqzv One"), "{e}");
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
        let renamed = folder.fix(&mut draws(&["kqzv"])).unwrap();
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
    fn doctor_fix_names_strays_keeping_a_free_name_they_already_have() {
        let (_d, folder) = folder();
        let d = &folder.dir;
        fs::write(d.join("DCV-37 Review Mode.md"), "Batch sending.\n").unwrap();
        fs::write(d.join("Idea.md"), "---\nkind: feature\n---\nAn idea.\n").unwrap();
        let mut renamed = folder.fix(&mut draws(&["kqzv"])).unwrap();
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
        assert_eq!(set.changes[0].to, "[[DCV-kqzv Code review]]");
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
    fn a_stale_lock_is_taken_over() {
        let (_d, folder) = folder();
        let lock = folder.dir.join(LOCK);
        fs::write(&lock, "999999").unwrap();
        let old = SystemTime::now() - Duration::from_secs(60);
        fs::File::options()
            .write(true)
            .open(&lock)
            .unwrap()
            .set_modified(old)
            .unwrap();
        folder
            .create(&new("X", "bug"), &mut draws(&["kqzv"]))
            .unwrap();
        assert!(!lock.exists());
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
            .note("kqzv", Some("claude-2"), "Found it.", "2026-12-04 15:20")
            .unwrap();
        folder
            .note("DCV-kqzv", None, "Fixed in note.rs.\n", "2026-12-04 15:25")
            .unwrap();
        let after = fs::read_to_string(&t.path).unwrap();
        assert_eq!(
            after,
            before.replace(
                "## Related",
                "## Notes\n\n- 2026-12-04 15:20 claude-2: Found it.\n- 2026-12-04 15:25: Fixed in note.rs.\n\n## Related"
            )
        );
        assert!(folder.note("kqzv", None, "  \n", "T").is_err());
        assert!(!folder.dir.join(LOCK).exists());
    }
}
