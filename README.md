# ticketmaster

Tickets as markdown notes, safe for several agents at once. The CLI is `tk`.

## Install

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/drivasperez/ticketmaster/releases/latest/download/ticketmaster-installer.sh | sh
```

Pre-built binaries for macOS and Linux are on the
[latest GitHub release](https://github.com/drivasperez/ticketmaster/releases/latest),
and the site is [ticketmaster.drpz.xyz](https://ticketmaster.drpz.xyz).

## Usage

```sh
tk init --prefix DCV            # in the ticket folder: writes .tk.toml
tk use ~/notes/dcv/Tickets      # in a repository: remember its ticket folder, for all its jj workspaces
tk new "Title" --kind bug --body "What is wrong."
tk list
tk set DCV-kqzv status=doing
tk show kq                      # a unique prefix of the letters works too
tk note DCV-kqzv --as claude-2 "Found it in note.rs"   # or --body-file -; --as or TK_AS is required
tk set DCV-kqzv priority=p1     # if .tk.toml lists priorities
tk set DCV-kqzv parent=         # an empty value removes the field
tk new "Part of it" --kind feature --parent DCV-kqzv
tk list --parent DCV-kqzv       # its children; tk show lists them too
tk block DCV-lmxt DCV-kqzv      # DCV-kqzv must close first; tk unblock undoes it
tk ready                        # what to pick up: past draft, unclaimed, unblocked, no open children
tk blocked                      # open tickets waiting on open blockers
tk set DCV-kqzv assignee=claude-2  # offer it to claude-2, who takes it with tk claim
tk ready --mine --as claude-2   # ready tickets plus those offered to claude-2
tk claim DCV-kqzv --as claude-2 # or TK_AS; fails if someone else holds it, it's offered to someone else or a blocker is open
tk release DCV-kqzv --as claude-2  # lets go of a claim, or withdraws an offer
tk queue DCV-kqzv DCV-lmxt --as claude-2  # what claude-2 will take next, in order; --at 1 puts them first
tk queue --as claude-2         # print claude-2's queue
tk claims                       # who holds what, since when, last note
tk wait --ready                 # block until something is ready, then list it; --timeout 30m exits 4
tk wait --mine --unclaimed      # block until a ticket is offered to you (--as or TK_AS)
tk wait --new                   # block until a ticket nobody has triaged appears
tk doctor
tk prime                        # a short summary for an agent's context
tk ui                           # browse and change tickets in the terminal
tk ui --watch                   # read-only dashboard: b board, w the list by who has what
tk skill                        # instructions for agents
```

Inside a folder, tk shows names bare, without the folder's prefix: `tk list`
prints `kqzv` for `DCV-kqzv`, since every ticket there shares the prefix and
it only pushes the letters that tell them apart to the right. That covers
every listing, the messages commands print and `tk ui`. Stored names keep
the prefix (file names, the `id` field and links), and so does whatever
leaves tk: `--json` output gives `id` in full. A folder whose names never
leave it can have an empty prefix (`tk init --prefix ""`), and then its file
names are just the letters too.

`tk list`, `tk show`, `tk new` and `tk ui` highlight, as jj does for
change IDs, the shortest prefix of its letters that no other ticket shares, which
any command accepts in place of the full name. As jj passes over hidden
commits, an open ticket's prefix only has to set it apart from the other
open tickets: a prefix that several tickets share names the one that's open
when the rest are closed. Colour is off when stdout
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
without it the body comes first. The folder's `footer` follows the template,
so a template holds only what's specific to its kind and the footer what
every ticket gets. `tk new --no-template` leaves out the template but keeps
the footer.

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

`tk ui` nests a ticket under its parent, with `▾` on an open parent, `▸N`
on a folded one and `z` to fold. When a filter or search matches a ticket
but not its parent, the parent is still shown above it, dimmed, and so is
every ancestor up to the root; a dimmed row can be selected, opened and
followed like any other, but isn't counted in the list's total. The detail
pane names a ticket's parent ("Part of") and its children ("Parts") beside
its blockers, each a link in its status's colour. The board and who views
stay flat.

`w` in `tk ui` regroups the list by who has the tickets, beside the
selected ticket as the list is, with the same keys, filters and mouse. Each
agent with open tickets gets a heading, with what it holds first and then
its queue in order; then come the unassigned tickets that are ready, then
the other unassigned ones, then closed ones when the status filter shows
them. `w` again goes back to the list, keeping the selected ticket.

`tk ready` lists the open tickets to pick up: those whose status isn't
before `new_status` (so not drafts), that nobody holds and that aren't in
the claimed status, whose blockers are all closed, and that have no open
children, since a parent with open children is an umbrella rather than work.

`tk claim ID --as NAME` (or `TK_AS`) sets the status to `claimed_status`,
`assignee: NAME` and `claimed: TIMESTAMP`, under the folder's lock, and fails
if someone else holds the open ticket or it waits on an open blocker (which
it names; `--force` claims it anyway). A claim refused for either reason
exits 3, so a script can tell it from a mistake, which exits 2.
`tk release ID --as NAME` clears both, puts the status back to
`new_status` if it's still `claimed_status`, and notes who released it
from whom, such as `Released by dan (held by claude-2 since
2026-12-04T15:20:00Z).` Anyone may release anyone's claim, so a claim
left by an agent that died can be recovered; releasing a ticket nobody holds
fails. Closing a ticket, by `tk set`, the viewer or anything else that sets
its status, clears `claimed` in the same write and keeps `assignee` as a
record of who did it. `tk doctor` reports a closed ticket that still has
`claimed`, and `tk doctor --fix` removes that line and nothing else.
`tk claims` lists the claims with their last note, `tk list --mine` shows
yours (held and offered), and `a` in `tk ui` filters by assignee. `tk doctor` reports claims
with no claim or note for longer than `stale_claim` as probably abandoned;
`tk claim --steal` takes one over and notes whom from. Nothing is released
automatically.

A ticket can be offered to an agent before anyone works on it: set
`assignee` without `claimed`, with `tk set ID assignee=NAME`. Nobody holds
an offered ticket, and its status stays as it was. `tk ready` leaves it out,
so other workers don't take it, and `tk ready --mine --as NAME` lists what's
ready and unassigned plus what's offered to NAME. `tk claim` by the offered
agent takes it as usual; anyone else is refused with exit 3, naming who it's
offered to, unless `--force` is given (`--steal` is for held tickets, not
offers). `tk release` on an offer withdraws it, noting `Offer to claude-2
withdrawn by dan.` `tk doctor` reports an offer whose note hasn't changed
for longer than `stale_claim`, since setting `assignee` leaves no other
record of when it was made. `w` in `tk ui` shows offers under their agent,
marked `offered`.

An agent's offers are its queue: what it means to take next, in order.
`tk queue A B --as NAME` offers A and B to NAME and puts them at the end of
NAME's queue in that order, or at a place with `--at 2`; a ticket already
in the queue moves. Each queued ticket records its place as `queue: N` in
front matter, and tk numbers the whole queue from 1 again whenever it
changes it. `tk queue` refuses, with exit 3, a ticket someone else holds or
that's offered to someone else; a ticket waiting on a blocker can be queued
and simply isn't ready until the blocker closes. An offer made with
`tk set` joins the end of the queue. `tk queue --as NAME` prints the queue,
`tk ready --mine`, `tk list --mine` and `tk wait --mine` list it first and
in order, so a worker takes the top ticket, and claiming, releasing or
closing a ticket, or giving it to someone else with `tk set`, takes it out
of the queue. `tk doctor` reports a `queue` on a ticket offered to nobody.
`w` in `tk ui` lists each agent's queue under it after what it holds, with
each ticket's place as `#1`, `#2`, and the other views show the place
beside the assignee.

```toml
claimed_status = "doing"        # default: the first open status after new_status
stale_claim = "24h"             # the default; "2d", "36h" and so on
```

`tk wait` blocks until at least one ticket matches, prints them as
`tk list` does (or `--json`) and exits 0, so an agent can wait for work
without polling by hand: a Claude Code agent runs it as a background
command and is woken when it exits. The condition is a state, not an
event, so nothing is missed between waits, and if something already
matches it returns at once. `--ready` waits for what `tk ready` would list
(with `--mine`, what's offered to you too). `--mine --unclaimed` waits for a
ticket offered to you that you haven't claimed. `--new` waits for a ticket
nobody has triaged: in `new_status`, with no assignee and, in a folder with
priorities, no priority. With none of these it waits for any open ticket.
`--status`, `--kind`, `--priority` and `--parent` narrow any of them, as in
`tk list`. `--timeout 30m` gives up, printing nothing, with exit code 4;
without it, `tk wait` waits for ever. It notices changes as `tk ui --watch`
does, comparing the notes' modification times every half second, and reads
every ticket again every 30 seconds regardless, since iCloud doesn't always
change a note's time when it syncs one.

A triage agent and several workers can share a folder like this:

```sh
# triage: give each new ticket a priority and offer it to a worker
while tk wait --new; do
  : # for each ticket listed: tk set ID priority=p1 assignee=worker-2,
    # or status=draft with a question for the user
done

# a worker
export TK_AS=worker-2
while true; do
  tk wait --ready --mine         # worker-2's queue first, then anything ready
  : # tk claim ID (exit 3: someone was quicker), do the work,
    # tk note ID "what changed", tk set ID status=done
done
```

`tk prime` prints a markdown summary for an agent starting work: the
folder's statuses and kinds, the claims, the ten most important ready
tickets and the blocked ones, kept under about 40 lines however big the
folder, and nothing at all where there's no ticket folder, so the hook is
quiet in other projects. Run it from a Claude Code `SessionStart` hook so
each session starts with it; `tk prime --hook` prints the settings to put in the project's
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

Front-matter values are one line each: `tk set` refuses a value with a
line break, and an empty value removes the field's line, except for `id`,
`status`, `kind` and `created`, which a ticket needs, and `tags`, which
becomes `[]`. Quoted values are read as YAML reads them, escapes and all, and
a note written with CRLF line endings keeps them. `--json` always gives a
ticket's `priority`, `assignee`, `claimed` and `parent` (null when unset)
and `blocked_by` (`[]` when empty).

In an iCloud folder with Optimize Mac Storage, a note macOS has evicted is
only a placeholder, `.Name.md.icloud`, until it's downloaded. tk can't read
it, but treats its name as taken so no new ticket gets it, `tk show` says
to run `brctl download` on it, and `tk doctor` reports it.

`tk note ID --as NAME TEXT` adds a line to the ticket's `## Notes` section,
stamped in UTC like `created`: `- 2026-12-04 15:20Z claude-2: TEXT`. A note
must say who wrote it, with `--as` or `TK_AS`.

Every change to a note happens under the folder's lock, an OS lock on
`.tk.lock` that the system lets go of if tk dies, and replaces the note in
one step by writing a temporary file beside it and renaming it over the
note, so concurrent agents never lose each other's edits and a reader never
sees half a note.

`tk ui --watch` is meant to stay open on a second screen. Keys that change
tickets are off, a ticket that changed in the last five minutes carries a
dot (bright for the first minute), the bar names the latest change, such as
`DCV-kqzv: todo → doing, 20s ago`, and the title says how long since the
folder last changed. `b` shows a board, a column per open status and one of
recently closed tickets, and `w` groups open tickets by assignee beside the
ones that are ready and unclaimed. Both work without `--watch` too; they
show no selection, so the keys that act on one ticket (`s`, `p`, `[`, `]`,
`e`, `o`, `z`) work only in the list. A note that can't be read, such as one
caught mid-sync or that isn't UTF-8, is left out and named in the bar rather
than stopping the viewer, and every command skips it the same way while
`tk doctor` reports it.

`tk ui` lays itself out for the pane's shape each time it draws. A wide
pane puts the list beside the ticket, sized to its rows. A tall one, with
more rows than half its columns (cells are about twice as tall as they are
wide), puts the list above, with the rows it needs up to two fifths of the
height, and the ticket below at full width. Near square the layout stays as
it was, so a resize doesn't flip it back and forth. A narrow list drops the
priority and then shows the status as a coloured dot before it cuts titles.
The key bar wraps onto a second line in a tall enough pane and otherwise
keeps the most used keys and `? help`. The board and who views put their
columns in rows when the pane is too narrow for them side by side, a
heading too long for its column is cut but keeps its count, and a column
with more tickets than room says how many more. The help (`?`) is as wide
as the pane allows and scrolls with `j` and `k` when it's taller. The mouse
wheel scrolls whichever pane is under the pointer: over the list it moves
the selection, over the ticket it scrolls the text. A click on a row of
the list selects that ticket.

Making a ticket with `n` or taking back a status change with `u` leaves
the filters and search as they were. The ticket is selected if they
show it; if they hide it, the selection stays where it was and the bar
says so, as in `made kqzv, hidden by the current filter`.

Links in a ticket's text can be followed: click one, or mark it with `Tab`
and `Shift-Tab` and press `Enter` (`Esc` lets go of the mark). A wiki link
to a ticket in the folder, shown in its status's colour, selects that
ticket, clearing the filters if they hide it, and `Backspace` or `-` goes
back, putting back the filters and search too. Any other wiki link opens in Obsidian, found by name in the vault the
folder is in, and a web address, as a markdown link, an autolink or bare in
the text, opens in the default browser.

## License

MIT. See [LICENSE](LICENSE).
