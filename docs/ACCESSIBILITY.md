# Accessibility

mycoder builds on GPUI's AccessKit support (`gpui-fast` re-exports `Role`,
`AccessibleAction`, `Orientation` and `Toggled` from accesskit). An element only
becomes an accessibility node when it has **both** an element id and a
non-generic role, so every element below carries `.id(...)` plus `.role(...)`.

## What is exposed now

| Surface | Element | Role | Label / state |
| --- | --- | --- | --- |
| Transcript (`transcript_view.rs`) | scroll region | `List` | active thread name |
| | every entry row | `ListItem` | kind: You / Assistant / Thinking / Event / tool name / shell command / notice / checkpoint |
| | generating row | `Status` | live digest |
| | fold, copy, copy-response, thinking, tool input/result, subagent, code fold/copy, preview, jump-to-latest/previous, pinned prompt, message-rail marks | `Button` | existing `agent.*` / `chat.*` strings; `expanded` on folds, `selected` on the current rail mark |
| | row action cluster | `Toolbar` | — |
| Composer (`agent_panel/composer_view.rs`) | prompt input | `MultilineTextInput` | "Input" |
| | resize handle | `Splitter` | vertical |
| | destination chip / write scope | `Label` | destination detail / write-scope tip |
| | Enter-behavior toggle | `Button` | IME tip, `toggled` |
| | send / stop / shell-run | `Button` | the button's own hint (`Send …`, `Stop esc`, `Run …`) |
| | running line | `Status` | live digest |
| | `/` and `@` popups | `ListBox` | option rows: command or file name, `selected`, position/size; file folder as description |
| Selector pills (`agent_panel/pills.rs`) | agent / mode / model / effort pill | `Button` | pill name (or the locked/switch tip), `expanded` when open, `disabled` when locked |
| Selector menu (`agent_panel/pills/selector_menu.rs`) | dropdown | `Menu` | pill name |
| | options | `MenuItem` | option label, `selected`, position/size |
| Picker (`ui/picker.rs`, every ⌘P/⌘O/modal list) | dialog root | `Dialog` | host placeholder |
| | search field | `SearchInput` | placeholder (label + placeholder) |
| | result list | `ListBox` | host placeholder |
| | result rows | `ListBoxOption` | item label, `selected`, position/size in set, `Click` action |
| Search tab (`search_ui/`) | tab body | `Region` | "Search" |
| | query field | `SearchInput` | "Search" |
| | result list | `ListBox` | "Search" |
| | match rows | `ListBoxOption` | the line's excerpt, `selected` on the highlighted row |
| Scroll bars (`ui/scroll.rs`) | track | `ScrollBar` | orientation, numeric value/min/max |
| Rail menu (`workspace/rail/rail_menu.rs`) | menu | `Menu` | project name |
| | rows | `MenuItem` | row label |
| | color swatches | `Button` | `#rrggbb` |
| Rail color picker (`workspace/rail.rs`) | popover | `Dialog` | "More colors…" |
| | swatches | `Button` | `#rrggbb` |
| | hex field | `TextInput` | placeholder |
| Dragged editor tab (`workspace/tabs.rs`) | drag ghost | `Label` | tab name |
| Settings (`settings/`) | surface | `Region` | "Settings" |
| | nav rows | `Button` | page name, `selected` on the current page |
| | every switch (agents, MCP servers, connectors, chat connectors, preferences) | `Switch` | the row's name, `toggled` |
| | list row actions (agent install / log in, launch change / reset / remove, connector open / log in / manage, MCP filters, add agent / connection) | `Button` | their visible label |
| | theme chips, segmented choices, stepper buttons | `Button` | their label, `selected` where it applies |
| | theme-color token rows | `Button` | token name + current hex |
| | theme-color picker | `ColorWell` / `TextInput` / `Button` | token name + hex; hex placeholder; reset and close |
| | dialogs (add agent, launch, connection, connector detail) | `Dialog` | dialog title |
| | dialog buttons and mode chips | `Button` | their label, `toggled` on the chosen mode |
| Composer attachments (`agent_panel/gutter.rs`) | context chip | `ListItem` | chip name, file path as description |
| | chip remove ×, "＋ context", section heads | `Button` | remove / add tip, section name, `expanded` |

Animations touched by this work (tooltip fade, transcript row fade, jump-to-latest
entrance, selector-menu fade) are now skipped when the platform asks for reduced
motion (`reduce_motion`).

## Settings keyboard model

Settings is one keyboard surface (`settings/src/focus.rs`). Every interactive
control registers itself in the focus order while it is drawn, and Enter / Space
runs exactly the same handler as its mouse click:

- ↑ / ↓ (and Home / End): move the selection; ← / → or Tab: switch between the
  nav and the page.
- Switches, list actions, theme-color rows / reset / hex field, and dialog
  buttons are all stops.
- Esc closes Settings and **returns focus to whatever had it before Settings
  opened** (the same happens with ⌘, / Ctrl+,). The workspace records the
  previous focus when it focuses Settings (`focus_settings_view`) and the view
  restores it on close.
- Dialog buttons are part of the same page order (the dialogs are not a
  separate focus trap).

## Automated checks

- `ui` → `picker::tests::rows_reach_the_accessibility_tree`
- `search_ui` → `tests::a_large_result_set_draws_only_visible_rows` (only the visible rows reach the tree, exactly one selected)
- `agent_panel` → `transcript_view::tests::transcript_rows_reach_the_accessibility_tree`
- `agent_panel` → `composer_view::a11y_tests::composer_controls_reach_the_accessibility_tree`
- `settings` → `tests::keyboard::a_list_switch_reaches_the_accessibility_tree`
- `settings` → `tests::keyboard::a_list_switch_is_flipped_with_keys` (End + Space on an MCP server switch)
- `settings` → `tests::keyboard::a_theme_color_is_edited_with_keys` (token row → hex field → typed color → Enter)
- `settings` → `tests::keyboard::escape_requests_close_and_returns_focus` (Esc restores the origin focus)

The accessibility-tree checks run headless with
`TestAppContext::simulate_accessibility_activation()` and assert on
`Window::debug_a11y_tree_json()` (roles, labels, selected state). The keyboard
walks send real key events (`simulate_keystrokes`) and assert on the resulting
settings or focus.

## Known gaps

The editor tab bar (`editor_area/tabs.rs`) and the rail items (`rail_view.rs`) are
outside this change and still need the same treatment.

Transcript fold/copy controls expose their role, label and expanded state, but
only the Picker rows currently wire an AccessKit `Click` action; the transcript
controls are still mouse-only for activation. The same is true of Settings: its
controls are operable from the keyboard through the focus model, but they do not
advertise an AccessKit `Click` action yet.

Dialog buttons in Settings join the page's focus order rather than a separate
dialog scope, so while a dialog text field has focus the arrow keys belong to
that field until focus returns to the Settings pane.

Focus restore is wired for Esc and ⌘, / Ctrl+, (the two keyboard close paths).
Closing Settings from the rail's ⚙ or by opening a file does not restore the
previous focus.

## Manual checklist (Orca on Linux, not run yet)

No Orca was available for this lane, so none of these were run.

1. Connect Orca, focus the agent panel: the transcript is announced as a list named after the thread.
2. Arrow through entries: each row announces its kind (You, Assistant, Thinking, tool name…) before its text.
3. Tab to a fold/copy control: it announces a button with its purpose; a fold says expanded/collapsed.
4. In the composer: the prompt reads as a multi-line text field named Input; send/stop read their hints; the agent, mode, model and effort pills read their names, say expanded when their menu opens, and the menu options announce selected and position.
5. Open ⌘P: the dialog, search field and result list are named; the highlighted row is announced as selected, and position/size are read.
6. Scroll any long surface: the scroll bar reports vertical/horizontal and its value.
7. Right-click a rail item: the menu is named after the project; rows read as menu items.
8. Open the rail color picker: swatches read their hex, the hex field reads its placeholder.
9. Enable "reduce motion" in the desktop settings: tooltip, transcript row, jump-to-latest and selector-menu animations do not play.
10. Open Settings (⌘,): the nav rows read as buttons named after their pages, the current page says selected.
11. Arrow to an agent / MCP server / connector switch: it announces "switch", its row name, and on/off; Space flips it.
12. Open Appearance › Change individual colors: a token row announces its name and hex; Enter opens the picker; the hex field is announced; Reset and Close are buttons.
13. Open Add Agent, Launch, or a connection dialog: the dialog is named; its mode chips and Cancel / Save buttons are reachable and activate with Enter / Space.
14. Attach a file in the composer: the chip announces its name (path as description) and × announces that it removes the attachment.
15. From a file tab, press ⌘, then Esc: focus returns to the editor (not the hidden Settings pane).
