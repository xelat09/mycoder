# Fleet — current state

Fleet runs one flow on one screen: create a Task (= worktree), watch it, judge it, integrate it. User steps: `docs/MANUAL.md` §9. UI invariants and appearance: `docs/UI-SPEC.md`. Terminology: `docs/ARCHITECTURE.md` § Glossary.

## 1. Invariants and scope

- 1 TaskSpace = 1 branch = 1 worktree = 1 ProjectSession = 1 AgentPanel entity; a Task's threads live inside that panel.
- Closing a card does not end the Task or its agents. Ending an agent is a thread operation; ending a Task is a ledger transition.
- Integrating into the integration target happens only through an explicit human action. Captain cannot integrate or approve.
- No Git/DB/Host I/O during render: data is fetched in the background and held in controllers.
- Color is identity; state is shape, motion, and surface. Do not collapse Task phase, thread activity, and Git health into one enum.
- The only bundled locale is `locales/en.toml`.

## 2. Product model

A normal View shows the ProjectSession of one worktree. Fleet divides a repository into the integration space (main worktree, protected) and TaskSpaces (`task/*` branch + linked worktree). `SpaceKind::Integration` is a kind, not a phase. Each TaskSpace embeds an existing `AgentPanel`, plus terminal, editor, and review surfaces. A `SpaceId` is the stable identity; rail and card positions are not. A Task created from another Task's branch records `parent` in `task_parents` and appears under that Task.

## 3. Screen layout

Layout: rail | Fleet sidebar | center (one-row lineage strip + stage) | bottom dock (News / Terminal).

- **Rail**: one project's formation at a time; other projects appear as dots/rollups. The Fleet icon switches surface; the threads icon returns to the Editor thread list.
- **Sidebar** (`fleet_sidebar.rs`): Captain bar (one line of the last decision, Captain's tokens, `Ctrl+0`) → Attention (approval waits, failures, review waits, unconfirmed Done, Captain proposals) → repository heading → integration target row `⌂` → Task rows (state glyph + name + `⎇` + tokens + `+N −M`, last request, digest) → `+ Task`. Hover offers pin `◫` and cleanup; double-click renames. With six or more Tasks a filter field and sort chip appear; `Ctrl`+click/`Shift`+click multi-select shows a bulk-action band. Worktrees missing from `git worktree list` show "Gone" with Clean up; non-Task worktrees are listed under External worktrees with Adopt.
- **Stage** (`fleet_stage.rs`): 1–3 equal-width cards, minimum 420px; a column is dropped below that width. `⤢` switches to one column. Pins and column count persist in the window session.
- **Task card**: top line in Task color; heading `● name ⎇ branch [phase] … [Next] │ Changes +N −M  Terminal N  Files ⤢ ⋯`. Thread tabs (conversations only, with `+`) sit at the head of the conversation column; Changes/Terminal/Files toggles sit at the right of the heading and open a split beside the conversation (or fill the card below 900px). `⋯` offers close card / stop agent / rest / clean up with children / finish / delete worktree / delete worktree and branch.
- **Bridge**: the integration target's card is Fleet's home. Its thread tabs start with `⚑ Captain` (or the appointment surface); the side pane offers Formation (Hub/Fan/Tree/Card), Captain log, Changes, Terminal, Files. Ledger wakes appear as gray notice cards, not human utterances. The statusbar `Σ` counts Task rows plus Captain once; it is current context size, not cumulative usage.

## 4. Task lifecycle and integration

Phases: `planned → working → blocked → review_ready → merge_ready → integrating → integrated`, with `changes_requested → working`, `failed`, and hidden `archived`. `changes_requested`, `review_ready` and `merge_ready` all display as Review; `integrating`/`integrated` as Integrated. Thread activity and Git health stay on separate axes.

Next actions (`fleet_stage.rs`):

| Display phase | Next | Effect |
|---|---|---|
| Working / planned | Review | advance to `review_ready` and run the read-only merge preview |
| Blocked (approval) | Allow | answer the current ACP permission request |
| Blocked (question) | Answer | open the thread that is waiting for a question; the pane expands (one column, bottom dock collapsed) so the question fits without scrolling |
| Failed / changes requested | Request changes | focus the composer |
| Review ready | Review | run Conflict Radar |
| Merge ready with conflicts | Have the agent fix conflicts | ask the Task's agent to pull in the base, resolve, commit |
| Merge ready | Integrate | human-only merge into the integration target |
| Integrating / integrated | cleanup tip | open the `⋯` menu |

Integration uses `git merge-tree --write-tree` for a dry run. It rejects staged changes in the integration target, preview conflicts, and local working-tree changes that overlap paths the integration touches (untracked files collide only when integration adds the same path). Non-overlapping local changes are preserved byte-identically and are not stashed. Failures return `project::BlockingLocalChanges` with reasons and up to ten files; the UI shows a failure notice and an Attention warning, the CLI exits 1, and MCP returns the same sentence. A merge that fails partway is aborted only if a merge was actually started (`MERGE_HEAD` present).

## 5. Captain

### 5.1 Role

Captain is an appointed, plain ACP thread living in the integration target's panel. It is stateless: its memory is the ledger. Any agent can be Captain. Appoint with `captain_agent` in user settings only (Settings → AI Agents row "Make Captain", the bridge's appointment surface, or `Ctrl+0`); repository settings cannot appoint it. Renaming the Captain thread removes the seat; the next `Ctrl+0` creates a new one.

### 5.2 Permission boundary

Captain may list/digest/events, propose Tasks, spawn agents, follow up, declare dependencies, review, and recommend on approvals. It may not wait, report phases, integrate, delete worktrees, edit files, run shell, or change settings. A proposal is only a proposal: mycoder creates worktrees after the human approves.

### 5.3 Wake conditions

Event-driven, no polling: human message to Captain, Task Done/review_ready/failed/integrated, Blocked after 15 seconds, approved/rejected proposals, and unread events at startup. Wake requests batch for 2 seconds, folding repeated transitions. The payload is the unread ledger after `captain_cursors`, at most 40 newest events plus a "rest left out" line; the cursor advances only after a successful turn end. A human's direct message to a Task rides the next wake instead of waking alone.

### 5.4 Front doors

`Ctrl+0` talks to Captain (goals, priorities, split proposals). Clicking a Task row/card talks to that Task directly; the utterance is written to the ledger as `human_send` and shown in News. A one-off job can be created with `+ Task` without Captain.

### 5.5 Approval and recommendations

`fleet_propose_tasks` creates a proposal card in Attention (at most 6 rows): Approve / Reject, then title, goal, done-when, scope, agent, with a checkbox per row. Approval creates only checked rows, one at a time, with `⚑` attribution; execution records in `captain_proposal_rows` track waiting → worktree → setup → register → spawn → send, plus succeeded/failed/abandoned. Startup only displays interrupted rows; nothing continues automatically. Resume/Retry reuses an existing branch, worktree, and Task id.

`fleet_recommend` is Captain-seat-only: a verdict `allow` / `deny` / `ask_human` and one-line reason are attached to the current approval card with ✳; the human still presses Allow/Deny. Stale permission ids are refused; recommendations are not persisted.

### 5.6 Cost and transcript

Pass only facts + digest + ledger unread, never transcripts. Rotate the conversation in the same tab with `session/new` after 20 wakes or at 40% context; a separator line marks the rotation. Every turn is prefixed with `captain.role`, `captain.facts`, and up to five `captain.recent` decisions; slash commands are excluded. Ledger notices are generic mycoder notice cards (`<mycoder-event>` in the sent body, `<mycoder-context>` for the preamble) and restore as the same kind after restart.

### 5.7 Seat tools

The seat is a generic `agent_panel::SeatPolicy` filled by workspace. MCP access is restricted with `acp_client::preset::restrict_mcp_to` to `mycoder mcp --captain <integration-root>`: `fleet_list_tasks`, `fleet_digest`, `fleet_events`, `fleet_propose_tasks`, `fleet_spawn_agent`, `fleet_send`, `fleet_set_depends`, `fleet_review_task`, `fleet_recommend`, plus read-only `list_files`, `read_file`, `search`, `git_status`. Permission mode is fixed to ask (`default` for Claude, `read-only` for Codex); mycoder answers the seat's own permission requests and stops the turn if an edit/delete/move/shell tool completes.

## 6. Worktree operations and repository settings

`+ Task` (`Ctrl+N`) writes one prompt, then `Ctrl+Enter`: create `task/<slug>` and a worktree at `<repo parent>/<repo name>-worktrees/<slug>`, run setup, register in the ledger as planned, spawn the thread, send the prompt, and move to working. There is no `worktree_dir` setting. Details accepts an explicit branch (an existing local branch opens a worktree on that branch), a base (repository `task_base` from the integration target's `.mycoder/settings.json`, else its HEAD), a "skip setup this time" checkbox, and "Compare side by side" fan-out across logged-in agents (up to 6 Tasks, first 3 on stage).

`.mycoder/worktree-setup.sh` runs once in the new worktree with `MYCODER_MAIN_ROOT`, `MYCODER_TASK_ROOT`, and `MYCODER_TASK_BRANCH`. The generated template copies `.env`-style files, writes `.mycoder/task.env` with `CARGO_TARGET_DIR=$MYCODER_MAIN_ROOT/target` (shared build cache, so concurrent cargo runs serialize), and leaves dependency setup to the script. `task.env` is injected into ACP and terminal processes. Failure sets the Task to failed and holds the request; Attention offers Retry Setup or Skip Setup and Start.

`.worktreeinclude` at the integration root copies git-ignored untracked files into the new worktree before setup (500 files / 64 MiB; no overwrite). `task_shared` places links to ignored folders such as `node_modules` (links first, then `.worktreeinclude`, then setup; their contents are shared with the integration target). `task_sparse` checks out only listed folders plus root files. Both are read from the integration target's `.mycoder/settings.json`.

## 7. Keys

Windows/Linux forms; `⌘`→`Ctrl`, `⌥`→`Alt`, `⌃`→`Ctrl`. Inside a terminal, plain `Ctrl+letter` goes to the shell.

| Key | Action |
|---|---|
| `Ctrl+Shift+M` | Editor ⇄ Fleet |
| `Ctrl+Shift+J` | Chat mode |
| `Ctrl+N` | + Task |
| `Ctrl+Enter` | worktree add → setup → spawn → send |
| `Ctrl+0` | go to Captain / appointment surface |
| `Ctrl+1`…`Ctrl+9` | nth project in the rail (never a Task row) |
| `Enter` / `Ctrl+Shift+U` | next Attention item |
| `Ctrl+Shift+1/2/3` | stage column count |
| `Ctrl+Alt+G` | open/close Formation on the bridge |
| `Ctrl+Shift+Backspace` / `Delete` | mark Task and open cleanup screen |
| `Esc` | interrupt the running turn |
| `Ctrl+F` / `Ctrl+Shift+H` | find in transcript / thread history |

## 8. i18n keys

Only keys present in `locales/en.toml` are used. Fleet: `fleet.new_task`, `fleet.new_task_hint`, `fleet.new_task_start`, `fleet.new_task_details`, `fleet.new_task_branch_label`, `fleet.new_task_base_label`, `fleet.new_task_fanout`, `fleet.phase_working/blocked/failed/review/integrated`, `fleet.next_allow/next_answer/next_fix/next_review/next_resolve`, `control.integrate`, `fleet.stage_columns/stage_one/stage_two/stage_three`, `fleet.tab_diff/tab_terminal/tab_files/tab_add_thread/tab_add_terminal`, `fleet.integration_row/integration_sub/tasks_count/asked`, `fleet.tokens_total/tokens_total_tip`, `fleet.filter_placeholder/filter_none/sort_rail/sort_recent/sort_attention`, `fleet.selection_count/selection_rest_tip/selection_stage/selection_cleanup`, `fleet.external_header/external_tip/external_adopt/worktree_vanished/worktree_forget`, `fleet.creating_*`, `fleet.cleanup_*`. Captain: `captain.title/appoint/appoint_tab/log/role/facts/recent/wake_header/wake_omitted`, `captain.proposal_title/goal/done_when/scope/approve/reject`, `captain.recommend_allow/deny/ask_human/card/news/reply`, `captain.seat_denied/seat_violation/seat_violation_news`. Attention still uses `control.queue` and `control.next_badge`.

## 9. CLI, MCP, and storage reference

CLI (`mycoder fleet`, also generated by `mycoder skills get --full`): `create [root] [title]`, `list [root]`, `status <task> <phase> [summary]`, `wait <task> <phase|activity> [timeout-seconds]`, `depend <task> <depends-on...>`, `wait-deps <task> <phase> [timeout]`, `review <task> [integration-root]`, `integrate <task> [integration-root]`, `spawn-agent <task> [agent] [prompt...]`, `send <task> <message...>`, `digest <task>`, `events [since-id]`. `<task>` accepts an id, `branch:<branch>`, `name:<name>`, or `active` (resolved through the GUI).

MCP: `fleet_create_task`, `fleet_list_tasks`, `fleet_update_task`, `fleet_wait_task`, `fleet_review_task`, `fleet_integrate_task`, `fleet_spawn_agent`, `fleet_send`, `fleet_digest`, `fleet_set_depends`, `fleet_propose_tasks`, `fleet_events`, `fleet_recommend`. Wait polls the persistent ledger, so it survives UI restarts. Creating from inside a Task branches from that Task and records its id as parent.

Ledger tables: `task_spaces` (stable id, repository, root, branch, kind, phase, base/head OID, summary, parent, depends_on), append-only `task_events`, `task_deps`, `task_parents`, `captain_cursors`, `captain_proposals`, `captain_proposal_rows`, `review_notes`, plus `window_sessions` for pins/columns and `turn_usage` for cost.
