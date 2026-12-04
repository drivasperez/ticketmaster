use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use serde_json::json;
use ticketmaster::config::{self, Config, Folders};
use ticketmaster::folder::{Fix, Folder, NewTicket, Scope, Template, Ticket};
use ticketmaster::id;
use ticketmaster::short::{Color, Shorts};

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
        /// FIELD=VALUE pairs; tags takes a comma-separated list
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
        /// Who is writing it, such as claude-2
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
        /// What ticket names start with, such as DCV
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
    Ui,
    /// Print the instructions for agents
    Skill,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("tk: {e:#}");
            ExitCode::from(2)
        }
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
        Command::Ui => ticketmaster::ui::run(open()?)?,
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
            let here = config::repo_root(&cwd).unwrap_or(cwd.clone());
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
            json,
        } => {
            let folder = open()?;
            for p in &priority {
                folder.config.check_priority(p)?;
            }
            let parent = parent.map(|p| folder.find(&p)).transpose()?;
            let scope = if all || !status.is_empty() {
                Scope::All
            } else {
                Scope::Open
            };
            let tickets: Vec<Ticket> = folder
                .list(scope)?
                .into_iter()
                .filter(|t| {
                    status.is_empty() || t.status.as_ref().is_some_and(|s| status.contains(s))
                })
                .filter(|t| kind.is_empty() || t.kind.as_ref().is_some_and(|k| kind.contains(k)))
                .filter(|t| {
                    priority.is_empty() || t.priority.as_ref().is_some_and(|p| priority.contains(p))
                })
                .filter(|t| {
                    parent.as_ref().is_none_or(|p| {
                        t.parent
                            .as_ref()
                            .is_some_and(|tp| tp.eq_ignore_ascii_case(&p.id))
                    })
                })
                .collect();
            let shorts = Shorts::of(&folder)?;
            if json {
                let tickets = tickets
                    .iter()
                    .map(|t| with_short(t, &shorts))
                    .collect::<anyhow::Result<Vec<_>>>()?;
                println!("{}", serde_json::to_string_pretty(&tickets)?);
            } else {
                print_table(&tickets, &folder.config, &shorts, Color::detect());
            }
        }
        Command::Show { ticket, json } => {
            let folder = open()?;
            let t = folder.find(&ticket)?;
            let text = std::fs::read_to_string(&t.path)?;
            let shorts = Shorts::of(&folder)?;
            let children = folder.children(&t.id)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "ticket": with_short(&t, &shorts)?,
                        "text": text,
                        "children": children
                    }))?
                );
            } else {
                println!("{}", shorts.paint_path(&t.path, &t.id, Color::detect()));
                print!("{text}");
                print!("{}", children_section(&children));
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
            for c in &set.changes {
                let from = c.from.as_deref().unwrap_or("(none)");
                println!("{} {}: {from} → {}", set.ticket.id, c.field, c.to);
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
            let t = folder.note(
                &ticket,
                author.as_deref(),
                &text,
                &ticketmaster::folder::note_stamp(),
            )?;
            println!("{} {}", t.id, t.path.display());
        }
        Command::Doctor { fix, json } => {
            let folder = open()?;
            let fix = if fix { Fix::Apply } else { Fix::Report };
            let renamed = match fix {
                Fix::Apply => folder.fix(&mut id::draw)?,
                Fix::Report => vec![],
            };
            let problems = folder.problems()?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &json!({ "renamed": renamed, "problems": problems })
                    )?
                );
            } else {
                for r in &renamed {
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
                if problems.is_empty() && renamed.is_empty() {
                    println!("All well.");
                }
            }
            if !problems.is_empty() {
                return Ok(ExitCode::from(1));
            }
        }
        Command::Adopt { path, kind } => {
            let folder = open()?;
            let t = folder.adopt(&path, kind.as_deref(), &mut id::draw)?;
            println!("{} {}", t.id, t.path.display());
        }
    }
    Ok(ExitCode::SUCCESS)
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
    let id_w = w(&|t| t.id.len());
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
        let pad = " ".repeat(id_w - t.id.len());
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

/// What `tk show` prints after a parent's note: each child's name, status
/// and title, indented under a heading. Nothing for a ticket with none.
fn children_section(children: &[Ticket]) -> String {
    if children.is_empty() {
        return String::new();
    }
    let id_w = children.iter().map(|t| t.id.len()).max().unwrap_or(0);
    let status_w = children
        .iter()
        .map(|t| t.status.as_deref().unwrap_or("-").len())
        .max()
        .unwrap_or(0);
    let mut out = String::from("\nChildren:\n");
    for t in children {
        out.push_str(&format!(
            "  {:id_w$}  {:status_w$}  {}\n",
            t.id,
            t.status.as_deref().unwrap_or("-"),
            t.title
        ));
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
        let shorts = Shorts::new("DCV", &tickets);
        let table =
            |tickets: &[Ticket], config: &Config| table(tickets, config, &shorts, Color::Off);
        let mut config = Config::starter("DCV");
        assert_eq!(
            table(&tickets, &config),
            "DCV-kkkk  todo  bug  Title\nDCV-llll  todo  bug  Title\n"
        );
        config.priorities = vec!["p0".into(), "p1".into()];
        assert_eq!(
            table(&tickets, &config),
            "DCV-kkkk  todo  p0  bug  Title\nDCV-llll  todo  -   bug  Title\n"
        );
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
            children_section(&folder.children("DCV-kkkk").unwrap()),
            "\nChildren:\n  DCV-llll  todo  Review page\n  DCV-mmmm  done  Threads\n"
        );
        assert_eq!(children_section(&folder.children("DCV-llll").unwrap()), "");
    }
}
