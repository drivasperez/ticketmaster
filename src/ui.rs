//! `tk ui`: a terminal viewer over a ticket folder.
//!
//! The state and its key handling (`App`) are separate from drawing
//! (`draw`) and from the terminal (`run`), so tests drive the app with keys
//! and check what it draws on a test backend. Every change to a ticket goes
//! through `Folder`, so the config's rules apply here as on the command
//! line.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use ratatui::Frame;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};

use crate::folder::{Draw, Folder, NewTicket, Ticket, Unreadable};
use crate::recent::{self, Clock, Fade};
use crate::short::Shorts;

/// Whether the viewer may change tickets. `tk ui --watch` is read-only, so
/// a stray key on a dashboard changes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    ReadWrite,
    ReadOnly,
}

/// How the tickets are laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arrange {
    /// A list beside the selected ticket.
    List,
    /// A column per open status, and one of recently closed tickets.
    Board,
    /// A column per assignee, and one of ready, unclaimed tickets.
    Who,
}

/// How many closed tickets the board's last column shows.
const RECENTLY_CLOSED: usize = 10;

/// How many changes the viewer remembers.
const EVENTS: usize = 100;

/// Which tickets the list shows, by status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Statuses {
    Open,
    All,
    Only(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Normal,
    /// Typing a search; the query is live as it's typed.
    Search,
    /// Typing a new ticket's title.
    NewTitle(String),
    /// Picking a new ticket's kind.
    NewKind {
        title: String,
        kind: usize,
    },
    /// Picking the selected ticket's status.
    SetStatus {
        pick: usize,
    },
    /// Picking the selected ticket's priority.
    SetPriority {
        pick: usize,
    },
    Help,
}

/// What the terminal loop has to do after a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    None,
    Quit,
    /// Open the note in the user's editor.
    Edit(PathBuf),
    /// Open the note in Obsidian.
    Obsidian(PathBuf),
}

pub struct App {
    folder: Folder,
    tickets: Vec<Ticket>,
    /// Each ticket's whole note, lowercased, for search.
    texts: Vec<String>,
    /// Indexes into `tickets` that pass the filters, in order, with each
    /// child right after its parent (or its parent's last child).
    shown: Vec<usize>,
    /// How deep each of `shown` sits under parents that are shown.
    depth: Vec<usize>,
    /// How many children each of `shown` has among the shown or folded.
    kids: Vec<usize>,
    /// Parents whose children are hidden, by name.
    folded: Vec<String>,
    list: ListState,
    statuses: Statuses,
    kind: Option<String>,
    /// Only tickets assigned to this name, when set.
    assignee: Option<String>,
    /// Each ticket's open blockers, beside `tickets`.
    blockers: Vec<Vec<String>>,
    query: String,
    mode: Mode,
    /// The selected ticket's text and how far it's scrolled.
    detail: String,
    scroll: u16,
    /// A line for the status bar, such as an error.
    message: Option<String>,
    /// What the folder looked like at the last scan, to notice changes.
    seen: Vec<(PathBuf, Option<SystemTime>)>,
    /// Status changes made here, newest last, for `u` to take back.
    undo: Vec<Change>,
    /// How much of each ticket's name to type, to highlight it.
    shorts: Shorts,
    access: Access,
    arrange: Arrange,
    clock: Clock,
    /// When each note last changed on disk, beside `tickets`.
    modified: Vec<Option<jiff::Timestamp>>,
    /// Changes noticed between reloads, oldest first.
    events: Vec<recent::Event>,
    /// Notes the last read couldn't read, left out of the tickets.
    unreadable: Vec<Unreadable>,
    /// The bar's message for a reload on an idle tick that failed, so it
    /// leaves the bar once a read works again.
    reload_error: Option<String>,
}

/// A status change made in the viewer.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Change {
    id: String,
    from: Option<String>,
    to: String,
}

impl App {
    pub fn new(folder: Folder) -> anyhow::Result<App> {
        App::with(folder, Access::ReadWrite, recent::system_clock())
    }

    /// A viewer with the given access, telling the time by `clock`.
    pub fn with(folder: Folder, access: Access, clock: Clock) -> anyhow::Result<App> {
        let mut app = App {
            folder,
            tickets: vec![],
            texts: vec![],
            shown: vec![],
            depth: vec![],
            kids: vec![],
            folded: vec![],
            list: ListState::default(),
            statuses: Statuses::Open,
            kind: None,
            assignee: None,
            blockers: vec![],
            query: String::new(),
            mode: Mode::Normal,
            detail: String::new(),
            scroll: 0,
            message: None,
            seen: vec![],
            undo: vec![],
            shorts: Shorts::default(),
            access,
            arrange: Arrange::List,
            clock,
            modified: vec![],
            events: vec![],
            unreadable: vec![],
            reload_error: None,
        };
        app.reload()?;
        // The first read finds every ticket; none of them is a change.
        app.events.clear();
        Ok(app)
    }

    /// The latest change noticed to the ticket named `id`, if any.
    fn last_event(&self, id: &str) -> Option<&recent::Event> {
        self.events.iter().rev().find(|e| e.id == id)
    }

    /// How a ticket's recent-change mark looks now.
    fn fade(&self, id: &str) -> Fade {
        self.last_event(id).map_or(Fade::Gone, |e| {
            Fade::of((self.clock)().duration_since(e.at))
        })
    }

    /// When anything in the folder last changed: the newest note on disk or
    /// change noticed, whichever is later.
    fn last_change(&self) -> Option<jiff::Timestamp> {
        let disk = self.modified.iter().flatten().max().copied();
        let seen = self.events.last().map(|e| e.at);
        disk.max(seen)
    }

    /// Fails in a read-only viewer.
    fn writable(&self) -> anyhow::Result<()> {
        if self.access == Access::ReadOnly {
            anyhow::bail!("watching: tickets can't be changed here");
        }
        Ok(())
    }

    pub fn selected(&self) -> Option<&Ticket> {
        self.list
            .selected()
            .and_then(|i| self.shown.get(i))
            .map(|&i| &self.tickets[i])
    }

    /// Reads the folder again, keeping the selected ticket selected.
    pub fn reload(&mut self) -> anyhow::Result<()> {
        let keep = self.selected().map(|t| t.id.clone());
        self.load()?;
        self.refilter(keep.as_deref());
        Ok(())
    }

    /// Reads every ticket and its text.
    fn load(&mut self) -> anyhow::Result<()> {
        let scan = self.folder.scan()?;
        let mut tickets = scan.tickets;
        self.folder.sort(&mut tickets);
        self.unreadable = scan.unreadable;
        let old = std::mem::replace(&mut self.tickets, tickets);
        let old_texts = std::mem::take(&mut self.texts);
        self.texts = self
            .tickets
            .iter()
            .map(|t| {
                std::fs::read_to_string(&t.path)
                    .unwrap_or_default()
                    .to_lowercase()
            })
            .collect();
        self.blockers = self
            .tickets
            .iter()
            .map(|t| self.folder.open_blockers(t, &self.tickets))
            .collect();
        self.seen = signature(&self.folder.dir);
        self.shorts = Shorts::new(&self.folder.config, &self.tickets);
        self.modified = self
            .tickets
            .iter()
            .map(|t| {
                self.seen
                    .iter()
                    .find(|(p, _)| *p == t.path)
                    .and_then(|(_, m)| *m)
                    .and_then(|m| jiff::Timestamp::try_from(m).ok())
            })
            .collect();
        let now = (self.clock)();
        for (id, what) in recent::changes(&old, &old_texts, &self.tickets, &self.texts) {
            self.events.push(recent::Event { id, what, at: now });
        }
        let extra = self.events.len().saturating_sub(EVENTS);
        self.events.drain(..extra);
        Ok(())
    }

    /// Reloads if any note was added, removed or changed since the last scan.
    pub fn reload_if_changed(&mut self) -> anyhow::Result<bool> {
        if signature(&self.folder.dir) == self.seen {
            return Ok(false);
        }
        self.reload()?;
        Ok(true)
    }

    /// Reloads on an idle tick if the folder changed. A read that fails
    /// (the folder mid-sync, say) goes to the bar and is tried again on the
    /// next tick rather than ending the viewer, and its message leaves the
    /// bar once a read works again.
    pub fn tick(&mut self) {
        match self.reload_if_changed() {
            Ok(_) => {
                if let Some(e) = self.reload_error.take()
                    && self.message.as_ref() == Some(&e)
                {
                    self.message = None;
                }
            }
            Err(e) => {
                let m = format!("{e:#}");
                self.message = Some(m.clone());
                self.reload_error = Some(m);
            }
        }
    }

    fn refilter(&mut self, keep: Option<&str>) {
        let matched: Vec<usize> = (0..self.tickets.len())
            .filter(|&i| self.matches(i))
            .collect();
        // A ticket to keep selected is never folded away: its parents open.
        if let Some(id) = keep {
            let mut up = self
                .tickets
                .iter()
                .find(|t| t.id == id)
                .and_then(|t| t.parent.clone());
            let mut steps = 0;
            while let Some(p) = up.filter(|_| steps <= self.tickets.len()) {
                self.folded.retain(|f| !f.eq_ignore_ascii_case(&p));
                up = self
                    .tickets
                    .iter()
                    .find(|t| t.id.eq_ignore_ascii_case(&p))
                    .and_then(|t| t.parent.clone());
                steps += 1;
            }
        }
        let tree = nest(&self.tickets, &matched, &self.folded);
        self.shown = tree.iter().map(|r| r.0).collect();
        self.depth = tree.iter().map(|r| r.1).collect();
        self.kids = tree.iter().map(|r| r.2).collect();
        let at = keep
            .and_then(|id| self.shown.iter().position(|&i| self.tickets[i].id == id))
            .or_else(|| {
                self.list
                    .selected()
                    .map(|s| s.min(self.shown.len().saturating_sub(1)))
            })
            .or(Some(0))
            .filter(|_| !self.shown.is_empty());
        self.select(at);
    }

    fn select(&mut self, at: Option<usize>) {
        let changed = at != self.list.selected();
        self.list.select(at);
        if changed {
            self.scroll = 0;
        }
        self.detail = self
            .selected()
            .and_then(|t| std::fs::read_to_string(&t.path).ok())
            .unwrap_or_default();
    }

    fn step(&mut self, by: isize) {
        if self.shown.is_empty() {
            return;
        }
        let last = self.shown.len() as isize - 1;
        let at = self
            .list
            .selected()
            .map_or(0, |s| s as isize + by)
            .clamp(0, last);
        self.select(Some(at as usize));
    }

    /// Moves the selected ticket's status `by` places through the config's
    /// statuses, wrapping round.
    fn cycle_status(&mut self, by: isize) -> anyhow::Result<()> {
        let Some(t) = self.selected() else {
            return Ok(());
        };
        let statuses = &self.folder.config.statuses;
        let n = statuses.len() as isize;
        let at = t
            .status
            .as_ref()
            .and_then(|s| statuses.iter().position(|x| x == s))
            .map_or(0, |i| (i as isize + by).rem_euclid(n));
        let next = statuses[at as usize].clone();
        self.set_status(next)
    }

    /// Sets the selected ticket's status, remembering the change for undo.
    fn set_status(&mut self, next: String) -> anyhow::Result<()> {
        self.writable()?;
        let Some(t) = self.selected() else {
            return Ok(());
        };
        if t.status.as_deref() == Some(next.as_str()) {
            self.message = Some(format!(
                "{} is already {next}",
                self.folder.config.bare(&t.id)
            ));
            return Ok(());
        }
        let id = t.id.clone();
        let from = t.status.clone();
        self.folder.set(&id, &[("status".into(), next.clone())])?;
        self.message = Some(format!(
            "{} is {next} · u to undo",
            self.folder.config.bare(&id)
        ));
        self.undo.push(Change { id, from, to: next });
        self.reload()
    }

    /// Opens the status picker on the selected ticket's status.
    fn pick_status(&mut self) {
        let Some(t) = self.selected() else { return };
        let pick = t
            .status
            .as_ref()
            .and_then(|s| self.folder.config.statuses.iter().position(|x| x == s))
            .unwrap_or(0);
        self.mode = Mode::SetStatus { pick };
    }

    /// Opens the priority picker on the selected ticket's priority, in a
    /// folder that has priorities.
    fn pick_priority(&mut self) {
        let Some(t) = self.selected() else { return };
        let priorities = &self.folder.config.priorities;
        if priorities.is_empty() {
            self.message = Some("this folder has no priorities".into());
            return;
        }
        let pick = t
            .priority
            .as_ref()
            .and_then(|p| priorities.iter().position(|x| x == p))
            .unwrap_or(0);
        self.mode = Mode::SetPriority { pick };
    }

    /// Sets the selected ticket's priority.
    fn set_priority(&mut self, next: String) -> anyhow::Result<()> {
        self.writable()?;
        let Some(t) = self.selected() else {
            return Ok(());
        };
        let id = t.id.clone();
        let bare = self.folder.config.bare(&id).to_owned();
        if t.priority.as_deref() == Some(next.as_str()) {
            self.message = Some(format!("{bare} is already {next}"));
            return Ok(());
        }
        self.folder.set(&id, &[("priority".into(), next.clone())])?;
        self.message = Some(format!("{bare} is {next}"));
        self.reload()
    }

    /// Takes back the last status change made here, unless the ticket has
    /// changed status since, and selects the ticket.
    fn undo(&mut self) -> anyhow::Result<()> {
        self.writable()?;
        let Some(change) = self.undo.pop() else {
            self.message = Some("nothing to undo".into());
            return Ok(());
        };
        let now = self.folder.find(&change.id)?;
        let bare = self.folder.config.bare(&change.id).to_owned();
        if now.status.as_deref() != Some(change.to.as_str()) {
            anyhow::bail!(
                "{bare} is {} now, not {}, so it wasn't changed back",
                now.status.as_deref().unwrap_or("without a status"),
                change.to
            );
        }
        let Some(from) = change.from else {
            anyhow::bail!("{bare} had no status before, so it wasn't changed back");
        };
        self.folder
            .set(&change.id, &[("status".into(), from.clone())])?;
        self.message = Some(format!("{bare} is {from} again"));
        self.load()?;
        // Show it even if the filters would hide it now.
        if !self.passes(&change.id) {
            self.clear_filters(Statuses::All);
        }
        self.refilter(Some(&change.id));
        Ok(())
    }

    /// Drops the kind, assignee and search filters and shows `statuses`,
    /// so a ticket the viewer has to show isn't filtered out.
    fn clear_filters(&mut self, statuses: Statuses) {
        self.statuses = statuses;
        self.kind = None;
        self.assignee = None;
        self.query.clear();
    }

    fn passes(&self, id: &str) -> bool {
        (0..self.tickets.len()).any(|i| self.tickets[i].id == id && self.matches(i))
    }

    /// Whether a ticket gets through the status, kind and search filters.
    /// Search matches the name, the title, or anywhere in the note.
    fn matches(&self, i: usize) -> bool {
        let t = &self.tickets[i];
        let config = &self.folder.config;
        let status = match &self.statuses {
            Statuses::Open => !config.is_closed(t.status.as_deref()),
            Statuses::All => true,
            Statuses::Only(s) => t.status.as_deref() == Some(s),
        };
        status && self.matches_but_status(i)
    }

    /// Whether a ticket gets through the kind, assignee and search filters,
    /// whatever its status: the board's columns are its statuses.
    fn matches_but_status(&self, i: usize) -> bool {
        let t = &self.tickets[i];
        let query = self.query.to_lowercase();
        self.kind
            .as_ref()
            .is_none_or(|k| t.kind.as_ref() == Some(k))
            && self
                .assignee
                .as_ref()
                .is_none_or(|a| t.assignee.as_ref() == Some(a))
            && (query.is_empty()
                || t.id.to_lowercase().contains(&query)
                || t.title.to_lowercase().contains(&query)
                || self.texts.get(i).is_some_and(|x| x.contains(&query)))
    }

    /// Folds or unfolds the selected ticket's children. On a ticket with
    /// none, folds its parent and selects that.
    fn toggle_fold(&mut self) {
        let Some(at) = self.list.selected() else {
            return;
        };
        let t = &self.tickets[self.shown[at]];
        let target = if self.kids[at] > 0 {
            t.id.clone()
        } else {
            match self.parent_row(at) {
                Some(p) => self.tickets[self.shown[p]].id.clone(),
                None => return,
            }
        };
        match self.folded.iter().position(|f| *f == target) {
            Some(i) => {
                self.folded.remove(i);
            }
            None => self.folded.push(target.clone()),
        }
        self.refilter(Some(&target));
    }

    /// The row of the parent a shown row sits under, if any.
    fn parent_row(&self, at: usize) -> Option<usize> {
        let d = *self.depth.get(at)?;
        (d > 0).then(|| (0..at).rev().find(|&r| self.depth[r] < d))?
    }

    fn cycle_filter(&mut self) {
        let statuses = &self.folder.config.statuses;
        self.statuses = match &self.statuses {
            Statuses::Open => Statuses::All,
            Statuses::All => statuses
                .first()
                .cloned()
                .map_or(Statuses::Open, Statuses::Only),
            Statuses::Only(s) => {
                let i = statuses
                    .iter()
                    .position(|x| x == s)
                    .map_or(statuses.len(), |i| i + 1);
                statuses
                    .get(i)
                    .cloned()
                    .map_or(Statuses::Open, Statuses::Only)
            }
        };
        self.refilter(None);
    }

    fn cycle_kind(&mut self) {
        let kinds = &self.folder.config.kinds;
        self.kind = match &self.kind {
            None => kinds.first().cloned(),
            Some(k) => kinds
                .iter()
                .position(|x| x == k)
                .and_then(|i| kinds.get(i + 1))
                .cloned(),
        };
        self.refilter(None);
    }

    /// Moves the assignee filter on through the names tickets are assigned
    /// to, in order, then back to everyone.
    fn cycle_assignee(&mut self) {
        let mut names: Vec<&String> = self
            .tickets
            .iter()
            .filter_map(|t| t.assignee.as_ref())
            .collect();
        names.sort();
        names.dedup();
        self.assignee = match &self.assignee {
            None => names.first().map(|n| (*n).clone()),
            Some(a) => names
                .iter()
                .position(|n| *n == a)
                .and_then(|i| names.get(i + 1))
                .map(|n| (*n).clone()),
        };
        self.refilter(None);
    }

    /// Switches to `arrange`, or back to the list if it's showing.
    fn toggle(&mut self, arrange: Arrange) {
        self.arrange = if self.arrange == arrange {
            Arrange::List
        } else {
            arrange
        };
    }

    /// The board's columns: one per open status, in the config's order,
    /// then the most recently changed closed tickets. Each is a title and
    /// indexes into `tickets`, in list order.
    fn board(&self) -> Vec<(String, Vec<usize>)> {
        let config = &self.folder.config;
        let passing: Vec<usize> = (0..self.tickets.len())
            .filter(|&i| self.matches_but_status(i))
            .collect();
        let mut out: Vec<(String, Vec<usize>)> = config
            .statuses
            .iter()
            .filter(|s| !config.is_closed(Some(s)))
            .map(|s| {
                let rows = passing
                    .iter()
                    .copied()
                    .filter(|&i| self.tickets[i].status.as_deref() == Some(s))
                    .collect();
                (s.clone(), rows)
            })
            .collect();
        let mut closed: Vec<usize> = passing
            .into_iter()
            .filter(|&i| config.is_closed(self.tickets[i].status.as_deref()))
            .collect();
        closed.sort_by_key(|&i| std::cmp::Reverse(self.changed_at(i)));
        closed.truncate(RECENTLY_CLOSED);
        out.push(("recently closed".into(), closed));
        out
    }

    /// The columns grouped by assignee: one per name holding open tickets,
    /// then the ready ones, as `tk ready` gives them.
    fn by_assignee(&self) -> Vec<(String, Vec<usize>)> {
        let config = &self.folder.config;
        let open: Vec<usize> = (0..self.tickets.len())
            .filter(|&i| self.matches_but_status(i))
            .filter(|&i| !config.is_closed(self.tickets[i].status.as_deref()))
            .collect();
        let mut names: Vec<&String> = open
            .iter()
            .filter_map(|&i| self.tickets[i].assignee.as_ref())
            .collect();
        names.sort();
        names.dedup();
        let mut out: Vec<(String, Vec<usize>)> = names
            .into_iter()
            .map(|n| {
                let rows = open
                    .iter()
                    .copied()
                    .filter(|&i| self.tickets[i].assignee.as_ref() == Some(n))
                    .collect();
                (format!("@{n}"), rows)
            })
            .collect();
        let ready = open
            .into_iter()
            .filter(|&i| self.folder.is_ready(&self.tickets[i], &self.tickets))
            .collect();
        out.push(("ready, unclaimed".into(), ready));
        out
    }

    /// When a ticket last changed: noticed here, or else its note's time.
    fn changed_at(&self, i: usize) -> Option<jiff::Timestamp> {
        let id = &self.tickets[i].id;
        self.last_event(id)
            .map(|e| e.at)
            .max(self.modified.get(i).copied().flatten())
    }

    /// Handles a key. `draw` names new tickets.
    pub fn key(&mut self, key: KeyEvent, draw: Draw) -> Action {
        if key.kind != KeyEventKind::Press {
            return Action::None;
        }
        self.message = None;
        match self.handle(key, draw) {
            Ok(action) => action,
            Err(e) => {
                self.message = Some(format!("{e:#}"));
                Action::None
            }
        }
    }

    fn handle(&mut self, key: KeyEvent, draw: Draw) -> anyhow::Result<Action> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match &mut self.mode {
            Mode::Help => {
                self.mode = Mode::Normal;
                return Ok(Action::None);
            }
            Mode::Search => {
                match key.code {
                    KeyCode::Enter => self.mode = Mode::Normal,
                    KeyCode::Esc => {
                        self.query.clear();
                        self.mode = Mode::Normal;
                    }
                    KeyCode::Backspace => {
                        self.query.pop();
                    }
                    KeyCode::Char(c) if !ctrl => self.query.push(c),
                    KeyCode::Down => self.step(1),
                    KeyCode::Up => self.step(-1),
                    _ => return Ok(Action::None),
                }
                let keep = self.selected().map(|t| t.id.clone());
                self.refilter(keep.as_deref());
                return Ok(Action::None);
            }
            Mode::NewTitle(title) => {
                match key.code {
                    KeyCode::Esc => self.mode = Mode::Normal,
                    KeyCode::Backspace => {
                        title.pop();
                    }
                    KeyCode::Enter if !title.trim().is_empty() => {
                        let title = std::mem::take(title);
                        self.mode = Mode::NewKind { title, kind: 0 };
                    }
                    KeyCode::Char(c) if !ctrl => title.push(c),
                    _ => {}
                }
                return Ok(Action::None);
            }
            Mode::NewKind { title, kind } => {
                let n = self.folder.config.kinds.len();
                match key.code {
                    KeyCode::Esc => self.mode = Mode::Normal,
                    KeyCode::Down | KeyCode::Char('j') => *kind = (*kind + 1) % n,
                    KeyCode::Up | KeyCode::Char('k') => *kind = (*kind + n - 1) % n,
                    KeyCode::Enter => {
                        let title = std::mem::take(title);
                        let kind = self.folder.config.kinds[*kind].clone();
                        self.mode = Mode::Normal;
                        let t = self.folder.create(
                            &NewTicket {
                                title: &title,
                                kind: &kind,
                                status: None,
                                priority: None,
                                tags: &[],
                                body: "",
                                parent: None,
                            },
                            draw,
                        )?;
                        self.message = Some(format!("made {}", self.folder.config.bare(&t.id)));
                        // Show it even if the filters would hide it.
                        self.clear_filters(Statuses::Open);
                        self.list.select(None);
                        self.load()?;
                        self.refilter(Some(&t.id));
                        return Ok(Action::Edit(t.path));
                    }
                    _ => {}
                }
                return Ok(Action::None);
            }
            Mode::SetStatus { pick } => {
                let statuses = &self.folder.config.statuses;
                let n = statuses.len();
                let chosen = match key.code {
                    KeyCode::Esc => {
                        self.mode = Mode::Normal;
                        return Ok(Action::None);
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        *pick = (*pick + 1) % n;
                        return Ok(Action::None);
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        *pick = (*pick + n - 1) % n;
                        return Ok(Action::None);
                    }
                    KeyCode::Enter => statuses[*pick].clone(),
                    KeyCode::Char(c) => match c.to_digit(10) {
                        Some(d) if (1..=n as u32).contains(&d) => statuses[d as usize - 1].clone(),
                        _ => return Ok(Action::None),
                    },
                    _ => return Ok(Action::None),
                };
                self.mode = Mode::Normal;
                self.set_status(chosen)?;
                return Ok(Action::None);
            }
            Mode::SetPriority { pick } => {
                let priorities = &self.folder.config.priorities;
                let n = priorities.len();
                let chosen = match key.code {
                    KeyCode::Esc => {
                        self.mode = Mode::Normal;
                        return Ok(Action::None);
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        *pick = (*pick + 1) % n;
                        return Ok(Action::None);
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        *pick = (*pick + n - 1) % n;
                        return Ok(Action::None);
                    }
                    KeyCode::Enter => priorities[*pick].clone(),
                    KeyCode::Char(c) => match c.to_digit(10) {
                        Some(d) if (1..=n as u32).contains(&d) => {
                            priorities[d as usize - 1].clone()
                        }
                        _ => return Ok(Action::None),
                    },
                    _ => return Ok(Action::None),
                };
                self.mode = Mode::Normal;
                self.set_priority(chosen)?;
                return Ok(Action::None);
            }
            Mode::Normal => {}
        }
        match key.code {
            // Keys that change tickets are off in a read-only viewer.
            KeyCode::Char('s' | 'p' | ']' | '[' | 'u' | 'n') if !ctrl => self.writable()?,
            _ => {}
        }
        match key.code {
            // The board and who views show no selection, so the keys that
            // act on the selected ticket are off there.
            KeyCode::Char('s' | 'p' | ']' | '[' | 'e' | 'o' | 'z') | KeyCode::Enter
                if !ctrl && self.arrange != Arrange::List =>
            {
                let back = match self.arrange {
                    Arrange::Board => 'b',
                    _ => 'w',
                };
                anyhow::bail!("{back} goes back to the list, to pick a ticket");
            }
            _ => {}
        }
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => return Ok(Action::Quit),
            KeyCode::Char('b') => self.toggle(Arrange::Board),
            KeyCode::Char('w') => self.toggle(Arrange::Who),
            KeyCode::Char('c') if ctrl => return Ok(Action::Quit),
            KeyCode::Char('j') | KeyCode::Down => self.step(1),
            KeyCode::Char('k') | KeyCode::Up => self.step(-1),
            KeyCode::Char('g') | KeyCode::Home => self.step(isize::MIN / 2),
            KeyCode::Char('G') | KeyCode::End => self.step(isize::MAX / 2),
            KeyCode::Char('d') if ctrl => self.scroll = self.scroll.saturating_add(10),
            KeyCode::Char('u') if ctrl => self.scroll = self.scroll.saturating_sub(10),
            KeyCode::Char('J') | KeyCode::PageDown => self.scroll = self.scroll.saturating_add(10),
            KeyCode::Char('K') | KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(10),
            KeyCode::Char('/') => {
                self.query.clear();
                self.mode = Mode::Search;
                self.refilter(None);
            }
            KeyCode::Char('f') => self.cycle_filter(),
            KeyCode::Char('t') => self.cycle_kind(),
            KeyCode::Char('a') => self.cycle_assignee(),
            KeyCode::Char('z') => self.toggle_fold(),
            KeyCode::Char('s') => self.pick_status(),
            KeyCode::Char('p') => self.pick_priority(),
            KeyCode::Char(']') => self.cycle_status(1)?,
            KeyCode::Char('[') => self.cycle_status(-1)?,
            KeyCode::Char('u') => self.undo()?,
            KeyCode::Char('n') => self.mode = Mode::NewTitle(String::new()),
            KeyCode::Char('r') => self.reload()?,
            KeyCode::Char('?') => self.mode = Mode::Help,
            KeyCode::Char('e') | KeyCode::Enter => {
                if let Some(t) = self.selected() {
                    return Ok(Action::Edit(t.path.clone()));
                }
            }
            KeyCode::Char('o') => {
                if let Some(t) = self.selected() {
                    return Ok(Action::Obsidian(t.path.clone()));
                }
            }
            _ => {}
        }
        Ok(Action::None)
    }
}

/// The `matched` tickets (indexes into `tickets`, in list order) arranged
/// as a tree: each child follows its parent, when the parent is matched
/// too, and the children of `folded` parents are left out. Gives each row's
/// index, depth, and how many children it has, folded or not.
fn nest(tickets: &[Ticket], matched: &[usize], folded: &[String]) -> Vec<(usize, usize, usize)> {
    let parent_of = |i: usize| -> Option<usize> {
        let p = tickets[i].parent.as_ref()?;
        matched
            .iter()
            .copied()
            .find(|&j| j != i && tickets[j].id.eq_ignore_ascii_case(p))
    };
    let parents: Vec<Option<usize>> = matched.iter().map(|&i| parent_of(i)).collect();
    let children = |of: usize| -> Vec<usize> {
        matched
            .iter()
            .zip(&parents)
            .filter(|(_, p)| **p == Some(of))
            .map(|(&i, _)| i)
            .collect()
    };
    let mut out = Vec::new();
    let mut seen = vec![false; tickets.len()];
    // Roots are tickets whose parent isn't matched. Tickets in a loop of
    // parents have none, so they're added as roots at the end.
    let roots = matched.iter().zip(&parents).filter(|(_, p)| p.is_none());
    let mut stack: Vec<(usize, usize)> = roots.rev().map(|(&i, _)| (i, 0)).collect();
    let mut leftovers = matched.iter().copied();
    while let Some((i, depth)) = stack
        .pop()
        .or_else(|| leftovers.find(|&i| !seen[i]).map(|i| (i, 0)))
    {
        if seen[i] {
            continue;
        }
        seen[i] = true;
        let kids = children(i);
        out.push((i, depth, kids.len()));
        if !folded
            .iter()
            .any(|f| f.eq_ignore_ascii_case(&tickets[i].id))
        {
            stack.extend(kids.into_iter().rev().map(|k| (k, depth + 1)));
        } else {
            // Folded children count as seen, so they don't turn up as roots.
            let mut hide = kids;
            while let Some(k) = hide.pop() {
                if !seen[k] {
                    seen[k] = true;
                    hide.extend(children(k));
                }
            }
        }
    }
    out
}

/// The folder's notes and when each last changed.
fn signature(dir: &Path) -> Vec<(PathBuf, Option<SystemTime>)> {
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

/// How a status looks: closed ones green, ones before new tickets' status
/// (such as draft) grey, others yellow, and the new status plain.
fn status_style(app: &App, status: Option<&str>) -> Style {
    let config = &app.folder.config;
    let Some(s) = status else {
        return Style::new().red();
    };
    let Some(rank) = config.statuses.iter().position(|x| x == s) else {
        return Style::new().red();
    };
    let new = config
        .statuses
        .iter()
        .position(|x| *x == config.new_status)
        .unwrap_or(0);
    if config.is_closed(Some(s)) {
        Style::new().green()
    } else if rank < new {
        Style::new().dark_gray()
    } else if rank == new {
        Style::new()
    } else {
        Style::new().yellow()
    }
}

pub fn draw(frame: &mut Frame, app: &mut App) {
    let [main, bar] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(frame.area());
    match app.arrange {
        Arrange::List => draw_split(frame, app, main),
        Arrange::Board => draw_columns(frame, app, main, &app.board(), "board"),
        Arrange::Who => draw_columns(frame, app, main, &app.by_assignee(), "who"),
    }
    draw_bar(frame, app, bar);
    draw_popup(frame, app);
}

/// The list beside the selected ticket.
fn draw_split(frame: &mut Frame, app: &mut App, main: Rect) {
    // The list takes what its longest row needs, between 40% and 60%.
    let longest = app
        .shown
        .iter()
        .enumerate()
        .map(|(row, &i)| {
            let t = &app.tickets[i];
            let tree = 2 * app.depth[row] + if app.kids[row] > 0 { 3 } else { 0 };
            app.shorts.bare(&t.id).len()
                + t.status.as_deref().unwrap_or("-").len()
                + t.title.chars().count()
                + 3
                + tree
        })
        .max()
        .unwrap_or(0) as u16;
    let list_w = longest.clamp(main.width * 2 / 5, main.width * 3 / 5);
    let [left, right] =
        Layout::horizontal([Constraint::Length(list_w), Constraint::Min(1)]).areas(main);
    draw_list(frame, app, left);
    draw_detail(frame, app, right);
}

/// Whatever the mode pops up over the rest.
fn draw_popup(frame: &mut Frame, app: &App) {
    match &app.mode {
        Mode::Help => draw_help(frame),
        Mode::NewTitle(title) => {
            let area = popup(frame.area(), 60, 3);
            frame.render_widget(Clear, area);
            let text = Line::from(vec![Span::raw(title.as_str()), Span::raw("▏").dark_gray()]);
            frame.render_widget(
                Paragraph::new(text)
                    .block(Block::bordered().title(" New ticket: title (Enter, Esc) ")),
                area,
            );
        }
        Mode::NewKind { title, kind } => {
            let kinds = &app.folder.config.kinds;
            let area = popup(frame.area(), 40, kinds.len() as u16 + 2);
            frame.render_widget(Clear, area);
            let items: Vec<ListItem> = kinds.iter().map(|k| ListItem::new(k.as_str())).collect();
            let mut state = ListState::default().with_selected(Some(*kind));
            frame.render_stateful_widget(
                List::new(items)
                    .highlight_style(Style::new().reversed())
                    .block(Block::bordered().title(format!(" Kind for “{title}” "))),
                area,
                &mut state,
            );
        }
        Mode::SetStatus { pick } => {
            let statuses = &app.folder.config.statuses;
            let area = popup(frame.area(), 30, statuses.len() as u16 + 2);
            frame.render_widget(Clear, area);
            let items: Vec<ListItem> = statuses
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    ListItem::new(Line::from(vec![
                        Span::raw(format!("{} ", i + 1)).dark_gray(),
                        Span::styled(s.clone(), status_style(app, Some(s))),
                    ]))
                })
                .collect();
            let mut state = ListState::default().with_selected(Some(*pick));
            let id = app
                .selected()
                .map(|t| app.shorts.bare(&t.id).to_owned())
                .unwrap_or_default();
            frame.render_stateful_widget(
                List::new(items)
                    .highlight_style(Style::new().reversed())
                    .block(Block::bordered().title(format!(" Status of {id} "))),
                area,
                &mut state,
            );
        }
        Mode::SetPriority { pick } => {
            let priorities = &app.folder.config.priorities;
            let area = popup(frame.area(), 30, priorities.len() as u16 + 2);
            frame.render_widget(Clear, area);
            let items: Vec<ListItem> = priorities
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    ListItem::new(Line::from(vec![
                        Span::raw(format!("{} ", i + 1)).dark_gray(),
                        Span::raw(p.clone()),
                    ]))
                })
                .collect();
            let mut state = ListState::default().with_selected(Some(*pick));
            let id = app
                .selected()
                .map(|t| app.shorts.bare(&t.id).to_owned())
                .unwrap_or_default();
            frame.render_stateful_widget(
                List::new(items)
                    .highlight_style(Style::new().reversed())
                    .block(Block::bordered().title(format!(" Priority of {id} "))),
                area,
                &mut state,
            );
        }
        Mode::Normal | Mode::Search => {}
    }
}

fn draw_list(frame: &mut Frame, app: &mut App, area: Rect) {
    let id_w = app
        .shown
        .iter()
        .map(|&i| app.shorts.bare(&app.tickets[i].id).len())
        .max()
        .unwrap_or(0);
    let status_w = app
        .shown
        .iter()
        .map(|&i| app.tickets[i].status.as_deref().unwrap_or("-").len())
        .max()
        .unwrap_or(0);
    // A folder with priorities shows them after the status.
    let priority_w = if app.folder.config.priorities.is_empty() {
        0
    } else {
        app.shown
            .iter()
            .map(|&i| app.tickets[i].priority.as_deref().unwrap_or("-").len() + 1)
            .max()
            .unwrap_or(0)
    };
    // Room for the title: the width less the name, status, priority,
    // spaces and border.
    let room = (area.width as usize).saturating_sub(id_w + status_w + priority_w + 3);
    let items: Vec<ListItem> = app
        .shown
        .iter()
        .enumerate()
        .map(|(row, &i)| {
            let t = &app.tickets[i];
            let status = t.status.as_deref();
            // Children are indented under their parent; a parent shows
            // whether its children are folded away.
            let mut tree = "  ".repeat(app.depth[row]);
            if app.kids[row] > 0 {
                if app.folded.contains(&t.id) {
                    tree.push_str(&format!("▸{} ", app.kids[row]));
                } else {
                    tree.push_str("▾ ");
                }
            }
            // The assignee follows the title; a blocked ticket is dimmed.
            let who = t
                .assignee
                .as_deref()
                .map(|a| format!(" @{a}"))
                .unwrap_or_default();
            let blocked = !app.blockers[i].is_empty();
            let mark = mark_span(app, &t.id);
            let title_room = room.saturating_sub(
                tree.chars().count() + who.chars().count() + mark.content.chars().count(),
            );
            let mut spans = name_spans(&app.shorts, &t.id);
            spans.push(Span::raw(
                " ".repeat(id_w - app.shorts.bare(&t.id).len() + 1),
            ));
            spans.extend([
                Span::styled(
                    format!("{:status_w$} ", status.unwrap_or("-")),
                    status_style(app, status),
                ),
                Span::raw(if priority_w == 0 {
                    String::new()
                } else {
                    format!(
                        "{:w$} ",
                        t.priority.as_deref().unwrap_or("-"),
                        w = priority_w - 1
                    )
                })
                .dark_gray(),
                Span::raw(tree).dark_gray(),
                if blocked {
                    Span::raw(ellipsis(&t.title, title_room)).dark_gray()
                } else {
                    Span::raw(ellipsis(&t.title, title_room))
                },
                mark,
                Span::raw(who).cyan(),
            ]);
            ListItem::new(Line::from(spans))
        })
        .collect();
    let mut filters = vec![match &app.statuses {
        Statuses::Open => "open".to_owned(),
        Statuses::All => "all".to_owned(),
        Statuses::Only(s) => s.clone(),
    }];
    if let Some(k) = &app.kind {
        filters.push(k.clone());
    }
    if let Some(a) = &app.assignee {
        filters.push(format!("@{a}"));
    }
    if !app.query.is_empty() || app.mode == Mode::Search {
        filters.push(format!("/{}", app.query));
    }
    let title = format!(
        " {} · {} of {}{} ",
        filters.join(" · "),
        app.shown.len(),
        app.tickets.len(),
        since(app)
    );
    let list = List::new(items)
        .block(Block::new().borders(Borders::RIGHT).title(title))
        .highlight_style(Style::new().reversed());
    frame.render_stateful_widget(list, area, &mut app.list);
}

/// How long since anything in the folder changed, for a title, such as
/// ` · changed 20s ago`, so a stalled dashboard shows.
fn since(app: &App) -> String {
    app.last_change()
        .map(|at| {
            format!(
                " · changed {}",
                recent::ago((app.clock)().duration_since(at))
            )
        })
        .unwrap_or_default()
}

/// A ticket's recent-change mark: a dot, bright for a minute, then dim,
/// gone after five.
fn mark_span(app: &App, id: &str) -> Span<'static> {
    match app.fade(id) {
        Fade::Fresh => Span::raw(" ●").yellow().bold(),
        Fade::Fading => Span::raw(" ●").dark_gray(),
        Fade::Gone => Span::raw(""),
    }
}

/// Tickets in columns, each a title and its tickets, every ticket two lines:
/// its name, priority, assignee and mark, then its title.
fn draw_columns(
    frame: &mut Frame,
    app: &App,
    area: Rect,
    columns: &[(String, Vec<usize>)],
    name: &str,
) {
    let mut filters = vec![name.to_owned()];
    if let Some(k) = &app.kind {
        filters.push(k.clone());
    }
    if let Some(a) = &app.assignee {
        filters.push(format!("@{a}"));
    }
    if !app.query.is_empty() || app.mode == Mode::Search {
        filters.push(format!("/{}", app.query));
    }
    let outer = Block::new().borders(Borders::TOP).title(format!(
        " {}{} ",
        filters.join(" · "),
        since(app)
    ));
    let inner = outer.inner(area);
    frame.render_widget(outer, area);
    let n = columns.len().max(1) as u32;
    let areas = Layout::horizontal((0..n).map(|_| Constraint::Ratio(1, n))).split(inner);
    let priorities = !app.folder.config.priorities.is_empty();
    for ((title, rows), &col) in columns.iter().zip(areas.iter()) {
        let width = col.width.saturating_sub(2) as usize;
        let mut lines: Vec<Line> = Vec::new();
        for &i in rows {
            let t = &app.tickets[i];
            let mut first = name_spans(&app.shorts, &t.id);
            if priorities {
                first.push(
                    Span::raw(format!(" {}", t.priority.as_deref().unwrap_or("-"))).dark_gray(),
                );
            }
            if app.arrange == Arrange::Who {
                let status = t.status.as_deref();
                first.push(Span::styled(
                    format!(" {}", status.unwrap_or("-")),
                    status_style(app, status),
                ));
            } else if let Some(a) = &t.assignee {
                first.push(Span::raw(format!(" @{a}")).cyan());
            }
            first.push(mark_span(app, &t.id));
            lines.push(Line::from(first));
            let title = Span::raw(format!("  {}", ellipsis(&t.title, width.saturating_sub(2))));
            lines.push(Line::from(if app.blockers[i].is_empty() {
                title
            } else {
                title.dark_gray()
            }));
        }
        let block = Block::new()
            .borders(Borders::RIGHT)
            .title(format!(" {title} · {} ", rows.len()))
            .padding(ratatui::widgets::Padding::horizontal(1));
        frame.render_widget(Paragraph::new(lines).block(block), col);
    }
}

/// A ticket's name as jj shows a change ID, bare: the letters to type bold
/// magenta, the rest grey. A numbered name is bold.
fn name_spans(shorts: &Shorts, name: &str) -> Vec<Span<'static>> {
    match shorts.split(name) {
        (_, "", _) => vec![Span::raw(shorts.bare(name).to_owned()).bold()],
        (_, short, rest) => vec![
            Span::raw(short.to_owned()).magenta().bold(),
            Span::raw(rest.to_owned()).dark_gray(),
        ],
    }
}

fn draw_detail(frame: &mut Frame, app: &App, area: Rect) {
    let Some(t) = app.selected() else {
        frame.render_widget(Paragraph::new("No tickets match.").dark_gray(), area);
        return;
    };
    let mut lines = vec![
        Line::from(t.title.clone()).bold(),
        Line::from(vec![
            Span::raw(app.shorts.bare(&t.id).to_owned()),
            Span::raw(" · ").dark_gray(),
            Span::styled(
                t.status.clone().unwrap_or("no status".into()),
                status_style(app, t.status.as_deref()),
            ),
            Span::raw(" · ").dark_gray(),
            Span::raw(
                t.priority
                    .as_deref()
                    .filter(|_| !app.folder.config.priorities.is_empty())
                    .map(|p| format!("{p} · "))
                    .unwrap_or_default(),
            ),
            Span::raw(t.kind.clone().unwrap_or("no kind".into())),
            Span::raw(
                t.created
                    .as_deref()
                    .map(|c| format!(" · {}", c.get(..10).unwrap_or(c)))
                    .unwrap_or_default(),
            )
            .dark_gray(),
            Span::raw(
                t.assignee
                    .as_deref()
                    .map(|a| format!(" @{a}"))
                    .unwrap_or_default(),
            )
            .cyan(),
        ]),
    ];
    // What it waits on, with each blocker's status.
    if !t.blocked_by.is_empty() {
        let mut spans = vec![Span::raw("Blocked by ").dark_gray()];
        for (n, b) in t.blocked_by.iter().enumerate() {
            if n > 0 {
                spans.push(Span::raw(", ").dark_gray());
            }
            let status = app
                .tickets
                .iter()
                .find(|o| o.id.eq_ignore_ascii_case(b))
                .map(|o| o.status.clone());
            spans.push(Span::raw(app.shorts.bare(b).to_owned()));
            spans.push(match status {
                Some(s) => Span::styled(
                    format!(" {}", s.as_deref().unwrap_or("-")),
                    status_style(app, s.as_deref()),
                ),
                None => Span::raw(" missing").red(),
            });
        }
        lines.push(Line::from(spans));
    }
    lines.push(Line::default());
    lines.extend(body_lines(&app.detail));
    let para = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .scroll((app.scroll, 0))
        .block(
            Block::new()
                .borders(Borders::NONE)
                .padding(ratatui::widgets::Padding::horizontal(1)),
        );
    frame.render_widget(para, area);
}

/// A note's body as styled lines: headings bold, code dim, links coloured.
fn body_lines(text: &str) -> Vec<Line<'static>> {
    let body = crate::note::body(text);
    let mut out = Vec::new();
    let mut code = false;
    for line in body.trim_start_matches(['\r', '\n']).lines() {
        if line.starts_with("```") {
            code = !code;
            out.push(Line::from(line.to_owned()).dark_gray());
            continue;
        }
        if code {
            out.push(Line::from(line.to_owned()).style(Style::new().fg(Color::Cyan)));
        } else if line.starts_with('#') {
            out.push(
                Line::from(line.trim_start_matches('#').trim().to_owned())
                    .bold()
                    .underlined(),
            );
        } else {
            out.push(Line::from(inline_spans(line)));
        }
    }
    out
}

/// `[[links]]` and `code` within a line.
fn inline_spans(line: &str) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut rest = line;
    while !rest.is_empty() {
        let link = rest.find("[[");
        let tick = rest.find('`');
        let (at, is_link) = match (link, tick) {
            (Some(l), Some(t)) if t < l => (t, false),
            (Some(l), _) => (l, true),
            (None, Some(t)) => (t, false),
            (None, None) => break,
        };
        let (open, close) = if is_link { ("[[", "]]") } else { ("`", "`") };
        let Some(end) = rest[at + open.len()..].find(close) else {
            break;
        };
        spans.push(Span::raw(rest[..at].to_owned()));
        let inner = &rest[at + open.len()..at + open.len() + end];
        spans.push(if is_link {
            Span::raw(inner.split('|').next_back().unwrap_or(inner).to_owned())
                .fg(Color::Blue)
                .underlined()
        } else {
            Span::raw(inner.to_owned()).fg(Color::Cyan)
        });
        rest = &rest[at + open.len() + end + close.len()..];
    }
    spans.push(Span::raw(rest.to_owned()));
    spans
}

/// The latest change noticed, such as `DCV-kqzv: todo → doing, 20s ago`.
fn latest_change(app: &App) -> Option<String> {
    let e = app.events.last()?;
    let age = recent::ago((app.clock)().duration_since(e.at));
    Some(format!("{}: {}, {age}", app.shorts.bare(&e.id), e.what))
}

/// What the bar says about notes that couldn't be read, such as
/// `can't read DCV-kqzv Title.md: stream did not contain valid UTF-8`.
fn unreadable_line(app: &App) -> Option<String> {
    let first = app.unreadable.first()?;
    let name = first.path.file_name().unwrap_or_default().to_string_lossy();
    let more = match app.unreadable.len() {
        1 => String::new(),
        n => format!(" (and {} more; tk doctor lists them)", n - 1),
    };
    Some(format!("can't read {name}: {}{more}", first.error))
}

fn draw_bar(frame: &mut Frame, app: &App, area: Rect) {
    let line = match (&app.message, &app.mode) {
        (Some(m), _) => Line::from(m.clone()).yellow(),
        (None, Mode::Normal) if !app.unreadable.is_empty() => {
            Line::from(unreadable_line(app).unwrap_or_default()).red()
        }
        (None, Mode::Search) => Line::from("type to search · Enter keep · Esc clear").dark_gray(),
        (None, _) if app.access == Access::ReadOnly => {
            let mut parts = vec!["watching".to_owned()];
            parts.extend(latest_change(app));
            parts.push("b board · w who · / search · ? help · q quit".into());
            Line::from(parts.join(" · ")).dark_gray()
        }
        (None, _) => {
            // A change from the last few minutes comes before the keys.
            let fresh = latest_change(app).filter(|_| {
                app.events.last().is_some_and(|e| {
                    recent::Fade::of((app.clock)().duration_since(e.at)) != Fade::Gone
                })
            });
            let keys = match app.arrange {
                Arrange::List => {
                    "j/k move · / search · f status · t kind · a assignee · s status · u undo · n new · b board · w who · e edit · o Obsidian · ? help · q quit"
                }
                Arrange::Board | Arrange::Who => {
                    "/ search · t kind · a assignee · u undo · n new · b board · w who · ? help · q quit"
                }
            };
            match fresh {
                Some(c) => Line::from(format!("{c} · {keys}")).dark_gray(),
                None => Line::from(keys).dark_gray(),
            }
        }
    };
    let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
    let fitted = ellipsis(&text, area.width as usize);
    frame.render_widget(Paragraph::new(Line::from(fitted).style(line.style)), area);
}

/// `text` cut to `width` characters, ending in … if it was cut.
fn ellipsis(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_owned();
    }
    if width == 0 {
        return String::new();
    }
    let mut out: String = text.chars().take(width - 1).collect();
    out.truncate(out.trim_end().len());
    out.push('…');
    out
}

fn draw_help(frame: &mut Frame) {
    let keys = [
        ("j k ↓ ↑", "move"),
        ("g G", "first, last"),
        ("J K PgDn PgUp ^d ^u", "scroll the ticket"),
        ("/", "search names, titles and text"),
        ("f", "filter by status: open, all, then each"),
        ("t", "filter by kind"),
        ("a", "filter by assignee"),
        ("z", "fold or unfold a parent's children"),
        ("s", "pick a status (1–9 or Enter)"),
        ("] [", "next or previous status"),
        ("p", "pick a priority (1–9 or Enter)"),
        ("u", "undo the last status change"),
        ("n", "new ticket"),
        ("e Enter", "edit in $EDITOR"),
        ("o", "open in Obsidian"),
        ("r", "reload (changes show by themselves)"),
        ("b", "board: a column per status (b again: list)"),
        ("w", "who: by assignee, and what's ready (w: list)"),
        ("q Esc", "quit"),
    ];
    let lines: Vec<Line> = keys
        .iter()
        .map(|(k, what)| {
            Line::from(vec![
                Span::raw(format!("{k:>20}  ")).bold(),
                Span::raw(*what),
            ])
        })
        .collect();
    let area = popup(frame.area(), 64, lines.len() as u16 + 2);
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(lines).block(Block::bordered().title(" Keys ")),
        area,
    );
}

fn popup(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 3,
        width,
        height,
    }
}

/// Runs the viewer until the user quits. A read-only viewer changes no
/// tickets, for a dashboard.
pub fn run(folder: Folder, access: Access) -> anyhow::Result<()> {
    let mut app = App::with(folder, access, recent::system_clock())?;
    let mut terminal = ratatui::init();
    let result = (|| -> anyhow::Result<()> {
        loop {
            terminal.draw(|f| draw(f, &mut app))?;
            if !event::poll(Duration::from_millis(500))? {
                app.tick();
                continue;
            }
            let Event::Key(key) = event::read()? else {
                continue;
            };
            match app.key(key, &mut crate::id::draw) {
                Action::None => {}
                Action::Quit => return Ok(()),
                Action::Edit(path) => {
                    ratatui::restore();
                    let status = edit(&path);
                    terminal = ratatui::init();
                    terminal.clear()?;
                    if let Err(e) = status.and_then(|()| app.reload()) {
                        app.message = Some(format!("{e:#}"));
                    }
                }
                Action::Obsidian(path) => {
                    if let Err(e) = open_in_obsidian(&path) {
                        app.message = Some(format!("{e:#}"));
                    }
                }
            }
        }
    })();
    ratatui::restore();
    result
}

fn edit(path: &Path) -> anyhow::Result<()> {
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".into());
    let mut words = editor.split_whitespace();
    let program = words.next().unwrap_or("vi");
    let status = std::process::Command::new(program)
        .args(words)
        .arg(path)
        .status()?;
    if !status.success() {
        anyhow::bail!("{editor} exited with {status}");
    }
    Ok(())
}

fn open_in_obsidian(path: &Path) -> anyhow::Result<()> {
    let url = obsidian_url(path);
    let status = std::process::Command::new("open").arg(&url).status()?;
    if !status.success() {
        anyhow::bail!("couldn't open {url}");
    }
    Ok(())
}

/// An `obsidian://` link that opens the note at `path`.
fn obsidian_url(path: &Path) -> String {
    let mut out = String::from("obsidian://open?path=");
    for b in path.to_string_lossy().bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use std::fs;

    fn app() -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::starter("DCV");
        fs::write(
            dir.path().join(crate::config::FILE),
            toml::to_string(&config).unwrap(),
        )
        .unwrap();
        let note = |name: &str, status: &str, kind: &str, created: &str, body: &str| {
            fs::write(
                dir.path().join(format!("{name}.md")),
                format!(
                    "---\nid: {}\nstatus: {status}\nkind: {kind}\ncreated: {created}\n---\n{body}",
                    name.split(' ').next().unwrap()
                ),
            )
            .unwrap();
        };
        note(
            "DCV-kkkk Alpha",
            "todo",
            "bug",
            "2026-12-01T00:00:00Z",
            "About alpha.\n\n## Related\n\n- [[dcv]]\n",
        );
        note(
            "DCV-llll Beta",
            "doing",
            "feature",
            "2026-12-02T00:00:00Z",
            "Uses `code`.\n",
        );
        note(
            "DCV-mmmm Gamma",
            "done",
            "bug",
            "2026-12-03T00:00:00Z",
            "Finished.\n",
        );
        let app = App::new(Folder::open(dir.path()).unwrap()).unwrap();
        (dir, app)
    }

    fn press(app: &mut App, keys: &str) -> Action {
        let mut last = Action::None;
        for c in keys.chars() {
            let code = match c {
                '\n' => KeyCode::Enter,
                '\x1b' => KeyCode::Esc,
                c => KeyCode::Char(c),
            };
            last = app.key(KeyEvent::new(code, KeyModifiers::NONE), &mut || {
                "zzzz".to_string()
            });
        }
        last
    }

    fn screen(app: &mut App) -> String {
        let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
        terminal.draw(|f| draw(f, app)).unwrap();
        let buffer = terminal.backend().buffer();
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn ids(app: &App) -> Vec<String> {
        app.shown
            .iter()
            .map(|&i| app.tickets[i].id.clone())
            .collect()
    }

    #[test]
    fn open_tickets_are_listed_and_the_first_is_shown() {
        let (_d, mut app) = app();
        assert_eq!(ids(&app), ["DCV-kkkk", "DCV-llll"]);
        let s = screen(&mut app);
        assert!(s.contains("open · 2 of 3"), "{s}");
        assert!(s.contains("kkkk todo  Alpha"), "{s}");
        assert!(s.contains("kkkk · todo · bug · 2026-12-01"), "{s}");
        assert!(s.contains("About alpha."), "{s}");
        assert!(!s.contains("status: todo"), "front matter is hidden: {s}");
    }

    #[test]
    fn keys_move_filter_and_search() {
        let (_d, mut app) = app();
        press(&mut app, "j");
        assert_eq!(app.selected().unwrap().id, "DCV-llll");
        press(&mut app, "f");
        assert_eq!(ids(&app), ["DCV-kkkk", "DCV-llll", "DCV-mmmm"]);
        // Each status in turn: draft has none, then todo.
        press(&mut app, "ff");
        assert_eq!(ids(&app), ["DCV-kkkk"]);
        press(&mut app, "f");
        assert_eq!(ids(&app), ["DCV-llll"]);
        press(&mut app, "f");
        assert_eq!(ids(&app), ["DCV-mmmm"]);
        press(&mut app, "f");
        assert_eq!(app.statuses, Statuses::Open);
        press(&mut app, "t");
        assert_eq!(ids(&app), ["DCV-kkkk"]);
        press(&mut app, "ttt");
        assert_eq!(app.kind, None);
        press(&mut app, "/bet\n");
        assert_eq!(ids(&app), ["DCV-llll"]);
        assert!(screen(&mut app).contains("/bet"));
        press(&mut app, "/\x1b");
        assert_eq!(ids(&app).len(), 2);
    }

    #[test]
    fn s_moves_the_status_on_and_writes_it() {
        let (_d, mut app) = app();
        press(&mut app, "]");
        let t = app.selected().unwrap();
        assert_eq!(
            (t.id.as_str(), t.status.as_deref()),
            ("DCV-kkkk", Some("doing"))
        );
        let text = fs::read_to_string(&t.path).unwrap();
        assert!(text.contains("status: doing\n"));
        assert!(screen(&mut app).contains("kkkk is doing"));
        // Done hides it from the open list, and the selection moves on.
        press(&mut app, "]");
        assert_eq!(ids(&app), ["DCV-llll"]);
        // All tickets, by status then age: Beta (doing), Alpha and Gamma (done).
        press(&mut app, "fj");
        assert_eq!(app.selected().unwrap().id, "DCV-kkkk");
        press(&mut app, "[");
        assert_eq!(
            app.folder.find("kkkk").unwrap().status.as_deref(),
            Some("doing")
        );
    }

    #[test]
    fn u_takes_back_status_changes_newest_first() {
        let (_d, mut app) = app();
        // Alpha todo -> doing -> done, which hides it from the open list.
        press(&mut app, "]]");
        assert_eq!(ids(&app), ["DCV-llll"]);
        press(&mut app, "u");
        assert_eq!(
            app.folder.find("kkkk").unwrap().status.as_deref(),
            Some("doing")
        );
        // It's back in the list and selected.
        assert_eq!(app.selected().unwrap().id, "DCV-kkkk");
        assert!(screen(&mut app).contains("kkkk is doing again"));
        press(&mut app, "u");
        assert_eq!(
            app.folder.find("kkkk").unwrap().status.as_deref(),
            Some("todo")
        );
        press(&mut app, "u");
        assert!(screen(&mut app).contains("nothing to undo"));
    }

    #[test]
    fn u_leaves_a_ticket_alone_if_it_changed_since() {
        let (_d, mut app) = app();
        press(&mut app, "]");
        // Someone else moves it on before the undo.
        app.folder
            .set("kkkk", &[("status".into(), "done".into())])
            .unwrap();
        press(&mut app, "u");
        assert_eq!(
            app.folder.find("kkkk").unwrap().status.as_deref(),
            Some("done")
        );
        assert!(screen(&mut app).contains("is done now, not doing"));
    }

    #[test]
    fn undo_shows_the_ticket_even_when_filters_would_hide_it() {
        let (_d, mut app) = app();
        // Beta: doing -> done.
        press(&mut app, "j]");
        // Filter to done only: open, all, draft, todo, doing, done.
        press(&mut app, "fffff");
        assert_eq!(app.statuses, Statuses::Only("done".into()));
        assert_eq!(ids(&app), ["DCV-llll", "DCV-mmmm"]);
        // Undo makes Beta doing again, which the filter hides, so the
        // filter widens to show it, selected.
        press(&mut app, "u");
        assert_eq!(app.statuses, Statuses::All);
        assert_eq!(app.selected().unwrap().id, "DCV-llll");
        assert_eq!(app.selected().unwrap().status.as_deref(), Some("doing"));
    }

    #[test]
    fn s_picks_a_status_and_esc_changes_nothing() {
        let (_d, mut app) = app();
        press(&mut app, "s");
        let s = screen(&mut app);
        assert!(s.contains("Status of kkkk"), "{s}");
        assert!(s.contains("4 done"), "{s}");
        press(&mut app, "\x1b");
        assert_eq!(
            app.folder.find("kkkk").unwrap().status.as_deref(),
            Some("todo")
        );
        // Moving down from todo and Enter picks doing.
        press(&mut app, "sj\n");
        assert_eq!(
            app.folder.find("kkkk").unwrap().status.as_deref(),
            Some("doing")
        );
        // A number picks straight away.
        press(&mut app, "s1");
        assert_eq!(
            app.folder.find("kkkk").unwrap().status.as_deref(),
            Some("draft")
        );
        // Picking the status it has already writes nothing and leaves no undo.
        press(&mut app, "s\n");
        assert!(screen(&mut app).contains("kkkk is already draft"));
        press(&mut app, "uu");
        assert_eq!(
            app.folder.find("kkkk").unwrap().status.as_deref(),
            Some("todo")
        );
    }

    #[test]
    fn picking_a_closed_status_clears_the_claim_and_keeps_the_assignee() {
        let (_d, mut app) = app();
        app.folder
            .claim(
                "kkkk",
                "a",
                crate::folder::Steal::No,
                crate::folder::Blockers::Refuse,
                "T",
            )
            .unwrap();
        press(&mut app, "s4");
        let t = app.folder.find("kkkk").unwrap();
        assert_eq!(t.status.as_deref(), Some("done"));
        assert_eq!(t.claimed, None);
        assert_eq!(t.assignee.as_deref(), Some("a"));
    }

    #[test]
    fn p_picks_a_priority_where_the_folder_has_them() {
        let (_d, mut app) = app();
        press(&mut app, "p");
        assert_eq!(app.mode, Mode::Normal);
        assert!(screen(&mut app).contains("this folder has no priorities"));

        app.folder.config.priorities = ["p0", "p1", "p2"].map(String::from).to_vec();
        app.folder
            .set("llll", &[("priority".into(), "p0".into())])
            .unwrap();
        app.reload().unwrap();
        // The list shows each ticket's priority after its status.
        let s = screen(&mut app);
        assert!(s.contains("kkkk todo  -  Alpha"), "{s}");
        assert!(s.contains("llll doing p0 Beta"), "{s}");
        press(&mut app, "p");
        let s = screen(&mut app);
        assert!(s.contains("Priority of kkkk"), "{s}");
        assert!(s.contains("3 p2"), "{s}");
        press(&mut app, "\x1b");
        assert_eq!(app.folder.find("kkkk").unwrap().priority, None);
        press(&mut app, "pj\n");
        assert_eq!(
            app.folder.find("kkkk").unwrap().priority.as_deref(),
            Some("p1")
        );
        press(&mut app, "p3");
        assert_eq!(
            app.folder.find("kkkk").unwrap().priority.as_deref(),
            Some("p2")
        );
        let s = screen(&mut app);
        assert!(s.contains("kkkk · todo · p2 · bug"), "{s}");
        // The note's prose and other fields are untouched.
        let text = fs::read_to_string(&app.folder.find("kkkk").unwrap().path).unwrap();
        assert!(
            text.contains(
                "kind: bug\ncreated: 2026-12-01T00:00:00Z\npriority: p2\n---\nAbout alpha."
            )
        );
    }

    #[test]
    fn search_finds_words_in_a_tickets_text() {
        let (_d, mut app) = app();
        press(&mut app, "/about alpha\n");
        assert_eq!(ids(&app), ["DCV-kkkk"]);
        press(&mut app, "/`CODE`\n");
        assert_eq!(ids(&app), ["DCV-llll"]);
    }

    #[test]
    fn long_titles_end_in_an_ellipsis() {
        assert_eq!(ellipsis("A short one", 20), "A short one");
        assert_eq!(ellipsis("A rather long title", 10), "A rather…");
        assert_eq!(ellipsis("anything", 0), "");
        let (dir, mut app) = app();
        fs::write(
            dir.path().join("DCV-nnnn Long.md"),
            format!(
                "---\nid: DCV-nnnn\nstatus: todo\nkind: bug\ntitle: {}\n---\n",
                "word ".repeat(30).trim()
            ),
        )
        .unwrap();
        app.reload().unwrap();
        let s = screen(&mut app);
        let row = s.lines().find(|l| l.starts_with("nnnn")).unwrap();
        // The title stops short of the column's edge with an ellipsis,
        // before the mark that says the ticket is new since the viewer
        // opened.
        let (list, _) = row.split_once('│').unwrap();
        let list = list.trim_end().trim_end_matches('●').trim_end();
        assert!(list.ends_with('…'), "{row}");
    }

    #[test]
    fn n_makes_a_ticket_and_opens_it_for_editing() {
        let (_d, mut app) = app();
        press(&mut app, "n");
        assert!(screen(&mut app).contains("New ticket"));
        let action = press(&mut app, "Delta\nj\n");
        let t = app.selected().unwrap().clone();
        assert_eq!(t.id, "DCV-zzzz");
        assert_eq!(t.kind.as_deref(), Some("feature"));
        assert_eq!(action, Action::Edit(t.path));
    }

    /// The fixture with one more ticket, claimed by agent-a.
    fn with_claim() -> (tempfile::TempDir, App) {
        let (dir, _) = app();
        fs::write(
            dir.path().join("DCV-nnnn Claimed.md"),
            "---\nid: DCV-nnnn\nstatus: doing\nkind: bug\nassignee: agent-a\n---\n",
        )
        .unwrap();
        let app = App::new(Folder::open(dir.path()).unwrap()).unwrap();
        (dir, app)
    }

    #[test]
    fn n_shows_the_new_ticket_even_when_filtered_by_assignee() {
        // Regression: the assignee filter stayed on, hiding the new ticket,
        // so the editor opened whichever ticket was first instead.
        let (_d, mut app) = with_claim();
        press(&mut app, "a");
        assert_eq!(ids(&app), ["DCV-nnnn"]);
        let action = press(&mut app, "nDelta\n\n");
        assert_eq!(app.assignee, None);
        let t = app.selected().unwrap().clone();
        assert_eq!(t.id, "DCV-zzzz");
        assert_eq!(action, Action::Edit(t.path));
    }

    #[test]
    fn undo_shows_the_ticket_even_when_filtered_by_assignee() {
        // Regression: undo cleared every filter but the assignee one.
        let (_d, mut app) = with_claim();
        // Alpha: todo -> doing, then show only agent-a's tickets.
        press(&mut app, "]a");
        assert_eq!(ids(&app), ["DCV-nnnn"]);
        press(&mut app, "u");
        assert_eq!(app.assignee, None);
        assert_eq!(app.selected().unwrap().id, "DCV-kkkk");
        assert_eq!(app.selected().unwrap().status.as_deref(), Some("todo"));
    }

    #[test]
    fn keys_that_act_on_the_selected_ticket_are_off_on_the_board_and_who() {
        // Regression: the board and who views draw no selection, but s, ],
        // e and the rest acted on the list's hidden selection.
        let (_d, mut app) = app();
        for view in ["b", "w"] {
            press(&mut app, view);
            for key in ["]", "[", "s", "p", "z"] {
                assert_eq!(press(&mut app, key), Action::None);
                assert_eq!(app.mode, Mode::Normal, "{view}{key}");
                let m = app.message.clone().unwrap_or_default();
                assert!(m.contains("back to the list"), "{view}{key}: {m}");
            }
            assert_eq!(press(&mut app, "e"), Action::None);
            assert_eq!(press(&mut app, "o"), Action::None);
            assert_eq!(press(&mut app, "\n"), Action::None);
            assert_eq!(app.selected().unwrap().status.as_deref(), Some("todo"));
            let s = screen(&mut app);
            assert!(!s.contains("s status"), "{s}");
            press(&mut app, view);
        }
        // In the list they act again.
        press(&mut app, "]");
        assert_eq!(app.selected().unwrap().status.as_deref(), Some("doing"));
        assert!(matches!(press(&mut app, "e"), Action::Edit(_)));
    }

    #[test]
    fn a_note_that_cant_be_read_is_left_out_and_named_in_the_bar() {
        // Regression: one note that wasn't UTF-8 failed the whole read, and
        // `tk ui --watch` exited.
        let (dir, mut app, _) = watched(Access::ReadOnly);
        fs::write(dir.path().join("DCV-pppp Broken.md"), b"---\nid: \xff\n").unwrap();
        assert!(app.reload_if_changed().unwrap());
        assert_eq!(app.tickets.len(), 3);
        let s = screen(&mut app);
        assert!(s.contains("can't read DCV-pppp Broken.md"), "{s}");
        // A viewer opened on the folder starts too.
        let mut fresh = App::new(Folder::open(dir.path()).unwrap()).unwrap();
        assert_eq!(fresh.tickets.len(), 3);
        assert!(screen(&mut fresh).contains("can't read"));
        // Once it's fixed, the bar is back to normal.
        fs::write(
            dir.path().join("DCV-pppp Broken.md"),
            "---\nid: DCV-pppp\nstatus: todo\n---\n",
        )
        .unwrap();
        app.reload().unwrap();
        assert_eq!(app.tickets.len(), 4);
        assert!(!screen(&mut app).contains("can't read"));
    }

    #[test]
    fn a_folder_that_cant_be_read_goes_to_the_bar_until_it_can() {
        // Regression: a reload that failed on an idle tick left its error
        // in the bar after the folder could be read again, hiding the
        // watching line until a key was pressed.
        let (dir, mut app, _) = watched(Access::ReadOnly);
        let away = dir.path().with_extension("away");
        fs::rename(dir.path(), &away).unwrap();
        app.tick();
        assert!(app.message.is_some());
        assert_eq!(app.tickets.len(), 3);
        fs::rename(&away, dir.path()).unwrap();
        app.tick();
        assert_eq!(app.message, None);
        assert!(screen(&mut app).contains("watching"));
    }

    #[test]
    fn changes_on_disk_are_picked_up() {
        let (dir, mut app) = app();
        assert!(!app.reload_if_changed().unwrap());
        fs::write(
            dir.path().join("DCV-nnnn New.md"),
            "---\nid: DCV-nnnn\nstatus: todo\nkind: bug\ncreated: 2026-12-04T00:00:00Z\n---\n",
        )
        .unwrap();
        assert!(app.reload_if_changed().unwrap());
        assert_eq!(ids(&app), ["DCV-kkkk", "DCV-nnnn", "DCV-llll"]);
        // The selection stays on the same ticket.
        assert_eq!(app.selected().unwrap().id, "DCV-kkkk");
    }

    #[test]
    fn errors_show_in_the_bar_instead_of_quitting() {
        let (dir, mut app) = app();
        fs::remove_file(dir.path().join("DCV-kkkk Alpha.md")).unwrap();
        assert_eq!(press(&mut app, "]"), Action::None);
        assert!(screen(&mut app).contains("no ticket kkkk"));
    }

    #[test]
    fn obsidian_links_encode_the_path() {
        assert_eq!(
            obsidian_url(Path::new("/Users/me/Mobile Documents/DCV-1 A: b.md")),
            "obsidian://open?path=/Users/me/Mobile%20Documents/DCV-1%20A%3A%20b.md"
        );
    }

    /// The fixture's tickets plus Delta, a child of Alpha, and Epsilon, a
    /// child of Delta.
    fn family() -> (tempfile::TempDir, App) {
        let (dir, mut app) = app();
        fs::write(
            dir.path().join("DCV-nnnn Delta.md"),
            "---\nid: DCV-nnnn\nstatus: todo\nkind: bug\ncreated: 2026-12-04T00:00:00Z\nparent: \"[[DCV-kkkk Alpha]]\"\n---\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("DCV-oooo Epsilon.md"),
            "---\nid: DCV-oooo\nstatus: doing\nkind: bug\ncreated: 2026-12-05T00:00:00Z\nparent: \"[[DCV-nnnn Delta]]\"\n---\n",
        )
        .unwrap();
        app.reload().unwrap();
        (dir, app)
    }

    #[test]
    fn children_are_indented_under_their_parent() {
        let (_d, mut app) = family();
        // Epsilon is doing, so it would sort after Alpha's todo siblings,
        // but it sits under Delta, which sits under Alpha.
        assert_eq!(ids(&app), ["DCV-kkkk", "DCV-nnnn", "DCV-oooo", "DCV-llll"]);
        let s = screen(&mut app);
        assert!(s.contains("kkkk todo  ▾ Alpha"), "{s}");
        assert!(s.contains("nnnn todo    ▾ Delta"), "{s}");
        assert!(s.contains("oooo doing     Epsilon"), "{s}");
        assert!(s.contains("llll doing Beta"), "{s}");
    }

    #[test]
    fn a_child_whose_parent_is_filtered_out_stands_alone() {
        let (_d, mut app) = family();
        press(&mut app, "/epsilon\n");
        assert_eq!(ids(&app), ["DCV-oooo"]);
        let s = screen(&mut app);
        assert!(s.contains("oooo doing Epsilon"), "{s}");
    }

    #[test]
    fn z_folds_and_unfolds_a_parent() {
        let (_d, mut app) = family();
        press(&mut app, "z");
        assert_eq!(ids(&app), ["DCV-kkkk", "DCV-llll"]);
        assert!(screen(&mut app).contains("kkkk todo  ▸1 Alpha"));
        press(&mut app, "z");
        assert_eq!(ids(&app).len(), 4);
        // On a ticket with no children, z folds its parent and selects it.
        press(&mut app, "jjz");
        assert_eq!(app.selected().unwrap().id, "DCV-nnnn");
        assert_eq!(ids(&app), ["DCV-kkkk", "DCV-nnnn", "DCV-llll"]);
        // A ticket to keep selected, such as one an undo brings back, opens
        // the parents folded over it.
        app.refilter(Some("DCV-oooo"));
        assert_eq!(app.selected().unwrap().id, "DCV-oooo");
        assert_eq!(ids(&app).len(), 4);
    }

    #[test]
    fn a_loop_of_parents_still_shows_every_ticket() {
        let (dir, mut app) = app();
        for (me, parent) in [("pppp", "qqqq"), ("qqqq", "pppp")] {
            fs::write(
                dir.path().join(format!("DCV-{me} Loop.md")),
                format!("---\nid: DCV-{me}\nstatus: todo\nkind: bug\nparent: DCV-{parent}\n---\n"),
            )
            .unwrap();
        }
        app.reload().unwrap();
        let mut shown = ids(&app);
        shown.sort();
        assert_eq!(shown, ["DCV-kkkk", "DCV-llll", "DCV-pppp", "DCV-qqqq"]);
    }

    #[test]
    fn the_list_highlights_the_letters_to_type() {
        let (_d, mut app) = app();
        let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let buffer = terminal.backend().buffer();
        // The third row, under the title and the selected DCV-kkkk, is
        // DCV-llll, shown bare: "l" magenta, "lll" grey.
        let row: String = (0..5).map(|x| buffer[(x, 2)].symbol()).collect();
        assert_eq!(row, "llll ");
        assert_eq!(buffer[(0, 2)].fg, Color::Magenta);
        assert!(
            buffer[(0, 2)]
                .modifier
                .contains(ratatui::style::Modifier::BOLD)
        );
        for x in 1..4 {
            assert_eq!(buffer[(x, 2)].fg, Color::DarkGray);
        }
    }

    #[test]
    fn links_and_code_are_styled_in_the_body() {
        let spans = inline_spans("See [[DCV-1 Thing|thing]] and `x`.");
        let text: Vec<_> = spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, ["See ", "thing", " and ", "x", "."]);
    }

    #[test]
    fn a_filters_by_assignee_and_blocked_tickets_show_their_blockers() {
        let (dir, _) = app();
        let note = |name: &str, front: &str| {
            let id = name.split(' ').next().unwrap();
            fs::write(
                dir.path().join(format!("{name}.md")),
                format!("---\nid: {id}\nstatus: doing\n{front}---\nText.\n"),
            )
            .unwrap();
        };
        note("DCV-nnnn Claimed by a", "assignee: agent-a\n");
        note(
            "DCV-oooo Claimed by b",
            "assignee: agent-b\nblocked_by:\n  - \"[[DCV-kkkk Alpha]]\"\n",
        );
        let mut app = App::new(Folder::open(dir.path()).unwrap()).unwrap();
        assert_eq!(ids(&app).len(), 4);
        press(&mut app, "a");
        assert_eq!(ids(&app), ["DCV-nnnn"]);
        let s = screen(&mut app);
        assert!(s.contains("@agent-a"), "{s}");
        assert!(s.contains("open · @agent-a · 1 of 5"), "{s}");
        press(&mut app, "a");
        assert_eq!(ids(&app), ["DCV-oooo"]);
        let s = screen(&mut app);
        assert!(s.contains("Blocked by kkkk todo"), "{s}");
        assert_eq!(app.blockers[app.shown[0]], ["DCV-kkkk"]);
        press(&mut app, "a");
        assert_eq!(app.assignee, None);
        assert_eq!(ids(&app).len(), 4);
    }
    /// The fixture's folder in a viewer with `access` and a clock the test
    /// sets, starting now.
    fn watched(
        access: Access,
    ) -> (
        tempfile::TempDir,
        App,
        std::rc::Rc<std::cell::Cell<jiff::Timestamp>>,
    ) {
        let (dir, _) = app();
        let now = std::rc::Rc::new(std::cell::Cell::new(jiff::Timestamp::now()));
        let clock = now.clone();
        let app = App::with(
            Folder::open(dir.path()).unwrap(),
            access,
            Box::new(move || clock.get()),
        )
        .unwrap();
        (dir, app, now)
    }

    fn later(now: &std::cell::Cell<jiff::Timestamp>, secs: i64) {
        now.set(now.get() + jiff::SignedDuration::from_secs(secs));
    }

    fn board_ids(app: &App, columns: &[(String, Vec<usize>)]) -> Vec<(String, Vec<String>)> {
        columns
            .iter()
            .map(|(t, rows)| {
                (
                    t.clone(),
                    rows.iter().map(|&i| app.tickets[i].id.clone()).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn watching_turns_off_the_keys_that_change_tickets() {
        let (dir, mut app, _) = watched(Access::ReadOnly);
        let before: Vec<String> = ["DCV-kkkk Alpha", "DCV-llll Beta", "DCV-mmmm Gamma"]
            .iter()
            .map(|n| fs::read_to_string(dir.path().join(format!("{n}.md"))).unwrap())
            .collect();
        let s = screen(&mut app);
        assert!(s.contains("watching"), "{s}");
        for keys in ["s", "s\n", "]", "[", "p", "u", "n"] {
            press(&mut app, keys);
            assert_eq!(app.mode, Mode::Normal, "after {keys:?}");
        }
        press(&mut app, "s");
        assert!(screen(&mut app).contains("watching: tickets can't be changed here"));
        let after: Vec<String> = ["DCV-kkkk Alpha", "DCV-llll Beta", "DCV-mmmm Gamma"]
            .iter()
            .map(|n| fs::read_to_string(dir.path().join(format!("{n}.md"))).unwrap())
            .collect();
        assert_eq!(before, after);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 4, "no new note");
        // Moving, scrolling and the layouts still work.
        press(&mut app, "j");
        assert_eq!(app.selected().unwrap().id, "DCV-llll");
        press(&mut app, "b");
        assert_eq!(app.arrange, Arrange::Board);
    }

    #[test]
    fn a_ticket_changed_on_disk_is_marked_and_the_bar_names_the_change() {
        let (dir, mut app, now) = watched(Access::ReadOnly);
        assert!(!screen(&mut app).contains('●'));
        // Another agent claims Alpha.
        Folder::open(dir.path())
            .unwrap()
            .set(
                "kkkk",
                &[
                    ("status".into(), "doing".into()),
                    ("assignee".into(), "claude-2".into()),
                ],
            )
            .unwrap();
        assert!(app.reload_if_changed().unwrap());
        later(&now, 20);
        let s = screen(&mut app);
        assert!(
            s.contains("kkkk: todo → doing, claimed by claude-2, 20s ago"),
            "{s}"
        );
        let row = s.lines().find(|l| l.starts_with("kkkk")).unwrap();
        assert!(row.contains("Alpha ● @claude-2"), "{row}");
        let beta = s.lines().find(|l| l.starts_with("llll")).unwrap();
        assert!(!beta.contains('●'), "{beta}");
        // The title says how long since the folder changed: the note's
        // time, a moment after the test's clock started, or the change's.
        assert!(
            s.contains("changed 20s ago") || s.contains("changed 19s ago"),
            "{s}"
        );
    }

    #[test]
    fn the_mark_dims_after_a_minute_and_goes_after_five() {
        let (dir, mut app, now) = watched(Access::ReadOnly);
        fs::write(
            dir.path().join("DCV-nnnn New.md"),
            "---\nid: DCV-nnnn\nstatus: todo\nkind: bug\n---\n",
        )
        .unwrap();
        app.reload_if_changed().unwrap();
        assert_eq!(app.fade("DCV-nnnn"), Fade::Fresh);
        assert!(screen(&mut app).contains("nnnn: new, todo, 0s ago"));
        let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
        let dot = |app: &mut App, terminal: &mut Terminal<TestBackend>| {
            terminal.draw(|f| draw(f, app)).unwrap();
            let buffer = terminal.backend().buffer();
            let area = buffer.area;
            (0..area.height)
                .flat_map(|y| (0..area.width).map(move |x| (x, y)))
                .find(|&p| buffer[p].symbol() == "●")
                .map(|p| buffer[p].fg)
        };
        assert_eq!(dot(&mut app, &mut terminal), Some(Color::Yellow));
        later(&now, 61);
        assert_eq!(dot(&mut app, &mut terminal), Some(Color::DarkGray));
        later(&now, 4 * 60);
        assert_eq!(dot(&mut app, &mut terminal), None);
        assert_eq!(app.fade("DCV-nnnn"), Fade::Gone);
        // The bar still names the last change in watch mode.
        assert!(screen(&mut app).contains("nnnn: new, todo, 5m ago"));
    }

    #[test]
    fn changes_made_before_the_viewer_opened_are_not_marked() {
        let (_d, mut app, _) = watched(Access::ReadWrite);
        assert!(app.events.is_empty());
        let s = screen(&mut app);
        assert!(!s.contains('●'), "{s}");
        // The keys come first in a viewer that can change tickets.
        assert!(s.lines().last().unwrap().starts_with("j/k move"), "{s}");
    }

    #[test]
    fn b_puts_each_ticket_in_its_statuss_column() {
        let (dir, mut app, _) = watched(Access::ReadOnly);
        fs::write(
            dir.path().join("DCV-nnnn Sketch.md"),
            "---\nid: DCV-nnnn\nstatus: draft\nkind: bug\nassignee: claude-3\n---\n",
        )
        .unwrap();
        app.reload().unwrap();
        press(&mut app, "b");
        assert_eq!(
            board_ids(&app, &app.board()),
            [
                ("draft".into(), vec!["DCV-nnnn".to_owned()]),
                ("todo".into(), vec!["DCV-kkkk".into()]),
                ("doing".into(), vec!["DCV-llll".into()]),
                ("recently closed".into(), vec!["DCV-mmmm".into()]),
            ]
        );
        let s = screen(&mut app);
        assert!(s.contains("board · changed"), "{s}");
        // Each heading sits over its tickets: Beta under doing.
        let lines: Vec<&str> = s.lines().collect();
        let heading = lines.iter().find(|l| l.contains(" doing · 1")).unwrap();
        let col = heading.find(" doing · 1").unwrap();
        let row = lines.iter().find(|l| l.contains("llll")).unwrap();
        let at = row.find("llll").unwrap();
        assert!(at > col.saturating_sub(3) && at < col + 10, "{s}");
        assert!(s.contains("nnnn @claude-3"), "{s}");
        assert!(s.contains("recently closed · 1"), "{s}");
        // b again is the list.
        press(&mut app, "b");
        assert_eq!(app.arrange, Arrange::List);
    }

    #[test]
    fn the_board_keeps_the_most_recently_closed_tickets() {
        let (dir, mut app, _) = watched(Access::ReadOnly);
        for n in 0..(RECENTLY_CLOSED + 2) {
            let id = format!("DCV-c{:03}", n);
            fs::write(
                dir.path().join(format!("{id} Closed.md")),
                format!("---\nid: {id}\nstatus: done\nkind: bug\n---\n"),
            )
            .unwrap();
        }
        app.reload().unwrap();
        // One closes now, after the viewer saw the others.
        app.folder
            .set("llll", &[("status".into(), "done".into())])
            .unwrap();
        app.reload().unwrap();
        let board = app.board();
        let (title, closed) = board.last().unwrap();
        assert_eq!(title, "recently closed");
        assert_eq!(closed.len(), RECENTLY_CLOSED);
        assert_eq!(app.tickets[closed[0]].id, "DCV-llll");
    }

    #[test]
    fn w_groups_open_tickets_by_assignee_and_lists_whats_ready() {
        let (dir, mut app, _) = watched(Access::ReadOnly);
        let note = |name: &str, front: &str| {
            let id = name.split(' ').next().unwrap();
            fs::write(
                dir.path().join(format!("{name}.md")),
                format!("---\nid: {id}\nkind: bug\n{front}---\n"),
            )
            .unwrap();
        };
        note("DCV-nnnn Held by a", "status: doing\nassignee: agent-a\n");
        note("DCV-oooo Held by b", "status: doing\nassignee: agent-b\n");
        note(
            "DCV-pppp Waiting",
            "status: todo\nblocked_by:\n  - \"[[DCV-kkkk Alpha]]\"\n",
        );
        note("DCV-qqqq Done by a", "status: done\nassignee: agent-a\n");
        app.reload().unwrap();
        press(&mut app, "w");
        assert_eq!(app.arrange, Arrange::Who);
        assert_eq!(
            board_ids(&app, &app.by_assignee()),
            [
                ("@agent-a".into(), vec!["DCV-nnnn".to_owned()]),
                ("@agent-b".into(), vec!["DCV-oooo".into()]),
                // DCV-llll is doing, the claimed status, so it isn't ready
                // even with no assignee.
                ("ready, unclaimed".into(), vec!["DCV-kkkk".into()]),
            ]
        );
        let s = screen(&mut app);
        assert!(s.contains("who · changed"), "{s}");
        assert!(s.contains("@agent-a · 1"), "{s}");
        assert!(s.contains("ready, unclaimed · 1"), "{s}");
        assert!(s.contains("nnnn doing"), "{s}");
        press(&mut app, "b");
        assert_eq!(app.arrange, Arrange::Board);
    }
}
