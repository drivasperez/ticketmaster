//! `tk ui`: a terminal viewer over a ticket folder.
//!
//! The state and its key handling (`App`) are separate from drawing
//! (`draw`) and from the terminal (`run`), so tests drive the app with keys
//! and check what it draws on a test backend. Every change to a ticket goes
//! through `Folder`, so the config's rules apply here as on the command
//! line.

use std::path::{Path, PathBuf};
use std::time::Duration;

use ratatui::Frame;
use ratatui::crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph};

use crate::folder::{Draw, Folder, NewTicket, Ticket, Unreadable};
use crate::recent::{self, Clock, Fade};
use crate::short::Shorts;
use crate::watch::{Signature, signature};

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
    /// The list grouped by assignee, each agent's held tickets then its
    /// queue, then what's ready and the rest, beside the selected ticket.
    Who,
}

/// Where the list sits against the selected ticket, chosen from the pane's
/// shape on every draw (`split`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Split {
    /// The list on the left, the ticket on the right: a wide pane.
    Beside,
    /// The list above the ticket, both full width: a tall pane.
    Stacked,
}

/// How a list row shows its status: the word, or a dot in its colour when
/// the pane is too narrow for the word and the title both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatusColumn {
    Word,
    Dot,
}

/// Whether the list shows each ticket's priority.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PriorityColumn {
    Shown,
    Hidden,
}

/// Where the last draw put the list and the ticket, for the mouse. All are
/// empty on the board.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Panes {
    list: Rect,
    /// The list's rows, inside its title and rule.
    rows: Rect,
    detail: Rect,
    /// The ticket's text, inside the pane's padding.
    text: Rect,
}

/// How many lines a notch of the wheel scrolls the ticket.
const WHEEL_LINES: i32 = 3;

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
    /// The keys, scrolled down this many lines.
    Help {
        scroll: u16,
    },
}

/// What the terminal loop has to do after a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    None,
    Quit,
    /// Open the note in the user's editor.
    Edit(PathBuf),
    /// Open a URL with the system's opener: an `obsidian://` link in
    /// Obsidian, a web address in the browser.
    Open(String),
}

pub struct App {
    folder: Folder,
    tickets: Vec<Ticket>,
    /// Each ticket's whole note, lowercased, for search.
    texts: Vec<String>,
    /// Indexes into `tickets` that pass the filters, and their parents for
    /// context, in order, with each child right after its parent (or its
    /// parent's last child).
    shown: Vec<usize>,
    /// Whether each of `shown` passes the filters or is there for context.
    rows: Vec<Row>,
    /// How deep each of `shown` sits under parents that are shown.
    depth: Vec<usize>,
    /// How many children each of `shown` has among the shown or folded.
    kids: Vec<usize>,
    /// Group headings drawn in the list above a row of `shown`, by row in
    /// order: who has the tickets below, in the who view. They aren't
    /// rows: the selection and `list`'s selected index skip them, though
    /// `list`'s offset counts them, as it counts the lines drawn.
    heads: Vec<(usize, String)>,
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
    seen: Signature,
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
    /// The split the last draw used, so a resize near the boundary doesn't
    /// flip it back and forth.
    split: Option<Split>,
    /// Where the last draw put the panes.
    panes: Panes,
    /// How far the ticket's text can scroll at the last draw's width.
    scroll_max: u16,
    /// How far the help can scroll at the last draw's size.
    help_max: u16,
    /// The link in the ticket's text that Tab marked, which Enter follows.
    focus: Option<usize>,
    /// Whether the next draw scrolls the marked link into view.
    reveal: bool,
    /// Where the last draw put the ticket's links, for a click.
    hits: Vec<Hit>,
    /// The tickets links were followed from, latest last, each with the
    /// filters it was seen through, for Backspace.
    back: Vec<(String, Filters)>,
}

/// Why a ticket is in the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    /// It passes the filters.
    Matched,
    /// It doesn't, but a ticket under it does, so it's shown dimmed above
    /// that one, and left out of the count.
    Context,
}

/// The list's filters and search, kept with a ticket a link was followed
/// from so going back puts them back too.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Filters {
    statuses: Statuses,
    kind: Option<String>,
    assignee: Option<String>,
    query: String,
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
            rows: vec![],
            depth: vec![],
            kids: vec![],
            heads: vec![],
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
            split: None,
            panes: Panes::default(),
            scroll_max: u16::MAX,
            help_max: 0,
            focus: None,
            reveal: false,
            hits: vec![],
            back: vec![],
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
        let rows = self.rows();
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
        if self.arrange == Arrange::Who {
            // Flat, in groups: parents for context would sit under the
            // wrong agent.
            self.shown.clear();
            self.heads.clear();
            for (head, group) in self.by_assignee() {
                self.heads.push((self.shown.len(), head));
                self.shown.extend(group);
            }
            self.rows = vec![Row::Matched; self.shown.len()];
            self.depth = vec![0; self.shown.len()];
            self.kids = vec![0; self.shown.len()];
        } else {
            let listed: Vec<usize> = (0..self.tickets.len())
                .filter(|&i| rows[i].is_some())
                .collect();
            let tree = nest(&self.tickets, &listed, &self.folded);
            self.shown = tree.iter().map(|r| r.0).collect();
            self.rows = tree
                .iter()
                .map(|r| rows[r.0].unwrap_or(Row::Matched))
                .collect();
            self.depth = tree.iter().map(|r| r.1).collect();
            self.kids = tree.iter().map(|r| r.2).collect();
            self.heads.clear();
        }
        let at = keep
            .and_then(|id| self.shown.iter().position(|&i| self.tickets[i].id == id))
            .or_else(|| {
                // Without a ticket to keep, the selection stays put, on the
                // nearest ticket that passes the filters rather than one
                // there for context.
                let at = self.list.selected().unwrap_or(0);
                let at = at.min(self.shown.len().saturating_sub(1));
                (at..self.shown.len())
                    .chain((0..at).rev())
                    .find(|&r| self.rows[r] == Row::Matched)
                    .or(Some(at))
            })
            .filter(|_| !self.shown.is_empty());
        self.select(at);
    }

    /// Why each ticket, beside `tickets`, is in the list, if it is: those
    /// that pass the filters, and above them, up to the root, the parents
    /// that don't, for context.
    fn rows(&self) -> Vec<Option<Row>> {
        let mut rows: Vec<Option<Row>> = (0..self.tickets.len())
            .map(|i| self.matches(i).then_some(Row::Matched))
            .collect();
        for i in 0..self.tickets.len() {
            if rows[i] != Some(Row::Matched) {
                continue;
            }
            // A parent already in the list has had its own parents added,
            // or will have; stopping there also ends a loop of parents.
            let mut up = self.parent_of(i);
            while let Some(p) = up.filter(|&p| rows[p].is_none()) {
                rows[p] = Some(Row::Context);
                up = self.parent_of(p);
            }
        }
        rows
    }

    /// The ticket's parent, as an index into `tickets`, if it's here.
    fn parent_of(&self, i: usize) -> Option<usize> {
        let p = self.tickets[i].parent.as_ref()?;
        self.tickets
            .iter()
            .position(|t| t.id.eq_ignore_ascii_case(p))
            .filter(|&j| j != i)
    }

    /// Whether the list holds the ticket named `id`, matched or for
    /// context, folded away or not.
    fn listed(&self, id: &str) -> bool {
        if self.arrange == Arrange::Who {
            return (0..self.tickets.len()).any(|i| self.tickets[i].id == id && self.matches(i));
        }
        let rows = self.rows();
        (0..self.tickets.len()).any(|i| self.tickets[i].id == id && rows[i].is_some())
    }

    fn select(&mut self, at: Option<usize>) {
        let changed = at != self.list.selected();
        self.list.select(at);
        if changed {
            self.scroll = 0;
            self.focus = None;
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
    /// changed status since, and selects the ticket if the filters show it.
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
        self.load()?;
        let hidden = self.keep_view_for(&change.id);
        self.message = Some(format!("{bare} is {from} again{hidden}"));
        Ok(())
    }

    /// After a change to the ticket named `id`, selects it if the filters
    /// show it, and otherwise keeps the selection where it was. The filters
    /// stay as they are either way; gives what the bar should add when they
    /// hide the ticket.
    fn keep_view_for(&mut self, id: &str) -> &'static str {
        if self.listed(id) {
            self.refilter(Some(id));
            ""
        } else {
            let keep = self.list.selected().and_then(|i| self.shown.get(i));
            let keep = keep.map(|&i| self.tickets[i].id.clone());
            self.refilter(keep.as_deref());
            ", hidden by the current filter"
        }
    }

    /// The list's filters and search as they are.
    fn filters(&self) -> Filters {
        Filters {
            statuses: self.statuses.clone(),
            kind: self.kind.clone(),
            assignee: self.assignee.clone(),
            query: self.query.clone(),
        }
    }

    /// Drops the kind, assignee and search filters and shows `statuses`,
    /// so a ticket the viewer has to show isn't filtered out.
    fn clear_filters(&mut self, statuses: Statuses) {
        self.statuses = statuses;
        self.kind = None;
        self.assignee = None;
        self.query.clear();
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
    /// The list and the who view hold the same tickets in different
    /// orders, so the selected ticket stays selected.
    fn toggle(&mut self, arrange: Arrange) {
        self.arrange = if self.arrange == arrange {
            Arrange::List
        } else {
            arrange
        };
        let keep = self.selected().map(|t| t.id.clone());
        self.refilter(keep.as_deref());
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

    /// The who view's groups, each a heading and indexes into `tickets`,
    /// of the tickets the filters pass: one per assignee of open tickets,
    /// by name, with what the agent holds first and then its queue in
    /// order; then the unassigned tickets that are ready, as `tk ready`
    /// gives them; then the other unassigned ones; then closed ones, when
    /// the status filter shows them. Empty groups are left out.
    fn by_assignee(&self) -> Vec<(String, Vec<usize>)> {
        let config = &self.folder.config;
        let passing: Vec<usize> = (0..self.tickets.len())
            .filter(|&i| self.matches(i))
            .collect();
        let closed = |i: usize| config.is_closed(self.tickets[i].status.as_deref());
        let mut names: Vec<&String> = passing
            .iter()
            .filter(|&&i| !closed(i))
            .filter_map(|&i| self.tickets[i].assignee.as_ref())
            .collect();
        names.sort();
        names.dedup();
        let mut out: Vec<(String, Vec<usize>)> = names
            .into_iter()
            .map(|n| {
                let mut rows: Vec<usize> = passing
                    .iter()
                    .copied()
                    .filter(|&i| !closed(i) && self.tickets[i].assignee.as_ref() == Some(n))
                    .collect();
                rows.sort_by_key(|&i| self.folder.mine_rank(&self.tickets[i], n));
                (format!("@{n}"), rows)
            })
            .collect();
        let (ready, rest): (Vec<usize>, Vec<usize>) = passing
            .iter()
            .copied()
            .filter(|&i| !closed(i) && self.tickets[i].assignee.is_none())
            .partition(|&i| self.folder.is_ready(&self.tickets[i], &self.tickets));
        out.push(("ready".into(), ready));
        out.push(("not ready".into(), rest));
        out.push((
            "closed".into(),
            passing.into_iter().filter(|&i| closed(i)).collect(),
        ));
        out.retain(|(_, rows)| !rows.is_empty());
        for (head, rows) in &mut out {
            *head = format!("{head} · {}", rows.len());
        }
        out
    }

    /// When a ticket last changed: noticed here, or else its note's time.
    fn changed_at(&self, i: usize) -> Option<jiff::Timestamp> {
        let id = &self.tickets[i].id;
        self.last_event(id)
            .map(|e| e.at)
            .max(self.modified.get(i).copied().flatten())
    }

    /// Handles the mouse. The wheel scrolls whichever pane the pointer is
    /// over, as the last draw laid them out: over the list it moves the
    /// selection, over the ticket it scrolls the text and keeps the
    /// selection. A left click on a link in the ticket follows it, and one
    /// on a row of the list selects that ticket. Pickers and help ignore
    /// the mouse.
    pub fn mouse(&mut self, event: MouseEvent) -> Action {
        if !matches!(self.mode, Mode::Normal | Mode::Search) {
            return Action::None;
        }
        let at = ratatui::layout::Position::new(event.column, event.row);
        let by: i32 = match event.kind {
            MouseEventKind::ScrollDown => 1,
            MouseEventKind::ScrollUp => -1,
            MouseEventKind::Down(MouseButton::Left) => {
                let Some(link) = self.link_at(at) else {
                    if let Some(row) = self.row_at(at) {
                        self.message = None;
                        self.select(Some(row));
                    }
                    return Action::None;
                };
                self.message = None;
                self.mode = Mode::Normal;
                return match self.follow(link) {
                    Ok(action) => action,
                    Err(e) => {
                        self.message = Some(format!("{e:#}"));
                        Action::None
                    }
                };
            }
            _ => return Action::None,
        };
        if self.panes.list.contains(at) {
            self.step(by as isize);
        } else if self.panes.detail.contains(at) {
            self.scroll_by(by * WHEEL_LINES);
        }
        Action::None
    }

    /// The list row the last draw put at a point on the screen, if any: not
    /// the title, the rule or the empty space below the last row.
    fn row_at(&self, at: ratatui::layout::Position) -> Option<usize> {
        let rows = self.panes.rows;
        if !rows.contains(at) {
            return None;
        }
        let line = self.list.offset() + usize::from(at.y - rows.y);
        self.row_of_line(line)
    }

    /// The row of `shown` drawn on a line of the list, counted from its
    /// top: none for a heading or past the end.
    fn row_of_line(&self, line: usize) -> Option<usize> {
        let mut heads = 0;
        for &(at, _) in &self.heads {
            if at + heads == line {
                return None;
            }
            if at + heads < line {
                heads += 1;
            }
        }
        let row = line.checked_sub(heads)?;
        (row < self.shown.len()).then_some(row)
    }

    /// The line of the list a row of `shown` is drawn on: its row plus the
    /// headings above it.
    fn line_of_row(&self, row: usize) -> usize {
        row + self.heads.iter().filter(|&&(at, _)| at <= row).count()
    }

    /// The link the last draw put at a point on the screen, if any.
    fn link_at(&self, at: ratatui::layout::Position) -> Option<usize> {
        let text = self.panes.text;
        if !text.contains(at) {
            return None;
        }
        let row = usize::from(at.y - text.y) + usize::from(self.scroll);
        let x = at.x - text.x;
        self.hits
            .iter()
            .find(|h| h.row == row && (h.x..h.x + h.width).contains(&x))
            .map(|h| h.link)
    }

    /// The ticket a wiki link's target names, as an index into `tickets`:
    /// the ticket whose note it names, in any case, or else whose name is
    /// its first word, so `[[DCV-kqzv]]` finds DCV-kqzv whatever its title.
    fn ticket_named(&self, target: &str) -> Option<usize> {
        let target = target.trim().to_lowercase();
        self.tickets
            .iter()
            .position(|t| {
                t.path
                    .file_stem()
                    .is_some_and(|s| s.to_string_lossy().to_lowercase() == target)
            })
            .or_else(|| {
                let first = target.split_whitespace().next()?;
                self.tickets
                    .iter()
                    .position(|t| t.id.eq_ignore_ascii_case(first))
            })
    }

    /// Follows the selected ticket's link numbered `link`: to the ticket it
    /// names, here, or else to the vault's note in Obsidian, or to a web
    /// address in the browser.
    fn follow(&mut self, link: usize) -> anyhow::Result<Action> {
        let (_, links) = self.ticket_text();
        let Some(target) = links.into_iter().nth(link) else {
            return Ok(Action::None);
        };
        let name = match target {
            Target::Url(url) => return Ok(Action::Open(url)),
            Target::Note(name) => name,
        };
        if let Some(i) = self.ticket_named(&name) {
            let id = self.tickets[i].id.clone();
            if let Some(from) = self.selected().map(|t| t.id.clone())
                && from != id
            {
                let filters = self.filters();
                self.back.push((from, filters));
            }
            self.show(&id);
            return Ok(Action::None);
        }
        let Some(vault) = vault_of(&self.folder.dir) else {
            anyhow::bail!(
                "[[{name}]] isn't a ticket here, and this folder isn't in an Obsidian vault"
            );
        };
        let Some(path) = find_in_vault(&vault, &name) else {
            anyhow::bail!("[[{name}]] names no note in the vault");
        };
        Ok(Action::Open(obsidian_url(&path)))
    }

    /// Goes back to the ticket the last link followed came from, with the
    /// filters and search it was seen through.
    fn go_back(&mut self) -> anyhow::Result<()> {
        let Some((id, filters)) = self.back.pop() else {
            anyhow::bail!("nowhere to go back to");
        };
        if !self.tickets.iter().any(|t| t.id == id) {
            anyhow::bail!("{} is gone", self.folder.config.bare(&id));
        }
        self.statuses = filters.statuses;
        self.kind = filters.kind;
        self.assignee = filters.assignee;
        self.query = filters.query;
        self.show(&id);
        Ok(())
    }

    /// Selects the ticket named `id`, clearing the filters if they hide it.
    /// One the list holds for context is selected as it is.
    fn show(&mut self, id: &str) {
        if !self.listed(id) {
            let closed = self
                .tickets
                .iter()
                .find(|t| t.id == id)
                .is_some_and(|t| self.folder.config.is_closed(t.status.as_deref()));
            self.clear_filters(if closed {
                Statuses::All
            } else {
                Statuses::Open
            });
        }
        self.refilter(Some(id));
    }

    /// Marks the link `by` places on from the marked one, wrapping round,
    /// and has the next draw scroll it into view.
    fn mark_link(&mut self, by: isize) -> anyhow::Result<()> {
        let n = self.ticket_text().1.len() as isize;
        if n == 0 {
            anyhow::bail!("no links in this ticket");
        }
        let at = match self.focus {
            Some(f) => (f as isize + by).rem_euclid(n),
            None if by > 0 => 0,
            None => n - 1,
        };
        self.focus = Some(at as usize);
        self.reveal = true;
        Ok(())
    }

    /// Scrolls the ticket's text `by` lines, no further than its end as the
    /// last draw wrapped it.
    fn scroll_by(&mut self, by: i32) {
        let to = (i32::from(self.scroll) + by).clamp(0, i32::from(self.scroll_max));
        self.scroll = to as u16;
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
            Mode::Help { scroll } => {
                // Help that doesn't fit the pane scrolls; any other key, or
                // any key when it fits, closes it.
                let max = self.help_max;
                match key.code {
                    KeyCode::Char('j' | 'J' | ' ') | KeyCode::Down | KeyCode::PageDown
                        if max > 0 =>
                    {
                        *scroll = (*scroll + 1).min(max);
                    }
                    KeyCode::Char('k' | 'K') | KeyCode::Up | KeyCode::PageUp if max > 0 => {
                        *scroll = scroll.saturating_sub(1);
                    }
                    _ => self.mode = Mode::Normal,
                }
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
                // As the search changes, the selection stays on a ticket it
                // still matches, not one left only as context; ↑ and ↓ may
                // move onto context.
                let moved = matches!(key.code, KeyCode::Up | KeyCode::Down);
                let keep = self
                    .list
                    .selected()
                    .and_then(|r| self.shown.get(r))
                    .filter(|&&i| moved || self.matches(i))
                    .map(|&i| self.tickets[i].id.clone());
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
                        // The filters stay; the editor opens the new ticket
                        // whether or not they show it.
                        self.load()?;
                        let hidden = self.keep_view_for(&t.id);
                        let bare = self.folder.config.bare(&t.id);
                        self.message = Some(format!("made {bare}{hidden}"));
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
            // The board shows no selection, so the keys that act on the
            // selected ticket are off there.
            KeyCode::Char('s' | 'p' | ']' | '[' | 'e' | 'o' | 'z' | '-')
            | KeyCode::Enter
            | KeyCode::Tab
            | KeyCode::BackTab
            | KeyCode::Backspace
                if !ctrl && self.arrange == Arrange::Board =>
            {
                anyhow::bail!("b goes back to the list, to pick a ticket");
            }
            _ => {}
        }
        match key.code {
            // Esc first lets go of a marked link.
            KeyCode::Esc if self.focus.is_some() => self.focus = None,
            KeyCode::Enter if self.focus.is_some() => {
                return self.follow(self.focus.unwrap_or_default());
            }
            KeyCode::Tab => self.mark_link(1)?,
            KeyCode::BackTab => self.mark_link(-1)?,
            KeyCode::Backspace | KeyCode::Char('-') => self.go_back()?,
            KeyCode::Char('q') | KeyCode::Esc => return Ok(Action::Quit),
            KeyCode::Char('b') => self.toggle(Arrange::Board),
            KeyCode::Char('w') => self.toggle(Arrange::Who),
            KeyCode::Char('c') if ctrl => return Ok(Action::Quit),
            KeyCode::Char('j') | KeyCode::Down => self.step(1),
            KeyCode::Char('k') | KeyCode::Up => self.step(-1),
            KeyCode::Char('g') | KeyCode::Home => self.step(isize::MIN / 2),
            KeyCode::Char('G') | KeyCode::End => self.step(isize::MAX / 2),
            KeyCode::Char('d') if ctrl => self.scroll_by(10),
            KeyCode::Char('u') if ctrl => self.scroll_by(-10),
            KeyCode::Char('J') | KeyCode::PageDown => self.scroll_by(10),
            KeyCode::Char('K') | KeyCode::PageUp => self.scroll_by(-10),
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
            KeyCode::Char('?') => self.mode = Mode::Help { scroll: 0 },
            KeyCode::Char('e') | KeyCode::Enter => {
                if let Some(t) = self.selected() {
                    return Ok(Action::Edit(t.path.clone()));
                }
            }
            KeyCode::Char('o') => {
                if let Some(t) = self.selected() {
                    return Ok(Action::Open(obsidian_url(&t.path)));
                }
            }
            _ => {}
        }
        Ok(Action::None)
    }
}

/// The `matched` tickets (indexes into `tickets`, in list order, with any
/// parents shown for context) arranged as a tree: each child follows its
/// parent, when the parent is listed too, and the children of `folded`
/// parents are left out. Gives each row's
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

/// How far the pane's shape has to pass the square (in cells about twice as
/// tall as wide) before the split changes, as a fraction of the width.
const HYSTERESIS: u16 = 10;

/// The split for a pane of `area`'s shape. Cells are about twice as tall as
/// they are wide, so a pane is tall when `height * 2` passes `width`. Within
/// a tenth of the width either side of square, the `previous` split stays,
/// so a resize near the boundary doesn't flip it back and forth.
pub fn split(area: Rect, previous: Option<Split>) -> Split {
    let tall = u32::from(area.height) * 2;
    let wide = u32::from(area.width);
    let margin = wide / u32::from(HYSTERESIS);
    if tall > wide + margin {
        Split::Stacked
    } else if tall + margin < wide {
        Split::Beside
    } else {
        previous.unwrap_or(if tall > wide {
            Split::Stacked
        } else {
            Split::Beside
        })
    }
}

/// The fewest columns the ticket keeps beside the list.
const DETAIL_MIN: u16 = 40;

/// How wide the list is beside the ticket: what its longest row `needs`,
/// at most three fifths of `width` and less than it would leave the ticket
/// `DETAIL_MIN` columns, but never under a third.
fn list_width(width: u16, needs: u16) -> u16 {
    let most = (width * 3 / 5)
        .min(width.saturating_sub(DETAIL_MIN))
        .max(width / 3);
    needs.clamp(width / 4, most.max(width / 4))
}

/// The fewest rows the list keeps above the ticket.
const LIST_MIN_ROWS: u16 = 5;

/// How tall the list is above the ticket: a row for each of `rows`
/// tickets and two for its title and rule, at most two fifths of `height`,
/// but never under `LIST_MIN_ROWS`.
fn list_height(height: u16, rows: usize) -> u16 {
    let needs = u16::try_from(rows).unwrap_or(u16::MAX).saturating_add(2);
    let most = (height * 2 / 5).max(LIST_MIN_ROWS);
    needs.clamp(LIST_MIN_ROWS, most).min(height)
}

/// How wide each part of a list row is, at its widest over the rows shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct RowWidths {
    /// The bare name.
    name: usize,
    /// The status word.
    status: usize,
    /// The priority, or 0 in a folder without priorities.
    priority: usize,
    /// The tree marks, title, change mark and assignee together.
    rest: usize,
}

/// A title gets at least this much room before the list gives up columns
/// for it (or all it needs, if less).
const TITLE_WANT: usize = 40;

impl RowWidths {
    /// The width of a row's columns before the title, with their spaces.
    fn lead(&self, status: StatusColumn, priority: PriorityColumn) -> usize {
        let status = match status {
            StatusColumn::Word => self.status + 1,
            StatusColumn::Dot => 2,
        };
        let priority = match priority {
            PriorityColumn::Shown if self.priority > 0 => self.priority + 1,
            _ => 0,
        };
        self.name + 1 + status + priority
    }

    /// The width the longest row needs with every column.
    fn whole(&self) -> usize {
        self.lead(StatusColumn::Word, PriorityColumn::Shown) + self.rest
    }

    /// The columns a list `width` wide shows: all of them while the titles
    /// get the room they want, else the priority goes, then the status
    /// shrinks to a dot of its colour. The name always stays.
    fn columns(&self, width: usize) -> (StatusColumn, PriorityColumn) {
        let want = self.rest.min(TITLE_WANT);
        let options = [
            (StatusColumn::Word, PriorityColumn::Shown),
            (StatusColumn::Word, PriorityColumn::Hidden),
            (StatusColumn::Dot, PriorityColumn::Hidden),
        ];
        options
            .into_iter()
            .find(|&(s, p)| width.saturating_sub(self.lead(s, p)) >= want)
            .unwrap_or((StatusColumn::Dot, PriorityColumn::Hidden))
    }
}

/// The narrowest a board column gets before the board puts its columns in
/// more than one row: wider in a tall pane, which has rows to spare.
fn column_min(split: Split) -> usize {
    match split {
        Split::Beside => 20,
        Split::Stacked => 32,
    }
}

/// How many of the board's `n` columns go in each row across `width`: all
/// of them if each gets `column_min`, else as few rows as fit, evened out
/// so the last row isn't left with one.
fn per_row(n: usize, width: u16, split: Split) -> usize {
    let n = n.max(1);
    let fit = (usize::from(width) / column_min(split)).max(1);
    if fit >= n {
        return n;
    }
    n.div_ceil(n.div_ceil(fit))
}

pub fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    let split = split(area, app.split);
    app.split = Some(split);
    // A pane with rows to spare wraps the bar onto a second line.
    let most = if area.height >= 24 { 2 } else { 1 };
    let (bar, style) = bar(app, usize::from(area.width), most);
    let [main, bar_area] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(bar.len() as u16)]).areas(area);
    app.panes = Panes::default();
    match app.arrange {
        Arrange::List | Arrange::Who => draw_split(frame, app, main, split),
        Arrange::Board => draw_columns(frame, app, main, split, &app.board(), "board"),
    }
    let lines: Vec<Line> = bar
        .into_iter()
        .map(|l| Line::from(l).style(style))
        .collect();
    frame.render_widget(Paragraph::new(lines), bar_area);
    draw_popup(frame, app);
}

/// How wide each part of the shown rows is.
fn row_widths(app: &App) -> RowWidths {
    let mut w = RowWidths::default();
    let priorities = !app.folder.config.priorities.is_empty();
    for (row, &i) in app.shown.iter().enumerate() {
        let t = &app.tickets[i];
        w.name = w.name.max(app.shorts.bare(&t.id).chars().count());
        w.status = w
            .status
            .max(t.status.as_deref().unwrap_or("-").chars().count());
        if priorities {
            w.priority = w
                .priority
                .max(t.priority.as_deref().unwrap_or("-").chars().count());
        }
        w.rest = w.rest.max(
            tree_marks(app, row).chars().count()
                + t.title.chars().count()
                + mark_span(app, &t.id).content.chars().count()
                + t.assignee.as_deref().map_or(0, |a| a.chars().count() + 2),
        );
    }
    w
}

/// The list and the selected ticket, beside or above each other.
fn draw_split(frame: &mut Frame, app: &mut App, main: Rect, split: Split) {
    let widths = row_widths(app);
    match split {
        Split::Beside => {
            // The list's rule takes a column, and its title wants room too.
            let needs = widths.whole().max(list_title(app).chars().count()) + 1;
            let needs = u16::try_from(needs).unwrap_or(u16::MAX);
            let [left, right] = Layout::horizontal([
                Constraint::Length(list_width(main.width, needs)),
                Constraint::Min(1),
            ])
            .areas(main);
            app.panes = Panes {
                list: left,
                detail: right,
                ..Panes::default()
            };
            draw_list(frame, app, left, &widths, Borders::RIGHT);
            draw_detail(frame, app, right);
        }
        Split::Stacked => {
            let [top, bottom] = Layout::vertical([
                Constraint::Length(list_height(main.height, app.shown.len() + app.heads.len())),
                Constraint::Min(1),
            ])
            .areas(main);
            app.panes = Panes {
                list: top,
                detail: bottom,
                ..Panes::default()
            };
            draw_list(frame, app, top, &widths, Borders::BOTTOM);
            draw_detail(frame, app, bottom);
        }
    }
}

/// Whatever the mode pops up over the rest.
fn draw_popup(frame: &mut Frame, app: &mut App) {
    if let Mode::Help { scroll } = app.mode {
        app.help_max = draw_help(frame, scroll);
        return;
    }
    match &app.mode {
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
        Mode::Normal | Mode::Search | Mode::Help { .. } => {}
    }
}

/// A row's tree marks: children are indented under their parent, and a
/// parent shows whether its children are folded away.
fn tree_marks(app: &App, row: usize) -> String {
    let t = &app.tickets[app.shown[row]];
    let mut tree = "  ".repeat(app.depth[row]);
    if app.kids[row] > 0 {
        if app.folded.contains(&t.id) {
            tree.push_str(&format!("▸{} ", app.kids[row]));
        } else {
            tree.push_str("▾ ");
        }
    }
    tree
}

fn draw_list(frame: &mut Frame, app: &mut App, area: Rect, widths: &RowWidths, rule: Borders) {
    let block = Block::new().borders(rule).title(list_title(app));
    app.panes.rows = block.inner(area);
    // The rule beside the list takes a column; one below it takes none.
    let inner = app.panes.rows.width as usize;
    let (status_col, priority_col) = widths.columns(inner);
    let room = inner.saturating_sub(widths.lead(status_col, priority_col));
    let items: Vec<ListItem> = app
        .shown
        .iter()
        .enumerate()
        .map(|(row, &i)| {
            let t = &app.tickets[i];
            let status = t.status.as_deref();
            let tree = tree_marks(app, row);
            // The assignee follows the title; a blocked ticket is dimmed.
            // In the who view the heading names the assignee, so only an
            // offer's place in the queue follows.
            let who = if app.arrange == Arrange::Who {
                match queued(app, t) {
                    Some(n) => format!(" #{n}"),
                    None if app.folder.is_offered(t) => " offered".to_owned(),
                    None => String::new(),
                }
            } else {
                who(app, t)
            };
            let blocked = !app.blockers[i].is_empty();
            let mark = mark_span(app, &t.id);
            let title_room = room.saturating_sub(
                tree.chars().count() + who.chars().count() + mark.content.chars().count(),
            );
            let mut spans = name_spans(&app.shorts, &t.id);
            spans.push(Span::raw(
                " ".repeat(widths.name - app.shorts.bare(&t.id).chars().count() + 1),
            ));
            spans.push(Span::styled(
                match status_col {
                    StatusColumn::Word => {
                        format!("{:w$} ", status.unwrap_or("-"), w = widths.status)
                    }
                    StatusColumn::Dot => "• ".to_owned(),
                },
                status_style(app, status),
            ));
            if priority_col == PriorityColumn::Shown && widths.priority > 0 {
                spans.push(
                    Span::raw(format!(
                        "{:w$} ",
                        t.priority.as_deref().unwrap_or("-"),
                        w = widths.priority
                    ))
                    .dark_gray(),
                );
            }
            spans.extend([
                Span::raw(tree).dark_gray(),
                if blocked {
                    Span::raw(ellipsis(&t.title, title_room)).dark_gray()
                } else {
                    Span::raw(ellipsis(&t.title, title_room))
                },
                mark,
                Span::raw(who).cyan(),
            ]);
            // A parent there for context, not matched, is dimmed throughout.
            if app.rows[row] == Row::Context {
                for span in &mut spans {
                    span.style = span.style.fg(Color::DarkGray);
                }
            }
            // The selected row is drawn reversed, which swaps each span's
            // colours: coloured spans would turn into blocks of their own.
            // Plain colours make the bar even; bold (the letters to type)
            // stays.
            if app.list.selected() == Some(row) {
                for span in &mut spans {
                    span.style = Style::new().add_modifier(span.style.add_modifier);
                }
            }
            ListItem::new(Line::from(spans))
        })
        .collect();
    // Headings go in as lines of their own; the state drawn with counts
    // lines, so the selection is moved past the headings above it.
    let mut items = items;
    for (n, (at, head)) in app.heads.iter().enumerate() {
        items.insert(
            at + n,
            ListItem::new(Line::from(head.clone()).bold().dark_gray()),
        );
    }
    let mut state = ListState::default()
        .with_offset(app.list.offset())
        .with_selected(app.list.selected().map(|r| app.line_of_row(r)));
    // The heading above the first row of a group stays in sight with it.
    if let Some(line) = state.selected()
        && line > 0
        && line == state.offset()
        && app.row_of_line(line - 1).is_none()
    {
        *state.offset_mut() = line - 1;
    }
    let list = List::new(items)
        .block(block)
        .highlight_style(Style::new().reversed());
    frame.render_stateful_widget(list, area, &mut state);
    *app.list.offset_mut() = state.offset();
}

/// The list's title: its filters, how many tickets it shows, and how long
/// since the folder changed.
fn list_title(app: &App) -> String {
    let mut filters: Vec<String> = (app.arrange == Arrange::Who)
        .then(|| "who".to_owned())
        .into_iter()
        .collect();
    filters.push(match &app.statuses {
        Statuses::Open => "open".to_owned(),
        Statuses::All => "all".to_owned(),
        Statuses::Only(s) => s.clone(),
    });
    if let Some(k) = &app.kind {
        filters.push(k.clone());
    }
    if let Some(a) = &app.assignee {
        filters.push(format!("@{a}"));
    }
    if !app.query.is_empty() || app.mode == Mode::Search {
        filters.push(format!("/{}", app.query));
    }
    format!(
        " {} · {} of {}{} ",
        filters.join(" · "),
        app.rows.iter().filter(|&&r| r == Row::Matched).count(),
        app.tickets.len(),
        since(app)
    )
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
/// its name, priority, assignee and mark, then its title. Columns too many
/// for the width wrap into rows (`per_row`), and a column with more tickets
/// than room ends with how many more it has.
fn draw_columns(
    frame: &mut Frame,
    app: &App,
    area: Rect,
    split: Split,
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
    let across = per_row(columns.len(), inner.width, split);
    // Each row of columns gets height in proportion to its longest column,
    // two lines a ticket and one for the titles.
    let bands = Layout::vertical(columns.chunks(across).map(|band| {
        let longest = band.iter().map(|c| c.1.len()).max().unwrap_or(0);
        Constraint::Fill(u16::try_from(2 * longest + 1).unwrap_or(u16::MAX))
    }))
    .split(inner);
    let areas: Vec<Rect> = bands
        .iter()
        .flat_map(|&band| {
            Layout::horizontal((0..across).map(|_| Constraint::Fill(1)))
                .split(band)
                .to_vec()
        })
        .collect();
    let priorities = !app.folder.config.priorities.is_empty();
    for ((title, rows), &col) in columns.iter().zip(areas.iter()) {
        // The heading has the column's width but for its rule.
        let block = Block::new()
            .borders(Borders::RIGHT)
            .title(heading(
                title,
                rows.len(),
                usize::from(col.width.saturating_sub(1)),
            ))
            .padding(ratatui::widgets::Padding::horizontal(1));
        let room = block.inner(col);
        let width = room.width as usize;
        // Two lines a ticket; if they don't all fit, the last line counts
        // the rest.
        let fits = room.height as usize / 2;
        let show = if rows.len() > fits {
            fits.saturating_sub(1)
        } else {
            rows.len()
        };
        let mut lines: Vec<Line> = Vec::new();
        for &i in &rows[..show] {
            let t = &app.tickets[i];
            let mut first = name_spans(&app.shorts, &t.id);
            if priorities {
                first.push(
                    Span::raw(format!(" {}", t.priority.as_deref().unwrap_or("-"))).dark_gray(),
                );
            }
            if t.assignee.is_some() {
                first.push(Span::raw(who(app, t)).cyan());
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
        if show < rows.len() {
            lines.push(Line::from(format!("+{} more", rows.len() - show)).dark_gray());
        }
        frame.render_widget(Paragraph::new(lines).block(block), col);
    }
}

/// A ticket's place in its assignee's queue, while it's offered to them.
fn queued(app: &App, t: &Ticket) -> Option<u32> {
    t.queue.filter(|_| app.folder.is_offered(t))
}

/// Who a ticket is assigned to, as ` @name`, with its place in their queue
/// as ` @name #2`, or nothing.
fn who(app: &App, t: &Ticket) -> String {
    let Some(a) = &t.assignee else {
        return String::new();
    };
    match queued(app, t) {
        Some(n) => format!(" @{a} #{n}"),
        None => format!(" @{a}"),
    }
}

/// A column's heading, ` label · count `, in `width` cells: a label too
/// long for it is cut, ending in …, and the count is always whole.
fn heading(label: &str, count: usize, width: usize) -> String {
    let count = format!(" · {count} ");
    let room = width.saturating_sub(count.chars().count() + 1);
    format!(" {}{count}", ellipsis(label, room))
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

fn draw_detail(frame: &mut Frame, app: &mut App, area: Rect) {
    let block = Block::new()
        .borders(Borders::NONE)
        .padding(ratatui::widgets::Padding::horizontal(1));
    let inner = block.inner(area);
    app.panes.text = inner;
    app.hits.clear();
    if app.selected().is_none() {
        frame.render_widget(Paragraph::new("No tickets match.").dark_gray(), area);
        return;
    }
    let (mut lines, links) = app.ticket_text();
    if app.focus.is_some_and(|f| f >= links.len()) {
        app.focus = None;
    }
    // The marked link shows reversed.
    for piece in lines.iter_mut().flatten() {
        if piece.link.is_some() && piece.link == app.focus {
            piece.style = piece.style.reversed();
        }
    }
    // The same wrap draws the text and finds the link under a click.
    let wrapped = wrap(&lines, inner.width);
    let height = usize::from(inner.height);
    // The text scrolls no further than to show its last line at the
    // bottom, whether by the keys or the wheel.
    app.scroll_max = u16::try_from(wrapped.lines.len().saturating_sub(height)).unwrap_or(u16::MAX);
    // A link just marked is scrolled into view.
    if std::mem::replace(&mut app.reveal, false)
        && let Some(row) = app
            .focus
            .and_then(|f| wrapped.hits.iter().find(|h| h.link == f))
            .map(|h| h.row)
    {
        let top = usize::from(app.scroll);
        if row < top {
            app.scroll = u16::try_from(row).unwrap_or(u16::MAX);
        } else if row >= top + height {
            app.scroll = u16::try_from(row + 1 - height).unwrap_or(u16::MAX);
        }
    }
    app.scroll = app.scroll.min(app.scroll_max);
    app.hits = wrapped.hits;
    frame.render_widget(
        Paragraph::new(wrapped.lines)
            .scroll((app.scroll, 0))
            .block(block),
        area,
    );
}

/// Where a link in a ticket's text goes.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    /// A `[[wiki link]]`: the note it names, without an alias or heading.
    Note(String),
    /// A web address, from a markdown link, an autolink or bare in the text.
    Url(String),
}

/// A run of a ticket's text in one style, and the link it's part of, as an
/// index into the ticket's links.
#[derive(Debug, Clone, PartialEq)]
struct Piece {
    text: String,
    style: Style,
    link: Option<usize>,
}

impl Piece {
    fn new(text: impl Into<String>, style: Style) -> Piece {
        Piece {
            text: text.into(),
            style,
            link: None,
        }
    }
}

/// Where the last draw put part of a link: `width` cells from column `x`
/// of the wrapped text's `row`, counting rows from the top of the text, not
/// of the pane. A link that wraps has a hit on each row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Hit {
    link: usize,
    row: usize,
    x: u16,
    width: u16,
}

/// A ticket's text wrapped to a width: its lines, and where its links are.
struct Wrapped {
    lines: Vec<Line<'static>>,
    hits: Vec<Hit>,
}

/// One grapheme of the text, as it goes into a cell.
struct Cell<'a> {
    symbol: &'a str,
    width: usize,
    style: Style,
    link: Option<usize>,
}

/// Wraps `lines` to `width` columns at their spaces, as the ticket pane
/// shows them, and records the cells each link takes. A line's leading
/// spaces stay; the spaces where it breaks go. A word wider than the pane
/// is broken where it reaches the edge.
fn wrap(lines: &[Vec<Piece>], width: u16) -> Wrapped {
    let width = usize::from(width.max(1));
    let spans: Vec<Vec<(Span, Option<usize>)>> = lines
        .iter()
        .map(|l| {
            l.iter()
                .map(|p| (Span::styled(p.text.as_str(), p.style), p.link))
                .collect()
        })
        .collect();
    let mut rows: Vec<Vec<Cell>> = Vec::new();
    for line in &spans {
        let cells: Vec<Cell> = line
            .iter()
            .flat_map(|(span, link)| {
                span.styled_graphemes(Style::default()).map(|g| Cell {
                    symbol: g.symbol,
                    width: Span::raw(g.symbol).width(),
                    style: g.style,
                    link: *link,
                })
            })
            .collect();
        let mut row: Vec<Cell> = Vec::new();
        let mut used = 0;
        let mut first = true;
        let mut cells = cells.into_iter().peekable();
        while let Some(c) = cells.next() {
            let space = c.symbol == " ";
            let mut token = vec![c];
            while let Some(next) = cells.next_if(|n| (n.symbol == " ") == space) {
                token.push(next);
            }
            let wide: usize = token.iter().map(|c| c.width).sum();
            if space {
                // Spaces that start a wrapped row, or don't fit, go.
                if row.is_empty() && !first {
                    continue;
                }
                for c in token {
                    if used + c.width <= width {
                        used += c.width;
                        row.push(c);
                    }
                }
                continue;
            }
            if used + wide > width && !row.is_empty() && wide <= width {
                while row.last().is_some_and(|c| c.symbol == " ") {
                    row.pop();
                }
                rows.push(std::mem::take(&mut row));
                used = 0;
                first = false;
            }
            for c in token {
                if used + c.width > width && !row.is_empty() {
                    rows.push(std::mem::take(&mut row));
                    used = 0;
                    first = false;
                }
                used += c.width;
                row.push(c);
            }
        }
        rows.push(row);
    }
    let mut out = Wrapped {
        lines: Vec::with_capacity(rows.len()),
        hits: Vec::new(),
    };
    for (r, row) in rows.into_iter().enumerate() {
        let mut spans: Vec<Span<'static>> = Vec::new();
        let mut last: Option<(Style, Option<usize>)> = None;
        let mut x = 0u16;
        for c in row {
            if last == Some((c.style, c.link)) {
                if let Some(s) = spans.last_mut() {
                    s.content.to_mut().push_str(c.symbol);
                }
            } else {
                spans.push(Span::styled(c.symbol.to_owned(), c.style));
            }
            if let Some(link) = c.link {
                match out.hits.last_mut() {
                    Some(h) if h.link == link && h.row == r && h.x + h.width == x => {
                        h.width += c.width as u16;
                    }
                    _ => out.hits.push(Hit {
                        link,
                        row: r,
                        x,
                        width: c.width as u16,
                    }),
                }
            }
            last = Some((c.style, c.link));
            x += c.width as u16;
        }
        out.lines.push(Line::from(spans));
    }
    out
}

/// How a link looks: blue and underlined, or for a link to a ticket, in the
/// colour of its status.
fn link_style(app: &App, target: &Target) -> Style {
    let blue = Style::new().fg(Color::Blue).underlined();
    match target {
        Target::Note(name) => match app.ticket_named(name) {
            Some(i) => {
                let status = status_style(app, app.tickets[i].status.as_deref());
                blue.patch(status).underlined()
            }
            None => blue,
        },
        Target::Url(_) => blue,
    }
}

impl App {
    /// The selected ticket's text before wrapping, a line of pieces for
    /// each line, and the links in it, in order.
    fn ticket_text(&self) -> (Vec<Vec<Piece>>, Vec<Target>) {
        let mut links = Vec::new();
        let Some(t) = self.selected() else {
            return (Vec::new(), links);
        };
        let gray = Style::new().dark_gray();
        let mut lines = vec![
            vec![Piece::new(t.title.clone(), Style::new().bold())],
            vec![
                Piece::new(self.shorts.bare(&t.id).to_owned(), Style::new()),
                Piece::new(" · ", gray),
                Piece::new(
                    t.status.clone().unwrap_or("no status".into()),
                    status_style(self, t.status.as_deref()),
                ),
                Piece::new(" · ", gray),
                Piece::new(
                    t.priority
                        .as_deref()
                        .filter(|_| !self.folder.config.priorities.is_empty())
                        .map(|p| format!("{p} · "))
                        .unwrap_or_default(),
                    Style::new(),
                ),
                Piece::new(t.kind.clone().unwrap_or("no kind".into()), Style::new()),
                Piece::new(
                    t.created
                        .as_deref()
                        .map(|c| format!(" · {}", c.get(..10).unwrap_or(c)))
                        .unwrap_or_default(),
                    gray,
                ),
                Piece::new(who(self, t), Style::new().cyan()),
            ],
        ];
        // Its family and what it waits on, each ticket a link, with its
        // status.
        let parts: Vec<String> = self
            .tickets
            .iter()
            .filter(|c| {
                c.parent
                    .as_ref()
                    .is_some_and(|p| p.eq_ignore_ascii_case(&t.id))
            })
            .map(|c| c.id.clone())
            .collect();
        for (label, ids) in [
            ("Part of ", t.parent.iter().cloned().collect::<Vec<_>>()),
            ("Parts ", parts),
            ("Blocked by ", t.blocked_by.clone()),
        ] {
            if ids.is_empty() {
                continue;
            }
            let mut pieces = vec![Piece::new(label, gray)];
            for (n, id) in ids.iter().enumerate() {
                if n > 0 {
                    pieces.push(Piece::new(", ", gray));
                }
                pieces.extend(self.ticket_link(id, &mut links));
            }
            lines.push(pieces);
        }
        lines.push(Vec::new());
        lines.extend(body_lines(&self.detail, &mut links, &|t| {
            link_style(self, t)
        }));
        (lines, links)
    }
}

impl App {
    /// A link to the ticket named `id`, for the lines above a ticket's
    /// text: its bare name in its status's colour, with the letters to
    /// type in bold, then its status, or "missing" if it isn't here.
    fn ticket_link(&self, id: &str, links: &mut Vec<Target>) -> Vec<Piece> {
        let status = self
            .tickets
            .iter()
            .find(|o| o.id.eq_ignore_ascii_case(id))
            .map(|o| o.status.clone());
        let target = Target::Note(id.to_owned());
        let style = link_style(self, &target);
        let link = Some(links.len());
        links.push(target);
        let mut pieces = match self.shorts.split(id) {
            (_, "", _) => vec![Piece {
                text: self.shorts.bare(id).to_owned(),
                style,
                link,
            }],
            (_, short, rest) => vec![
                Piece {
                    text: short.to_owned(),
                    style: style.bold(),
                    link,
                },
                Piece {
                    text: rest.to_owned(),
                    style,
                    link,
                },
            ],
        };
        pieces.push(match status {
            Some(s) => Piece::new(
                format!(" {}", s.as_deref().unwrap_or("-")),
                status_style(self, s.as_deref()),
            ),
            None => Piece::new(" missing", Style::new().red()),
        });
        pieces
    }
}

/// A note's body as lines of pieces: headings bold, code dim, links
/// coloured by `look` and added to `links`.
fn body_lines(
    text: &str,
    links: &mut Vec<Target>,
    look: &dyn Fn(&Target) -> Style,
) -> Vec<Vec<Piece>> {
    let body = crate::note::body(text);
    let mut out = Vec::new();
    let mut code = false;
    for line in body.trim_start_matches(['\r', '\n']).lines() {
        if line.starts_with("```") {
            code = !code;
            out.push(vec![Piece::new(line, Style::new().dark_gray())]);
            continue;
        }
        if code {
            out.push(vec![Piece::new(line, Style::new().fg(Color::Cyan))]);
        } else if line.starts_with('#') {
            out.push(vec![Piece::new(
                line.trim_start_matches('#').trim(),
                Style::new().bold().underlined(),
            )]);
        } else {
            out.push(inline(line, links, look));
        }
    }
    out
}

/// What starts at a place in a line of prose.
enum Found {
    /// A `code span`, shown without its backticks.
    Code(String),
    /// A link, shown as its text.
    Link(String, Target),
}

/// The pieces of a line of prose: plain text, `code`, and links, each
/// link added to `links` and styled by `look`. Links are `[[wiki links]]`,
/// `[markdown](https://…)` links, `<https://…>` autolinks and bare http(s)
/// addresses; inside a code span nothing is a link.
fn inline(line: &str, links: &mut Vec<Target>, look: &dyn Fn(&Target) -> Style) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut plain = 0;
    let mut at = 0;
    while let Some(c) = line[at..].chars().next() {
        let rest = &line[at..];
        let found = code_span(rest)
            .or_else(|| wiki_link(rest))
            .or_else(|| markdown_link(rest))
            .or_else(|| autolink(rest))
            .or_else(|| bare_url(line, at));
        let Some((len, found)) = found else {
            at += c.len_utf8();
            continue;
        };
        if plain < at {
            out.push(Piece::new(&line[plain..at], Style::new()));
        }
        out.push(match found {
            Found::Code(text) => Piece::new(text, Style::new().fg(Color::Cyan)),
            Found::Link(text, target) => {
                let piece = Piece {
                    text,
                    style: look(&target),
                    link: Some(links.len()),
                };
                links.push(target);
                piece
            }
        });
        at += len;
        plain = at;
    }
    if plain < line.len() {
        out.push(Piece::new(&line[plain..], Style::new()));
    }
    out
}

/// A `code span` at the start of `rest`, and how long it is.
fn code_span(rest: &str) -> Option<(usize, Found)> {
    let inner = rest.strip_prefix('`')?;
    let end = inner.find('`')?;
    Some((end + 2, Found::Code(inner[..end].to_owned())))
}

/// A `[[target#heading|alias]]` at the start of `rest`, shown as its alias,
/// or else as written.
fn wiki_link(rest: &str) -> Option<(usize, Found)> {
    let inner = rest.strip_prefix("[[")?;
    let end = inner.find("]]")?;
    let inner = &inner[..end];
    let target = inner.split(['|', '#']).next().unwrap_or("").trim();
    if target.is_empty() {
        return None;
    }
    let shown = inner.split('|').next_back().unwrap_or(inner);
    Some((
        end + 4,
        Found::Link(shown.to_owned(), Target::Note(target.to_owned())),
    ))
}

/// Whether a markdown link's destination is somewhere outside the vault.
fn is_url(dest: &str) -> bool {
    dest.contains("://") || dest.starts_with("mailto:")
}

/// A `[text](https://…)` at the start of `rest`, shown as its text.
fn markdown_link(rest: &str) -> Option<(usize, Found)> {
    let inner = rest.strip_prefix('[')?;
    let close = inner.find(']')?;
    let text = &inner[..close];
    if text.contains('[') {
        return None;
    }
    let after = inner[close + 1..].strip_prefix('(')?;
    let end = after.find(')')?;
    let url = after[..end].trim();
    if !is_url(url) || url.contains(char::is_whitespace) {
        return None;
    }
    let shown = if text.trim().is_empty() { url } else { text };
    Some((
        close + end + 4,
        Found::Link(shown.to_owned(), Target::Url(url.to_owned())),
    ))
}

/// Whether `text` starts with a web address's scheme.
fn starts_web(text: &str) -> bool {
    text.starts_with("https://") || text.starts_with("http://")
}

/// A `<https://…>` at the start of `rest`, shown without its brackets.
fn autolink(rest: &str) -> Option<(usize, Found)> {
    let inner = rest.strip_prefix('<')?;
    let end = inner.find('>')?;
    let url = &inner[..end];
    if !starts_web(url) || url.contains(char::is_whitespace) {
        return None;
    }
    Some((
        end + 2,
        Found::Link(url.to_owned(), Target::Url(url.to_owned())),
    ))
}

/// A bare http(s) address starting at `at` in `line`, not inside a word,
/// without the punctuation after it, such as a full stop or the bracket
/// round it.
fn bare_url(line: &str, at: usize) -> Option<(usize, Found)> {
    let rest = &line[at..];
    if !starts_web(rest)
        || line[..at]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric)
    {
        return None;
    }
    let end = rest
        .find(|c: char| c.is_whitespace() || c == '<' || c == '>')
        .unwrap_or(rest.len());
    let mut url = &rest[..end];
    while let Some(last) = url.chars().next_back() {
        let unbalanced = |open: char| url.matches(open).count() < url.matches(last).count();
        let cut = match last {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"' | '*' | '_' => true,
            ')' => unbalanced('('),
            ']' => unbalanced('['),
            _ => false,
        };
        if !cut {
            break;
        }
        url = &url[..url.len() - last.len_utf8()];
    }
    if url.ends_with("://") {
        return None;
    }
    Some((
        url.len(),
        Found::Link(url.to_owned(), Target::Url(url.to_owned())),
    ))
}

/// The Obsidian vault `dir` is in: the nearest folder above it, or it,
/// holding `.obsidian`.
fn vault_of(dir: &Path) -> Option<PathBuf> {
    let dir = std::path::absolute(dir).ok()?;
    dir.ancestors()
        .find(|a| a.join(".obsidian").is_dir())
        .map(Path::to_owned)
}

/// The file a wiki link's `target` names in `vault`, as Obsidian finds
/// one: by its name, or the end of its path, in any case, with `.md` left
/// off for a note. Of several, the one nearest the vault's top, then the
/// first by path. Hidden folders, such as `.obsidian` and `.trash`, are
/// skipped.
fn find_in_vault(vault: &Path, target: &str) -> Option<PathBuf> {
    let want = target.trim().trim_start_matches('/').to_lowercase();
    let mut best: Option<(usize, PathBuf)> = None;
    let mut dirs = vec![vault.to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let path = entry.path();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                dirs.push(path);
                continue;
            }
            let Ok(rel) = path.strip_prefix(vault) else {
                continue;
            };
            let rel = rel.to_string_lossy().to_lowercase();
            let key = rel.strip_suffix(".md").unwrap_or(&rel);
            if key == want || key.ends_with(&format!("/{want}")) {
                let depth = rel.matches('/').count();
                if best.as_ref().is_none_or(|(d, p)| (depth, &path) < (*d, p)) {
                    best = Some((depth, path));
                }
            }
        }
    }
    best.map(|(_, p)| p)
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

/// A key in the bar and how readily it's dropped when the bar is short of
/// room: 0 never, then the higher the sooner.
type BarKey = (&'static str, u8);

const LIST_KEYS: &[BarKey] = &[
    ("j/k move", 1),
    ("/ search", 1),
    ("f status", 3),
    ("t kind", 4),
    ("a assignee", 4),
    ("s status", 2),
    ("u undo", 3),
    ("n new", 3),
    ("b board", 2),
    ("w who", 2),
    ("e edit", 2),
    ("o Obsidian", 5),
    ("Tab links", 4),
    ("? help", 0),
    ("q quit", 3),
];

/// The list's keys, with `w` going back to it.
const WHO_KEYS: &[BarKey] = &[
    ("j/k move", 1),
    ("/ search", 1),
    ("f status", 3),
    ("t kind", 4),
    ("a assignee", 4),
    ("s status", 2),
    ("u undo", 3),
    ("n new", 3),
    ("b board", 2),
    ("w list", 2),
    ("e edit", 2),
    ("o Obsidian", 5),
    ("Tab links", 4),
    ("? help", 0),
    ("q quit", 3),
];

const COLUMN_KEYS: &[BarKey] = &[
    ("/ search", 1),
    ("t kind", 4),
    ("a assignee", 4),
    ("u undo", 3),
    ("n new", 3),
    ("b board", 2),
    ("w who", 2),
    ("? help", 0),
    ("q quit", 3),
];

const WATCH_KEYS: &[BarKey] = &[
    ("b board", 2),
    ("w who", 2),
    ("/ search", 1),
    ("? help", 0),
    ("q quit", 3),
];

const SEARCH_KEYS: &[BarKey] = &[("type to search", 0), ("Enter keep", 1), ("Esc clear", 1)];

/// The bar as at most `most` lines `width` wide: `lead` (a message or the
/// latest change) wrapped at its spaces, then the keys after it, each pair
/// apart by ` · `. While that takes too many lines, the keys most readily
/// dropped go first, the later of equals first; if it still doesn't fit,
/// the last line ends in ….
fn bar_lines(lead: &str, keys: &[BarKey], width: usize, most: usize) -> Vec<String> {
    let mut kept: Vec<BarKey> = keys.to_vec();
    loop {
        let lines = pack(lead, &kept, width);
        let drop = kept
            .iter()
            .enumerate()
            .filter(|(_, k)| k.1 > 0)
            .max_by_key(|&(i, k)| (k.1, i))
            .map(|(i, _)| i);
        match drop {
            Some(i) if lines.len() > most => {
                kept.remove(i);
            }
            _ if lines.len() > most => {
                let mut out = lines[..most.saturating_sub(1)].to_vec();
                out.push(ellipsis(&lines[most.saturating_sub(1)..].join(" "), width));
                return out;
            }
            _ => return lines,
        }
    }
}

/// `lead`'s words and the keys, filled into lines `width` wide. A word or
/// key wider than a line is cut.
fn pack(lead: &str, keys: &[BarKey], width: usize) -> Vec<String> {
    let words = lead.split(' ').filter(|w| !w.is_empty()).map(|w| (" ", w));
    let keys = keys.iter().enumerate().map(|(i, k)| {
        let sep = if i == 0 && lead.trim().is_empty() {
            " "
        } else {
            " · "
        };
        (sep, k.0)
    });
    let mut lines: Vec<String> = Vec::new();
    for (sep, item) in words.chain(keys) {
        let item = ellipsis(item, width);
        match lines.last_mut() {
            Some(line)
                if line.chars().count() + sep.chars().count() + item.chars().count() <= width =>
            {
                line.push_str(sep);
                line.push_str(&item);
            }
            _ => lines.push(item),
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// What the bar says, in at most `most` lines `width` wide, and its style.
fn bar(app: &App, width: usize, most: usize) -> (Vec<String>, Style) {
    let (lead, keys, style): (String, &[BarKey], Style) = match (&app.message, &app.mode) {
        (Some(m), _) => (m.clone(), &[], Style::new().yellow()),
        (None, Mode::Normal) if !app.unreadable.is_empty() => (
            unreadable_line(app).unwrap_or_default(),
            &[],
            Style::new().red(),
        ),
        (None, Mode::Search) => (String::new(), SEARCH_KEYS, Style::new().dark_gray()),
        (None, _) if app.access == Access::ReadOnly => {
            let mut parts = vec!["watching".to_owned()];
            parts.extend(latest_change(app));
            (parts.join(" · "), WATCH_KEYS, Style::new().dark_gray())
        }
        (None, _) => {
            // A change from the last few minutes comes before the keys.
            let fresh = latest_change(app).filter(|_| {
                app.events.last().is_some_and(|e| {
                    recent::Fade::of((app.clock)().duration_since(e.at)) != Fade::Gone
                })
            });
            let keys = match app.arrange {
                Arrange::List => LIST_KEYS,
                Arrange::Who => WHO_KEYS,
                Arrange::Board => COLUMN_KEYS,
            };
            (fresh.unwrap_or_default(), keys, Style::new().dark_gray())
        }
    };
    // In the list, a marked link and somewhere to go back to come first.
    let mut keys = keys.to_vec();
    if app.message.is_none() && app.mode == Mode::Normal && app.arrange != Arrange::Board {
        if !app.back.is_empty() {
            keys.insert(0, ("⌫ back", 1));
        }
        if app.focus.is_some() {
            keys.insert(0, ("Enter follow", 1));
        }
    }
    (bar_lines(&lead, &keys, width, most), style)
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

/// The keys the help lists, and what each does.
const HELP: &[(&str, &str)] = &[
    ("j k ↓ ↑", "move"),
    ("g G", "first, last"),
    ("J K PgDn PgUp ^d ^u", "scroll the ticket"),
    ("wheel", "scroll the list or ticket under it"),
    ("click", "select the ticket in a row of the list"),
    ("/", "search names, titles and text"),
    ("f", "filter by status: open, all, then each"),
    ("t", "filter by kind"),
    ("a", "filter by assignee"),
    ("z", "fold or unfold a parent's children"),
    ("s", "pick a status (1–9 or Enter)"),
    ("] [", "next or previous status"),
    ("p", "pick a priority (1–9 or Enter)"),
    ("u", "undo the last status change (filters stay)"),
    ("n", "new ticket (filters stay)"),
    ("e Enter", "edit in $EDITOR"),
    ("o", "open in Obsidian"),
    ("Tab ⇧Tab", "mark the next or previous link"),
    ("Enter click", "follow the marked or clicked link"),
    (
        "⌫ -",
        "back to where the link was followed from, filters and all",
    ),
    ("r", "reload (changes show by themselves)"),
    ("b", "board: a column per status (b again: list)"),
    (
        "w",
        "who: the list by assignee, with each queue in order (w: list)",
    ),
    ("q Esc", "quit"),
];

/// The widest the help gets.
const HELP_WIDTH: u16 = 64;

/// What each key does gets at least this many columns beside the keys, or
/// the keys go on lines of their own.
const HELP_TEXT_MIN: usize = 24;

/// The help's lines, `width` wide: each key right-aligned in a column
/// before what it does, which wraps under itself. Too narrow for that, each
/// key is on a line of its own with what it does below it, indented.
fn help_lines(width: usize) -> Vec<Line<'static>> {
    let keys = HELP.iter().map(|k| k.0.chars().count()).max().unwrap_or(0);
    let mut out = Vec::new();
    if width >= keys + 2 + HELP_TEXT_MIN {
        let room = width - keys - 2;
        for (k, what) in HELP {
            for (n, part) in wrap_words(what, room).into_iter().enumerate() {
                let key = if n == 0 { *k } else { "" };
                out.push(Line::from(vec![
                    Span::raw(format!("{key:>keys$}  ")).bold(),
                    Span::raw(part),
                ]));
            }
        }
    } else {
        for (k, what) in HELP {
            out.push(Line::from(Span::raw(ellipsis(k, width)).bold()));
            for part in wrap_words(what, width.saturating_sub(2)) {
                out.push(Line::from(format!("  {part}")));
            }
        }
    }
    out
}

/// `text` filled into lines `width` wide, broken at its spaces. A word
/// wider than a line is broken where it reaches the edge.
fn wrap_words(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out: Vec<String> = Vec::new();
    let mut line = String::new();
    for word in text.split(' ').filter(|w| !w.is_empty()) {
        let fits = line.chars().count() + 1 + word.chars().count() <= width;
        if !line.is_empty() && fits {
            line.push(' ');
            line.push_str(word);
            continue;
        }
        if !line.is_empty() {
            out.push(std::mem::take(&mut line));
        }
        let mut chars: Vec<char> = word.chars().collect();
        while chars.len() > width {
            out.push(chars.drain(..width).collect());
        }
        line = chars.into_iter().collect();
    }
    if !line.is_empty() || out.is_empty() {
        out.push(line);
    }
    out
}

/// Draws the help over the pane, as wide as it fits and scrolled down
/// `scroll` lines, and gives how far it can scroll.
fn draw_help(frame: &mut Frame, scroll: u16) -> u16 {
    let width = HELP_WIDTH.min(frame.area().width);
    let lines = help_lines(usize::from(width.saturating_sub(2)));
    let tall = u16::try_from(lines.len()).unwrap_or(u16::MAX);
    let area = popup(frame.area(), width, tall.saturating_add(2));
    let max = tall.saturating_sub(area.height.saturating_sub(2));
    let mut block = Block::bordered().title(" Keys ");
    if max > 0 {
        block = block.title_bottom(" j/k scroll ");
    }
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(lines)
            .scroll((scroll.min(max), 0))
            .block(block),
        area,
    );
    max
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
    // ratatui's panic hook gives back the screen but not the mouse, so
    // without this a panic leaves the shell receiving mouse escapes.
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        stop();
        previous(info);
    }));
    // However `run` ends, by `?`, a return or a panic, the terminal is given
    // back.
    let _give_back = OnDrop(stop);
    let mut terminal = start();
    loop {
        terminal.draw(|f| draw(f, &mut app))?;
        if !event::poll(Duration::from_millis(500))? {
            app.tick();
            continue;
        }
        let action = match event::read()? {
            Event::Key(key) => app.key(key, &mut crate::id::draw),
            Event::Mouse(m) => app.mouse(m),
            _ => continue,
        };
        match action {
            Action::None => {}
            Action::Quit => return Ok(()),
            Action::Edit(path) => {
                stop();
                let status = edit(&path);
                terminal = start();
                terminal.clear()?;
                if let Err(e) = status.and_then(|()| app.reload()) {
                    app.message = Some(format!("{e:#}"));
                }
            }
            Action::Open(url) => {
                if let Err(e) = open_url(&url) {
                    app.message = Some(format!("{e:#}"));
                }
            }
        }
    }
}

/// Runs a function when dropped, on any way out of a scope.
struct OnDrop<F: FnMut()>(F);

impl<F: FnMut()> Drop for OnDrop<F> {
    fn drop(&mut self) {
        (self.0)();
    }
}

/// Takes over the terminal, with the mouse reported so the wheel scrolls
/// the pane under it.
fn start() -> ratatui::DefaultTerminal {
    let terminal = ratatui::init();
    // Without the mouse the viewer still works, with the wheel as the
    // terminal sends it.
    let _ = ratatui::crossterm::execute!(
        std::io::stdout(),
        ratatui::crossterm::event::EnableMouseCapture
    );
    terminal
}

/// Gives the terminal back as it was. Safe to call more than once.
fn stop() {
    release_mouse(&mut std::io::stdout());
    ratatui::restore();
}

/// Tells the terminal to stop reporting the mouse.
fn release_mouse(out: &mut impl std::io::Write) {
    let _ = ratatui::crossterm::execute!(out, ratatui::crossterm::event::DisableMouseCapture);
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

/// Opens `url` with the system's opener, `open` on macOS and `xdg-open`
/// elsewhere, which hands an `obsidian://` link to Obsidian and a web
/// address to the default browser.
fn open_url(url: &str) -> anyhow::Result<()> {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    // Its output would land on the viewer's screen.
    let status = std::process::Command::new(opener)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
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
    fn undo_keeps_the_filters_and_says_when_they_hide_the_ticket() {
        let (_d, mut app) = app();
        // Beta: doing -> done.
        press(&mut app, "j]");
        // Filter to done only: open, all, draft, todo, doing, done.
        press(&mut app, "fffff");
        assert_eq!(app.statuses, Statuses::Only("done".into()));
        assert_eq!(ids(&app), ["DCV-llll", "DCV-mmmm"]);
        press(&mut app, "j");
        assert_eq!(app.selected().unwrap().id, "DCV-mmmm");
        // Undo makes Beta doing again, which the filter hides: the filter
        // stays, the selection stays on Gamma, and the bar says so.
        press(&mut app, "u");
        assert_eq!(app.statuses, Statuses::Only("done".into()));
        assert_eq!(ids(&app), ["DCV-mmmm"]);
        assert_eq!(app.selected().unwrap().id, "DCV-mmmm");
        assert_eq!(
            app.folder.find("llll").unwrap().status.as_deref(),
            Some("doing")
        );
        assert!(screen(&mut app).contains("llll is doing again, hidden by the current filter"));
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
                crate::folder::Offers::Respect,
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
    fn n_edits_the_new_ticket_even_when_filtered_by_assignee() {
        // Regression: the assignee filter hid the new ticket, so the editor
        // opened whichever ticket was first instead.
        let (_d, mut app) = with_claim();
        press(&mut app, "a");
        assert_eq!(ids(&app), ["DCV-nnnn"]);
        let action = press(&mut app, "nDelta\n\n");
        let t = app.folder.find("zzzz").unwrap();
        assert_eq!(action, Action::Edit(t.path));
        // The filter stays, and so does the selection.
        assert_eq!(app.assignee.as_deref(), Some("agent-a"));
        assert_eq!(app.selected().unwrap().id, "DCV-nnnn");
        assert!(screen(&mut app).contains("made zzzz, hidden by the current filter"));
    }

    #[test]
    fn n_keeps_the_status_filter_after_the_editor_closes() {
        // Regression (TM-qsuk): making a ticket put the filters back to
        // their defaults.
        let (_d, mut todo) = app();
        // Filter to todo only: open, all, draft, todo.
        press(&mut todo, "fff");
        assert_eq!(todo.statuses, Statuses::Only("todo".into()));
        let action = press(&mut todo, "nDelta\n\n");
        let t = todo.folder.find("zzzz").unwrap();
        assert_eq!(action, Action::Edit(t.path));
        // The viewer reloads when the editor closes.
        todo.reload().unwrap();
        assert_eq!(todo.statuses, Statuses::Only("todo".into()));
        // A new ticket is todo, so the filter shows it, selected.
        assert_eq!(ids(&todo), ["DCV-kkkk", "DCV-zzzz"]);
        assert_eq!(todo.selected().unwrap().id, "DCV-zzzz");
        // Filtered to done, the new ticket is hidden and the bar says so.
        let (_e, mut done) = app();
        press(&mut done, "fffff");
        assert_eq!(done.statuses, Statuses::Only("done".into()));
        press(&mut done, "nDelta\n\n");
        done.reload().unwrap();
        assert_eq!(done.statuses, Statuses::Only("done".into()));
        assert_eq!(ids(&done), ["DCV-mmmm"]);
        assert!(screen(&mut done).contains("made zzzz, hidden by the current filter"));
    }

    #[test]
    fn undo_keeps_the_assignee_filter() {
        let (_d, mut app) = with_claim();
        // Alpha: todo -> doing, then show only agent-a's tickets.
        press(&mut app, "]a");
        assert_eq!(ids(&app), ["DCV-nnnn"]);
        press(&mut app, "u");
        assert_eq!(app.assignee.as_deref(), Some("agent-a"));
        assert_eq!(app.selected().unwrap().id, "DCV-nnnn");
        assert_eq!(
            app.folder.find("kkkk").unwrap().status.as_deref(),
            Some("todo")
        );
    }

    #[test]
    fn keys_that_act_on_the_selected_ticket_are_off_on_the_board() {
        // Regression: the board draws no selection, but s, ], e and the
        // rest acted on the list's hidden selection.
        let (_d, mut app) = app();
        for view in ["b"] {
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
    fn a_search_that_matches_a_child_keeps_its_parents_for_context() {
        let (_d, mut app) = family();
        press(&mut app, "/epsilon\n");
        assert_eq!(ids(&app), ["DCV-kkkk", "DCV-nnnn", "DCV-oooo"]);
        assert_eq!(app.rows, [Row::Context, Row::Context, Row::Matched]);
        // The selection lands on the match, not on its context.
        assert_eq!(app.selected().unwrap().id, "DCV-oooo");
        let s = screen(&mut app);
        assert!(s.contains("oooo doing     Epsilon"), "{s}");
        assert!(s.contains("/epsilon · 1 of 5"), "{s}");
        // While searching, ↑ moves onto context and a narrower search
        // moves off it, to a match.
        press(&mut app, "/eps");
        hit_key(&mut app, KeyCode::Up);
        assert_eq!(app.selected().unwrap().id, "DCV-nnnn");
        press(&mut app, "i");
        assert_eq!(app.selected().unwrap().id, "DCV-oooo");
    }

    /// `family`, with Delta done, seen through a `doing` filter: only
    /// Epsilon, under Delta, and Beta match.
    fn doing_family() -> (tempfile::TempDir, App) {
        let (d, mut app) = family();
        app.folder
            .set("nnnn", &[("status".into(), "done".into())])
            .unwrap();
        app.reload().unwrap();
        // Open, all, draft, todo, doing.
        press(&mut app, "ffff");
        assert_eq!(app.statuses, Statuses::Only("doing".into()));
        (d, app)
    }

    #[test]
    fn a_filter_that_matches_a_child_shows_its_parents_dimmed_above_it() {
        let (_d, mut app) = doing_family();
        assert_eq!(ids(&app), ["DCV-kkkk", "DCV-nnnn", "DCV-oooo", "DCV-llll"]);
        assert_eq!(
            app.rows,
            [Row::Context, Row::Context, Row::Matched, Row::Matched]
        );
        let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let s = screen(&mut app);
        // Every ancestor up to the root is there, indented as a tree, and
        // the total counts only the matched.
        assert!(s.contains("doing · 2 of 5"), "{s}");
        assert!(s.contains("kkkk todo  ▾ Alpha"), "{s}");
        assert!(s.contains("nnnn done    ▾ Delta"), "{s}");
        assert!(s.contains("oooo doing     Epsilon"), "{s}");
        // The context rows are grey throughout, their status too; the
        // matched ones aren't.
        let (_, delta) = spot(&s, "nnnn done");
        let (x, _) = spot(&s, "done    ▾ Delta");
        for col in [0, x, x + 10] {
            assert_eq!(buffer[(col, delta)].fg, Color::DarkGray, "{col}");
        }
        let (x, epsilon) = spot(&s, "doing     Epsilon");
        assert_ne!(buffer[(x, epsilon)].fg, Color::DarkGray);
        assert_ne!(buffer[(x + 10, epsilon)].fg, Color::DarkGray);
    }

    #[test]
    fn a_context_row_can_be_selected_and_opened_like_any_other() {
        let (_d, mut app) = doing_family();
        assert_eq!(app.selected().unwrap().id, "DCV-oooo");
        press(&mut app, "k");
        let delta = app.selected().unwrap().clone();
        assert_eq!(delta.id, "DCV-nnnn");
        assert!(screen(&mut app).contains("Part of kkkk todo"));
        assert_eq!(press(&mut app, "\n"), Action::Edit(delta.path));
        // A reload keeps it selected, and the filter stays.
        app.reload().unwrap();
        assert_eq!(app.selected().unwrap().id, "DCV-nnnn");
        assert_eq!(app.statuses, Statuses::Only("doing".into()));
    }

    #[test]
    fn the_ticket_names_its_parent_and_parts_and_they_can_be_followed() {
        let (_d, mut app) = family();
        press(&mut app, "j");
        assert_eq!(app.selected().unwrap().id, "DCV-nnnn");
        let s = screen_at(&mut app, 100, 30);
        assert!(s.contains("Part of kkkk todo"), "{s}");
        assert!(s.contains("Parts oooo doing"), "{s}");
        // Alpha has a part and no parent; Epsilon a parent and no parts.
        let (x, y) = spot(&s, "Part of kkkk");
        click(&mut app, (x + 8, y));
        assert_eq!(app.selected().unwrap().id, "DCV-kkkk");
        let s = screen_at(&mut app, 100, 30);
        assert!(s.contains("Parts nnnn todo"), "{s}");
        assert!(!s.contains("Part of"), "{s}");
        hit_key(&mut app, KeyCode::Backspace);
        let s = screen_at(&mut app, 100, 30);
        let (x, y) = spot(&s, "Parts oooo");
        click(&mut app, (x + 7, y));
        assert_eq!(app.selected().unwrap().id, "DCV-oooo");
        let s = screen_at(&mut app, 100, 30);
        assert!(s.contains("Part of nnnn todo"), "{s}");
        assert!(!s.contains("Parts"), "{s}");
        // Tab marks them like any link, in the order shown.
        press(&mut app, "k");
        hit_key(&mut app, KeyCode::Tab);
        hit_key(&mut app, KeyCode::Tab);
        hit_key(&mut app, KeyCode::Enter);
        assert_eq!(app.selected().unwrap().id, "DCV-oooo");
    }

    #[test]
    fn following_the_parent_to_a_context_row_keeps_the_filter() {
        let (_d, mut app) = doing_family();
        let s = screen_at(&mut app, 100, 30);
        assert!(s.contains("Part of nnnn done"), "{s}");
        let (x, y) = spot(&s, "Part of nnnn");
        click(&mut app, (x + 8, y));
        assert_eq!(app.selected().unwrap().id, "DCV-nnnn");
        assert_eq!(app.statuses, Statuses::Only("doing".into()));
        assert_eq!(ids(&app).len(), 4);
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
    fn the_selected_row_is_one_even_bar() {
        let (_d, mut app) = app();
        let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let buffer = terminal.backend().buffer();
        // The second row is the selected DCV-kkkk. Its letters to type are
        // magenta on any other row; reversed, that was a magenta block.
        let row: String = (0..5).map(|x| buffer[(x, 1)].symbol()).collect();
        assert_eq!(row, "kkkk ");
        for x in 0..20 {
            let cell = &buffer[(x, 1)];
            assert_eq!((cell.fg, cell.bg), (Color::Reset, Color::Reset), "x {x}");
            assert!(cell.modifier.contains(ratatui::style::Modifier::REVERSED));
        }
        assert!(
            buffer[(0, 1)]
                .modifier
                .contains(ratatui::style::Modifier::BOLD)
        );
    }

    #[test]
    fn links_and_code_are_found_in_the_body() {
        let mut links = Vec::new();
        let pieces = inline(
            "See [[DCV-1 Thing#Notes|thing]], `[[not a link]]`, [docs](https://a.b/c), \
             <https://a.b/auto> and https://a.b/x_(y). Not [this](Other note.md) or xhttps://a.b.",
            &mut links,
            &|_| Style::new().blue(),
        );
        let text: Vec<(&str, Option<usize>)> =
            pieces.iter().map(|p| (p.text.as_str(), p.link)).collect();
        assert_eq!(
            text,
            [
                ("See ", None),
                ("thing", Some(0)),
                (", ", None),
                ("[[not a link]]", None),
                (", ", None),
                ("docs", Some(1)),
                (", ", None),
                ("https://a.b/auto", Some(2)),
                (" and ", None),
                ("https://a.b/x_(y)", Some(3)),
                (". Not [this](Other note.md) or xhttps://a.b.", None),
            ]
        );
        assert_eq!(
            links,
            [
                Target::Note("DCV-1 Thing".into()),
                Target::Url("https://a.b/c".into()),
                Target::Url("https://a.b/auto".into()),
                Target::Url("https://a.b/x_(y)".into()),
            ]
        );
        // A bare address in brackets leaves the bracket and full stop out.
        let mut links = Vec::new();
        inline("(see https://a.b/c.)", &mut links, &|_| Style::new());
        assert_eq!(links, [Target::Url("https://a.b/c".into())]);
    }

    fn pieces(parts: &[(&str, Option<usize>)]) -> Vec<Piece> {
        parts
            .iter()
            .map(|&(text, link)| Piece {
                text: text.into(),
                style: Style::new(),
                link,
            })
            .collect()
    }

    #[test]
    fn the_wrap_records_each_cell_of_a_link_split_across_lines() {
        let lines = vec![
            pieces(&[
                ("See ", None),
                ("the other ticket", Some(0)),
                (" now.", None),
            ]),
            vec![],
            pieces(&[("  Indented ", None), ("x", Some(1))]),
            pieces(&[("abcdefghijklmnopqrstuvwxyz", Some(2))]),
        ];
        let w = wrap(&lines, 12);
        let text: Vec<String> = w.lines.iter().map(|l| l.to_string()).collect();
        assert_eq!(
            text,
            [
                "See the",
                "other ticket",
                "now.",
                "",
                "  Indented x",
                "abcdefghijkl",
                "mnopqrstuvwx",
                "yz",
            ]
        );
        let hit = |link, row, x, width| Hit {
            link,
            row,
            x,
            width,
        };
        assert_eq!(
            w.hits,
            [
                hit(0, 0, 4, 3),
                hit(0, 1, 0, 12),
                hit(1, 4, 11, 1),
                hit(2, 5, 0, 12),
                hit(2, 6, 0, 12),
                hit(2, 7, 0, 2),
            ]
        );
    }

    /// Tickets in a folder in an Obsidian vault, Alpha linking to the
    /// others, to a note elsewhere in the vault and to the web.
    fn linked() -> (tempfile::TempDir, App) {
        let vault = tempfile::tempdir().unwrap();
        fs::create_dir_all(vault.path().join(".obsidian")).unwrap();
        fs::create_dir_all(vault.path().join("Projects")).unwrap();
        fs::write(vault.path().join("Projects/dcv.md"), "The project.\n").unwrap();
        let dir = vault.path().join("Tickets");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(crate::config::FILE),
            toml::to_string(&Config::starter("DCV")).unwrap(),
        )
        .unwrap();
        let note = |name: &str, status: &str, body: &str| {
            let id = name.split(' ').next().unwrap();
            fs::write(
                dir.join(format!("{name}.md")),
                format!("---\nid: {id}\nstatus: {status}\nkind: bug\ncreated: 2026-12-01T00:00:00Z\n---\n{body}"),
            )
            .unwrap();
        };
        note(
            "DCV-kkkk Alpha",
            "todo",
            "See [[DCV-llll Beta]] and [[DCV-mmmm Gamma|the done one]].\n\n\
             The [[dcv]] project, [[Nowhere]], and [docs](https://example.com/docs).\n",
        );
        note("DCV-llll Beta", "doing", "Back to [[dcv-kkkk alpha]].\n");
        note("DCV-mmmm Gamma", "done", "Finished.\n");
        let app = App::new(Folder::open(&dir).unwrap()).unwrap();
        (vault, app)
    }

    /// Where `needle` first shows on the screen, as a column and row.
    fn spot(s: &str, needle: &str) -> (u16, u16) {
        for (y, line) in s.lines().enumerate() {
            if let Some(b) = line.find(needle) {
                return (line[..b].chars().count() as u16, y as u16);
            }
        }
        panic!("{needle} isn't on the screen:\n{s}");
    }

    fn click(app: &mut App, (column, row): (u16, u16)) -> Action {
        app.mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row,
            modifiers: KeyModifiers::NONE,
        })
    }

    fn hit_key(app: &mut App, code: KeyCode) -> Action {
        app.key(KeyEvent::new(code, KeyModifiers::NONE), &mut || {
            "zzzz".to_string()
        })
    }

    #[test]
    fn clicking_a_ticket_link_shows_it_and_backspace_goes_back() {
        let (_v, mut app) = linked();
        assert_eq!(app.selected().unwrap().id, "DCV-kkkk");
        let s = screen_at(&mut app, 100, 30);
        assert!(!s.contains("⌫ back"), "{s}");
        let (x, y) = spot(&s, "the done one");
        // A click beside a link does nothing.
        assert_eq!(click(&mut app, (x - 2, y)), Action::None);
        assert_eq!(app.selected().unwrap().id, "DCV-kkkk");
        // Gamma is done, so the open filter hides it: following the link
        // shows every status and selects it.
        assert_eq!(click(&mut app, (x + 4, y)), Action::None);
        assert_eq!(app.selected().unwrap().id, "DCV-mmmm");
        assert_eq!(app.statuses, Statuses::All);
        let s = screen_at(&mut app, 100, 30);
        assert!(s.contains("Finished."), "{s}");
        assert!(s.contains("⌫ back"), "{s}");
        // Backspace goes back to Alpha, and to the open filter it was seen
        // through; - does too, after Beta.
        hit_key(&mut app, KeyCode::Backspace);
        assert_eq!(app.selected().unwrap().id, "DCV-kkkk");
        assert_eq!(app.statuses, Statuses::Open);
        let s = screen_at(&mut app, 100, 30);
        click(&mut app, spot(&s, "DCV-llll Beta"));
        assert_eq!(app.selected().unwrap().id, "DCV-llll");
        // Beta links back to Alpha in another case.
        let s = screen_at(&mut app, 100, 30);
        click(&mut app, spot(&s, "dcv-kkkk alpha"));
        assert_eq!(app.selected().unwrap().id, "DCV-kkkk");
        press(&mut app, "-");
        assert_eq!(app.selected().unwrap().id, "DCV-llll");
        press(&mut app, "-");
        assert_eq!(app.selected().unwrap().id, "DCV-kkkk");
        hit_key(&mut app, KeyCode::Backspace);
        assert!(screen_at(&mut app, 100, 30).contains("nowhere to go back to"));
    }

    #[test]
    fn a_ticket_link_hidden_by_a_search_clears_it() {
        let (_v, mut app) = linked();
        press(&mut app, "/project\n");
        assert_eq!(ids(&app), ["DCV-kkkk"]);
        let s = screen_at(&mut app, 100, 30);
        click(&mut app, spot(&s, "DCV-llll Beta"));
        assert_eq!(app.selected().unwrap().id, "DCV-llll");
        assert_eq!(app.query, "");
        assert_eq!(app.statuses, Statuses::Open);
        // Going back puts the search back too.
        hit_key(&mut app, KeyCode::Backspace);
        assert_eq!(app.query, "project");
        assert_eq!(ids(&app), ["DCV-kkkk"]);
        assert_eq!(app.selected().unwrap().id, "DCV-kkkk");
    }

    #[test]
    fn ticket_links_show_their_status_colour() {
        let (_v, mut app) = linked();
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let s = screen_at(&mut app, 100, 30);
        let buffer = terminal.backend().buffer();
        let at = |needle| {
            let (x, y) = spot(&s, needle);
            &buffer[(x, y)]
        };
        // Done is green, doing yellow, and a note that isn't a ticket blue.
        assert_eq!(at("the done one").fg, Color::Green);
        assert_eq!(at("DCV-llll Beta").fg, Color::Yellow);
        assert_eq!(at("dcv project").fg, Color::Blue);
        assert!(
            at("dcv project")
                .modifier
                .contains(ratatui::style::Modifier::UNDERLINED)
        );
    }

    #[test]
    fn tab_marks_links_and_enter_follows_the_marked_one() {
        let (_v, mut app) = linked();
        // Enter with nothing marked still edits.
        assert!(matches!(press(&mut app, "\n"), Action::Edit(_)));
        hit_key(&mut app, KeyCode::Tab);
        assert_eq!(app.focus, Some(0));
        let s = screen_at(&mut app, 100, 30);
        assert!(s.contains("Enter follow"), "{s}");
        hit_key(&mut app, KeyCode::Tab);
        hit_key(&mut app, KeyCode::BackTab);
        assert_eq!(app.focus, Some(0));
        // Shift-Tab from the first wraps round to the last: the docs.
        hit_key(&mut app, KeyCode::BackTab);
        assert_eq!(app.focus, Some(4));
        assert_eq!(
            press(&mut app, "\n"),
            Action::Open("https://example.com/docs".into())
        );
        // Esc lets go of the mark rather than quitting.
        assert_eq!(press(&mut app, "\x1b"), Action::None);
        assert_eq!(app.focus, None);
        hit_key(&mut app, KeyCode::Tab);
        assert_eq!(press(&mut app, "\n"), Action::None);
        assert_eq!(app.selected().unwrap().id, "DCV-llll");
        // The mark doesn't follow to the new ticket.
        assert_eq!(app.focus, None);
        // A ticket without links says so.
        press(&mut app, "f");
        let gamma = app
            .shown
            .iter()
            .position(|&i| app.tickets[i].id == "DCV-mmmm");
        app.select(gamma);
        hit_key(&mut app, KeyCode::Tab);
        assert_eq!(app.focus, None);
        assert!(screen_at(&mut app, 100, 30).contains("no links in this ticket"));
    }

    #[test]
    fn other_links_open_in_obsidian_or_the_browser() {
        let (vault, mut app) = linked();
        let s = screen_at(&mut app, 100, 30);
        let note = std::path::absolute(vault.path().join("Projects/dcv.md")).unwrap();
        assert_eq!(
            click(&mut app, spot(&s, "dcv project")),
            Action::Open(obsidian_url(&note))
        );
        assert!(obsidian_url(&note).starts_with("obsidian://open?path=/"));
        assert_eq!(
            click(&mut app, spot(&s, "docs")),
            Action::Open("https://example.com/docs".into())
        );
        assert_eq!(app.selected().unwrap().id, "DCV-kkkk");
        // A link to no note in the vault says so and opens nothing.
        assert_eq!(click(&mut app, spot(&s, "Nowhere")), Action::None);
        let s = screen_at(&mut app, 100, 30);
        assert!(s.contains("[[Nowhere]] names no note in the vault"), "{s}");
        // Outside a vault, nothing can be opened.
        let (_d, mut outside) = super::tests::app();
        let s = screen(&mut outside);
        assert_eq!(click(&mut outside, spot(&s, "dcv")), Action::None);
        assert!(screen(&mut outside).contains("isn't in an Obsidian vault"));
    }

    #[test]
    fn vault_links_match_by_name_or_path_end_in_any_case() {
        let vault = tempfile::tempdir().unwrap();
        let v = vault.path();
        for f in [
            "Deep/Down/Plan.md",
            "Plan.md",
            "Other/Plan.md",
            ".trash/Gone.md",
            "a.png",
        ] {
            let path = v.join(f);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        assert_eq!(find_in_vault(v, "plan"), Some(v.join("Plan.md")));
        assert_eq!(
            find_in_vault(v, "Down/Plan"),
            Some(v.join("Deep/Down/Plan.md"))
        );
        assert_eq!(
            find_in_vault(v, "other/plan"),
            Some(v.join("Other/Plan.md"))
        );
        assert_eq!(find_in_vault(v, "a.png"), Some(v.join("a.png")));
        assert_eq!(find_in_vault(v, "Gone"), None);
        assert_eq!(find_in_vault(v, "lan"), None);
    }

    #[test]
    fn tab_scrolls_the_marked_link_into_view() {
        let (_d, mut app) = scrolling();
        let path = app.selected().unwrap().path.clone();
        let text = fs::read_to_string(&path).unwrap();
        fs::write(
            &path,
            format!("{text}See [[DCV-36 Edit a view in the page]].\n"),
        )
        .unwrap();
        app.reload().unwrap();
        screen_at(&mut app, 200, 50);
        assert_eq!(app.scroll, 0);
        hit_key(&mut app, KeyCode::Tab);
        let s = screen_at(&mut app, 200, 50);
        assert!(app.scroll > 0, "{s}");
        let (x, y) = spot(&s, "DCV-36 Edit");
        assert!(
            app.panes
                .text
                .contains(ratatui::layout::Position::new(x, y)),
            "{s}"
        );
        // Clicking it where it's scrolled to follows it.
        click(&mut app, (x, y));
        assert_eq!(app.selected().unwrap().id, "DCV-36");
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

    /// The crowded fixture, with a ticket first whose text is long enough to
    /// scroll in any pane.
    fn scrolling() -> (tempfile::TempDir, App) {
        let (dir, _) = crowded();
        let body: String = (1..=80)
            .map(|n| format!("Line {n} of the text.\n"))
            .collect();
        fs::write(
            dir.path().join("DCV-aaaa Long.md"),
            format!("---\nid: DCV-aaaa\nstatus: draft\nkind: bug\ncreated: 1999-01-01T00:00:00Z\n---\n{body}"),
        )
        .unwrap();
        let app = App::new(Folder::open(dir.path()).unwrap()).unwrap();
        (dir, app)
    }

    fn wheel(app: &mut App, kind: MouseEventKind, column: u16, row: u16) {
        app.mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        });
    }

    /// A point inside `area`, away from its edges.
    fn inside(area: Rect) -> (u16, u16) {
        (area.x + area.width / 2, area.y + area.height / 2)
    }

    /// The app fixture with Alpha (todo) and Beta (doing) as they are,
    /// and more tickets: agent-a holds one and has queued two, agent-b
    /// holds one, and one waits on Alpha.
    fn who_app() -> (tempfile::TempDir, App) {
        let (dir, _) = app();
        let note = |name: &str, front: &str| {
            let id = name.split(' ').next().unwrap();
            fs::write(
                dir.path().join(format!("{name}.md")),
                format!("---\nid: {id}\nkind: bug\n{front}---\nAbout {name}.\n"),
            )
            .unwrap();
        };
        note(
            "DCV-nnnn Held by a",
            "status: doing\nassignee: agent-a\nclaimed: 2026-12-04T00:00:00Z\n",
        );
        note(
            "DCV-oooo Second for a",
            "status: todo\nassignee: agent-a\nqueue: 2\n",
        );
        note(
            "DCV-pppp First for a",
            "status: todo\nassignee: agent-a\nqueue: 1\n",
        );
        note("DCV-qqqq Offered to a", "status: todo\nassignee: agent-a\n");
        note(
            "DCV-rrrr Held by b",
            "status: doing\nassignee: agent-b\nclaimed: 2026-12-04T00:00:00Z\n",
        );
        note(
            "DCV-ssss Waiting",
            "status: todo\nblocked_by:\n  - \"[[DCV-kkkk Alpha]]\"\n",
        );
        note("DCV-tttt Done by a", "status: done\nassignee: agent-a\n");
        let app = App::new(Folder::open(dir.path()).unwrap()).unwrap();
        (dir, app)
    }

    #[test]
    fn w_groups_the_list_by_assignee_with_each_queue_in_order() {
        let (_d, mut app) = who_app();
        // The list's selection carries over; g goes to the top.
        press(&mut app, "wg");
        assert_eq!(app.arrange, Arrange::Who);
        assert_eq!(
            board_ids(&app, &app.by_assignee()),
            [
                // What agent-a holds, then its queue by place, then the
                // offer with no place.
                (
                    "@agent-a · 4".into(),
                    vec![
                        "DCV-nnnn".to_owned(),
                        "DCV-pppp".into(),
                        "DCV-oooo".into(),
                        "DCV-qqqq".into()
                    ]
                ),
                ("@agent-b · 1".into(), vec!["DCV-rrrr".into()]),
                ("ready · 1".into(), vec!["DCV-kkkk".into()]),
                // Beta is doing, the claimed status, so it isn't ready even
                // with no assignee; Waiting waits on Alpha.
                (
                    "not ready · 2".into(),
                    vec!["DCV-ssss".into(), "DCV-llll".into()]
                ),
            ]
        );
        let s = screen_at(&mut app, 120, 30);
        let lines: Vec<&str> = s.lines().collect();
        let at = |text: &str| {
            lines
                .iter()
                .position(|l| l.contains(text))
                .unwrap_or_else(|| panic!("{text}\n{s}"))
        };
        assert!(s.contains(" who · open · 8 of 10"), "{s}");
        // Headings are lines of their own, above their tickets, in order.
        let order = [
            "@agent-a · 4",
            "nnnn doing Held by a",
            "pppp todo  First for a #1",
            "oooo todo  Second for a #2",
            "qqqq todo  Offered to a offered",
            "@agent-b · 1",
            "rrrr doing Held by b",
            "ready · 1",
            "kkkk todo  Alpha",
            "not ready · 2",
        ];
        let rows: Vec<usize> = order.iter().map(|t| at(t)).collect();
        assert!(rows.windows(2).all(|w| w[0] + 1 == w[1]), "{s}");
        // The heading names the assignee, so the rows don't.
        assert!(!lines[rows[1]].contains("@agent-a"), "{s}");
        // The first ticket is selected and shown beside the list.
        assert_eq!(app.selected().unwrap().id, "DCV-nnnn");
        assert!(s.contains("About DCV-nnnn Held by a."), "{s}");
        // Moving steps over headings, from one group into the next.
        press(&mut app, "jjjj");
        assert_eq!(app.selected().unwrap().id, "DCV-rrrr");
        // Back in the list, the same ticket stays selected.
        press(&mut app, "w");
        assert_eq!(app.arrange, Arrange::List);
        assert_eq!(app.selected().unwrap().id, "DCV-rrrr");
        assert!(app.heads.is_empty());
    }

    #[test]
    fn who_acts_on_the_selected_ticket_as_the_list_does() {
        let (_d, mut app) = who_app();
        press(&mut app, "wg");
        press(&mut app, "jjjjj");
        assert_eq!(app.selected().unwrap().id, "DCV-kkkk");
        press(&mut app, "]");
        // Doing, the claimed status, Alpha leaves ready and stays selected.
        let t = app.selected().unwrap();
        assert_eq!(
            (t.id.as_str(), t.status.as_deref()),
            ("DCV-kkkk", Some("doing"))
        );
        assert!(app.heads.iter().all(|(_, h)| !h.starts_with("ready")));
        assert!(matches!(press(&mut app, "e"), Action::Edit(_)));
        // Filters narrow the groups; an empty group goes.
        press(&mut app, "/held\n");
        assert_eq!(
            app.heads
                .iter()
                .map(|(_, h)| h.as_str())
                .collect::<Vec<_>>(),
            ["@agent-a · 1", "@agent-b · 1"]
        );
        // With every status shown, closed tickets come last.
        press(&mut app, "\x1b");
        let (_d, mut app) = who_app();
        press(&mut app, "wf");
        assert_eq!(app.heads.last().unwrap().1, "closed · 2");
        let closed = app.heads.last().unwrap().0;
        let ids: Vec<&str> = app.shown[closed..]
            .iter()
            .map(|&i| app.tickets[i].id.as_str())
            .collect();
        assert_eq!(ids, ["DCV-tttt", "DCV-mmmm"]);
    }

    #[test]
    fn who_stacks_in_a_narrow_pane_and_clicks_skip_its_headings() {
        for (w, h, want) in [(40, 30, Split::Stacked), (120, 30, Split::Beside)] {
            let (_d, mut app) = who_app();
            press(&mut app, "wg");
            let s = screen_at(&mut app, w, h);
            assert_eq!(app.split, Some(want), "{s}");
            assert!(s.contains("@agent-a · 4"), "{s}");
            assert!(s.contains("About DCV-nnnn"), "{s}");
            let rows = app.panes.rows;
            // Line 6 is agent-b's heading: a click there selects nothing.
            let line = s.lines().nth(usize::from(rows.y + 5)).unwrap();
            assert!(line.contains("@agent-b · 1"), "{w}x{h}\n{s}");
            click(&mut app, (rows.x + 1, rows.y + 5));
            assert_eq!(app.selected().unwrap().id, "DCV-nnnn", "{w}x{h}");
            // The line under it is Held by b.
            click(&mut app, (rows.x + 1, rows.y + 6));
            assert_eq!(app.selected().unwrap().id, "DCV-rrrr", "{w}x{h}");
        }
    }

    #[test]
    fn who_keeps_a_groups_heading_in_sight_when_scrolling() {
        let (_d, mut app) = who_app();
        press(&mut app, "w");
        // Twelve lines of list in eight rows: move to the end and back up
        // to agent-b's ticket, the first of its group.
        press(&mut app, "G");
        screen_at(&mut app, 120, 10);
        assert!(app.list.offset() > 0);
        while app.selected().unwrap().id != "DCV-rrrr" {
            press(&mut app, "k");
            screen_at(&mut app, 120, 10);
        }
        press(&mut app, "kkkk");
        screen_at(&mut app, 120, 10);
        press(&mut app, "jjjj");
        let s = screen_at(&mut app, 120, 10);
        let rows = app.panes.rows;
        let lines: Vec<&str> = s.lines().collect();
        let held = lines
            .iter()
            .position(|l| l.starts_with("rrrr doing"))
            .unwrap();
        assert!(held > usize::from(rows.y), "{s}");
        assert!(lines[held - 1].contains("@agent-b"), "{s}");
    }

    fn area(width: u16, height: u16) -> Rect {
        Rect::new(0, 0, width, height)
    }

    #[test]
    fn a_tall_pane_stacks_and_a_wide_one_splits() {
        for (w, h, want) in [
            (80, 24, Split::Beside),
            (85, 60, Split::Stacked),
            (200, 50, Split::Beside),
            (40, 30, Split::Stacked),
            (100, 20, Split::Beside),
        ] {
            for previous in [None, Some(Split::Beside), Some(Split::Stacked)] {
                assert_eq!(
                    split(area(w, h), previous),
                    want,
                    "{w}x{h} after {previous:?}"
                );
            }
        }
    }

    #[test]
    fn near_square_the_split_stays_as_it_was() {
        // 100 wide: within 10 columns of 50 rows (100 half-rows) keeps it.
        for h in [46, 50, 54] {
            assert_eq!(
                split(area(100, h), Some(Split::Beside)),
                Split::Beside,
                "{h}"
            );
            assert_eq!(
                split(area(100, h), Some(Split::Stacked)),
                Split::Stacked,
                "{h}"
            );
        }
        // With nothing before, the plain comparison decides.
        assert_eq!(split(area(100, 50), None), Split::Beside);
        assert_eq!(split(area(100, 51), None), Split::Stacked);
        // Past the margin it changes whatever it was.
        assert_eq!(split(area(100, 56), Some(Split::Beside)), Split::Stacked);
        assert_eq!(split(area(100, 44), Some(Split::Stacked)), Split::Beside);
    }

    #[test]
    fn the_list_beside_takes_what_it_needs_within_bounds() {
        // Short rows: as little as a quarter.
        assert_eq!(list_width(200, 30), 50);
        assert_eq!(list_width(200, 70), 70);
        // Long rows: at most three fifths.
        assert_eq!(list_width(200, 500), 120);
        // In 80 columns the ticket keeps 40.
        assert_eq!(list_width(80, 70), 40);
        // In a narrow pane, a third still goes to the list.
        assert_eq!(list_width(50, 70), 16);
    }

    #[test]
    fn the_list_above_takes_its_rows_within_bounds() {
        // Three tickets and the title and rule.
        assert_eq!(list_height(60, 3), 5);
        assert_eq!(list_height(60, 14), 16);
        // At most two fifths.
        assert_eq!(list_height(60, 50), 24);
        // Never under five rows, unless the pane is smaller.
        assert_eq!(list_height(10, 0), 5);
        assert_eq!(list_height(3, 10), 3);
    }

    #[test]
    fn a_narrow_list_drops_the_priority_then_shrinks_the_status() {
        let w = RowWidths {
            name: 4,
            status: 5,
            priority: 2,
            rest: 40,
        };
        // name 4+1, status 5+1, priority 2+1: 14 before the title.
        assert_eq!(w.whole(), 54);
        assert_eq!(w.columns(54), (StatusColumn::Word, PriorityColumn::Shown));
        assert_eq!(w.columns(51), (StatusColumn::Word, PriorityColumn::Hidden));
        assert_eq!(w.columns(50), (StatusColumn::Dot, PriorityColumn::Hidden));
        assert_eq!(w.columns(10), (StatusColumn::Dot, PriorityColumn::Hidden));
        // Short titles keep every column even in a narrow list.
        let short = RowWidths { rest: 10, ..w };
        assert_eq!(
            short.columns(24),
            (StatusColumn::Word, PriorityColumn::Shown)
        );
    }

    #[test]
    fn the_bar_wraps_then_drops_the_least_used_keys() {
        let keys: &[BarKey] = &[
            ("j/k move", 1),
            ("o Obsidian", 5),
            ("? help", 0),
            ("q quit", 3),
        ];
        // Room for all on one line.
        assert_eq!(
            bar_lines("", keys, 80, 1),
            ["j/k move · o Obsidian · ? help · q quit"]
        );
        // Wrapped onto two.
        assert_eq!(
            bar_lines("", keys, 25, 2),
            ["j/k move · o Obsidian", "? help · q quit"]
        );
        // One line: Obsidian goes first, then quit, and help stays.
        assert_eq!(bar_lines("", keys, 30, 1), ["j/k move · ? help · q quit"]);
        assert_eq!(bar_lines("", keys, 20, 1), ["j/k move · ? help"]);
        // A lead wraps at its spaces before the keys.
        assert_eq!(
            bar_lines("kkkk: todo → doing, 20s ago", keys, 22, 2),
            ["kkkk: todo → doing,", "20s ago · ? help"]
        );
        // What can't fit even so ends in ….
        assert_eq!(bar_lines("a long message here", &[], 10, 1), ["a long me…"]);
        for width in 1..60 {
            for most in 1..3 {
                let lines = bar_lines("watching · kkkk: new", LIST_KEYS, width, most);
                assert!(lines.len() <= most, "{width} {most} {lines:?}");
                assert!(
                    lines.iter().all(|l| l.chars().count() <= width),
                    "{width} {most} {lines:?}"
                );
            }
        }
    }

    #[test]
    fn board_columns_wrap_into_rows_when_narrow() {
        assert_eq!(per_row(4, 200, Split::Beside), 4);
        assert_eq!(per_row(4, 80, Split::Beside), 4);
        // A tall pane wants wider columns: two rows of two, not 3 and 1.
        assert_eq!(per_row(4, 85, Split::Stacked), 2);
        assert_eq!(per_row(5, 85, Split::Stacked), 2);
        assert_eq!(per_row(4, 40, Split::Stacked), 1);
        assert_eq!(per_row(0, 40, Split::Stacked), 1);
    }

    /// The fixture with tickets whose titles are long and names mixed,
    /// numbered and lettered.
    fn crowded() -> (tempfile::TempDir, App) {
        let (dir, _) = app();
        let note = |name: &str, status: &str, title: &str| {
            fs::write(
                dir.path().join(format!("{name} {title}.md")),
                // The lettered one is oldest, so it's near the top.
                format!(
                    "---\nid: {name}\nstatus: {status}\nkind: bug\ncreated: {}\n---\nText.\n",
                    if name == "DCV-szsm" {
                        "2000-01-01T00:00:00Z"
                    } else {
                        "2026-12-04T00:00:00Z"
                    }
                ),
            )
            .unwrap();
        };
        note("DCV-36", "draft", "Edit a view in the page");
        note(
            "DCV-szsm",
            "todo",
            "Reach the review page from the pages that list changes",
        );
        for n in 40..52 {
            note(&format!("DCV-{n}"), "todo", &format!("Ticket number {n}"));
        }
        let app = App::new(Folder::open(dir.path()).unwrap()).unwrap();
        (dir, app)
    }

    fn screen_at(app: &mut App, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| draw(f, app)).unwrap();
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_viewer_lays_itself_out_for_the_panes_shape() {
        let long = "Reach the review page from the pages that list changes";
        for (w, h, want) in [
            (80, 24, Split::Beside),
            (85, 60, Split::Stacked),
            (200, 50, Split::Beside),
            (40, 30, Split::Stacked),
        ] {
            let (_d, mut app) = crowded();
            let s = screen_at(&mut app, w, h);
            assert_eq!(app.split, Some(want), "{w}x{h}\n{s}");
            // The bar is never cut, and always offers help.
            let bar: Vec<&str> = s
                .lines()
                .rev()
                .take_while(|l| !l.contains("Text."))
                .collect();
            assert!(s.contains("? help"), "{w}x{h}\n{s}");
            assert!(
                !bar.iter().any(|l| l.ends_with('…') && l.contains(" · ")),
                "{w}x{h}\n{s}"
            );
            // The list's title is whole.
            assert!(s.contains("open · 16 of 17"), "{w}x{h}\n{s}");
            // Names of both sorts line up: the status starts in one column.
            let row = |name: &str| {
                s.lines()
                    .find(|l| l.starts_with(&format!("{name} ")))
                    .unwrap_or_else(|| panic!("{name} at {w}x{h}\n{s}"))
                    .to_owned()
            };
            let (a, b) = (row("36"), row("szsm"));
            for r in [&a, &b] {
                assert_eq!(r.chars().nth(4), Some(' '), "{w}x{h}\n{s}");
                assert_ne!(r.chars().nth(5), Some(' '), "{w}x{h}\n{s}");
            }
            match (w, h) {
                // Wide or tall enough, every title is whole, with its status.
                (85, 60) | (200, 50) => {
                    assert!(b.contains(&format!("todo  {long}")), "{w}x{h}\n{s}");
                }
                // Narrower, the status shrinks to a dot before the title is cut.
                _ => {
                    assert!(b.starts_with("szsm • Reach the review"), "{w}x{h}\n{s}");
                    assert!(!b.contains("todo"), "{w}x{h}\n{s}");
                }
            }
            if want == Split::Stacked {
                // The ticket runs full width under the list.
                let rule = s.lines().position(|l| l.starts_with("────")).unwrap();
                assert!(
                    s.lines().nth(rule + 1).unwrap().contains("Edit a view"),
                    "{s}"
                );
                assert!(!s.contains('│'), "{s}");
            } else {
                assert!(s.lines().nth(1).unwrap().contains('│'), "{s}");
            }
        }
    }

    #[test]
    fn the_list_above_shows_every_ticket_it_has_rows_for() {
        let (_d, mut app) = crowded();
        let s = screen_at(&mut app, 85, 60);
        // A title, sixteen tickets and a rule, within two fifths of 58.
        let rule = s.lines().position(|l| l.starts_with("────")).unwrap();
        assert_eq!(rule, 17, "{s}");
        // The key bar wraps onto two lines rather than being cut.
        let last: Vec<&str> = s.lines().rev().take(2).collect();
        assert!(last[1].starts_with("j/k move"), "{s}");
        assert!(last[0].ends_with("q quit"), "{s}");
    }

    #[test]
    fn a_resize_near_square_keeps_the_layout() {
        let (_d, mut app) = crowded();
        screen_at(&mut app, 100, 60);
        assert_eq!(app.split, Some(Split::Stacked));
        screen_at(&mut app, 100, 48);
        assert_eq!(app.split, Some(Split::Stacked));
        screen_at(&mut app, 100, 40);
        assert_eq!(app.split, Some(Split::Beside));
        screen_at(&mut app, 100, 52);
        assert_eq!(app.split, Some(Split::Beside));
    }

    #[test]
    fn the_board_stacks_its_columns_in_a_tall_pane_and_counts_the_rest() {
        let (_d, mut app) = crowded();
        press(&mut app, "b");
        let s = screen_at(&mut app, 85, 60);
        // Four columns in two rows of two: draft beside todo, doing below.
        let lines: Vec<&str> = s.lines().collect();
        let top = lines.iter().position(|l| l.contains(" draft · 1")).unwrap();
        assert!(lines[top].contains(" todo · 14"), "{s}");
        let below = lines.iter().position(|l| l.contains(" doing · 1")).unwrap();
        assert!(
            below > top && lines[below].contains("recently closed · 1"),
            "{s}"
        );
        // Titles get half the width.
        assert!(s.contains("  Reach the review page from the pages…"), "{s}");
        // In a small pane, a column too long for it counts what's left.
        let s = screen_at(&mut app, 40, 30);
        assert!(s.contains("more"), "{s}");
        let more: usize = s
            .lines()
            .find_map(|l| l.trim().strip_prefix('+'))
            .and_then(|l| l.split(' ').next())
            .unwrap()
            .parse()
            .unwrap();
        let shown = s
            .lines()
            .filter(|l| l.trim_start().starts_with("Ticket number"))
            .count();
        assert!(more > 0 && shown + more <= 14, "{s}");
    }

    #[test]
    fn the_wheel_scrolls_the_pane_under_the_pointer() {
        for (w, h, want) in [(85, 60, Split::Stacked), (200, 50, Split::Beside)] {
            let (_d, mut app) = scrolling();
            screen_at(&mut app, w, h);
            assert_eq!(app.split, Some(want));
            assert_eq!(app.selected().unwrap().id, "DCV-aaaa");
            // Over the ticket: its text scrolls and the selection stays.
            let (x, y) = inside(app.panes.detail);
            wheel(&mut app, MouseEventKind::ScrollDown, x, y);
            wheel(&mut app, MouseEventKind::ScrollDown, x, y);
            assert_eq!(app.scroll, 6, "{w}x{h}");
            assert_eq!(app.selected().unwrap().id, "DCV-aaaa", "{w}x{h}");
            let s = screen_at(&mut app, w, h);
            // Six lines down, past the title, its details and a blank line.
            assert!(!s.contains("Line 3 of"), "{w}x{h}\n{s}");
            assert!(s.contains("Line 4 of"), "{w}x{h}\n{s}");
            wheel(&mut app, MouseEventKind::ScrollUp, x, y);
            assert_eq!(app.scroll, 3, "{w}x{h}");
            // Over the list: the selection moves, and the new ticket starts
            // at its top.
            let (x, y) = inside(app.panes.list);
            wheel(&mut app, MouseEventKind::ScrollDown, x, y);
            assert_eq!(app.selected().unwrap().id, "DCV-36", "{w}x{h}");
            assert_eq!(app.scroll, 0, "{w}x{h}");
            wheel(&mut app, MouseEventKind::ScrollUp, x, y);
            assert_eq!(app.selected().unwrap().id, "DCV-aaaa", "{w}x{h}");
            // Over neither, such as the key bar, nothing moves.
            wheel(&mut app, MouseEventKind::ScrollDown, 0, h - 1);
            assert_eq!(
                (app.selected().unwrap().id.as_str(), app.scroll),
                ("DCV-aaaa", 0),
                "{w}x{h}"
            );
        }
    }

    /// The scrolling fixture with enough tickets that the list scrolls in
    /// any pane.
    fn many() -> (tempfile::TempDir, App) {
        let (dir, _) = scrolling();
        for n in 60..100 {
            fs::write(
                dir.path().join(format!("DCV-{n} Ticket number {n}.md")),
                format!("---\nid: DCV-{n}\nstatus: todo\nkind: bug\ncreated: 2026-12-04T00:00:00Z\n---\nText.\n"),
            )
            .unwrap();
        }
        let app = App::new(Folder::open(dir.path()).unwrap()).unwrap();
        (dir, app)
    }

    #[test]
    fn clicking_a_row_in_the_list_selects_it() {
        for (w, h, want) in [(85, 60, Split::Stacked), (200, 50, Split::Beside)] {
            let (_d, mut app) = many();
            screen_at(&mut app, w, h);
            assert_eq!(app.split, Some(want));
            // Scroll the list down, then the ticket's text.
            press(&mut app, "G");
            screen_at(&mut app, w, h);
            press(&mut app, "kkkk");
            let s = screen_at(&mut app, w, h);
            let offset = app.list.offset();
            assert!(offset > 0, "{w}x{h}\n{s}");
            app.scroll = 2;
            // The third row shown, under the title.
            let rows = app.panes.rows;
            let y = rows.y + 2;
            let want_id = app.tickets[app.shown[offset + 2]].id.clone();
            let line = s.lines().nth(usize::from(y)).unwrap();
            assert!(line.contains(app.shorts.bare(&want_id)), "{w}x{h}\n{s}");
            assert_eq!(click(&mut app, (rows.x + 1, y)), Action::None);
            assert_eq!(app.selected().unwrap().id, want_id, "{w}x{h}");
            assert_eq!(app.scroll, 0, "{w}x{h}");
            // The click didn't move the list.
            screen_at(&mut app, w, h);
            assert_eq!(app.list.offset(), offset, "{w}x{h}");
            // A click on the list's title selects nothing.
            click(&mut app, (rows.x + 1, rows.y - 1));
            assert_eq!(app.selected().unwrap().id, want_id, "{w}x{h}");
        }
    }

    #[test]
    fn a_click_below_the_last_row_does_nothing() {
        let (_d, mut app) = many();
        press(&mut app, "/number 9\n");
        let s = screen_at(&mut app, 200, 50);
        assert_eq!(app.split, Some(Split::Beside));
        assert_eq!(app.shown.len(), 10, "{s}");
        press(&mut app, "j");
        let before = app.selected().unwrap().id.clone();
        let rows = app.panes.rows;
        assert!(rows.height > 12, "{s}");
        click(&mut app, (rows.x + 1, rows.y + 11));
        assert_eq!(app.selected().unwrap().id, before);
        // The last row itself is a row.
        click(&mut app, (rows.x + 1, rows.y + 9));
        assert_eq!(app.selected().unwrap().id, "DCV-99");
    }

    #[test]
    fn the_ticket_scrolls_no_further_than_its_end() {
        for (w, h) in [(85, 60), (200, 50)] {
            let (_d, mut app) = scrolling();
            screen_at(&mut app, w, h);
            let (x, y) = inside(app.panes.detail);
            for _ in 0..100 {
                wheel(&mut app, MouseEventKind::ScrollDown, x, y);
            }
            assert!(app.scroll > 0 && app.scroll == app.scroll_max, "{w}x{h}");
            // The last line is on screen, at the bottom of the ticket.
            let s = screen_at(&mut app, w, h);
            let bottom = app.panes.detail.bottom() as usize - 1;
            assert!(
                s.lines().nth(bottom).unwrap().contains("Line 80 of"),
                "{w}x{h}\n{s}"
            );
            // One notch up moves at once, not after the overshoot.
            let before = app.scroll;
            wheel(&mut app, MouseEventKind::ScrollUp, x, y);
            assert_eq!(app.scroll, before - 3, "{w}x{h}");
            // The keys stop at the same place.
            press(&mut app, "JJJJJJJJJJJJ");
            assert_eq!(app.scroll, app.scroll_max, "{w}x{h}");
        }
    }

    #[test]
    fn the_wheel_does_nothing_on_the_board_or_in_a_picker() {
        let (_d, mut app) = scrolling();
        press(&mut app, "b");
        screen_at(&mut app, 85, 60);
        assert_eq!(app.panes, Panes::default());
        for y in 0..60 {
            wheel(&mut app, MouseEventKind::ScrollDown, 40, y);
        }
        press(&mut app, "b");
        assert_eq!(app.selected().unwrap().id, "DCV-aaaa");
        screen_at(&mut app, 85, 60);
        press(&mut app, "s");
        let (x, y) = inside(app.panes.list);
        wheel(&mut app, MouseEventKind::ScrollDown, x, y);
        assert_eq!(app.selected().unwrap().id, "DCV-aaaa");
        assert!(matches!(app.mode, Mode::SetStatus { .. }));
    }

    #[test]
    fn every_way_out_of_the_viewer_turns_the_mouse_off() {
        // What `stop` sends, and the panic hook through it, ends capture.
        let mut out = Vec::new();
        release_mouse(&mut out);
        let sent = String::from_utf8(out).unwrap();
        assert!(sent.contains("\x1b[?1000l"), "{sent:?}");
        // The guard in `run` gives the terminal back on an early return...
        let stopped = std::cell::Cell::new(0);
        let early = || -> anyhow::Result<()> {
            let _give_back = OnDrop(|| stopped.set(stopped.get() + 1));
            anyhow::bail!("the folder went away")
        };
        assert!(early().is_err());
        assert_eq!(stopped.get(), 1);
        // ...and on a panic, without ending the test.
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _give_back = OnDrop(|| stopped.set(stopped.get() + 1));
            panic!("a bug in the viewer");
        }));
        assert!(caught.is_err());
        assert_eq!(stopped.get(), 2);
    }

    #[test]
    fn the_help_fits_a_narrow_pane_and_scrolls() {
        let (_d, mut app) = app();
        // Wide enough, each key sits beside what it does.
        press(&mut app, "?");
        let s = screen_at(&mut app, 100, 30);
        assert!(s.contains("J K PgDn PgUp ^d ^u  scroll the ticket"), "{s}");
        assert!(!s.contains("j/k scroll"), "{s}");
        // Everything fits, so any key closes it.
        press(&mut app, "j");
        assert_eq!(app.mode, Mode::Normal);
        // In 40 columns the popup is the pane's width, with every row whole
        // between its borders, and it scrolls.
        press(&mut app, "?");
        let s = screen_at(&mut app, 40, 30);
        let rows: Vec<&str> = s.lines().filter(|l| l.starts_with('│')).collect();
        assert!(!rows.is_empty(), "{s}");
        for row in &rows {
            assert_eq!(row.chars().count(), 40, "{s}");
            assert!(row.ends_with('│'), "{s}");
        }
        assert!(s.contains("j/k scroll"), "{s}");
        assert!(s.contains("J K PgDn PgUp ^d ^u"), "{s}");
        assert!(!s.contains("q Esc"), "{s}");
        for _ in 0..100 {
            press(&mut app, "j");
        }
        assert_eq!(
            app.mode,
            Mode::Help {
                scroll: app.help_max
            }
        );
        let s = screen_at(&mut app, 40, 30);
        assert!(s.contains("q Esc"), "{s}");
        press(&mut app, "k");
        assert_eq!(
            app.mode,
            Mode::Help {
                scroll: app.help_max - 1
            }
        );
        press(&mut app, "x");
        assert_eq!(app.mode, Mode::Normal);
        // No line of the help is wider than it's asked to be.
        for width in 10..70 {
            for line in help_lines(width) {
                assert!(line.width() <= width, "{width}: {line}");
            }
        }
    }

    #[test]
    fn board_headings_keep_their_count_in_narrow_columns() {
        assert_eq!(heading("todo", 14, 19), " todo · 14 ");
        assert_eq!(heading("recently closed", 10, 19), " recently cl… · 10 ");
        assert_eq!(heading("recently closed", 10, 6), "  · 10 ");
        // Four columns of 20 cells across 80, the closed one included.
        let (_d, mut app) = crowded();
        press(&mut app, "b");
        let s = screen_at(&mut app, 80, 24);
        assert!(s.contains(" recently clo… · 1 "), "{s}");
        assert!(s.contains(" todo · 14 "), "{s}");
    }
}
