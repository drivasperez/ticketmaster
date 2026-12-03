# ticketmaster

Tickets as markdown notes, safe for several agents at once. The CLI is `tk`.

```sh
tk init --prefix DCV            # in the ticket folder: writes .tk.toml
tk use ~/notes/dcv/Tickets      # in a repository: remember its ticket folder
tk new "Title" --kind bug --body "What is wrong."
tk list
tk set DCV-kqzv status=doing
tk doctor
tk skill                        # instructions for agents
```
