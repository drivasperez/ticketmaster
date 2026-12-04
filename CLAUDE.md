# ticketmaster

ticketmaster keeps tickets as markdown notes in a folder, such as an
Obsidian vault's, and its CLI `tk` makes that safe for several agents
writing at once. The design note is in Daniel's Personal vault at
`Projects/ticketmaster/ticketmaster.md`.

This is Daniel's personal tool. Existing features, flags and formats are
provisional; when one complicates a change, ask whether it's still wanted.

## Rules that shape the code

- The notes are the data store. tk writes the same files a person writes by
  hand, and nothing else reads through tk. Never add a database, index or
  cache that the notes don't already hold.
- Edits to a note touch only the front-matter lines they change. Prose and
  every other byte stay as they were (see `note.rs`).
- A ticket's name is its folder's prefix plus four letters of jj's alphabet,
  drawn at random and never changed except by `tk doctor --fix` for a
  duplicate. Older numbered names are read too. The prefix may be empty.
- Output for people shows names bare, without the folder's prefix
  (`Config::bare`, `Shorts::paint`); what's stored or leaves tk (file
  names, `id`, links, `--json`) keeps the full name.
- Anything that changes the folder holds its lock (an OS lock on
  `.tk.lock`, which stays), and rewrites a note only through
  `replace_note`, which renames a temporary file over it.
- Every command is non-interactive and takes `--json` where it prints data.
  Exit codes: 0 fine, 1 problems found, 2 usage or other error, 3 a claim
  refused because someone holds the ticket, it's offered to someone else or
  it waits on an open blocker, 4 a `tk wait` that reached its `--timeout`.

## Layout

One crate: the library (`config`, `folder`, `id`, `note`, `watch`, which
notices folder changes for `tk ui` and `tk wait`, and `ui`, the ratatui
viewer behind `tk ui`) and the `tk` binary in `main.rs`. The viewer
changes tickets only through `Folder`, and its state and key handling are
tested with ratatui's `TestBackend`. The agent instructions `tk skill`
prints are `src/skill.md`.

## Releases and the site

Releases are built by [dist](https://axodotdev.github.io/cargo-dist/) from
`dist-workspace.toml`: pushing a tag such as `v0.2.0` runs
`.github/workflows/release.yml`, which puts the binaries and a shell
installer on a GitHub release. Regenerate the workflow with `dist generate`
after changing the config rather than editing it by hand. The site is
`site/index.html`, built by `site/build.sh` (which fills in `{{VERSION}}`
from Cargo.toml) and deployed to ticketmaster.drpz.xyz with `just
deploy-site`. Keep `README.md`, `site/index.html` and `src/skill.md` up to
date when commands or behaviour change.

## Build and test

```sh
cargo build
cargo test
cargo clippy --all-targets
cargo fmt
```

Every bug fix gets a regression test. Tests live beside the code and use
temporary folders. When a function would take a `bool`, define an enum
instead. Version control is jj (colocated); don't commit or push unless
asked.
