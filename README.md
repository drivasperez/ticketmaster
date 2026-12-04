# ticketmaster

Tickets as markdown notes, safe for several agents at once. The CLI is `tk`.

```sh
tk init --prefix DCV            # in the ticket folder: writes .tk.toml
tk use ~/notes/dcv/Tickets      # in a repository: remember its ticket folder
tk new "Title" --kind bug --body "What is wrong."
tk list
tk set DCV-kqzv status=doing
tk show kq                      # a unique prefix of the letters works too
tk note DCV-kqzv --as claude-2 "Found it in note.rs"   # or --body-file -, TK_AS
tk set DCV-kqzv priority=p1     # if .tk.toml lists priorities
tk new "Part of it" --kind feature --parent DCV-kqzv
tk list --parent DCV-kqzv       # its children; tk show lists them too
tk block DCV-lmxt DCV-kqzv      # DCV-kqzv must close first; tk unblock undoes it
tk ready                        # open, unclaimed, and nothing open blocks it
tk blocked                      # open tickets waiting on open blockers
tk claim DCV-kqzv --as claude-2 # or TK_AS; fails if someone else holds it
tk release DCV-kqzv
tk claims                       # who holds what, since when, last note
tk doctor
tk prime                        # a short summary for an agent's context
tk ui                           # browse and change tickets in the terminal
tk ui --watch                   # read-only dashboard: b board, w who has what
tk skill                        # instructions for agents
```

`tk list`, `tk show`, `tk new` and `tk ui` highlight, as jj does for
change IDs, the shortest prefix of its letters that no other ticket shares, which
any command accepts in place of the full name. Colour is off when stdout
isn't a terminal or `NO_COLOR` is set; `--json` gives the prefix as `short`
(null for numbered names).

Priorities are optional. A folder that wants them lists them in `.tk.toml`,
most important first, with the one new tickets get:

```toml
priorities = ["p0", "p1", "p2", "p3"]
new_priority = "p2"
```

Then `tk new --priority`, `tk set ID priority=P` and `tk list --priority P`
work, lists sort by status, then priority, then age, and `p` in `tk ui`
picks a ticket's priority.

A new ticket starts from its kind's template, if the folder has one: a file
`.tk/templates/<kind>.md` beside `.tk.toml`, or an entry in its `[templates]`
table (the file wins). `{body}` in the template marks where `--body` goes;
without it the body comes first. Kinds with no template get the `footer`, as
does `tk new --no-template`.

```toml
[templates]
bug = "## Steps\n\n{body}\n\n## Expected\n\n## Actual\n"
```

Blockers live in front matter as a list of links, so Obsidian shows them:

```yaml
blocked_by:
  - "[[DCV-kqzv Some ticket]]"
```

`tk block` and `tk unblock` edit the list, `tk show` lists a ticket's
blockers and what it blocks, and `tk doctor` reports a blocker that names no
ticket and blockers that go round in a circle. In `tk ui` a blocked ticket
is dimmed and its detail pane names its blockers.

`tk claim ID --as NAME` (or `TK_AS`) sets the status to `claimed_status`,
`assignee: NAME` and `claimed: TIMESTAMP`, under the folder's lock, and fails
if someone else holds the open ticket. `tk release` clears both and puts the
status back to `new_status`; closing a ticket keeps its assignee as a record.
`tk claims` lists the claims with their last note, `tk list --mine` shows
yours, and `a` in `tk ui` filters by assignee. `tk doctor` reports claims
with no claim or note for longer than `stale_claim` as probably abandoned;
`tk claim --steal` takes one over and notes whom from. Nothing is released
automatically.

```toml
claimed_status = "doing"        # default: the first open status after new_status
stale_claim = "24h"             # the default; "2d", "36h" and so on
```

`tk prime` prints a markdown summary for an agent starting work: the
folder's statuses and kinds, the claims, the ten most important ready
tickets and the blocked ones, kept under about 40 lines however big the
folder. Run it from a Claude Code `SessionStart` hook so each session starts
with it; `tk prime --hook` prints the settings to put in the project's
`.claude/settings.json` (tk doesn't edit them):

```json
{
  "hooks": {
    "SessionStart": [
      { "hooks": [{ "type": "command", "command": "tk prime" }] }
    ]
  }
}
```

`tk ui --watch` is meant to stay open on a second screen. Keys that change
tickets are off, a ticket that changed in the last five minutes carries a
dot (bright for the first minute), the bar names the latest change, such as
`DCV-kqzv: todo → doing, 20s ago`, and the title says how long since the
folder last changed. `b` shows a board, a column per open status and one of
recently closed tickets, and `w` groups open tickets by assignee beside the
ones that are ready and unclaimed. Both work without `--watch` too.
