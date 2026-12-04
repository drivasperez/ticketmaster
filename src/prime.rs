//! `tk prime`: a short markdown summary of a ticket folder for an agent's
//! context, such as a Claude Code `SessionStart` hook prints, so the agent
//! starts knowing the state of the work instead of listing every ticket.

use crate::config::Config;
use crate::folder::{Claim, Folder, Scope, Ticket};

/// At most this many claimed tickets are listed; the rest are counted.
const CLAIMED_MAX: usize = 6;
/// At most this many ready tickets are listed, most important first.
const READY_MAX: usize = 10;
/// At most this many blocked tickets are listed; the rest are counted.
const BLOCKED_MAX: usize = 4;

/// The Claude Code settings that run `tk prime` when a session starts, for
/// a project's `.claude/settings.json`. tk prints it and never writes it.
pub const HOOK: &str = r#"{
  "hooks": {
    "SessionStart": [
      {
        "hooks": [
          { "type": "command", "command": "tk prime" }
        ]
      }
    ]
  }
}
"#;

/// The summary as of `now`: the folder and its rules, what's claimed and by
/// whom, the most important ready tickets, what's blocked, and where to
/// read more. It stays under about 40 lines however big the folder is.
pub fn summary_at(folder: &Folder, now: jiff::Timestamp) -> anyhow::Result<String> {
    let c = &folder.config;
    let open = folder.list(Scope::Open)?;
    let claims = folder.claims_at(now)?;
    let mut ready = folder.ready()?;
    // Ready is in list order (status, then priority, then age); rank by
    // priority first so the top ten are the most important.
    ready.sort_by_key(|t| c.priority_rank(t.priority.as_deref()));
    let blocked = folder.blocked()?;

    // A folder without a prefix goes by its directory's name.
    let title = if c.prefix.is_empty() {
        folder
            .dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    } else {
        c.prefix.clone()
    };
    let mut out = format!("# Tickets: {title}\n\n");
    out.push_str(&format!("Folder: {}\n", folder.dir.display()));
    if !c.prefix.is_empty() {
        out.push_str(&format!(
            "Names here leave out the prefix: `kqzv` is `{}-kqzv`, as you should write it outside tk.\n",
            c.prefix
        ));
    }
    let closed: Vec<&String> = c.statuses.iter().filter(|s| c.closed.contains(s)).collect();
    out.push_str(&format!(
        "Statuses: {} (closed: {}; new: {}; claimed: {}). Kinds: {}.",
        c.statuses.join(", "),
        join(&closed),
        c.new_status,
        c.claimed_status(),
        c.kinds.join(", "),
    ));
    if !c.priorities.is_empty() {
        out.push_str(&format!(
            " Priorities, most important first: {}.",
            c.priorities.join(", ")
        ));
    }
    out.push('\n');
    out.push_str(&format!(
        "{} open: {} claimed, {} ready, {} blocked.\n",
        open.len(),
        claims.len(),
        ready.len(),
        blocked.len()
    ));

    section(
        &mut out,
        "Claimed",
        &claims,
        CLAIMED_MAX,
        "tk claims",
        |claim: &Claim| claim_line(c, claim),
    );
    section(
        &mut out,
        "Ready",
        &ready,
        READY_MAX,
        "tk ready",
        |t: &Ticket| ticket_line(c, t),
    );
    section(
        &mut out,
        "Blocked",
        &blocked,
        BLOCKED_MAX,
        "tk blocked",
        |(t, by): &(Ticket, Vec<String>)| format!("{} ← {}", ticket_line(c, t), c.bare_list(by)),
    );

    out.push_str(
        "\nClaim a ticket with `tk claim ID --as NAME` before starting on it, and record \
         progress with `tk note`. Run `tk skill` for how to use tk.\n",
    );
    Ok(out)
}

pub fn summary(folder: &Folder) -> anyhow::Result<String> {
    summary_at(folder, jiff::Timestamp::now())
}

/// A heading and up to `max` bullets, then a count of the rest and the
/// command that lists them all. Nothing for an empty section.
fn section<T>(
    out: &mut String,
    heading: &str,
    items: &[T],
    max: usize,
    more: &str,
    line: impl Fn(&T) -> String,
) {
    if items.is_empty() {
        return;
    }
    out.push_str(&format!("\n## {heading}\n\n"));
    for item in items.iter().take(max) {
        out.push_str(&format!("- {}\n", line(item)));
    }
    if items.len() > max {
        out.push_str(&format!("- and {} more: `{more}`\n", items.len() - max));
    }
}

fn join(items: &[&String]) -> String {
    if items.is_empty() {
        return "none".into();
    }
    items
        .iter()
        .map(|s| s.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// `ID [priority] kind: Title`, the name bare.
fn ticket_line(config: &Config, t: &Ticket) -> String {
    let mut s = config.bare(&t.id).to_owned();
    for part in [t.priority.as_deref(), t.kind.as_deref()]
        .into_iter()
        .flatten()
    {
        s.push(' ');
        s.push_str(part);
    }
    format!("{s}: {}", t.title)
}

/// `ID by NAME since WHEN: Title`, marked when it looks abandoned, the name
/// bare.
fn claim_line(config: &Config, c: &Claim) -> String {
    let t = &c.ticket;
    let since = t
        .claimed
        .as_deref()
        .map(|w| format!(" since {w}"))
        .unwrap_or_default();
    let stale = if c.stale { " (stale)" } else { "" };
    format!(
        "{} by {}{since}{stale}: {}",
        config.bare(&t.id),
        t.assignee.as_deref().unwrap_or("-"),
        t.title
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config;

    fn folder(dir: &std::path::Path, config: &Config) -> Folder {
        std::fs::write(dir.join(config::FILE), toml::to_string(config).unwrap()).unwrap();
        Folder::open(dir).unwrap()
    }

    fn note(dir: &std::path::Path, name: &str, front: &str) {
        let id = name.split(' ').next().unwrap();
        std::fs::write(
            dir.join(format!("{name}.md")),
            format!("---\nid: {id}\nkind: feature\n{front}---\n"),
        )
        .unwrap();
    }

    #[test]
    fn lists_claimed_ready_and_blocked_tickets() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::starter("DCV");
        config.priorities = vec!["p0".into(), "p1".into()];
        let folder = folder(dir.path(), &config);
        note(
            dir.path(),
            "DCV-kkkk Claimed",
            "status: doing\nassignee: claude-2\nclaimed: 2026-12-03T12:00:00Z\n",
        );
        note(
            dir.path(),
            "DCV-llll Old claim",
            "status: doing\nassignee: claude-3\nclaimed: 2026-11-01T00:00:00Z\n",
        );
        note(
            dir.path(),
            "DCV-mmmm Less important",
            "status: todo\npriority: p1\ncreated: 2026-11-01T00:00:00Z\n",
        );
        note(
            dir.path(),
            "DCV-nnnn More important",
            "status: todo\npriority: p0\ncreated: 2026-12-01T00:00:00Z\n",
        );
        note(
            dir.path(),
            "DCV-oooo Waiting",
            "status: todo\nblocked_by:\n  - \"[[DCV-mmmm Less important]]\"\n",
        );
        note(dir.path(), "DCV-pppp Finished", "status: done\n");
        let now: jiff::Timestamp = "2026-12-04T00:00:00Z".parse().unwrap();
        let got = summary_at(&folder, now).unwrap();
        let want = format!(
            "# Tickets: DCV\n\n\
             Folder: {}\n\
             Names here leave out the prefix: `kqzv` is `DCV-kqzv`, as you should write it outside tk.\n\
             Statuses: draft, todo, doing, done (closed: done; new: todo; claimed: doing). \
             Kinds: bug, feature, design. Priorities, most important first: p0, p1.\n\
             5 open: 2 claimed, 2 ready, 1 blocked.\n\
             \n## Claimed\n\n\
             - kkkk by claude-2 since 2026-12-03T12:00:00Z: Claimed\n\
             - llll by claude-3 since 2026-11-01T00:00:00Z (stale): Old claim\n\
             \n## Ready\n\n\
             - nnnn p0 feature: More important\n\
             - mmmm p1 feature: Less important\n\
             \n## Blocked\n\n\
             - oooo feature: Waiting ← mmmm\n\
             \nClaim a ticket with `tk claim ID --as NAME` before starting on it, and record \
             progress with `tk note`. Run `tk skill` for how to use tk.\n",
            folder.dir.display()
        );
        assert_eq!(got, want);
    }

    #[test]
    fn leaves_out_empty_sections() {
        let dir = tempfile::tempdir().unwrap();
        let folder = folder(dir.path(), &Config::starter("DCV"));
        let got = summary_at(&folder, jiff::Timestamp::now()).unwrap();
        assert!(got.contains("0 open: 0 claimed, 0 ready, 0 blocked.\n"));
        assert!(!got.contains("##"), "{got}");
        assert!(!got.contains("Priorities"), "{got}");
    }

    #[test]
    fn a_folder_without_a_prefix_goes_by_its_directory() {
        let dir = tempfile::tempdir().unwrap();
        let tickets = dir.path().join("Tickets");
        std::fs::create_dir(&tickets).unwrap();
        let folder = folder(&tickets, &Config::starter(""));
        note(&tickets, "kkkk Ready one", "status: todo\n");
        let got = summary_at(&folder, jiff::Timestamp::now()).unwrap();
        assert!(got.starts_with("# Tickets: Tickets\n"), "{got}");
        assert!(!got.contains("leave out the prefix"), "{got}");
        assert!(got.contains("- kkkk feature: Ready one\n"), "{got}");
    }

    #[test]
    fn stays_short_on_a_big_folder() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::starter("DCV");
        config.priorities = vec!["p0".into(), "p1".into(), "p2".into()];
        let folder = folder(dir.path(), &config);
        for i in 0..500 {
            let p = ["p0", "p1", "p2"][i % 3];
            let front = match i % 4 {
                0 => format!(
                    "status: doing\npriority: {p}\nassignee: agent-{i}\nclaimed: 2026-12-03T00:00:00Z\n"
                ),
                1 => format!(
                    "status: todo\npriority: {p}\nblocked_by:\n  - \"[[DCV-{}]]\"\n",
                    i + 1
                ),
                2 => format!("status: todo\npriority: {p}\n"),
                _ => format!("status: done\npriority: {p}\n"),
            };
            note(dir.path(), &format!("DCV-{i} Ticket {i}"), &front);
        }
        let now: jiff::Timestamp = "2026-12-04T00:00:00Z".parse().unwrap();
        let got = summary_at(&folder, now).unwrap();
        let lines = got.lines().count();
        assert!(lines <= 40, "{lines} lines:\n{got}");
        assert!(
            got.contains("375 open: 125 claimed, 125 ready, 125 blocked.\n"),
            "{got}"
        );
        assert!(got.contains("- and 119 more: `tk claims`\n"), "{got}");
        assert!(got.contains("- and 115 more: `tk ready`\n"), "{got}");
        assert!(got.contains("- and 121 more: `tk blocked`\n"), "{got}");
        // The ten ready tickets shown are all of the top priority.
        let ready = got
            .split("## Ready")
            .nth(1)
            .unwrap()
            .split("##")
            .next()
            .unwrap();
        assert_eq!(ready.matches(" p0 ").count(), 10, "{ready}");
    }
}
