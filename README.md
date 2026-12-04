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
tk doctor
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
