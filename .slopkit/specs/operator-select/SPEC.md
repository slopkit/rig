# Operator in the runtime Start session picker

Status: draft (kit::spec). Scope: make the runtime homepage's "Start a session"
Agent field offer the operator image, and say what "operator" means before a
task is cut.

## Problem

`render_summary_page` → `start_form` (`runtime-rs/crates/rig-runtime/src/web.rs`)
builds the Agent combobox from `list_start_agents(&state.data_dir)`
(`rig-runtime-core/src/web.rs`), which reads `images WHERE kind = 'agent'` from
`$RIG_DATA_DIR/rigdb.sqlite` and keeps one row per name (the `latest` tag when
present, else newest `pulled_at`). So the menu shows exactly the agent images
that this runtime has already pulled.

That has two consequences the brief runs into:

1. A name that is not in the local `images` table is not an option, however
   legitimate it is.
2. Every option is an image ref; the picker has no other axis. `create_from_form`
   also hardcodes `backend: "nix"`, so there is no backend choice to extend today.

"Operator" does not exist anywhere in this repo: no agent under `agents/`, no
layer under `layers/`, no harness module, no `ImageKind`, no role in the web UI
(`operator` appears once, as the English word in a comment). So the request is
about wire-up, not about add-a-menu-entry-for-an-existing-thing.

## What the brief can mean

Two readings, and the acceptance differs. This spec carries both, marked by
which one the human confirms; the task then implements one.

- **A. "operator" is the person using the runtime.** The homepage is a console
  an operator drives. The Start session menu should serve that person better:
  any pulled agent is offered even when its name does not match the
  `latest`-preferring dedupe, plus a free-text value stays allowed (it already
  is — the input accepts a pasted ref, `start_agent_script` reads the combobox
  value). This is a small UI/selection fix in `rig-runtime`.
- **B. "operator" is an artifact to add.** A published `operator` agent (or a
  layer/image kind that reads as "operator") exists, or is being created
  elsewhere, and the runtime's menu has to reach it. Then the work is: publish
  the image under the registry the runtime pulls from, and make the picker list
  it. The second half is the same code path as A.

Either reading touches the same function (`list_start_agents` /
`start_form`); B adds a publish step outside this MR.

## Solution

Whatever the meaning, the picker's data source is the fix point:

- `list_start_agents` stops hiding a pulled agent. Today
  `latest_pulled_agent_options` collapses to one row per name, preferring a
  `latest` tag; an image pulled only under a non-`latest` tag is the one shown,
  which is right, but a name whose only tag is not newest among its own rows can
  be dropped. State the intended rule in one place and pin it with a test
  (name → chosen row), so "operator@… does not appear" cannot happen silently.
- `start_form` keeps label/hint/value semantics: `value` = image ref,
  `label` = name, `hint` = `@tag`; the face avatar comes from `card_json`
  `avatarUrl`. A new option must not invent a second shape.
- If B is the meaning and `operator` needs to appear on a runtime that has not
  pulled it, that pulling is `rig pull` / first-create work, not a hardcoded
  menu entry. The runtime must not carry a hardcoded agent list.

Explicitly not doing: adding an `operator` string constant to the picker so the
menu looks right while create still fails (the ref is not pullable).

## Delivery shape

- Size: tiny.
- Shape: single-task — one `kit::task` MR.
- Rationale: one selection function in `rig-runtime-core` plus its combobox
  render, one shippable change. If the human confirms reading B, the publish
  step is a separate MR in the registry/agent repo, not a second task here.

## Acceptance

- The Start session Agent combobox lists `operator` (the exact ref the human
  names) whenever that image is present in `$RIG_DATA_DIR/rigdb.sqlite` with
  `kind = 'agent'`, on the same code path as every other option.
- A runtime that has not pulled `operator` still starts it when the user pastes
  the reference: `POST /sessions` with the pasted `agent` creates the session,
  and the create path pulls the image.
- A unit test covers `list_start_agents` / `latest_pulled_agent_options` for the
  name→row choice, so a future dedupe change cannot drop an agent option.
- The rendered page's combobox JSON still carries `value`, `label`, `hint`,
  `initials`; the embedded `#start-agent-options` still carries `name`, `tag`,
  `image`, `avatarSrc`. Static-page test updated if it pins the option list.
- If reading B applies: the `operator` image is published and pullable
  (`rig pull <ref>` on a fresh runtime succeeds) before the menu change is
  claimed done.

## Open questions

1. Which "operator" is meant — the person driving the runtime (A), or an
   `operator` agent/image that exists or is planned (B)? If B: what is the exact
   reference (`agents/operator`, a repo + tag), and is it already published?
2. Is the complaint that `operator` is missing from the menu, or that the menu
   (as built from pulled images) is the wrong source for it? A runtime that only
   lists locally pulled images is by design.
3. Does "Start session select options" also mean the other fields on that form
   (backend, workdir kind), or only the Agent combobox? `create_from_form`
   currently hardcodes `backend: "nix"` and `workdir: None`, so a backend
   selector is a larger change and would need its own line here.

## Out of scope

- A backend picker on the Start session form (`firecracker` is not a running
  backend on the relay).
- Hardcoding any agent name into the runtime's menu.
- Changes to `rig session create` (the CLI already accepts any readable ref).
- Trigger-created sessions (the webhook path names the session, not the menu).
