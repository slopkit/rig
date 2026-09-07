# Flue

Run agents with `flue run <entry> --id <conversation> --message <text>`.
Use a filesystem entry such as `/lib/node_modules/@slopkit/agency/src/agents/developer.ts`
(Flue resolves file paths only, not package exports).
Do not spawn a second Flue process on a session that already has one running.
