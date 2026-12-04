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
tk doctor
tk skill                        # instructions for agents
```

`tk list`, `tk show`, `tk new` and `tk ui` highlight, as jj does for
change IDs, the shortest prefix of its letters that no other ticket shares, which
any command accepts in place of the full name. Colour is off when stdout
isn't a terminal or `NO_COLOR` is set; `--json` gives the prefix as `short`
(null for numbered names).
