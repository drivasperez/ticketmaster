use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use serde_json::json;
use ticketmaster::config::{self, Config, Folders};
use ticketmaster::folder::{
    Blockers, Claim, Fix, Folder, NOTE_AUTHOR, NewTicket, Offers, Place, REFUSED_EXIT, Refused,
    Scope, Steal, Template, Ticket,
};
use ticketmaster::id;
use ticketmaster::short::{Color, Shorts};
use ticketmaster::watch::{self, Claims, Condition, Query, TIMEOUT_EXIT, Timing};

/// Tickets as markdown notes, safe for several agents at once.
#[derive(Parser)]
#[command(name = "tk", version)]
struct Cli {
    /// The ticket folder. Default: the nearest folder above here with a
    /// .tk.toml, or the one `tk use` recorded for this directory.
    #[arg(long, global = true, env = "TK_DIR")]
    dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List tickets, open ones unless asked otherwise
    List {
        /// Include closed tickets
        #[arg(long)]
        all: bool,
        /// Only tickets with this status (repeatable)
        #[arg(long)]
        status: Vec<String>,
        /// Only tickets of this kind (repeatable)
        #[arg(long)]
        kind: Vec<String>,
        /// Only tickets with this priority (repeatable)
        #[arg(long)]
        priority: Vec<String>,
        /// Only the tickets that are part of this one
        #[arg(long)]
        parent: Option<String>,
        /// Only the tickets assigned to --as (or TK_AS)
        #[arg(long)]
        mine: bool,
        /// Who you are, for --mine
        #[arg(long = "as", env = "TK_AS")]
        author: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Print a ticket
    Show {
        /// Its name, such as DCV-kqzv, in any case, or just the part after the prefix
        ticket: String,
        #[arg(long)]
        json: bool,
    },
    /// Create a ticket and print its name and path
    New {
        title: String,
        #[arg(long)]
        kind: String,
        /// Default: the folder's new_status
        #[arg(long)]
        status: Option<String>,
        /// Default: the folder's new_priority, if it has priorities
        #[arg(long)]
        priority: Option<String>,
        /// A tag to add beside the folder's own (repeatable)
        #[arg(long)]
        tag: Vec<String>,
        /// The ticket's text
        #[arg(long, conflicts_with = "body_file")]
        body: Option<String>,
        /// Read the ticket's text from a file, or `-` for stdin
        #[arg(long)]
        body_file: Option<PathBuf>,
        /// Leave out the kind's template (from .tk/templates/<kind>.md or
        /// [templates]); the folder's footer still goes in
        #[arg(long)]
        no_template: bool,
        /// The ticket this one is part of
        #[arg(long)]
        parent: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Set front-matter fields, such as status=done
    Set {
        ticket: String,
        /// FIELD=VALUE pairs; tags takes a comma-separated list, and an
        /// empty VALUE removes the field
        #[arg(required = true)]
        fields: Vec<String>,
    },
    /// Add a timestamped note to a ticket's Notes section
    Note {
        ticket: String,
        /// The note's text
        #[arg(conflicts_with = "body_file", required_unless_present = "body_file")]
        text: Option<String>,
        /// Read the note from a file, or `-` for stdin
        #[arg(long)]
        body_file: Option<PathBuf>,
        /// Who is writing it, such as claude-2 (required)
        #[arg(long = "as", env = "TK_AS")]
        author: Option<String>,
    },
    /// Report what is wrong in the folder; exits 1 if anything is
    Doctor {
        /// Give notes with no id one, and new ids to all but the oldest of
        /// tickets sharing one, renaming files and links in the folder
        #[arg(long)]
        fix: bool,
        #[arg(long)]
        json: bool,
    },
    /// Move a note from elsewhere into the folder as a ticket
    Adopt {
        path: PathBuf,
        #[arg(long)]
        kind: Option<String>,
    },
    /// Make the current (or --dir) directory a ticket folder
    Init {
        /// What ticket names start with, such as DCV, or "" for a folder
        /// whose names never leave it (its names and files are just the
        /// letters)
        #[arg(long)]
        prefix: String,
    },
    /// Record the ticket folder for this repository (or this directory)
    Use { folder: PathBuf },
    /// Print the ticket folder tk would use here
    Dir,
    /// Print the folder's config
    Config,
    /// Browse and change tickets in the terminal
    Ui {
        /// Read-only, for a dashboard: keys that change tickets are off
        #[arg(long)]
        watch: bool,
    },
    /// Print the instructions for agents
    Skill,
    /// Open tickets to pick up: past draft, unclaimed, unblocked, with no open children
    Ready {
        /// Also list what's offered to --as (or TK_AS)
        #[arg(long)]
        mine: bool,
        /// Who you are, for --mine
        #[arg(long = "as", env = "TK_AS")]
        author: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Open tickets waiting on an open blocker, and what they wait on
    Blocked {
        #[arg(long)]
        json: bool,
    },
    /// Record that BLOCKER must close before TICKET can start
    Block { ticket: String, blocker: String },
    /// Take BLOCKER off TICKET's blockers
    Unblock { ticket: String, blocker: String },
    /// Claim a ticket to work on it; fails with exit code 3 if someone else
    /// holds it, it's offered to someone else, or it waits on an open blocker
    Claim {
        ticket: String,
        /// Who is claiming it, such as claude-2
        #[arg(long = "as", env = "TK_AS")]
        author: Option<String>,
        /// Take it from whoever holds it, noting whom it was taken from
        #[arg(long)]
        steal: bool,
        /// Claim it even though it waits on an open blocker or is offered to
        /// someone else
        #[arg(long)]
        force: bool,
    },
    /// Let go of a claim or withdraw an offer, anyone's, noting who released
    /// it; a claimed status goes back to new_status
    Release {
        ticket: String,
        /// Who is releasing it, such as claude-2
        #[arg(long = "as", env = "TK_AS")]
        author: Option<String>,
    },
    /// Put tickets in your queue of what you'll take next, in order, or
    /// print the queue; a ticket held by or offered to someone else is
    /// refused with exit code 3
    Queue {
        /// Tickets to queue, in the order you'll take them; already queued
        /// ones move. None: print the queue
        tickets: Vec<String>,
        /// Put them at this place, 1 first, instead of at the end
        #[arg(long, requires = "tickets", value_parser = clap::value_parser!(u32).range(1..))]
        at: Option<u32>,
        /// Whose queue, such as claude-2
        #[arg(long = "as", env = "TK_AS")]
        author: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Open claimed tickets: who holds each, since when, and the last note
    Claims {
        #[arg(long)]
        json: bool,
    },
    /// Block until at least one ticket matches, then print them as `tk list`
    /// does; exits 4 at --timeout, printing nothing
    Wait {
        /// Tickets `tk ready` would list (with --mine, those offered to you too)
        #[arg(long, conflicts_with = "new")]
        ready: bool,
        /// Tickets nobody has triaged: in new_status, with no assignee and,
        /// where the folder has priorities, no priority
        #[arg(long)]
        new: bool,
        /// Only tickets assigned to --as (or TK_AS), held or offered
        #[arg(long)]
        mine: bool,
        /// Only tickets nobody has claimed; with --mine, the ones offered to you
        #[arg(long)]
        unclaimed: bool,
        /// Who you are, for --mine
        #[arg(long = "as", env = "TK_AS")]
        author: Option<String>,
        /// Only tickets with this status (repeatable)
        #[arg(long)]
        status: Vec<String>,
        /// Only tickets of this kind (repeatable)
        #[arg(long)]
        kind: Vec<String>,
        /// Only tickets with this priority (repeatable)
        #[arg(long)]
        priority: Vec<String>,
        /// Only the tickets that are part of this one
        #[arg(long)]
        parent: Option<String>,
        /// Give up after this long, such as 30m, and exit 4. Default: wait for ever
        #[arg(long)]
        timeout: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Print a short summary of the work for an agent's context
    Prime {
        /// Print the Claude Code settings that run `tk prime` at session start
        #[arg(long)]
        hook: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("tk: {e:#}");
            exit_code(&e)
        }
    }
}

/// The exit code for an error: `REFUSED_EXIT` when a claim was turned down
/// (someone holds the ticket, or it waits on an open blocker), else 2.
fn exit_code(e: &anyhow::Error) -> ExitCode {
    if e.downcast_ref::<Refused>().is_some() {
        ExitCode::from(REFUSED_EXIT)
    } else {
        ExitCode::from(2)
    }
}

fn run(cli: Cli) -> anyhow::Result<ExitCode> {
    let cwd = std::env::current_dir()?;
    let folders_path = Folders::path();
    let folders = match &folders_path {
        Some(p) => Folders::read(p)?,
        None => Folders::default(),
    };
    let open = || -> anyhow::Result<Folder> {
        let dir = config::find_folder(cli.dir.as_deref(), &cwd, &folders)?;
        Folder::open(&dir)
    };
    match cli.command {
        Command::Skill => print!("{}", include_str!("skill.md")),
        Command::Ui { watch } => ticketmaster::ui::run(
            open()?,
            if watch {
                ticketmaster::ui::Access::ReadOnly
            } else {
                ticketmaster::ui::Access::ReadWrite
            },
        )?,
        Command::Init { prefix } => {
            let dir = cli.dir.clone().unwrap_or(cwd.clone());
            let path = dir.join(config::FILE);
            if path.exists() {
                bail!("{} already exists", path.display());
            }
            std::fs::write(&path, toml::to_string(&Config::starter(&prefix))?)?;
            Config::read(&dir)?;
            println!("{}", path.display());
        }
        Command::Use { folder } => {
            let folder = std::fs::canonicalize(&folder)
                .with_context(|| format!("can't find {}", folder.display()))?;
            Config::read(&folder)?;
            let here = config::use_root(&cwd);
            let Some(path) = folders_path else {
                bail!("can't find a config directory (no HOME)");
            };
            let mut folders = folders;
            folders.set(here.clone(), folder.clone());
            folders.write(&path)?;
            println!("{} uses {}", here.display(), folder.display());
        }
        Command::Dir => println!("{}", open()?.dir.display()),
        Command::Config => print!("{}", toml::to_string(&open()?.config)?),
        Command::List {
            all,
            status,
            kind,
            priority,
            parent,
            mine,
            author,
            json,
        } => {
            let folder = open()?;
            let scope = if all || !status.is_empty() {
                Scope::All
            } else {
                Scope::Open
            };
            let query = query(
                &folder,
                Condition::Listed(scope),
                Filters {
                    status,
                    kind,
                    priority,
                    parent,
                },
                me(mine, author)?,
                Claims::Any,
            )?;
            print_tickets(&query.matches(&folder)?, &folder, json)?;
        }
        Command::Show { ticket, json } => {
            let folder = open()?;
            let t = folder.find(&ticket)?;
            let text = std::fs::read_to_string(&t.path)?;
            let shorts = Shorts::of(&folder)?;
            let children = folder.children(&t.id)?;
            let all = folder.list(Scope::All)?;
            let blockers = blockers_of(&t, &all);
            let blocks = folder.blocks(&t.id)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "ticket": with_short(&t, &shorts)?,
                        "text": text,
                        "children": children,
                        "blocked_by": blockers.iter().filter_map(|(_, b)| b.as_ref()).collect::<Vec<_>>(),
                        "blocks": blocks
                    }))?
                );
            } else {
                println!("{}", shorts.paint_path(&t.path, &t.id, Color::detect()));
                print!("{text}");
                print!("{}", children_section(&children, &folder.config));
                print!("{}", blockers_section(&blockers, &blocks, &folder.config));
            }
        }
        Command::New {
            title,
            kind,
            status,
            priority,
            tag,
            body,
            body_file,
            no_template,
            parent,
            json,
        } => {
            let folder = open()?;
            let body = match (body, body_file) {
                (Some(b), _) => b,
                (None, Some(p)) if p == Path::new("-") => {
                    let mut s = String::new();
                    std::io::stdin().read_to_string(&mut s)?;
                    s
                }
                (None, Some(p)) => std::fs::read_to_string(&p)
                    .with_context(|| format!("can't read {}", p.display()))?,
                (None, None) => String::new(),
            };
            let template = if no_template {
                Template::Skip
            } else {
                Template::Use
            };
            let t = folder.create_with(
                &NewTicket {
                    title: &title,
                    kind: &kind,
                    status: status.as_deref(),
                    priority: priority.as_deref(),
                    tags: &tag,
                    body: &body,
                    parent: parent.as_deref(),
                },
                template,
                &mut id::draw,
            )?;
            let shorts = Shorts::of(&folder)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&with_short(&t, &shorts)?)?
                );
            } else {
                println!(
                    "{} {}",
                    shorts.paint(&t.id, Color::detect()),
                    t.path.display()
                );
            }
        }
        Command::Set { ticket, fields } => {
            let folder = open()?;
            let fields = fields
                .iter()
                .map(|f| {
                    f.split_once('=')
                        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
                        .with_context(|| format!("{f:?} isn't FIELD=VALUE"))
                })
                .collect::<anyhow::Result<Vec<_>>>()?;
            let set = folder.set(&ticket, &fields)?;
            let bare = folder.config.bare(&set.ticket.id);
            for c in &set.changes {
                match &c.to {
                    Some(to) => {
                        let from = c.from.as_deref().unwrap_or("(none)");
                        println!("{bare} {}: {from} → {to}", c.field);
                    }
                    None if c.from.is_none() => println!("{bare} has no {}", c.field),
                    None => println!("{bare} removed {}", c.field),
                }
            }
        }
        Command::Note {
            ticket,
            text,
            body_file,
            author,
        } => {
            let folder = open()?;
            let text = match (text, body_file) {
                (Some(t), _) => t,
                (None, Some(p)) => read_body_file(&p)?,
                (None, None) => bail!("give the note's text or --body-file"),
            };
            let Some(author) = author else {
                bail!(NOTE_AUTHOR);
            };
            let t = folder.note(&ticket, &author, &text, &ticketmaster::folder::note_stamp())?;
            println!("{} {}", folder.config.bare(&t.id), t.path.display());
        }
        Command::Doctor { fix, json } => {
            let folder = open()?;
            let fix = if fix { Fix::Apply } else { Fix::Report };
            let fixed = match fix {
                Fix::Apply => folder.fix(&mut id::draw)?,
                Fix::Report => Default::default(),
            };
            let renamed = &fixed.renamed;
            let problems = folder.problems()?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &json!({ "renamed": renamed, "unclaimed": fixed.unclaimed, "problems": problems })
                    )?
                );
            } else {
                for r in renamed {
                    println!(
                        "renamed {} to {}",
                        r.from.file_name().unwrap_or_default().to_string_lossy(),
                        r.to.file_name().unwrap_or_default().to_string_lossy()
                    );
                }
                if !renamed.is_empty() {
                    println!(
                        "Links in the folder were updated; links from notes elsewhere were not."
                    );
                }
                for p in &problems {
                    println!("{p}");
                }
                for p in &fixed.unclaimed {
                    println!(
                        "cleared claimed on {}",
                        p.file_name().unwrap_or_default().to_string_lossy()
                    );
                }
                if problems.is_empty() && renamed.is_empty() && fixed.unclaimed.is_empty() {
                    println!("All well.");
                }
            }
            if !problems.is_empty() {
                return Ok(ExitCode::from(1));
            }
        }
        Command::Ready { mine, author, json } => {
            let folder = open()?;
            let me = me(mine, author)?;
            print_tickets(&folder.ready_for(me.as_deref())?, &folder, json)?;
        }
        Command::Blocked { json } => {
            let folder = open()?;
            let blocked = folder.blocked()?;
            let shorts = Shorts::of(&folder)?;
            if json {
                let rows = blocked
                    .iter()
                    .map(|(t, by)| {
                        let mut v = with_short(t, &shorts)?;
                        v["open_blockers"] = json!(by);
                        Ok(v)
                    })
                    .collect::<anyhow::Result<Vec<_>>>()?;
                println!("{}", serde_json::to_string_pretty(&rows)?);
            } else {
                print!(
                    "{}",
                    blocked_table(&blocked, &folder.config, &shorts, Color::detect())
                );
            }
        }
        Command::Block { ticket, blocker } => {
            let folder = open()?;
            let t = folder.block(&ticket, &blocker)?;
            println!(
                "{} is blocked by {}",
                folder.config.bare(&t.id),
                folder.config.bare_list(&t.blocked_by)
            );
        }
        Command::Unblock { ticket, blocker } => {
            let folder = open()?;
            let t = folder.unblock(&ticket, &blocker)?;
            let name = folder.config.bare(&t.id);
            if t.blocked_by.is_empty() {
                println!("{name} is blocked by nothing");
            } else {
                println!(
                    "{name} is blocked by {}",
                    folder.config.bare_list(&t.blocked_by)
                );
            }
        }
        Command::Claim {
            ticket,
            author,
            steal,
            force,
        } => {
            let folder = open()?;
            let Some(author) = author else {
                bail!("say who is claiming it with --as NAME or TK_AS");
            };
            let steal = if steal { Steal::Yes } else { Steal::No };
            let (blockers, offers) = if force {
                (Blockers::Ignore, Offers::Ignore)
            } else {
                (Blockers::Refuse, Offers::Respect)
            };
            let c = folder.claim(
                &ticket,
                &author,
                steal,
                blockers,
                offers,
                &ticketmaster::folder::note_stamp(),
            )?;
            let from = c
                .from
                .map(|f| format!(", taken from {f}"))
                .unwrap_or_default();
            println!(
                "{} claimed by {}{from}: {}",
                folder.config.bare(&c.ticket.id),
                c.ticket.assignee.as_deref().unwrap_or(""),
                c.ticket.path.display()
            );
        }
        Command::Release { ticket, author } => {
            let folder = open()?;
            let Some(author) = author else {
                bail!("say who is releasing it with --as NAME or TK_AS");
            };
            let r = folder.release(&ticket, &author, &ticketmaster::folder::note_stamp())?;
            println!(
                "{} released by {} from {}; it's {}",
                folder.config.bare(&r.ticket.id),
                author.trim(),
                r.from,
                r.ticket.status.as_deref().unwrap_or("-")
            );
        }
        Command::Queue {
            tickets,
            at,
            author,
            json,
        } => {
            let folder = open()?;
            let Some(author) = author.filter(|a| !a.trim().is_empty()) else {
                bail!("say whose queue it is with --as NAME or TK_AS");
            };
            let queue = if tickets.is_empty() {
                folder.queue_of(author.trim())?
            } else {
                let place = at.map_or(Place::End, |n| Place::At(n as usize));
                folder.enqueue(&tickets, &author, place)?
            };
            print_tickets(&queue, &folder, json)?;
        }
        Command::Claims { json } => {
            let folder = open()?;
            let claims = folder.claims()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&claims)?);
            } else {
                print!("{}", claims_table(&claims, &folder.config));
            }
        }
        Command::Wait {
            ready,
            new,
            mine,
            unclaimed,
            author,
            status,
            kind,
            priority,
            parent,
            timeout,
            json,
        } => {
            let folder = open()?;
            let timeout = timeout.as_deref().map(watch::duration).transpose()?;
            let condition = if ready {
                Condition::Ready
            } else if new {
                Condition::New
            } else if status.is_empty() {
                Condition::Listed(Scope::Open)
            } else {
                Condition::Listed(Scope::All)
            };
            let claims = if unclaimed {
                Claims::Unclaimed
            } else {
                Claims::Any
            };
            let query = query(
                &folder,
                condition,
                Filters {
                    status,
                    kind,
                    priority,
                    parent,
                },
                me(mine, author)?,
                claims,
            )?;
            let Some(tickets) = watch::wait(&folder, &query, timeout, Timing::DEFAULT)? else {
                return Ok(ExitCode::from(TIMEOUT_EXIT));
            };
            print_tickets(&tickets, &folder, json)?;
        }
        Command::Prime { hook: true } => print!("{}", ticketmaster::prime::HOOK),
        Command::Prime { hook: false } => {
            print!("{}", prime(cli.dir.as_deref(), &cwd, &folders)?)
        }
        Command::Adopt { path, kind } => {
            let folder = open()?;
            let t = folder.adopt(&path, kind.as_deref(), &mut id::draw)?;
            println!("{} {}", folder.config.bare(&t.id), t.path.display());
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// The filters `tk list` and `tk wait` share, as given.
struct Filters {
    status: Vec<String>,
    kind: Vec<String>,
    priority: Vec<String>,
    parent: Option<String>,
}

/// A query from the command line's filters, checking the priorities and
/// finding the parent.
fn query(
    folder: &Folder,
    condition: Condition,
    filters: Filters,
    mine: Option<String>,
    claims: Claims,
) -> anyhow::Result<Query> {
    for p in &filters.priority {
        folder.config.check_priority(p)?;
    }
    let parent = filters.parent.map(|p| folder.find(&p)).transpose()?;
    Ok(Query {
        condition,
        statuses: filters.status,
        kinds: filters.kind,
        priorities: filters.priority,
        parent: parent.map(|p| p.id),
        mine,
        claims,
    })
}

/// Tickets as `tk list` prints them, or as JSON.
fn print_tickets(tickets: &[Ticket], folder: &Folder, json: bool) -> anyhow::Result<()> {
    let shorts = Shorts::of(folder)?;
    if json {
        let tickets = tickets
            .iter()
            .map(|t| with_short(t, &shorts))
            .collect::<anyhow::Result<Vec<_>>>()?;
        println!("{}", serde_json::to_string_pretty(&tickets)?);
    } else {
        print_table(tickets, &folder.config, &shorts, Color::detect());
    }
    Ok(())
}

/// Who `--mine` means: `--as` or TK_AS, trimmed, or nobody without
/// `--mine`.
fn me(mine: bool, author: Option<String>) -> anyhow::Result<Option<String>> {
    match (mine, author) {
        (false, _) => Ok(None),
        (true, Some(a)) if !a.trim().is_empty() => Ok(Some(a.trim().to_owned())),
        (true, _) => bail!("--mine needs --as NAME or TK_AS"),
    }
}

/// What `tk prime` prints: the folder's summary, or nothing when there's no
/// ticket folder here, since it runs from a SessionStart hook in every
/// project and a failure there is noise. A folder that's there but broken
/// still fails.
fn prime(dir: Option<&Path>, cwd: &Path, folders: &Folders) -> anyhow::Result<String> {
    let Ok(dir) = config::find_folder(dir, cwd, folders) else {
        return Ok(String::new());
    };
    ticketmaster::prime::summary(&Folder::open(&dir)?)
}

/// A ticket as JSON, with `short`: the letters of its name to type, or null
/// for a numbered name.
fn with_short(t: &Ticket, shorts: &Shorts) -> anyhow::Result<serde_json::Value> {
    let mut v = serde_json::to_value(t)?;
    v["short"] = json!(shorts.short(&t.id));
    Ok(v)
}

/// A file's text, or stdin's for `-`.
fn read_body_file(path: &Path) -> anyhow::Result<String> {
    if path == Path::new("-") {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        return Ok(s);
    }
    std::fs::read_to_string(path).with_context(|| format!("can't read {}", path.display()))
}

fn print_table(tickets: &[Ticket], config: &Config, shorts: &Shorts, color: Color) {
    print!("{}", table(tickets, config, shorts, color));
}

/// The rows `tk list` prints. A folder with priorities gets a column for
/// them after the status.
fn table(tickets: &[Ticket], config: &Config, shorts: &Shorts, color: Color) -> String {
    let w = |f: &dyn Fn(&Ticket) -> usize| tickets.iter().map(f).max().unwrap_or(0);
    let id_w = w(&|t| shorts.bare(&t.id).len());
    let status_w = w(&|t| t.status.as_deref().unwrap_or("-").len());
    let kind_w = w(&|t| t.kind.as_deref().unwrap_or("-").len());
    let priority_w = w(&|t| t.priority.as_deref().unwrap_or("-").len());
    let mut out = String::new();
    for t in tickets {
        let priority = if config.priorities.is_empty() {
            String::new()
        } else {
            format!("{:priority_w$}  ", t.priority.as_deref().unwrap_or("-"))
        };
        // Pad by the name's own width; colour codes take no room.
        let pad = " ".repeat(id_w - shorts.bare(&t.id).len());
        out.push_str(&format!(
            "{}{pad}  {:status_w$}  {priority}{:kind_w$}  {}\n",
            shorts.paint(&t.id, color),
            t.status.as_deref().unwrap_or("-"),
            t.kind.as_deref().unwrap_or("-"),
            t.title
        ));
    }
    out
}

/// What `tk show` prints after a parent's note: each child's bare name,
/// status and title, indented under a heading. Nothing for a ticket with
/// none.
fn children_section(children: &[Ticket], config: &Config) -> String {
    if children.is_empty() {
        return String::new();
    }
    let id_w = children
        .iter()
        .map(|t| config.bare(&t.id).len())
        .max()
        .unwrap_or(0);
    let status_w = children
        .iter()
        .map(|t| t.status.as_deref().unwrap_or("-").len())
        .max()
        .unwrap_or(0);
    let mut out = String::from("\nChildren:\n");
    for t in children {
        out.push_str(&format!(
            "  {:id_w$}  {:status_w$}  {}\n",
            config.bare(&t.id),
            t.status.as_deref().unwrap_or("-"),
            t.title
        ));
    }
    out
}

/// Each of a ticket's blockers by name, with the ticket it names if any.
fn blockers_of(t: &Ticket, all: &[Ticket]) -> Vec<(String, Option<Ticket>)> {
    t.blocked_by
        .iter()
        .map(|b| {
            let found = all.iter().find(|o| o.id.eq_ignore_ascii_case(b)).cloned();
            (b.clone(), found)
        })
        .collect()
}

/// What `tk show` prints after a ticket's children: what it waits on and
/// what waits on it, each with its status, by bare name. Nothing for a
/// ticket with neither.
fn blockers_section(
    blockers: &[(String, Option<Ticket>)],
    blocks: &[Ticket],
    config: &Config,
) -> String {
    let rows: Vec<(&str, &str, &str)> = blockers
        .iter()
        .map(|(name, t)| match t {
            Some(t) => (
                config.bare(&t.id),
                t.status.as_deref().unwrap_or("-"),
                t.title.as_str(),
            ),
            None => (config.bare(name), "-", "(no such ticket)"),
        })
        .chain(blocks.iter().map(|t| {
            (
                config.bare(&t.id),
                t.status.as_deref().unwrap_or("-"),
                t.title.as_str(),
            )
        }))
        .collect();
    let id_w = rows.iter().map(|r| r.0.len()).max().unwrap_or(0);
    let status_w = rows.iter().map(|r| r.1.len()).max().unwrap_or(0);
    let mut out = String::new();
    for (heading, part) in [
        ("Blocked by", &rows[..blockers.len()]),
        ("Blocks", &rows[blockers.len()..]),
    ] {
        if part.is_empty() {
            continue;
        }
        out.push_str(&format!("\n{heading}:\n"));
        for (id, status, title) in part {
            out.push_str(&format!("  {id:id_w$}  {status:status_w$}  {title}\n"));
        }
    }
    out
}

/// What `tk blocked` prints: the list's rows, each followed by the open
/// tickets it waits on.
fn blocked_table(
    blocked: &[(Ticket, Vec<String>)],
    config: &Config,
    shorts: &Shorts,
    color: Color,
) -> String {
    let tickets: Vec<Ticket> = blocked.iter().map(|(t, _)| t.clone()).collect();
    table(&tickets, config, shorts, color)
        .lines()
        .zip(blocked)
        .map(|(row, (_, by))| format!("{row}  ← {}\n", config.bare_list(by)))
        .collect()
}

/// What `tk claims` prints: each claim's bare name, holder, when it was
/// claimed and title, then its last note indented below.
fn claims_table(claims: &[Claim], config: &Config) -> String {
    let w = |f: &dyn Fn(&Claim) -> usize| claims.iter().map(f).max().unwrap_or(0);
    let id_w = w(&|c| config.bare(&c.ticket.id).len());
    let who_w = w(&|c| c.ticket.assignee.as_deref().unwrap_or("").len());
    let when_w = w(&|c| c.ticket.claimed.as_deref().unwrap_or("-").len());
    let mut out = String::new();
    for c in claims {
        let stale = if c.stale { "  (stale)" } else { "" };
        out.push_str(&format!(
            "{:id_w$}  {:who_w$}  {:when_w$}  {}{stale}\n",
            config.bare(&c.ticket.id),
            c.ticket.assignee.as_deref().unwrap_or(""),
            c.ticket.claimed.as_deref().unwrap_or("-"),
            c.ticket.title,
        ));
        if let Some(n) = &c.last_note {
            out.push_str(&format!("{:id_w$}  last note: {n}\n", ""));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tickets DCV-kkkk at p0 and DCV-llll with no priority, read back
    /// from a temporary folder.
    fn tickets() -> Vec<Ticket> {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::starter("DCV");
        config.priorities = vec!["p0".into(), "p1".into()];
        std::fs::write(
            dir.path().join(config::FILE),
            toml::to_string(&config).unwrap(),
        )
        .unwrap();
        let folder = Folder::open(dir.path()).unwrap();
        for (name, priority) in [("kkkk", Some("p0")), ("llll", None)] {
            let new = NewTicket {
                title: "Title",
                kind: "bug",
                status: None,
                priority,
                tags: &[],
                body: "",
                parent: None,
            };
            folder.create(&new, &mut || name.to_owned()).unwrap();
        }
        folder.list(Scope::All).unwrap()
    }

    #[test]
    fn the_table_shows_priorities_only_where_the_folder_has_them() {
        let tickets = tickets();
        let shorts = Shorts::new(&Config::starter("DCV"), &tickets);
        let table =
            |tickets: &[Ticket], config: &Config| table(tickets, config, &shorts, Color::Off);
        let mut config = Config::starter("DCV");
        assert_eq!(
            table(&tickets, &config),
            "kkkk  todo  bug  Title\nllll  todo  bug  Title\n"
        );
        config.priorities = vec!["p0".into(), "p1".into()];
        assert_eq!(
            table(&tickets, &config),
            "kkkk  todo  p0  bug  Title\nllll  todo  -   bug  Title\n"
        );
    }

    #[test]
    fn json_keeps_full_names_where_the_table_shows_them_bare() {
        let tickets = tickets();
        let config = Config::starter("DCV");
        let shorts = Shorts::new(&config, &tickets);
        let v = with_short(&tickets[0], &shorts).unwrap();
        assert_eq!(v["id"], "DCV-kkkk");
        assert_eq!(v["short"], "k");
        assert!(v["path"].as_str().unwrap().ends_with("DCV-kkkk Title.md"));
        let table = table(&tickets, &config, &shorts, Color::Off);
        assert!(table.starts_with("kkkk  "), "{table}");
        assert!(!table.contains("DCV-"), "{table}");
    }

    #[test]
    fn show_lists_children_with_their_statuses() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(config::FILE),
            toml::to_string(&Config::starter("DCV")).unwrap(),
        )
        .unwrap();
        let note = |name: &str, front: &str| {
            let id = name.split(' ').next().unwrap();
            std::fs::write(
                dir.path().join(format!("{name}.md")),
                format!("---\nid: {id}\n{front}---\n"),
            )
            .unwrap();
        };
        note("DCV-kkkk Code review", "status: doing\n");
        note(
            "DCV-llll Review page",
            "status: todo\ncreated: 2026-12-01T00:00:00Z\nparent: \"[[DCV-kkkk Code review]]\"\n",
        );
        note(
            "DCV-mmmm Threads",
            "status: done\ncreated: 2026-12-02T00:00:00Z\nparent: \"[[DCV-kkkk Code review]]\"\n",
        );
        let folder = Folder::open(dir.path()).unwrap();
        assert_eq!(
            children_section(&folder.children("DCV-kkkk").unwrap(), &folder.config),
            "\nChildren:\n  llll  todo  Review page\n  mmmm  done  Threads\n"
        );
        assert_eq!(
            children_section(&folder.children("DCV-llll").unwrap(), &folder.config),
            ""
        );
    }

    #[test]
    fn show_lists_blockers_and_what_a_ticket_blocks() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(config::FILE),
            toml::to_string(&Config::starter("DCV")).unwrap(),
        )
        .unwrap();
        let note = |name: &str, front: &str| {
            let id = name.split(' ').next().unwrap();
            std::fs::write(
                dir.path().join(format!("{name}.md")),
                format!("---\nid: {id}\n{front}---\n"),
            )
            .unwrap();
        };
        note("DCV-kkkk Base", "status: done\n");
        note(
            "DCV-llll Middle",
            "status: todo\nblocked_by:\n  - \"[[DCV-kkkk Base]]\"\n  - \"[[DCV-zzzz Gone]]\"\n",
        );
        note(
            "DCV-mmmm Top",
            "status: todo\nblocked_by:\n  - \"[[DCV-llll Middle]]\"\n",
        );
        let folder = Folder::open(dir.path()).unwrap();
        let all = folder.list(Scope::All).unwrap();
        let middle = folder.find("llll").unwrap();
        assert_eq!(
            blockers_section(
                &blockers_of(&middle, &all),
                &folder.blocks(&middle.id).unwrap(),
                &folder.config
            ),
            "\nBlocked by:\n  kkkk  done  Base\n  zzzz  -     (no such ticket)\n\nBlocks:\n  mmmm  todo  Top\n"
        );
        let base = folder.find("kkkk").unwrap();
        assert_eq!(
            blockers_section(&blockers_of(&base, &all), &[], &folder.config),
            ""
        );

        let shorts = Shorts::new(&folder.config, &all);
        let blocked = folder.blocked().unwrap();
        assert_eq!(
            blocked_table(&blocked, &folder.config, &shorts, Color::Off),
            "llll  todo  -  Middle  ← zzzz\nmmmm  todo  -  Top  ← llll\n"
        );
    }

    #[test]
    fn prime_prints_nothing_without_a_ticket_folder() {
        let cwd = tempfile::tempdir().unwrap();
        assert_eq!(prime(None, cwd.path(), &Folders::default()).unwrap(), "");
        // A folder that's found is summarised, and a broken one still fails.
        std::fs::write(
            cwd.path().join(config::FILE),
            toml::to_string(&Config::starter("DCV")).unwrap(),
        )
        .unwrap();
        let got = prime(None, cwd.path(), &Folders::default()).unwrap();
        assert!(got.starts_with("# Tickets: DCV\n"), "{got}");
        std::fs::write(cwd.path().join(config::FILE), "prefix = \"\"\n").unwrap();
        assert!(prime(None, cwd.path(), &Folders::default()).is_err());
    }

    #[test]
    fn claims_show_holder_time_and_last_note() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(config::FILE),
            toml::to_string(&Config::starter("DCV")).unwrap(),
        )
        .unwrap();
        std::fs::write(
            dir.path().join("DCV-kkkk Job.md"),
            "---\nid: DCV-kkkk\nstatus: doing\nassignee: claude-2\nclaimed: 2026-12-01T00:00:00Z\n---\n\n## Notes\n\n- 2026-12-01 09:00 claude-2: Started.\n",
        )
        .unwrap();
        let folder = Folder::open(dir.path()).unwrap();
        let now: jiff::Timestamp = "2026-12-04T00:00:00Z".parse().unwrap();
        assert_eq!(
            claims_table(&folder.claims_at(now).unwrap(), &folder.config),
            "kkkk  claude-2  2026-12-01T00:00:00Z  Job  (stale)\n      last note: 2026-12-01 09:00 claude-2: Started.\n"
        );
    }

    #[test]
    fn a_refused_claim_exits_3_and_other_errors_2() {
        // Regression: a claim conflict exited 2, like a usage error.
        let refused = anyhow::Error::new(Refused("DCV-kkkk is claimed by a".into()));
        assert_eq!(exit_code(&refused), ExitCode::from(3));
        assert_eq!(exit_code(&anyhow::anyhow!("no ticket")), ExitCode::from(2));
    }
}
