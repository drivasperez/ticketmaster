//! A ticket folder's rules, kept beside its tickets in `.tk.toml`, and how
//! tk finds the folder in the first place.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

use crate::id;

pub const FILE: &str = ".tk.toml";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// What every ticket's name starts with, such as `DCV`. Empty for a
    /// folder whose names never leave it: its names are just the letters,
    /// in file names too.
    pub prefix: String,
    /// The statuses a ticket may have, in the order lists sort them.
    pub statuses: Vec<String>,
    /// The statuses that count as closed, left out of `tk list` by default.
    #[serde(default = "default_closed")]
    pub closed: Vec<String>,
    /// The status a new ticket gets when none is given.
    pub new_status: String,
    /// The kinds a ticket may have.
    pub kinds: Vec<String>,
    /// Tags every ticket gets when it is created or adopted.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Text put at the end of every new ticket, such as a Related section.
    #[serde(default)]
    pub footer: Option<String>,
    /// The priorities a ticket may have, most important first. A folder
    /// without any doesn't use priorities.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub priorities: Vec<String>,
    /// The priority a new ticket gets when none is given; none if unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_priority: Option<String>,
    /// A new ticket's text by kind, which goes before the footer. `{body}`
    /// marks where the given body goes. A file `.tk/templates/<kind>.md`
    /// beside this config wins over an entry here.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub templates: BTreeMap<String, String>,
    /// The status `tk claim` gives a ticket. Default: the first status after
    /// `new_status` that isn't closed, such as `doing`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claimed_status: Option<String>,
    /// How long a claim may go without a note before `tk doctor` calls it
    /// probably abandoned, such as `"24h"` (the default) or `"2d"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_claim: Option<String>,
}

/// How long a claim lasts without a note when the config doesn't say.
pub const STALE_CLAIM: &str = "24h";

fn default_closed() -> Vec<String> {
    vec!["done".into()]
}

impl Config {
    /// A starting point for `tk init`.
    pub fn starter(prefix: &str) -> Config {
        Config {
            prefix: prefix.to_owned(),
            statuses: ["draft", "todo", "doing", "done"]
                .map(String::from)
                .to_vec(),
            closed: default_closed(),
            new_status: "todo".into(),
            kinds: ["bug", "feature", "design"].map(String::from).to_vec(),
            tags: vec![],
            footer: None,
            priorities: vec![],
            new_priority: None,
            templates: BTreeMap::new(),
            claimed_status: None,
            stale_claim: None,
        }
    }

    /// The status a claimed ticket gets: `claimed_status`, or else the first
    /// open status after `new_status`, or `new_status` if there is none.
    pub fn claimed_status(&self) -> &str {
        if let Some(s) = &self.claimed_status {
            return s;
        }
        let after = self
            .statuses
            .iter()
            .position(|s| *s == self.new_status)
            .map_or(0, |i| i + 1);
        self.statuses[after.min(self.statuses.len())..]
            .iter()
            .find(|s| !self.is_closed(Some(s)))
            .unwrap_or(&self.new_status)
    }

    /// A name as tk shows it inside this folder: without the folder's own
    /// prefix, so `DCV-kqzv` shows as `kqzv`. A name from another folder
    /// keeps its prefix.
    pub fn bare<'a>(&self, name: &'a str) -> &'a str {
        id::suffix(&self.prefix, name)
    }

    /// The names in a list as tk shows them, joined with commas.
    pub fn bare_list(&self, names: &[String]) -> String {
        names
            .iter()
            .map(|n| self.bare(n))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// How long a claim may go without a note before it looks abandoned.
    pub fn stale_claim(&self) -> anyhow::Result<jiff::SignedDuration> {
        let text = self.stale_claim.as_deref().unwrap_or(STALE_CLAIM);
        let span: jiff::Span = text
            .parse()
            .with_context(|| format!("stale_claim {text:?} isn't a duration such as \"24h\""))?;
        span.to_duration(jiff::SpanRelativeTo::days_are_24_hours())
            .with_context(|| format!("stale_claim {text:?} isn't a duration such as \"24h\""))
    }

    pub fn read(dir: &Path) -> anyhow::Result<Config> {
        let path = dir.join(FILE);
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("can't read {}", path.display()))?;
        let config: Config = toml::from_str(&text)
            .with_context(|| format!("can't understand {}", path.display()))?;
        config
            .validate()
            .with_context(|| format!("in {}", path.display()))?;
        Ok(config)
    }

    fn validate(&self) -> anyhow::Result<()> {
        if !self.prefix.chars().all(|c| c.is_ascii_alphanumeric()) {
            bail!("the prefix must be letters and digits, such as DCV, or empty");
        }
        if !self.statuses.contains(&self.new_status) {
            bail!("new_status {:?} isn't one of the statuses", self.new_status);
        }
        if let Some(c) = self.closed.iter().find(|c| !self.statuses.contains(c)) {
            bail!("closed status {c:?} isn't one of the statuses");
        }
        if self.kinds.is_empty() {
            bail!("there must be at least one kind");
        }
        if let Some(p) = &self.new_priority
            && !self.priorities.contains(p)
        {
            bail!("new_priority {p:?} isn't one of the priorities");
        }
        if let Some(k) = self.templates.keys().find(|k| !self.kinds.contains(k)) {
            bail!("there is a template for {k:?}, which isn't one of the kinds");
        }
        if let Some(s) = &self.claimed_status
            && (!self.statuses.contains(s) || self.is_closed(Some(s)))
        {
            bail!("claimed_status {s:?} isn't one of the open statuses");
        }
        self.stale_claim()?;
        Ok(())
    }

    pub fn check_status(&self, status: &str) -> anyhow::Result<()> {
        if !self.statuses.iter().any(|s| s == status) {
            bail!(
                "{status:?} isn't a status here. Use one of: {}",
                self.statuses.join(", ")
            );
        }
        Ok(())
    }

    pub fn check_kind(&self, kind: &str) -> anyhow::Result<()> {
        if !self.kinds.iter().any(|k| k == kind) {
            bail!(
                "{kind:?} isn't a kind here. Use one of: {}",
                self.kinds.join(", ")
            );
        }
        Ok(())
    }

    pub fn check_priority(&self, priority: &str) -> anyhow::Result<()> {
        if self.priorities.is_empty() {
            bail!(
                "this folder has no priorities; add `priorities = [...]` to its .tk.toml to use them"
            );
        }
        if !self.priorities.iter().any(|p| p == priority) {
            bail!(
                "{priority:?} isn't a priority here. Use one of: {}",
                self.priorities.join(", ")
            );
        }
        Ok(())
    }

    /// Where a priority sorts: most important first, and unknown and
    /// missing ones last. Every ticket ranks the same in a folder without
    /// priorities.
    pub fn priority_rank(&self, priority: Option<&str>) -> usize {
        priority
            .and_then(|p| self.priorities.iter().position(|x| x == p))
            .unwrap_or(self.priorities.len())
    }

    pub fn is_closed(&self, status: Option<&str>) -> bool {
        status.is_some_and(|s| self.closed.iter().any(|c| c == s))
    }

    /// Where a status sorts; unknown and missing ones go last.
    pub fn status_rank(&self, status: Option<&str>) -> usize {
        status
            .and_then(|s| self.statuses.iter().position(|x| x == s))
            .unwrap_or(self.statuses.len())
    }
}

/// The user's map from directories (such as a repository) to the ticket
/// folder that serves them, kept in `~/.config/tk/folders.toml`.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Folders {
    #[serde(default, rename = "folder")]
    pub folders: Vec<FolderFor>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderFor {
    /// A directory; the folder serves it and everything below it.
    #[serde(rename = "for")]
    pub for_dir: PathBuf,
    /// The ticket folder.
    pub dir: PathBuf,
}

impl Folders {
    pub fn path() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
        Some(base.join("tk").join("folders.toml"))
    }

    pub fn read(path: &Path) -> anyhow::Result<Folders> {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text)
                .with_context(|| format!("can't understand {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Folders::default()),
            Err(e) => Err(e).with_context(|| format!("can't read {}", path.display())),
        }
    }

    pub fn write(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, toml::to_string(self)?)
            .with_context(|| format!("can't write {}", path.display()))
    }

    /// The folder for `dir`: the entry for the deepest directory containing it.
    pub fn lookup(&self, dir: &Path) -> Option<&Path> {
        self.entry(dir).map(|f| f.dir.as_path())
    }

    fn entry(&self, dir: &Path) -> Option<&FolderFor> {
        self.folders
            .iter()
            .filter(|f| dir.starts_with(&f.for_dir))
            .max_by_key(|f| f.for_dir.components().count())
    }

    /// The folder for `dir`, as `lookup` finds it, but in a secondary jj
    /// workspace, one with no entry of its own is served as the same place
    /// in the repository's main workspace is, so one `tk use` serves every
    /// workspace of a repository.
    pub fn lookup_repo(&self, dir: &Path) -> Option<&Path> {
        if let Some(workspace) = repo_root(dir)
            && let Some(main) = main_workspace(&workspace)
            && !self
                .entry(dir)
                .is_some_and(|f| f.for_dir.starts_with(&workspace))
            && let Ok(inside) = dir.strip_prefix(&workspace)
            && let Some(found) = self.lookup(&main.join(inside))
        {
            return Some(found);
        }
        self.lookup(dir)
    }

    /// Records that `dir` is served by `folder`, replacing any entry for it.
    pub fn set(&mut self, dir: PathBuf, folder: PathBuf) {
        self.folders.retain(|f| f.for_dir != dir);
        self.folders.push(FolderFor {
            for_dir: dir,
            dir: folder,
        });
    }
}

/// The ticket folder to use: the one given, else the nearest directory at
/// or above `cwd` holding a `.tk.toml`, else the user's map for `cwd`.
pub fn find_folder(given: Option<&Path>, cwd: &Path, folders: &Folders) -> anyhow::Result<PathBuf> {
    if let Some(dir) = given {
        return Ok(dir.to_owned());
    }
    if let Some(dir) = cwd.ancestors().find(|d| d.join(FILE).is_file()) {
        return Ok(dir.to_owned());
    }
    if let Some(dir) = folders.lookup_repo(cwd) {
        return Ok(dir.to_owned());
    }
    bail!(
        "no ticket folder here. Pass --dir, set TK_DIR, run `tk use DIR` to name the folder for this directory, or `tk init` in a new one"
    )
}

/// The root of the repository containing `dir`, if any: the nearest
/// directory with a `.jj` or `.git`.
pub fn repo_root(dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .find(|d| d.join(".jj").exists() || d.join(".git").exists())
        .map(Path::to_owned)
}

/// The root of a repository's main workspace, when `root` is the root of
/// one of its secondary jj workspaces (as `jj workspace add` makes): there
/// `.jj/repo` is a file naming the main workspace's `.jj/repo` directory,
/// as an absolute path or one relative to the `.jj` directory. `None` for
/// a main workspace, a git repository or anything unreadable.
pub fn main_workspace(root: &Path) -> Option<PathBuf> {
    let jj = root.join(".jj");
    let pointer = jj.join("repo");
    if !pointer.is_file() {
        return None;
    }
    let target = std::fs::read_to_string(&pointer).ok()?;
    let repo = std::fs::canonicalize(jj.join(target.trim())).ok()?;
    if !repo.ends_with(".jj/repo") {
        return None;
    }
    repo.parent()?.parent().map(Path::to_owned)
}

/// What `tk use` records a folder against for `dir`: the root of its
/// repository, or of the repository's main workspace when `dir` is in a
/// secondary jj workspace, so every workspace shares it; or `dir` itself
/// outside a repository.
pub fn use_root(dir: &Path) -> PathBuf {
    match repo_root(dir) {
        Some(root) => main_workspace(&root).unwrap_or(root),
        None => dir.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_config_is_read_and_checked() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(FILE),
            "prefix = \"DCV\"\nstatuses = [\"todo\", \"done\"]\nnew_status = \"todo\"\nkinds = [\"bug\"]\n",
        )
        .unwrap();
        let config = Config::read(dir.path()).unwrap();
        assert_eq!(config.closed, ["done"]);
        assert!(
            config
                .check_status("doing")
                .unwrap_err()
                .to_string()
                .contains("todo, done")
        );
        assert!(config.check_kind("bug").is_ok());

        std::fs::write(
            dir.path().join(FILE),
            "prefix = \"DCV\"\nstatuses = [\"todo\"]\nnew_status = \"open\"\nkinds = [\"bug\"]\n",
        )
        .unwrap();
        let err = format!("{:#}", Config::read(dir.path()).unwrap_err());
        assert!(err.contains("new_status \"open\""), "{err}");
    }

    #[test]
    fn priorities_are_optional_and_checked() {
        let dir = tempfile::tempdir().unwrap();
        let base = "prefix = \"DCV\"\nstatuses = [\"todo\", \"done\"]\nnew_status = \"todo\"\nkinds = [\"bug\"]\n";
        std::fs::write(dir.path().join(FILE), base).unwrap();
        let config = Config::read(dir.path()).unwrap();
        assert!(config.priorities.is_empty());
        assert!(config.check_priority("p1").is_err());
        assert_eq!(config.priority_rank(Some("p1")), config.priority_rank(None));
        assert!(!toml::to_string(&config).unwrap().contains("priorit"));

        std::fs::write(
            dir.path().join(FILE),
            format!("{base}priorities = [\"p0\", \"p1\", \"p2\"]\nnew_priority = \"p2\"\n"),
        )
        .unwrap();
        let config = Config::read(dir.path()).unwrap();
        assert!(config.check_priority("p0").is_ok());
        let err = config.check_priority("urgent").unwrap_err().to_string();
        assert!(err.contains("p0, p1, p2"), "{err}");
        assert!(config.priority_rank(Some("p0")) < config.priority_rank(Some("p2")));
        assert!(config.priority_rank(Some("p2")) < config.priority_rank(None));

        std::fs::write(
            dir.path().join(FILE),
            format!("{base}priorities = [\"p0\"]\nnew_priority = \"p9\"\n"),
        )
        .unwrap();
        let err = format!("{:#}", Config::read(dir.path()).unwrap_err());
        assert!(err.contains("new_priority \"p9\""), "{err}");
    }

    #[test]
    fn templates_are_read_by_kind_and_must_name_a_kind() {
        let dir = tempfile::tempdir().unwrap();
        let base = "prefix = \"DCV\"\nstatuses = [\"todo\", \"done\"]\nnew_status = \"todo\"\nkinds = [\"bug\"]\n";
        std::fs::write(
            dir.path().join(FILE),
            format!("{base}[templates]\nbug = \"## Steps\\n\\n{{body}}\"\n"),
        )
        .unwrap();
        let config = Config::read(dir.path()).unwrap();
        assert_eq!(config.templates["bug"], "## Steps\n\n{body}");

        std::fs::write(
            dir.path().join(FILE),
            format!("{base}[templates]\ndesign = \"x\"\n"),
        )
        .unwrap();
        let err = format!("{:#}", Config::read(dir.path()).unwrap_err());
        assert!(err.contains("template for \"design\""), "{err}");
    }

    #[test]
    fn the_prefix_may_be_empty_but_not_punctuation() {
        let dir = tempfile::tempdir().unwrap();
        let rest = "statuses = [\"todo\", \"done\"]\nnew_status = \"todo\"\nkinds = [\"bug\"]\n";
        std::fs::write(dir.path().join(FILE), format!("prefix = \"\"\n{rest}")).unwrap();
        let config = Config::read(dir.path()).unwrap();
        assert_eq!(config.bare("kqzv"), "kqzv");
        std::fs::write(dir.path().join(FILE), format!("prefix = \"D-V\"\n{rest}")).unwrap();
        assert!(Config::read(dir.path()).is_err());
    }

    #[test]
    fn names_show_bare_inside_their_own_folder() {
        let config = Config::starter("DCV");
        assert_eq!(config.bare("DCV-kqzv"), "kqzv");
        assert_eq!(config.bare("DCV-42"), "42");
        assert_eq!(config.bare("TM-kqzv"), "TM-kqzv");
        assert_eq!(
            config.bare_list(&["DCV-kqzv".into(), "TM-lmno".into()]),
            "kqzv, TM-lmno"
        );
    }

    #[test]
    fn claims_take_the_first_open_status_after_new_and_a_stale_age() {
        let mut config = Config::starter("DCV");
        assert_eq!(config.claimed_status(), "doing");
        assert_eq!(
            config.stale_claim().unwrap(),
            jiff::SignedDuration::from_hours(24)
        );
        config.statuses = vec!["todo".into(), "done".into()];
        assert_eq!(config.claimed_status(), "todo");

        let dir = tempfile::tempdir().unwrap();
        let base = "prefix = \"DCV\"\nstatuses = [\"todo\", \"active\", \"done\"]\nnew_status = \"todo\"\nkinds = [\"bug\"]\n";
        std::fs::write(
            dir.path().join(FILE),
            format!("{base}claimed_status = \"active\"\nstale_claim = \"2d\"\n"),
        )
        .unwrap();
        let config = Config::read(dir.path()).unwrap();
        assert_eq!(config.claimed_status(), "active");
        assert_eq!(
            config.stale_claim().unwrap(),
            jiff::SignedDuration::from_hours(48)
        );
        for bad in ["claimed_status = \"done\"", "stale_claim = \"soon\""] {
            std::fs::write(dir.path().join(FILE), format!("{base}{bad}\n")).unwrap();
            assert!(Config::read(dir.path()).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_folder_is_given_found_above_or_looked_up() {
        let root = tempfile::tempdir().unwrap();
        let tickets = root.path().join("tickets");
        let deep = tickets.join("a/b");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(tickets.join(FILE), "").unwrap();
        let none = Folders::default();
        assert_eq!(find_folder(None, &deep, &none).unwrap(), tickets);
        assert_eq!(find_folder(Some(&deep), &deep, &none).unwrap(), deep);

        let repo = root.path().join("repo/src");
        std::fs::create_dir_all(&repo).unwrap();
        assert!(find_folder(None, &repo, &none).is_err());
        let mut folders = Folders::default();
        folders.set(root.path().join("repo"), tickets.clone());
        assert_eq!(find_folder(None, &repo, &folders).unwrap(), tickets);
    }

    /// A jj repository at `main` and a secondary workspace of it at `other`,
    /// whose `.jj/repo` names the main one's by `pointer`.
    fn workspaces(main: &Path, other: &Path, pointer: &str) {
        std::fs::create_dir_all(main.join(".jj/repo")).unwrap();
        std::fs::create_dir_all(main.join("src")).unwrap();
        std::fs::create_dir_all(other.join(".jj")).unwrap();
        std::fs::create_dir_all(other.join("src")).unwrap();
        std::fs::write(other.join(".jj/repo"), pointer).unwrap();
    }

    #[test]
    fn a_secondary_jj_workspace_uses_its_main_workspaces_folder() {
        // Regression (TM-zlqr): a workspace made by `jj workspace add` has
        // its own .jj, so it was a different key from the main checkout
        // and found no folder.
        let root = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(root.path()).unwrap();
        let tickets = root.join("tickets");
        let main = root.join("dcv");
        // As dwm lays them out, with jj's relative pointer, and with the
        // absolute one older workspaces have.
        let relative = root.join("dcv.dwm/worktrees/agents-3");
        workspaces(&main, &relative, "../../../../dcv/.jj/repo");
        let absolute = root.join("elsewhere/ws");
        workspaces(
            &main,
            &absolute,
            &format!("{}\n", main.join(".jj/repo").display()),
        );
        assert_eq!(main_workspace(&relative), Some(main.clone()));
        assert_eq!(main_workspace(&absolute), Some(main.clone()));
        assert_eq!(main_workspace(&main), None);

        let mut folders = Folders::default();
        folders.set(use_root(&main.join("src")), tickets.clone());
        for ws in [&relative, &absolute] {
            assert_eq!(find_folder(None, ws, &folders).unwrap(), tickets);
            assert_eq!(
                find_folder(None, &ws.join("src"), &folders).unwrap(),
                tickets
            );
        }
        // `tk use` in a workspace records against the main one.
        assert_eq!(use_root(&relative.join("src")), main);
        // A workspace's own entry still wins.
        let own = root.join("own");
        folders.set(absolute.clone(), own.clone());
        assert_eq!(
            find_folder(None, &absolute.join("src"), &folders).unwrap(),
            own
        );
        assert_eq!(find_folder(None, &relative, &folders).unwrap(), tickets);
    }
}
