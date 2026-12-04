//! The shortest unique prefix of each ticket's name, and printing it as jj
//! prints change IDs: that part bold magenta, the rest of the letters grey.
//!
//! The prefix is the shortest one `Folder::find` accepts. As jj passes over
//! hidden commits, an open ticket's prefix is worked out among the open
//! tickets only, since `find` takes the one open ticket a prefix names; a
//! closed ticket's is worked out among every ticket.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::IsTerminal;
use std::path::Path;

use crate::config::Config;
use crate::folder::{Folder, Ticket};
use crate::id;

/// How many letters of each ticket's name part to type.
#[derive(Debug, Clone, Default)]
pub struct Shorts {
    prefix: String,
    /// Lowercased id to the length of its shortest unique prefix.
    lens: HashMap<String, usize>,
}

impl Shorts {
    /// The shortest unique prefixes in a folder.
    pub fn of(folder: &Folder) -> anyhow::Result<Shorts> {
        let tickets = folder.scan()?.tickets;
        Ok(Shorts::new(&folder.config, &tickets))
    }

    /// The shortest unique prefixes among `tickets`, which should be every
    /// ticket in the folder: an open ticket's among the open ones, a
    /// closed ticket's among them all.
    pub fn new(config: &Config, tickets: &[Ticket]) -> Shorts {
        let prefix = &config.prefix;
        let ids: Vec<String> = tickets.iter().map(|t| t.id.to_ascii_lowercase()).collect();
        let parts: Vec<&str> = ids.iter().map(|i| id::suffix(prefix, i)).collect();
        let open: Vec<bool> = tickets
            .iter()
            .map(|t| !config.is_closed(t.status.as_deref()))
            .collect();
        let lens = (0..parts.len()).map(|i| {
            let others: Vec<&str> = (0..parts.len())
                .filter(|&j| j != i && (open[j] || !open[i]))
                .map(|j| parts[j])
                .collect();
            id::unique_len(parts[i], &others)
        });
        Shorts {
            prefix: prefix.to_owned(),
            lens: ids.iter().cloned().zip(lens).collect(),
        }
    }

    /// A name split into what comes before the letters, the letters to
    /// type, and the rest: `DCV-kqzv` gives `DCV-`, `kq`, `zv`. A numbered
    /// name, or one not in the folder, is all head.
    pub fn split<'a>(&self, name: &'a str) -> (&'a str, &'a str, &'a str) {
        let part = id::suffix(&self.prefix, name);
        let head = &name[..name.len() - part.len()];
        match self.lens.get(&name.to_ascii_lowercase()) {
            Some(&n) if !id::is_number(part) && part.is_char_boundary(n) => {
                (head, &part[..n], &part[n..])
            }
            _ => (name, "", ""),
        }
    }

    /// The letters to type for a name, such as `kq`; none for a numbered
    /// name or one not in the folder.
    pub fn short<'a>(&self, name: &'a str) -> Option<&'a str> {
        match self.split(name) {
            (_, "", _) => None,
            (_, short, _) => Some(short),
        }
    }

    /// The name, with its short part highlighted when `color` is on.
    pub fn paint(&self, name: &str, color: Color) -> String {
        match (color, self.split(name)) {
            (Color::Off, _) | (_, (_, "", _)) => name.to_owned(),
            (Color::On, (head, short, rest)) => {
                let mut out = format!("{head}{MAGENTA_BOLD}{short}{RESET}");
                if !rest.is_empty() {
                    out.push_str(&format!("{GREY}{rest}{RESET}"));
                }
                out
            }
        }
    }

    /// A ticket's path, with the name at the start of its file name painted.
    pub fn paint_path(&self, path: &Path, name: &str, color: Color) -> String {
        let shown = path.display().to_string();
        let file = path
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default();
        match file.strip_prefix(name) {
            Some(rest) if color == Color::On && shown.ends_with(&file) => format!(
                "{}{}{rest}",
                &shown[..shown.len() - file.len()],
                self.paint(name, color)
            ),
            _ => shown,
        }
    }
}

const MAGENTA_BOLD: &str = "\x1b[1;35m";
const GREY: &str = "\x1b[90m";
const RESET: &str = "\x1b[0m";

/// Whether to print in colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Color {
    On,
    Off,
}

/// Where standard output goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stdout {
    Terminal,
    Other,
}

impl Color {
    /// Colour when stdout is a terminal and `NO_COLOR` isn't set.
    pub fn detect() -> Color {
        let stdout = if std::io::stdout().is_terminal() {
            Stdout::Terminal
        } else {
            Stdout::Other
        };
        Color::choose(stdout, std::env::var_os("NO_COLOR"))
    }

    /// Colour for a terminal, unless `NO_COLOR` is set to anything but the
    /// empty string (as no-color.org asks).
    pub fn choose(stdout: Stdout, no_color: Option<OsString>) -> Color {
        match (stdout, no_color) {
            (Stdout::Terminal, None) => Color::On,
            (Stdout::Terminal, Some(v)) if v.is_empty() => Color::On,
            _ => Color::Off,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn tickets(ids: &[&str]) -> Vec<Ticket> {
        ids.iter()
            .map(|id| {
                let path = PathBuf::from(format!("/t/{id} Title.md"));
                crate::folder::read_ticket(&path, &format!("---\nid: {id}\n---\n")).unwrap()
            })
            .collect()
    }

    fn dcv() -> Config {
        Config::starter("DCV")
    }

    #[test]
    fn closed_tickets_dont_lengthen_an_open_ones_prefix() {
        let mut tickets = tickets(&["DCV-kqzv", "DCV-kqab", "DCV-kxyz", "DCV-lmno"]);
        // DCV-kqab and DCV-lmno are done.
        tickets[1].status = Some("done".into());
        tickets[3].status = Some("done".into());
        let shorts = Shorts::new(&dcv(), &tickets);
        // Among open tickets, kq names DCV-kqzv alone.
        assert_eq!(shorts.short("DCV-kqzv"), Some("kq"));
        assert_eq!(shorts.short("DCV-kxyz"), Some("kx"));
        // A closed ticket's prefix still sets it apart from every ticket.
        assert_eq!(shorts.short("DCV-kqab"), Some("kqa"));
        assert_eq!(shorts.short("DCV-lmno"), Some("l"));
    }

    #[test]
    fn names_split_at_their_shortest_unique_prefix() {
        let shorts = Shorts::new(
            &dcv(),
            &tickets(&["DCV-kqzv", "DCV-kqab", "DCV-lmno", "DCV-42"]),
        );
        assert_eq!(shorts.split("DCV-kqzv"), ("DCV-", "kqz", "v"));
        assert_eq!(shorts.split("dcv-KQAB"), ("dcv-", "KQA", "B"));
        assert_eq!(shorts.split("DCV-lmno"), ("DCV-", "l", "mno"));
        assert_eq!(shorts.split("DCV-42"), ("DCV-42", "", ""));
        assert_eq!(shorts.short("DCV-42"), None);
        assert_eq!(shorts.short("DCV-zzzz"), None);
        assert_eq!(shorts.short("DCV-lmno"), Some("l"));
    }

    #[test]
    fn a_folder_of_one_ticket_uses_one_letter() {
        let shorts = Shorts::new(&dcv(), &tickets(&["DCV-kqzv"]));
        assert_eq!(shorts.short("DCV-kqzv"), Some("k"));
    }

    #[test]
    fn paint_colours_the_short_part_only_when_on() {
        let shorts = Shorts::new(&dcv(), &tickets(&["DCV-kqzv", "DCV-42"]));
        assert_eq!(shorts.paint("DCV-kqzv", Color::Off), "DCV-kqzv");
        assert_eq!(
            shorts.paint("DCV-kqzv", Color::On),
            "DCV-\x1b[1;35mk\x1b[0m\x1b[90mqzv\x1b[0m"
        );
        assert_eq!(shorts.paint("DCV-42", Color::On), "DCV-42");
        let path = Path::new("/t/DCV-kqzv Title.md");
        assert_eq!(
            shorts.paint_path(path, "DCV-kqzv", Color::Off),
            "/t/DCV-kqzv Title.md"
        );
        assert_eq!(
            shorts.paint_path(path, "DCV-kqzv", Color::On),
            "/t/DCV-\x1b[1;35mk\x1b[0m\x1b[90mqzv\x1b[0m Title.md"
        );
    }

    #[test]
    fn colour_is_off_unless_a_terminal_without_no_color() {
        assert_eq!(Color::choose(Stdout::Terminal, None), Color::On);
        assert_eq!(Color::choose(Stdout::Terminal, Some("".into())), Color::On);
        assert_eq!(
            Color::choose(Stdout::Terminal, Some("1".into())),
            Color::Off
        );
        assert_eq!(Color::choose(Stdout::Other, None), Color::Off);
    }
}
