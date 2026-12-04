# Tickets with tk

Tickets are markdown notes in a folder, one per ticket, named like
`DCV-kqzv Title.md`. Use `tk` to create and change them rather than writing
the files yourself: it hands out ids so two agents never pick the same one,
and it refuses statuses and kinds the folder doesn't allow.

tk finds the folder from `--dir`, `TK_DIR`, a `.tk.toml` above the current
directory, or the folder recorded for this directory with `tk use`. `tk dir`
prints which one it found. If it finds none, ask the user where the tickets
live; don't guess.

## Commands

```sh
tk list                         # open tickets; --all, --status S, --kind K, --priority P, --parent P, --json
tk show DCV-kqzv                # print a ticket and its children (any case; `kqzv`, or a unique prefix like `kq`, works too)
tk new "Title" --kind bug --body-file - <<'MD'
What is wrong, why it matters, and how we'll know it's fixed.
MD
tk new "Title" --kind bug --no-template   # skip the kind's template, keep the footer
tk set DCV-kqzv status=doing    # any front-matter field; status, kind and priority are checked
tk set DCV-lmxt parent=DCV-kqzv # make it part of another ticket; `parent=` takes it away
tk set DCV-kqzv threads=        # an empty value removes the field (not id, status, kind or created)
tk note DCV-kqzv --as claude-2 "Reproduced it; the lock fixes it."
                                # or --body-file -; the author (--as or TK_AS) is required
tk ready                        # tickets to pick up: past draft, unclaimed, unblocked, no open children; --json
tk claims                       # who holds which open ticket, since when, and their last note
tk wait --ready                 # block until something is ready, then list it as tk list does; --json
tk wait --mine --unclaimed      # block until a ticket is offered to you
tk wait --new                   # block until a ticket nobody has triaged appears
                                # any wait: --status, --kind, --priority, --parent narrow it;
                                # --timeout 30m gives up with exit code 4
tk claim DCV-kqzv --as claude-2 # take it before starting (or TK_AS); fails if someone else holds
                                # it or it waits on an open blocker (--force claims it anyway)
tk release DCV-kqzv --as claude-2  # let go of one you stop working on; doing goes back to new
tk set DCV-kqzv assignee=claude-2  # offer a ticket to claude-2 without claiming it for them
tk ready --mine --as claude-2   # ready tickets plus those offered to you, your queue first
tk queue DCV-kqzv DCV-lmxt      # line these up to take next, in order (--at 1 puts them first)
tk queue                        # print your queue
tk list --mine --as claude-2    # the tickets assigned to you, held or offered
tk block DCV-lmxt DCV-kqzv      # DCV-kqzv must close before DCV-lmxt can start
tk unblock DCV-lmxt DCV-kqzv
tk blocked                      # open tickets waiting on an open blocker, and what they wait on
tk doctor                       # report duplicate ids, notes with no id or that can't be read, bad statuses,
                                # broken links, missing blockers, circles of blockers, claims gone quiet,
                                # closed tickets still claimed, and notes iCloud hasn't downloaded
tk config                       # the folder's prefix, statuses, kinds and priorities
tk prime                        # a short summary: rules, claims, top ready, blocked (nothing if no folder)
tk prime --hook                 # the Claude Code settings that run tk prime at session start
tk ui --watch                   # for the user: a read-only dashboard; agents don't need it
```

`tk prime` prints a markdown summary of the folder under about 40 lines:
its statuses and kinds, who holds what, the ten most important ready
tickets and what's blocked. A Claude Code `SessionStart` hook that runs it
starts each session knowing the state of the work. `tk prime --hook`
prints that hook's settings; put them in the project's
`.claude/settings.json` if the user wants it. tk never edits settings itself.

A folder may list `priorities` in its config, most important first. There,
`tk new --priority P` and `tk set DCV-kqzv priority=P` take one of them, new
tickets get `new_priority` when none is given, and lists sort by status, then
priority, then age. A folder without priorities refuses them.

A new ticket starts from its kind's template, `.tk/templates/<kind>.md` or
a `[templates]` entry in `.tk.toml`, with your body where the template says
`{body}` (or first, if it doesn't say), followed by the folder's footer,
which every ticket gets. Fill in the template's headings rather than
repeating them in the body.

`tk new` prints the new ticket's bare name and its path, whose file name
starts with the full name (`--json` gives it as `id`). tk shows names bare,
without the folder's prefix (`kqzv` for `DCV-kqzv`), in its listings and
messages; the file name, the `id` field and `--json` output have the full
name. Name tickets by their full name in prose, commits and views, such as
`DCV-kqzv`, so a reader knows which project it is. Names never change, so
they are safe to quote.

Any command that takes a ticket also takes a prefix of the letters after
the folder's prefix, such as `kq`, when no other ticket starts with it, or
when the ticket is the only open one that does (closed tickets give way, as
hidden commits do in jj); an ambiguous prefix fails and lists the
candidates. Numbered names such as
`DCV-42` match only whole. `tk list`, `tk show` and `tk new` highlight the
shortest prefix that works on a terminal, and `--json` gives it as `short`.
Quote full names in prose, since a prefix stops being unique as tickets
are added.

## Picking up work

Several agents may share a folder, so claim a ticket before you start on
it, and pick from `tk ready` (or check `tk claims`) rather than from
`tk list`: ready leaves out drafts, tickets someone has claimed or that are
already in the claimed status, tickets still waiting on an open blocker,
and parents with open children, which are umbrellas rather than work. Set
`TK_AS` to your name once per session.

`tk claim` sets the status to the folder's claimed status (`doing` by
default), `assignee` to your name and `claimed` to now. If it fails because
someone else holds the ticket, or because it waits on an open blocker, it
exits with code 3 (other failures exit 2): pick another; don't `--force`
unless the user asks. Release a ticket you stop working on without
finishing; when you finish, set its status to done, which clears `claimed`
and leaves the assignee as the record of who did it. `tk release` notes who
released the ticket and who held it, and fails on a ticket nobody holds.

A ticket may be offered to you: its `assignee` is your name but it has no
`claimed`. `tk ready --mine` lists offers to you beside the unassigned
ready tickets; take one with `tk claim` as usual. A ticket offered to
someone else is left out of your `tk ready`, and claiming it is refused
with exit code 3; pick another. To offer a ticket, as a triage agent does,
set `assignee` with `tk set ID assignee=NAME`, and withdraw the offer with
`tk release`. `tk doctor` reports an offer nobody took within `stale_claim`.

The tickets offered to you are your queue, in order. When you plan to do
several tickets, queue them with `tk queue A B C` rather than claiming
them all: they're reserved for you as offers, and the user sees the plan in
`tk ui`. Claim each one only when you start on it, taking the first ready
one from `tk ready --mine`, which lists your queue first. `--at N` puts
tickets at a place, and queueing a ticket already in the queue moves it.
`tk release` takes one out. Queueing a ticket someone else holds or that's
offered to someone else fails with exit code 3. Don't queue more than you
mean to do soon, since queued tickets are hidden from other agents.

## Waiting for work

When there's nothing for you, don't poll by hand: run `tk wait` as a
background command and you're woken when it exits. It returns at once if
something already matches, so nothing is missed between waits. It prints
the matching tickets as `tk list` does (or `--json`) and exits 0, or exits
4 at `--timeout` with nothing printed. `--new` means a ticket in the new
status with no assignee and, where the folder has priorities, no priority.

A triage agent waits with `tk wait --new`, and for each ticket it prints
sets a priority (where the folder has them) and offers it to a worker with
`tk set ID assignee=NAME`, or sets it to `draft` with a question for the
user. Then it waits again.

A worker sets `TK_AS`, then waits with `tk wait --mine --unclaimed` for an
offer, or `tk wait --ready --mine` for an offer or any ready ticket, its
queue listed first. It claims the first one with `tk claim` (exit code 3 means someone was quicker: wait
again), does the work, notes what changed, sets the ticket done and waits
again.

`tk doctor` reports a claim with no note for longer than `stale_claim` (24
hours by default) as probably abandoned. Don't take one over unless the user
asks; `tk claim --steal` does, and records in a note whom it was taken from.
Releasing someone else's claim with `tk release` is likewise only for when
the user asks, such as to recover from an agent that died.

Blockers are a `blocked_by` list of links in front matter. Change them with
`tk block` and `tk unblock`, not `tk set`. `tk show` lists a ticket's
blockers and what it blocks.

## Conventions

- Write the body as prose for a person to read: what is wrong or wanted,
  why, and how to test it. Add `--tag ai-written` when you wrote it.
- When work is several tickets, make one ticket for the whole and give
  the others it as their parent: `tk new "Part" --kind feature --parent
  DCV-kqzv`. tk writes `parent` as a link to the parent's note.
- Don't edit `id` or `created`. To change a ticket's prose, edit its file
  directly; tk only manages the front matter.
- Record progress and findings with `tk note`, not by rewriting the
  ticket's prose. It adds a line stamped in UTC, such as
  `- 2026-12-04 15:20Z claude-2: Found it.`, under `## Notes`, above
  `## Related`. Every note is signed: `--as` or `TK_AS` is required.
- When you finish a ticket, leave a note saying what changed and where.
- Only the agent that implements a ticket marks it done, unless the user
  says otherwise.
- `tk doctor --fix` renames notes, which rewrites links to them. Run it only
  when the user asks.
