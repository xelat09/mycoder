use crate::workspace::*;

impl Workspace {
    pub(crate) fn render_explorer(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme.clone();
        let Some(slot) = self.active_slot() else {
            return div()
                .id("explorer-dock")
                .w(px(DOCK_WIDTH))
                .h_full()
                .flex_none()
                .bg(theme.bg0)
                .border_r_1()
                .border_color(theme.border);
        };
        // Switch the body by view mode. Column view widens the dock for multiple columns (Finder-style).
        let body = match self.explorer_mode(cx) {
            ExplorerView::Tree => self.render_tree(slot, window, cx),
            ExplorerView::Columns => self.render_columns(slot, cx),
            ExplorerView::Icons => self.render_icons(slot, cx),
        };
        let dock = div()
            .id("explorer-dock")
            // Make the Explorer a real key target (⌘Z = undo file operations, H30).
            // The keymap's `Explorer` context applies only while this has focus, so it doesn't
            // conflict with the editor's ⌘Z (editor::Undo).
            .key_context("Explorer")
            .track_focus(&self.chrome.explorer_focus)
            .on_key_down(cx.listener(Self::on_explorer_key_down))
            .w(px(self.chrome.explorer_width))
            .h_full()
            .flex_none()
            .relative() // anchor for the resize handle's absolute positioning
            .flex()
            .flex_col()
            .bg(theme.bg0)
            .border_r_1()
            .border_color(theme.border)
            // Explorer touched → target ⌘W at editor tabs (lower the Agent priority).
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _window, _cx| {
                    this.select_surface(SurfaceSelection::Editor)
                }),
            )
            // Clicking also focuses the Explorer. Take focus on click (release), not on mouse-down,
            // so dragging a row into the composer doesn't steal focus (gpui discards the click once
            // a drag begins). Clicks that open a file are stopped at the row (focus goes to the
            // editor).
            .on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.focus_explorer(window, cx)),
            )
            // Same for right-click (so "Move to Trash" from the menu can be undone with ⌘Z).
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, window, cx| this.focus_explorer(window, cx)),
            );
        // Keyboard scrolling (PageUp / PageDown, ⌃↑ / ⌃↓, Home / End). Fires only when the dock is
        // on the focus path (i.e. the Explorer has focus), so it doesn't steal PageUp from the
        // editor or terminal.
        let dock = ui::on_scroll_actions(dock, cx, Self::explorer_scroll_target);
        dock.child(self.render_explorer_header(slot, cx))
            .child(body)
            .child(self.render_explorer_footer(cx))
            .child(self.left_dock_resize_handle(cx))
    }

    /// Keyboard scroll target (the tree's uniform_list).
    fn explorer_scroll_target(&self) -> ui::ScrollTarget {
        ui::ScrollTarget::Div(self.chrome.explorer_scroll.0.borrow().base_handle.clone())
    }

    /// Right-edge resize handle of the left dock (shared by explorer / todo / git; width is shared
    /// via `explorer_width`). The containing element must be `.relative()` (the anchor for absolute
    /// positioning). The three views are mutually exclusive, so two elements with the same id never
    /// appear at once.
    pub(crate) fn left_dock_resize_handle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        div()
            .id("left-dock-resize")
            .absolute()
            .top_0()
            .right(px(0.))
            .w(px(RESIZE_HANDLE_WIDTH))
            .h_full()
            .cursor(CursorStyle::ResizeLeftRight)
            .hover(|style| style.bg(theme.border))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                    this.chrome.resizing_explorer = true;
                    this.chrome.resize_start_x = f32::from(event.position.x);
                    this.chrome.resize_start_width = this.chrome.explorer_width;
                    cx.notify();
                }),
            )
    }

    /// Inline naming input row (spliced into the tree, M10 file operations). It only holds the
    /// appearance; the tree's outer frame holds the key target (`naming.focus`; see
    /// [`Self::render_tree`]). Rows are only drawn while visible, so putting focus on the row would
    /// lose it the moment scrolling moves the input off screen.
    pub(crate) fn render_naming_row(&self, depth: usize, cx: &App) -> gpui::AnyElement {
        let Some(naming) = self.explorer_naming(cx) else {
            return div().h(ui::row_height(cx, ROW_HEIGHT)).into_any_element();
        };
        let icon = match naming.kind {
            NamingKind::NewDir => "▸",
            _ => " ",
        };
        div()
            .flex()
            .items_center()
            .gap(px(4.))
            .h(ui::row_height(cx, ROW_HEIGHT))
            .pl(px(8. + depth as f32 * INDENT))
            .pr(px(8.))
            .child(
                div()
                    .flex_none()
                    .w(px(12.))
                    .text_size(px(10.))
                    .text_color(self.theme.fg2)
                    .child(icon),
            )
            .child(self.render_naming_field(&naming.value).flex_1())
            .into_any_element()
    }

    /// Appearance of the naming field (accent border + caret bar at the end). Shared by rows and
    /// cells; the caller decides the width.
    fn render_naming_field(&self, value: &str) -> gpui::Div {
        let theme = &self.theme;
        let accent = self.accent();
        div()
            .flex()
            .items_center()
            .h(px(19.))
            .px(px(6.))
            .rounded(px(4.))
            .bg(theme.bg1)
            .border_1()
            .border_color(accent)
            .text_size(px(12.))
            .text_color(theme.fg0)
            .overflow_hidden()
            .child(
                div()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(SharedString::from(value.to_string())),
            )
            .child(div().flex_none().w(px(1.5)).h(px(13.)).bg(accent))
    }

    /// Add a drag-and-drop target surface (a move within the Explorer = [`DraggedFile`], an addition
    /// from Finder = [`ExternalPaths`], which is a **copy**). Both land in the same `target_dir`.
    /// `strong` = a folder row/cell surface (16% identity color), false = blank space (6%).
    fn drop_into<E: InteractiveElement>(
        element: E,
        target_dir: PathBuf,
        color: Hsla,
        strong: bool,
        cx: &mut Context<Self>,
    ) -> E {
        let alpha = if strong { 0.16 } else { 0.06 };
        let element =
            element.drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(color.alpha(alpha)));
        let move_target = target_dir.clone();
        element
            .drag_over::<DraggedFile>(move |style, _, _, _| style.bg(color.alpha(alpha)))
            .on_drop(cx.listener(move |this, dragged: &DraggedFile, window, cx| {
                this.move_entry_by_drop(dragged.source.clone(), move_target.clone(), window, cx);
            }))
            .on_drop(
                cx.listener(move |this, dropped: &ExternalPaths, _window, cx| {
                    this.copy_external_paths_by_drop(dropped.paths(), target_dir.clone(), cx);
                }),
            )
    }

    /// Tree view (vertical). A row = chevron + icon + name.
    ///
    /// **Rows are virtualized** (D25, `uniform_list`): only visible rows are built, so even with
    /// tens of thousands of rows, one frame's work is proportional to the rows on screen. Only count
    /// the row order first (after splicing in the naming row), then build contents at draw time.
    pub(crate) fn render_tree(
        &self,
        slot: &ProjectSlot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let color = slot.color;
        let root = slot.worktree.root().to_path_buf();
        // Inline naming (M10): rename replaces the target row with the input row; New* inserts the
        // input row right after the parent folder row (at the top if the parent is the root).
        let naming = self.explorer_naming(cx);
        let display_rows = explorer::tree_display_rows(
            &slot.explorer.rows,
            naming.as_ref().map(ExplorerNaming::placement),
            &root,
        );
        let widest_row = explorer::widest_display_row(&slot.explorer.rows, &display_rows);
        let row_count = display_rows.len();
        let list = gpui::uniform_list(
            "explorer-tree",
            row_count,
            cx.processor(move |this, range: Range<usize>, _window, cx| {
                this.render_tree_range(&display_rows, range, cx)
            }),
        )
        // Horizontal scrolling is enabled (VSCode/Zed style). Deep hierarchies get pushed right by
        // indentation, but rows use their natural width (`min_w_full`): nothing is truncated, and
        // overflow is read by scrolling horizontally. Width is measured from the longest potential
        // row, including off-screen ones (`widest_display_row`).
        .with_horizontal_sizing_behavior(gpui::ListHorizontalSizingBehavior::Unconstrained)
        .with_width_from_item(widest_row)
        .track_scroll(&self.chrome.explorer_scroll)
        .size_full();
        let menu_root = root.clone();
        div()
            // `min_h_0` allows overflow so vertical scrolling works inside a flex_col parent.
            .id("explorer-tree-area")
            // Anchor for the auto-hiding scrollbar's absolute positioning.
            .relative()
            .flex_1()
            .min_h_0()
            // Naming keys are received here (focus isn't lost when the input row scrolls off screen).
            .when_some(naming.map(|naming| naming.focus), |element, focus| {
                element
                    .track_focus(&focus)
                    .on_key_down(cx.listener(Self::on_naming_key_down))
            })
            // Right-click on blank space = root menu (so you can create new items or open Finder
            // even in an empty folder). A row's right-click stops at the row (`right_click_entry`).
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.right_click_background(menu_root.clone(), event, window, cx)
                }),
            )
            // Drop target (Finder-style, M10): dropping outside a row (on blank space) goes directly
            // under the root. The row's drop handler consumes first (gpui's on_drop bubbles from the
            // innermost element and stops on consumption).
            .map(|element| Self::drop_into(element, root.clone(), color, false, cx))
            .child(list)
            .child(ui::scrollbar(
                "explorer-scrollbar",
                ui::ScrollTarget::Div(self.chrome.explorer_scroll.0.borrow().base_handle.clone()),
                &self.chrome.explorer_scrollbar,
                &self.theme,
                window,
            ))
            .into_any_element()
    }

    /// Visible rows of the virtualized tree (called just before `uniform_list` draws).
    /// Always return exactly as many elements as `range` (otherwise later rows appear shifted up).
    fn render_tree_range(
        &self,
        display_rows: &[explorer::TreeDisplayRow],
        range: Range<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let Some(slot) = self.active_slot() else {
            return range.map(|_| div().into_any_element()).collect();
        };
        let theme = self.theme.clone();
        let color = slot.color;
        let selected = slot.explorer.selected.clone();
        let git_status = &self.repository.status;
        let root = slot.worktree.root().to_path_buf(); // for the relative path in drag @-mentions
        range
            .map(|display_index| match display_rows.get(display_index) {
                Some(explorer::TreeDisplayRow::Entry(index)) => slot
                    .explorer
                    .rows
                    .get(*index)
                    .map(|row| {
                        self.render_tree_row(
                            *index, row, &theme, color, &selected, git_status, &root, cx,
                        )
                    })
                    .unwrap_or_else(|| div().h(ui::row_height(cx, ROW_HEIGHT)).into_any_element()),
                Some(explorer::TreeDisplayRow::Naming { depth }) => {
                    self.render_naming_row(*depth, cx)
                }
                None => div().h(ui::row_height(cx, ROW_HEIGHT)).into_any_element(),
            })
            .collect()
    }

    /// One tree row (extracted from render_tree's closure so it can coexist with the input row for
    /// M10 file operations).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_tree_row(
        &self,
        index: usize,
        row: &TreeRow,
        theme: &Theme,
        color: Hsla,
        selected: &Option<PathBuf>,
        git_status: &HashMap<PathBuf, StatusKind>,
        root: &Path,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = theme.clone();
        let selected = selected.clone();
        let root = root.to_path_buf();
        {
            let path = row.path.clone();
            let is_dir = row.is_dir;
            let is_selected = selected.as_ref() == Some(&row.path);
            // Git coloring: a file uses its own status; a folder shows ● if anything below it changed.
            let file_status = if is_dir {
                None
            } else {
                git_status.get(&row.path).copied()
            };
            let dir_dirty = is_dir
                && git_status
                    .keys()
                    .any(|changed| changed.starts_with(&row.path));
            let name_color = match file_status {
                Some(status) => Self::git_tint(&theme, status),
                None if is_selected => theme.fg0,
                None => theme.fg1,
            };
            let chevron = if row.is_dir {
                if row.is_expanded {
                    "▾"
                } else {
                    "▸"
                }
            } else {
                ""
            };
            div()
                .id(("tree-row", index))
                .flex()
                // At least the viewport width so selection/hover backgrounds fill the row when
                // scrolling horizontally. Longer names grow past this and are read by scrolling.
                .min_w_full()
                .items_center()
                .gap(px(4.))
                .h(ui::row_height(cx, ROW_HEIGHT))
                .pr_2()
                .pl(px(6.0 + row.depth as f32 * INDENT))
                .text_size(px(12.5))
                .text_color(if is_selected { theme.fg0 } else { theme.fg1 })
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .when(is_selected, |element| {
                    element.bg(theme.bg3).border_l_2().border_color(color)
                })
                // Fade gitignored items (so untracked files are obvious at a glance).
                .when(row.ignored, |element| element.opacity(0.45))
                // Rows are draggable (drop into the composer for an @-mention reference, or onto a
                // folder row / blank space to move).
                .on_drag(
                    DraggedFile {
                        path: row
                            .path
                            .strip_prefix(&root)
                            .unwrap_or(&row.path)
                            .to_string_lossy()
                            .to_string()
                            .into(),
                        source: row.path.clone(),
                        theme: theme.clone(),
                    },
                    |dragged, _offset, _window, cx| cx.new(|_| dragged.clone()),
                )
                // Drop targets: folder row = into it (strong surface); file row = into the same
                // folder (like Finder's list view, faint surface).
                .map(|element| {
                    let drop_dir = if is_dir {
                        row.path.clone()
                    } else {
                        row.path
                            .parent()
                            .map(Path::to_path_buf)
                            .unwrap_or_else(|| root.clone())
                    };
                    Self::drop_into(element, drop_dir, color, is_dir, cx)
                })
                .child(
                    div()
                        .flex_none()
                        .w(px(9.))
                        .text_size(px(9.))
                        .text_color(theme.fg2)
                        .child(SharedString::from(chevron.to_string())),
                )
                .child(file_icon(&row.name, is_dir, row.is_expanded, &theme))
                .child(
                    // Natural width: never truncate names even at deep levels (formerly flex_1 +
                    // overflow_hidden made names disappear when indentation ate the width). Overflow
                    // is read via the parent's horizontal scrolling.
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .text_color(name_color)
                        .child(row.name.clone()),
                )
                // Flexible spacer between name and right badge: pushes the badge right when the name
                // is short, collapses to zero when the name is long (triggering horizontal scroll).
                .child(div().flex_1())
                // Git badge (file = status letter, folder = ● when changed)
                .when_some(file_status, |element, status| {
                    element.child(
                        div()
                            .flex_none()
                            .text_size(px(10.))
                            .text_color(Self::git_tint(&theme, status))
                            .child(Self::git_letter(status)),
                    )
                })
                .when(dir_dirty, |element| {
                    element.child(
                        div()
                            .flex_none()
                            .text_size(px(10.))
                            .text_color(theme.warn)
                            .child("●"),
                    )
                })
                // Files touched by an agent = a thread-colored dot (color link, M12-4).
                .when_some(
                    self.agent_touched.get(&row.path).copied(),
                    |element, color| {
                        element.child(div().flex_none().size(px(7.)).rounded_full().bg(color))
                    },
                )
                // Open/toggle on click (press and release). With on_mouse_down it would also fire at
                // the moment a drag starts (making Finder-style moves awkward). gpui discards the
                // synthesized click once a drag begins (2px), so on_click avoids false triggers.
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if is_dir {
                        // Clicking a folder also selects it (⌥⌘C copies the selection, i.e. the last
                        // clicked item).
                        this.select_explorer_entry(path.clone());
                        this.toggle_dir(path.clone(), cx);
                    } else {
                        // Single click = preview tab; double click = default app (O26, 2026-09-30).
                        this.click_explorer_file(path.clone(), event.click_count(), window, cx);
                        // Focus goes to the editor (don't let the Explorer frame click take it back).
                        cx.stop_propagation();
                    }
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener({
                        let path = row.path.clone();
                        move |this, event: &MouseDownEvent, window, cx| {
                            this.right_click_entry(path.clone(), is_dir, event, window, cx)
                        }
                    }),
                )
                .into_any_element()
        }
    }

    /// Icon grid view (direct children of the current folder; clicking a folder enters it, clicking
    /// a file opens it).
    pub(crate) fn render_icons(
        &self,
        slot: &ProjectSlot,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let root = slot.worktree.root().to_path_buf();
        let color = slot.color;
        let dir = slot
            .explorer
            .current_dir
            .clone()
            .unwrap_or_else(|| slot.worktree.root().to_path_buf());
        // Read only the cache prebuilt by the controller refresh. A cache miss shows nothing; no I/O
        // is performed.
        let entries = slot.listed_dir(&dir);
        let selected = slot.explorer.selected.clone();
        // Inline naming: new = first cell, rename = in place of the target cell (naming begins after
        // moving to the location `start_naming` created, so new input always appears in this folder).
        let naming = self.explorer_naming(cx);
        let creating_here = naming
            .as_ref()
            .is_some_and(|naming| naming.kind != NamingKind::Rename && naming.parent == dir);
        let renaming = naming
            .as_ref()
            .filter(|naming| naming.kind == NamingKind::Rename)
            .and_then(|naming| naming.target.clone());
        let menu_dir = dir.clone();
        div()
            .flex_1()
            .overflow_hidden()
            .flex()
            .flex_wrap()
            .content_start()
            .gap(px(2.))
            .p(px(6.))
            // Naming keys are received by the grid's outer frame (same as the tree).
            .when_some(naming.map(|naming| naming.focus), |element, focus| {
                element
                    .track_focus(&focus)
                    .on_key_down(cx.listener(Self::on_naming_key_down))
            })
            // Right-click on blank space = current folder's menu (a cell's right-click stops at the cell).
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.right_click_background(menu_dir.clone(), event, window, cx)
                }),
            )
            // Drop target (Finder-style): dropping outside a cell (on blank space) goes into the
            // current folder.
            .map(|element| Self::drop_into(element, dir.clone(), color, false, cx))
            .when(creating_here, |element| {
                element.child(self.render_naming_cell(None, cx))
            })
            .children(entries.into_iter().enumerate().map(|(index, entry)| {
                if renaming.as_ref() == Some(&entry.path) {
                    return self.render_naming_cell(Some(entry.is_dir), cx);
                }
                let is_dir = entry.is_dir;
                let is_ignored = entry.ignored;
                let path = entry.path.clone();
                let is_selected = selected.as_ref() == Some(&entry.path);
                div()
                    .id(("icon-cell", index))
                    // Draggable (drop into composer for @-mention, or onto a folder cell to move).
                    .on_drag(
                        DraggedFile {
                            path: entry
                                .path
                                .strip_prefix(&root)
                                .unwrap_or(&entry.path)
                                .to_string_lossy()
                                .to_string()
                                .into(),
                            source: entry.path.clone(),
                            theme: theme.clone(),
                        },
                        |dragged, _offset, _window, cx| cx.new(|_| dragged.clone()),
                    )
                    // Folder cell = into it (strong surface). File cells defer to the background
                    // (current folder).
                    .when(is_dir, |element| {
                        Self::drop_into(element, entry.path.clone(), color, true, cx)
                    })
                    .w(px(84.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.))
                    .px(px(4.))
                    .py(px(8.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3))
                    .when(is_selected, |element| element.bg(theme.bg3))
                    .when(is_ignored, |element| element.opacity(0.45))
                    // Larger icon (2x scale for the grid)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .h(px(30.))
                            .child(icon_large(&entry.name, is_dir, &theme)),
                    )
                    .child(
                        div()
                            .max_w_full()
                            .text_size(px(11.))
                            .text_color(theme.fg1)
                            .text_center()
                            .overflow_hidden()
                            .child(SharedString::from(entry.name.clone())),
                    )
                    // Open/enter on click (on_click doesn't fire when a drag begins, same as the tree).
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        if is_dir {
                            this.enter_dir(path.clone(), cx);
                        } else {
                            this.click_explorer_file(path.clone(), event.click_count(), window, cx);
                            cx.stop_propagation(); // focus stays in the editor
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener({
                            let path = entry.path.clone();
                            move |this, event: &MouseDownEvent, window, cx| {
                                this.right_click_entry(path.clone(), is_dir, event, window, cx)
                            }
                        }),
                    )
                    .into_any_element()
            }))
            .into_any_element()
    }

    /// Inline naming cell for icon view (`is_dir` = whether the item being renamed is a folder;
    /// `None` for new items, decided by what is being created). The icon is derived from the typed
    /// name (typing `.rs` turns it into the Rust icon).
    fn render_naming_cell(&self, is_dir: Option<bool>, cx: &App) -> gpui::AnyElement {
        let Some(naming) = self.explorer_naming(cx) else {
            return div().into_any_element();
        };
        let is_dir = is_dir.unwrap_or(naming.kind == NamingKind::NewDir);
        div()
            .w(px(84.))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(4.))
            .px(px(4.))
            .py(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(px(30.))
                    .child(icon_large(&naming.value, is_dir, &self.theme)),
            )
            .child(self.render_naming_field(&naming.value).w_full())
            .into_any_element()
    }

    /// Finder's column view (Miller columns). Each level from the root to the current folder is a
    /// column.
    pub(crate) fn render_columns(
        &self,
        slot: &ProjectSlot,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let root = slot.worktree.root().to_path_buf();
        let current = slot
            .explorer
            .current_dir
            .clone()
            .unwrap_or_else(|| root.clone());
        // Chain from root → current (each level becomes a column).
        let mut chain: Vec<PathBuf> = Vec::new();
        let mut walk = current.as_path();
        loop {
            chain.push(walk.to_path_buf());
            if walk == root {
                break;
            }
            match walk.parent() {
                Some(parent) if parent.starts_with(&root) || parent == root => walk = parent,
                _ => break,
            }
        }
        chain.reverse();
        // Show only the last three levels (current folder + two parents) to fit in 460px.
        let visible_start = chain.len().saturating_sub(3);
        // Inline naming: new = first row of the level being created, rename = in place of the target
        // row (naming begins after moving to where `start_naming` created, so new input always
        // appears in the last level).
        let naming = self.explorer_naming(cx);
        let renaming = naming
            .as_ref()
            .filter(|naming| naming.kind == NamingKind::Rename)
            .and_then(|naming| naming.target.clone());
        let creating_in = naming
            .as_ref()
            .filter(|naming| naming.kind != NamingKind::Rename)
            .map(|naming| naming.parent.clone());

        div()
            .flex_1()
            .flex()
            .overflow_hidden()
            // Naming keys are received by the outer frame of all columns (same as the tree).
            .when_some(naming.map(|naming| naming.focus), |element, focus| {
                element
                    .track_focus(&focus)
                    .on_key_down(cx.listener(Self::on_naming_key_down))
            })
            // Right-click on blank space to the right of a column = current folder's menu (inside a
            // column is handled by the column itself).
            .on_mouse_down(
                MouseButton::Right,
                cx.listener({
                    let current = current.clone();
                    move |this, event: &MouseDownEvent, window, cx| {
                        this.right_click_background(current.clone(), event, window, cx)
                    }
                }),
            )
            .children(
                chain
                    .iter()
                    .enumerate()
                    .skip(visible_start)
                    .map(|(column_index, dir)| {
                        // Read only the cache prebuilt by the controller refresh. A cache miss shows nothing; no I/O
        // is performed.
                        let entries = slot.listed_dir(dir);
                        // Path selected in this column (i.e. the next level in the chain).
                        let selected_child = chain.get(column_index + 1).cloned();
                        let color = slot.color;
                        let menu_dir = dir.clone();
                        div()
                            .w(px(150.))
                            .flex_none()
                            .h_full()
                            .overflow_hidden()
                            .border_r_1()
                            .border_color(theme.border)
                            // Right-click on blank space = this level's folder menu (a row's
                            // right-click stops at the row).
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                    this.right_click_background(menu_dir.clone(), event, window, cx)
                                }),
                            )
                            // Drop target (Finder-style): dropping outside a row (column blank
                            // space) goes into this level's folder.
                            .map(|element| Self::drop_into(element, dir.clone(), color, false, cx))
                            .when(creating_in.as_ref() == Some(dir), |element| {
                                element.child(self.render_naming_row(0, cx))
                            })
                            .children(entries.into_iter().enumerate().map(|(row_index, entry)| {
                                if renaming.as_ref() == Some(&entry.path) {
                                    return self.render_naming_row(0, cx);
                                }
                                let is_dir = entry.is_dir;
                                let is_ignored = entry.ignored;
                                let path = entry.path.clone();
                                let on_path = selected_child.as_ref() == Some(&entry.path);
                                div()
                                    .id(("col", column_index * 1000 + row_index))
                                    // Draggable (drop into composer for @-mention, or onto a folder
                                    // row to move).
                                    .on_drag(
                                        DraggedFile {
                                            path: entry
                                                .path
                                                .strip_prefix(&root)
                                                .unwrap_or(&entry.path)
                                                .to_string_lossy()
                                                .to_string()
                                                .into(),
                                            source: entry.path.clone(),
                                            theme: theme.clone(),
                                        },
                                        |dragged, _offset, _window, cx| cx.new(|_| dragged.clone()),
                                    )
                                    // Folder row = into it (strong surface). File rows defer to the
                                    // column background (this level).
                                    .when(is_dir, |element| {
                                        Self::drop_into(
                                            element,
                                            entry.path.clone(),
                                            color,
                                            true,
                                            cx,
                                        )
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .h(ui::row_height(cx, ROW_HEIGHT))
                                    .px(px(7.))
                                    .text_size(px(12.))
                                    .text_color(if on_path { theme.fg0 } else { theme.fg1 })
                                    .cursor_pointer()
                                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                                    .when(on_path, |element| element.bg(theme.bg3))
                                    .when(is_ignored, |element| element.opacity(0.45))
                                    .child(file_icon(
                                        &entry.name,
                                        is_dir,
                                        is_dir && on_path,
                                        &theme,
                                    ))
                                    .child(
                                        div()
                                            .flex_1()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .child(SharedString::from(entry.name.clone())),
                                    )
                                    // › signals that a folder can be entered
                                    .when(is_dir, |element| {
                                        element.child(
                                            div()
                                                .flex_none()
                                                .text_size(px(9.))
                                                .text_color(theme.fg2)
                                                .child("›"),
                                        )
                                    })
                                    // Open/enter on click (on_click doesn't fire when a drag begins, same as the tree).
                                    .on_click(cx.listener(
                                        move |this, event: &ClickEvent, window, cx| {
                                            if is_dir {
                                                this.enter_dir(path.clone(), cx);
                                            } else {
                                                this.click_explorer_file(
                                                    path.clone(),
                                                    event.click_count(),
                                                    window,
                                                    cx,
                                                );
                                                cx.stop_propagation(); // focus stays in the editor
                                            }
                                        },
                                    ))
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        cx.listener({
                                            let path = entry.path.clone();
                                            move |this, event: &MouseDownEvent, window, cx| {
                                                this.right_click_entry(
                                                    path.clone(),
                                                    is_dir,
                                                    event,
                                                    window,
                                                    cx,
                                                )
                                            }
                                        }),
                                    )
                                    .into_any_element()
                            }))
                    }),
            )
            .into_any_element()
    }

    /// Explorer breadcrumb at the top. The **⤴** on the left goes up one level (you can even go
    /// above the project root to a neighboring repository, M5 acceptance). Inside the project it
    /// shows "project name → levels"; outside the root it shows "⌂ project (back) → last few
    /// levels". Clicking a level opens that folder.
    pub(crate) fn render_explorer_header(
        &self,
        slot: &ProjectSlot,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme.clone();
        let accent = slot.color;
        let root = slot.worktree.root().to_path_buf();
        let current = slot
            .explorer
            .current_dir
            .clone()
            .unwrap_or_else(|| root.clone());
        let in_project = current.starts_with(&root);

        let mut header = div()
            .flex()
            .items_center()
            .gap(px(1.))
            .h(px(28.))
            .px(px(6.))
            .flex_none()
            .text_size(px(11.))
            .text_color(theme.fg2)
            .overflow_hidden()
            .border_b_1()
            .border_color(theme.border);

        // "Up" = current's parent (going just above the root makes enter_dir switch to Finder
        // columns automatically).
        if let Some(parent) = current.parent().map(Path::to_path_buf) {
            header = header.child(
                div()
                    .id("crumb-up")
                    .flex_none()
                    .px(px(3.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .child("⤴")
                    .tooltip(Tooltip::text(i18n::t!("explorer.up_folder"), theme.clone()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| this.enter_dir(parent.clone(), cx)),
                    ),
            );
        }

        if in_project {
            // Project name (accent color, click to go to root) → each level below it.
            let root_for_click = root.clone();
            header = header.child(
                div()
                    .id(("crumb", 0usize))
                    .px(px(3.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_color(accent)
                    .font_weight(FontWeight::SEMIBOLD)
                    .hover(|style| style.bg(theme.bg3))
                    .child(slot.name.clone())
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            this.enter_dir(root_for_click.clone(), cx)
                        }),
                    ),
            );
            if let Ok(relative) = current.strip_prefix(&root) {
                let segments: Vec<_> = relative.components().collect();
                let last = segments.len().saturating_sub(1);
                let mut accumulated = root.clone();
                for (index, segment) in segments.into_iter().enumerate() {
                    accumulated = accumulated.join(segment.as_os_str());
                    let is_current = index == last;
                    let label = segment.as_os_str().to_string_lossy().to_string();
                    let path = accumulated.clone();
                    header = header
                        .child(div().px(px(1.)).text_color(theme.fg2).child("›"))
                        .child(
                            div()
                                .id(("crumb", index + 1))
                                .px(px(3.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .cursor_pointer()
                                .when(is_current, |element| {
                                    element
                                        .text_color(theme.fg0)
                                        .font_weight(FontWeight::SEMIBOLD)
                                })
                                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                                .child(SharedString::from(label))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _window, cx| {
                                        this.enter_dir(path.clone(), cx)
                                    }),
                                ),
                        );
                }
            }
        } else {
            // Browsing outside the root: ⌂ project (back) plus up to the last three levels to
            // `current`.
            let root_for_click = root.clone();
            header = header.child(
                div()
                    .id("crumb-home")
                    .flex()
                    .items_center()
                    .gap(px(3.))
                    .px(px(4.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_color(accent)
                    .font_weight(FontWeight::SEMIBOLD)
                    .hover(|style| style.bg(theme.bg3))
                    .child("⌂")
                    .child(slot.name.clone())
                    .tooltip(Tooltip::text(
                        i18n::t!("explorer.back_to_project"),
                        theme.clone(),
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            this.enter_dir(root_for_click.clone(), cx)
                        }),
                    ),
            );
            let mut chain: Vec<PathBuf> = Vec::new();
            let mut walk = Some(current.as_path());
            while let Some(path) = walk {
                chain.push(path.to_path_buf());
                walk = path.parent();
                if chain.len() >= 3 {
                    break;
                }
            }
            chain.reverse();
            let last = chain.len().saturating_sub(1);
            for (index, path) in chain.into_iter().enumerate() {
                let is_current = index == last;
                let label = path
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| path.display().to_string());
                header = header
                    .child(div().px(px(1.)).text_color(theme.fg2).child("›"))
                    .child(
                        div()
                            .id(("crumb-out", index))
                            .px(px(3.))
                            .py(px(1.))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .when(is_current, |element| {
                                element
                                    .text_color(theme.fg0)
                                    .font_weight(FontWeight::SEMIBOLD)
                            })
                            .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                            .child(SharedString::from(label))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _window, cx| {
                                    this.enter_dir(path.clone(), cx)
                                }),
                            ),
                    );
            }
        }
        // Manual refresh (user request, 2026-09-03): a way to reload the tree and git colors when
        // watching missed something (e.g. a file created by an agent). Real-time tracking isn't
        // needed, but an explicit refresh must be available.
        header.child(div().flex_1()).child(
            div()
                .id("explorer-refresh")
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .size(px(20.))
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                // GPUI SVGs don't inherit the parent's text_color.
                .child(
                    svg()
                        .path("icons/refresh-cw.svg")
                        .size(px(12.))
                        .flex_none()
                        .text_color(theme.fg2),
                )
                .tooltip(Tooltip::text(
                    i18n::t!("explorer.refresh_tip"),
                    theme.clone(),
                ))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| this.refresh_explorer(cx)),
                ),
        )
    }

    /// View-mode switcher at the bottom of the Explorer (tree / columns / icons).
    pub(crate) fn render_explorer_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let current = self.explorer_mode(cx);
        // Icons are Lucide SVGs. An SVG doesn't inherit the parent's text_color (it only reads its
        // own style.text.color), so set the color directly on the SVG. Hover brightness changes are
        // applied per id via group_hover.
        let button = |view: ExplorerView, id: &'static str, icon: &'static str, tip: String| {
            let active = current == view;
            let icon_color = if active { theme.fg0 } else { theme.fg2 };
            div()
                .id(id)
                .group(id)
                .flex()
                .items_center()
                .justify_center()
                .size(px(24.))
                .rounded(px(5.))
                .cursor_pointer()
                .when(active, |element| element.bg(theme.bg3))
                .hover(|style| style.bg(theme.bg3))
                .child(
                    svg()
                        .path(icon)
                        .size(px(15.))
                        .text_color(icon_color)
                        .group_hover(id, |style| style.text_color(theme.fg0)),
                )
                .tooltip(Tooltip::text(tip, theme.clone()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| this.set_explorer_view(view, cx)),
                )
        };
        div()
            .flex()
            .items_center()
            .gap(px(2.))
            .h(px(30.))
            .px(px(6.))
            .flex_none()
            .border_t_1()
            .border_color(theme.border)
            .child(button(
                ExplorerView::Tree,
                "view-tree",
                "icons/list.svg",
                i18n::t!("explorer.view_tree"),
            ))
            .child(button(
                ExplorerView::Columns,
                "view-columns",
                "icons/columns-3.svg",
                i18n::t!("explorer.view_columns"),
            ))
            .child(button(
                ExplorerView::Icons,
                "view-icons",
                "icons/layout-grid.svg",
                i18n::t!("explorer.view_icons"),
            ))
    }

    /// Explorer's right-click menu, if open (e.g. "Open Folder in New Window"). A transparent
    /// backdrop sits behind it, and clicking outside closes it.
    pub(crate) fn render_explorer_context_menu(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let menu = self.explorer_context_menu(cx)?;
        let (bg2, bg3, border, fg1, fg0) = (
            self.theme.bg2,
            self.theme.bg3,
            self.theme.border,
            self.theme.fg1,
            self.theme.fg0,
        );
        let path = menu.path.clone();
        let is_dir = menu.is_dir;
        let position = menu.position;

        let item = move |id: &'static str, label: String| {
            div()
                .id(id)
                .debug_selector(move || id.to_string())
                .flex()
                .items_center()
                .px(px(9.))
                .py(px(5.))
                .rounded(px(5.))
                .text_size(px(12.))
                .text_color(fg1)
                .cursor_pointer()
                .hover(move |style| style.bg(bg3).text_color(fg0))
                .child(label)
        };

        let mut menu_box = div()
            .w(px(210.))
            .bg(bg2)
            .border_1()
            .border_color(border)
            .rounded(px(8.))
            .p(px(4.))
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(6.),
                gpui::hsla(0., 0., 0., 0.4),
            )
            .blur_radius(px(16.))]);

        // ── Right-click on blank space (user request, 2026-10-05): list only actions that operate
        // inside that folder. Don't show item-level actions such as rename, duplicate, or trash (blank
        // space in the tree means the root, so don't put a "delete the whole project" entry there).
        if menu.background {
            for (id, label, kind) in [
                (
                    "ctx-new-file",
                    i18n::t!("explorer.ctx_new_file"),
                    NamingKind::NewFile,
                ),
                (
                    "ctx-new-dir",
                    i18n::t!("explorer.ctx_new_dir"),
                    NamingKind::NewDir,
                ),
            ] {
                let base = path.clone();
                menu_box = menu_box.child(item(id, label).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.start_naming(kind, base.clone(), true, window, cx)
                    }),
                ));
            }
            let reveal_path = path.clone();
            menu_box = menu_box.child(
                item("ctx-reveal", i18n::t!("explorer.ctx_reveal")).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        this.reveal_in_finder(&reveal_path, cx)
                    }),
                ),
            );
            let in_project = self
                .active_worktree()
                .is_some_and(|worktree| path.starts_with(worktree.root()));
            if in_project {
                let search_path = path.clone();
                menu_box = menu_box.child(
                    item("ctx-search-folder", i18n::t!("explorer.ctx_search_folder"))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                this.open_folder_search(search_path.clone(), window, cx)
                            }),
                        ),
                );
            }
            let copy_path = path.clone();
            menu_box = menu_box.child(
                item("ctx-copy", i18n::t!("explorer.ctx_copy_path")).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| this.copy_path(&copy_path, cx)),
                ),
            );
            return Some(self.explorer_menu_backdrop(menu_box, position, cx));
        }
        if is_dir {
            // "Open Here as Project" = re-root the current rail.
            // This is the main way to "open" a folder found while browsing; a new window is an
            // explicit choice in the entry below.
            let here_path = path.clone();
            menu_box = menu_box.child(
                item("ctx-open-here", i18n::t!("explorer.ctx_open_here")).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        this.open_dir_in_rail(here_path.clone(), cx)
                    }),
                ),
            );
            let open_path = path.clone();
            menu_box = menu_box.child(
                item("ctx-open-window", i18n::t!("explorer.ctx_open_window")).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        this.open_folder_as_window(open_path.clone(), cx)
                    }),
                ),
            );
            // Search inside the folder (D18): only folders inside the project (search walks below
            // the root). Don't show it in "folder browsing" outside the root.
            let in_project = self
                .active_worktree()
                .is_some_and(|worktree| path.starts_with(worktree.root()));
            if in_project {
                let search_path = path.clone();
                menu_box = menu_box.child(
                    item("ctx-search-folder", i18n::t!("explorer.ctx_search_folder"))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                this.open_folder_search(search_path.clone(), window, cx)
                            }),
                        ),
                );
            }
        } else {
            let open_path = path.clone();
            menu_box = menu_box.child(
                item("ctx-open", i18n::t!("explorer.ctx_open")).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.open_file(open_path.clone(), window, cx);
                        this.hide_context_menu(cx);
                    }),
                ),
            );
            // HTML can also open in a web tab via the built-in server (Design Mode works).
            if !self.chat_mode() && lang::language_for_path(&path) == Some(lang::LanguageId::Html) {
                let web_path = path.clone();
                menu_box = menu_box.child(
                    item("ctx-open-web-tab", i18n::t!("explorer.ctx_open_web_tab")).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.hide_context_menu(cx);
                            this.open_static_web_tab(web_path.clone(), window, cx);
                        }),
                    ),
                );
            }
        }
        // ── Git (D16): only changed files. Discarding is irreversible, so ask for confirmation.
        // Don't offer discard for conflicted files (a human decides which side to keep; staging
        // marks the conflict as resolved).
        let change = if is_dir {
            None
        } else {
            self.repository.status.get(&path).copied()
        };
        if let Some(status) = change {
            let stage_path = path.clone();
            menu_box = menu_box.child(
                item("ctx-stage", i18n::t!("explorer.ctx_stage")).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        this.stage_from_explorer(stage_path.clone(), cx)
                    }),
                ),
            );
            let discardable = match status {
                StatusKind::Conflicted => false,
                StatusKind::Modified | StatusKind::Deleted => true,
                StatusKind::Added | StatusKind::Untracked => true,
            };
            if discardable {
                let discard_path = path.clone();
                menu_box = menu_box.child(
                    item("ctx-discard", i18n::t!("explorer.ctx_discard")).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            this.ask_discard(discard_path.clone(), status, cx)
                        }),
                    ),
                );
            }
        }
        // ── Open with default app / Reveal in Finder (actions a single click can't replace) ──
        let open_path = path.clone();
        menu_box = menu_box.child(
            item("ctx-open-default", i18n::t!("explorer.ctx_open_default")).on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _window, cx| this.open_with_default_app(&open_path, cx)),
            ),
        );
        let reveal_path = path.clone();
        menu_box = menu_box.child(
            item("ctx-reveal", i18n::t!("explorer.ctx_reveal")).on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _window, cx| this.reveal_in_finder(&reveal_path, cx)),
            ),
        );
        // ── File operations (M10) ──
        let base = path.clone();
        menu_box = menu_box.child(
            item("ctx-new-file", i18n::t!("explorer.ctx_new_file")).on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.start_naming(NamingKind::NewFile, base.clone(), is_dir, window, cx)
                }),
            ),
        );
        let base = path.clone();
        menu_box = menu_box.child(
            item("ctx-new-dir", i18n::t!("explorer.ctx_new_dir")).on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.start_naming(NamingKind::NewDir, base.clone(), is_dir, window, cx)
                }),
            ),
        );
        let base = path.clone();
        menu_box = menu_box.child(
            item("ctx-rename", i18n::t!("explorer.ctx_rename")).on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.start_naming(NamingKind::Rename, base.clone(), is_dir, window, cx)
                }),
            ),
        );
        let base = path.clone();
        menu_box = menu_box.child(
            item("ctx-duplicate", i18n::t!("explorer.ctx_duplicate")).on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _window, cx| this.duplicate_entry(base.clone(), cx)),
            ),
        );
        let base = path.clone();
        menu_box = menu_box.child(
            item("ctx-trash", i18n::t!("explorer.ctx_trash")).on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| this.trash_entry(base.clone(), window, cx)),
            ),
        );
        let copy_path = path.clone();
        menu_box = menu_box.child(
            item("ctx-copy", i18n::t!("explorer.ctx_copy_path")).on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _window, cx| this.copy_path(&copy_path, cx)),
            ),
        );

        Some(self.explorer_menu_backdrop(menu_box, position, cx))
    }

    /// Show the context menu at the pressed position (window coordinates) on a transparent
    /// backdrop (clicking outside closes it). The menu is a child of it (frontmost).
    fn explorer_menu_backdrop(
        &self,
        menu_box: gpui::Div,
        position: Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _window, cx| this.hide_context_menu(cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _window, cx| this.hide_context_menu(cx)),
            )
            .child(
                // Push the menu back so it isn't clipped at the window's bottom/right edge (blank
                // space is often clicked low down; same as the terminal menu).
                gpui::anchored()
                    .position(position)
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        // Don't pass presses inside the menu down to the Explorer/rows. Otherwise the
                        // same press that selects an item makes the dock reclaim focus, so text typed
                        // into the "New Folder" field doesn't arrive (the row's click also fires).
                        // The menu itself closes after an item is pressed.
                        menu_box.occlude().on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| this.hide_context_menu(cx)),
                        ),
                    ),
            )
            .into_any_element()
    }

    /// "Discard Changes" confirmation (D16). Irreversible, so ask once after the button is pressed.
    /// Default emphasis is on the safe choice (Cancel), so an impulsive press doesn't delete anything.
    pub(crate) fn render_explorer_discard_confirm(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let confirm = self.explorer.read(cx).discard_confirm()?;
        let theme = self.theme.clone();
        let name = confirm
            .path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| confirm.path.display().to_string());
        let relative = self
            .active_worktree()
            .and_then(|worktree| confirm.path.strip_prefix(worktree.root()).ok())
            .map(|relative| relative.display().to_string())
            .unwrap_or_else(|| confirm.path.display().to_string());
        let body = match confirm.status {
            StatusKind::Untracked | StatusKind::Added => {
                i18n::t!("explorer.discard_body_untracked", "key" => keymap_core::keystroke_label("cmd-z"))
            }
            _ => i18n::t!("explorer.discard_body"),
        };
        let button = |element_id: &'static str, label: String, primary: bool| {
            div()
                .id(element_id)
                .px(px(12.))
                .py(px(5.))
                .rounded(px(6.))
                .border_1()
                .border_color(if primary { theme.fg2 } else { theme.border })
                .when(primary, |element| element.bg(theme.bg3))
                .text_size(px(12.))
                .text_color(if primary { theme.fg0 } else { theme.fg1 })
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(label)
        };
        let dialog = div()
            .w(px(440.))
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .rounded(px(10.))
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(12.),
                gpui::hsla(0., 0., 0., 0.5),
            )
            .blur_radius(px(32.))])
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg0)
                    .child(SharedString::from(
                        i18n::t!("explorer.discard_title", "name" => name),
                    )),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(theme.fg1)
                    .child(SharedString::from(body)),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .font_family(ui::code_font(cx))
                    .text_color(theme.fg2)
                    .child(SharedString::from(relative)),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(6.))
                    .pt(px(4.))
                    .child(
                        button(
                            "explorer-discard-confirm",
                            i18n::t!("explorer.discard_confirm"),
                            false,
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| this.confirm_discard(window, cx)),
                        ),
                    )
                    .child(
                        button(
                            "explorer-discard-cancel",
                            i18n::t!("explorer.discard_cancel"),
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| this.cancel_discard(cx)),
                        ),
                    ),
            );
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_start()
                .justify_center()
                .pt(px(140.))
                .bg(gpui::hsla(0., 0., 0., 0.4))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| this.cancel_discard(cx)),
                )
                .child(dialog)
                .into_any_element(),
        )
    }

    // Project-wide search panel (overlay, Cmd+Shift+F). Results are grouped by file;
    // clicking one or pressing Enter jumps to it.
    pub(crate) fn render_search_panel(&self, _cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        self.search_panel
            .as_ref()
            .map(|panel| panel.clone().into_any_element())
    }

    // Hot-exit restore/discard bar (shown when a previous unsaved snapshot is found at startup, M10).
}
