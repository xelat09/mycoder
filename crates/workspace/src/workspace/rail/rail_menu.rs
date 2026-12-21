use super::*;

use gpui::Role;

impl Workspace {
    /// Copy characters from the rails menu (path, branch name, O21). Close it and reveal what you photographed.
    pub(crate) fn copy_from_rail_menu(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        self.close_rail_menu(cx);
        let color = self.accent();
        self.push_toast(i18n::t!("rail.copied", "text" => text).into(), color, cx);
    }

    /// Right-click menu for rail items (M10-2). Color swatch + new window / removed from rail /
    /// (For worktree tab) Delete worktree/branch. Destructive operations are double-checked.
    pub(crate) fn render_rail_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.overlays.rail_menu.as_ref()?;
        let index = menu.project_index;
        let position = menu.position;
        let theme = self.theme.clone();
        let slot = self.project_sessions.projects.get(index)?;
        let is_worktree = slot.worktree_branch.is_some();
        let slot_root = slot.worktree.root().to_path_buf();
        let branch = slot.branch.clone().or_else(|| slot.worktree_branch.clone());
        // If it is a Task (not an integration destination/there is a branch), you can cut the child Task from there (O21/A07).
        let can_branch_task = !slot.task_space.is_integration() && branch.is_some();
        let (bg2, bg3, border, fg0, fg1, fg2, err) = (
            theme.bg2,
            theme.bg3,
            theme.border,
            theme.fg0,
            theme.fg1,
            theme.fg2,
            theme.err,
        );

        // Regular menu line (icon + label). danger=true is a deletion type (hover is red).
        let make_row =
            move |row_id: &'static str, icon: &'static str, label: SharedString, danger: bool| {
                let base = fg1;
                div()
                    .id(row_id)
                    .role(Role::MenuItem)
                    .aria_label(label.clone())
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(5.))
                    .text_size(px(12.))
                    .text_color(base)
                    .cursor_pointer()
                    .hover(move |style| {
                        if danger {
                            style.bg(bg3).text_color(err)
                        } else {
                            style.bg(bg3).text_color(fg0)
                        }
                    })
                    .child(div().w(px(14.)).flex_none().text_color(fg2).child(icon))
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(label),
                    )
            };

        let mut menu_box = div()
            .id("rail-menu")
            .role(Role::Menu)
            .aria_label(slot.name.clone())
            .absolute()
            .left(position.x + px(8.))
            .top(position.y)
            .w(px(228.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .p(px(4.))
            .bg(bg2)
            .border_1()
            .border_color(border)
            .rounded(px(8.))
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(6.),
                gpui::hsla(0., 0., 0., 0.4),
            )
            .blur_radius(px(16.))])
            // Clicks inside the menu are not transmitted to the backdrop behind it (prevents closing/accidental explosion).
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            // Color swatch column (fast color change; hexes outside the allowed list go to "Other colors...").
            .child(div().flex().flex_wrap().gap(px(5.)).p(px(4.)).children(
                theme_core::IDENTITY_PALETTE_HEXES.iter().enumerate().map(
                    |(swatch_index, &value)| {
                        let hex = format!("#{value:06x}");
                        let color =
                            parse_hex_color(&hex).unwrap_or_else(|| project_color(swatch_index));
                        div()
                            .id(("rail-swatch", swatch_index))
                            .role(Role::Button)
                            .aria_label(hex.clone())
                            .size(px(20.))
                            .rounded(px(6.))
                            .bg(color)
                            .cursor_pointer()
                            .hover(|style| style.border_2().border_color(gpui::white()))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    this.apply_project_color(index, color, &hex, window, cx);
                                    this.close_rail_menu(cx);
                                }),
                            )
                    },
                ),
            ))
            // "Other colors..." = Go to full color picker with hex input (escape hatch).
            .child(
                make_row(
                    "rail-more-colors",
                    "🎨",
                    SharedString::from(i18n::t!("rail.menu_more_colors")),
                    false,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.close_rail_menu(cx);
                        this.open_color_picker(index, position, window, cx);
                    }),
                ),
            )
            .child(div().h(px(1.)).bg(border).my(px(2.)))
            // Open in a new window (downgrades old/default behavior to explicit operation).
            .child({
                let path = slot_root.clone();
                make_row(
                    "rail-new-window",
                    "⧉",
                    SharedString::from(i18n::t!("rail.menu_new_window")),
                    false,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        this.close_rail_menu(cx);
                        this.open_folder_as_window(path.clone(), cx);
                    }),
                )
            })
            // Details (O21/A12): Branch, starting point, location, time of creation, thread, and last request in one sheet.
            .child(
                make_row(
                    "rail-details",
                    "ⓘ",
                    SharedString::from(i18n::t!("rail.menu_details")),
                    false,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| this.show_task_details(index, cx)),
                ),
            )
            // New Task (O21, A07) from this Task: Put the branch of this Task as the starting point and open + Task.
            // The created Task will appear below this Task in the sidebar.
            .when(can_branch_task, |menu| {
                menu.child(
                    make_row(
                        "rail-new-child-task",
                        "↳",
                        SharedString::from(i18n::t!("rail.menu_new_child_task")),
                        false,
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.close_rail_menu(cx);
                            this.open_new_task_from(index, window, cx);
                        }),
                    ),
                )
            })
            // Copy path/branch name (move O21/Task to terminal or another tool).
            .child({
                let text = slot_root.display().to_string();
                make_row(
                    "rail-copy-path",
                    "📋",
                    SharedString::from(i18n::t!("rail.menu_copy_path")),
                    false,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        this.copy_from_rail_menu(text.clone(), cx);
                    }),
                )
            })
            .when_some(branch, |menu, branch| {
                menu.child(
                    make_row(
                        "rail-copy-branch",
                        "⎇",
                        SharedString::from(i18n::t!("rail.menu_copy_branch")),
                        false,
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            this.copy_from_rail_menu(branch.clone(), cx);
                        }),
                    ),
                )
            })
            .child(div().h(px(1.)).bg(border).my(px(2.)))
            // Remove from the rail (safety = disk intact. Erase only the display).
            .child(
                make_row(
                    "rail-remove",
                    "✕",
                    SharedString::from(i18n::t!("rail.menu_remove")),
                    false,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.remove_project_slot(index, window, cx)
                    }),
                ),
            );

        // Worktree tab only: Delete worktree / Delete branch along with worktree.
        // Confirmation has been unified into a dialog that counts and shows "what you have to lose" (2026-07-27).
        // Old: Double confirmation that forces you to press the same line again — obsolete as it adds no meaningful information.
        if is_worktree {
            menu_box = menu_box.child(
                make_row(
                    "rail-remove-worktree",
                    "🗂",
                    SharedString::from(i18n::t!("rail.menu_remove_worktree")),
                    true,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.request_worktree_delete(index, false, window, cx);
                    }),
                ),
            );
            menu_box = menu_box.child(
                make_row(
                    "rail-delete-branch",
                    "🗑",
                    SharedString::from(i18n::t!("rail.menu_delete_branch")),
                    true,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.request_worktree_delete(index, true, window, cx);
                    }),
                ),
            );
        }

        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| this.close_rail_menu(cx)),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, _window, cx| this.close_rail_menu(cx)),
                )
                .child(menu_box)
                .into_any_element(),
        )
    }
}
