//! Rendering of a tool-call step row (⏺ tool + args → ⎿ result, diffs, subagent folds).
//!
//! Split out of `transcript_view.rs`: the step row is the largest single entry type, and the file
//! sits at its size cap. Everything here is drawn inside the transcript list, one row per step.

use super::*;

impl AgentPanel {
    /// One ⏺ tool step: title line (+ Preview link), collapsed args, inline diffs, ⎿ result and
    /// subagent steps folded under the row.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_step_entry(
        &self,
        index: usize,
        id: Option<&str>,
        tool: SharedString,
        args: SharedString,
        result: Option<SharedString>,
        result_lines: usize,
        diffs: &[PermissionDiff],
        parent: Option<&str>,
        color: Hsla,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = &self.theme;
        let result_language = infer_language_from_tool_argument(args.as_ref())
            .or_else(|| infer_language_from_tool_argument(tool.as_ref()));
        let args_language = args
            .contains('\n')
            .then(|| infer_language_from_tool_argument(tool.as_ref()))
            .flatten();
        // Claude's Write/Edit puts the path in the title itself (`Write /very/long/path`), so
        // do not show the same path again as args (prevents the same string appearing twice on one line).
        // With a diff the args line drops out entirely: the diff already carries the file.
        let show_args = !args.is_empty() && !tool.contains(args.as_ref()) && diffs.is_empty();
        // Long/multi-line arguments (Bash commands, etc.) are collapsed to one line by default, expanded on click
        // (same as results ⎿). Short paths/commands are shown as-is.
        let args_collapsible = show_args
            && (args.contains('\n') || args.chars().count() > STEP_ARGS_COLLAPSE_MIN_CHARS);
        // Tool names and paths have no length limit (agent-controlled). To **always fit within the panel**,
        // put exactly one "take the rest and wrap" element on the line (= `flex_1` + `min_w_0`,
        // see "Rules for stretchable text" at the top of this module). Only when the tool name is short and the args need no collapsing
        // put the path right after it (collapsible args go to their own row below).
        let inline_args =
            show_args && !args_collapsible && tool.chars().count() <= STEP_TITLE_INLINE_MAX_CHARS;
        let title = if inline_args {
            div().flex_none() // natural width: path comes right after the title
        } else {
            div().flex_1().min_w_0() // take the remaining width and wrap
        };
        // If the written file can be previewed on its own (HTML / Markdown), put a link on
        // the step's title line (it used to be a chip below the step, costing a row per
        // write). Decide using the **structured path** (the diff's path) + existence +
        // extension, not by parsing the tool's prose (`docs/CHAT.md` §3.3).
        let preview = self.step_preview_path(diffs);
        let mut body = div()
            .flex_1()
            .flex()
            .flex_col()
            .min_w_0()
            .gap(px(4.))
            .child(
                div()
                    .flex()
                    // With baseline alignment, the tool name drops by one line when the path wraps (misaligned with ⏺).
                    .items_start()
                    .gap(px(6.))
                    .child(
                        title
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg0)
                            .child(self.selectable_text(tool.clone(), cx)),
                    )
                    .when(inline_args, |element| {
                        element.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_family(ui::code_font(cx))
                                .text_size(px(12.))
                                .text_color(theme.fg2)
                                .child(self.linked_text(args.clone(), cx)),
                        )
                    })
                    .children(preview.map(|path| self.render_preview_link(index, path, theme, cx))),
            );
        // Show arguments on their own row (when they did not fit inline).
        if show_args && !inline_args {
            if args_collapsible {
                // Long/multi-line commands collapse to ▸ + one-line preview, expanded on click.
                let expanded = self.is_args_expanded(index);
                let header = div()
                    .id(("step-args", index))
                    .role(Role::Button)
                    .aria_label(i18n::t!("tools.input_label"))
                    .aria_expanded(expanded)
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .cursor_pointer()
                    .font_family(ui::code_font(cx))
                    .text_size(px(12.))
                    .text_color(theme.fg2)
                    .child(div().flex_none().text_size(px(10.)).child(if expanded {
                        "▾"
                    } else {
                        "▸"
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(step_args_preview(tool.as_ref(), args.as_ref())),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            cx.stop_propagation();
                            this.toggle_args(index, cx);
                        }),
                    );
                let mut column = div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .gap(px(3.))
                    .child(header);
                if expanded {
                    column = column.child(
                        div()
                            .min_w_0()
                            .font_family(ui::code_font(cx))
                            .text_size(px(12.))
                            .text_color(theme.fg2)
                            .child(self.push_selectable(
                                args.clone(),
                                self.syntax_highlights(args_language, args.as_ref()),
                                cx,
                            )),
                    );
                }
                body = body.child(column);
            } else {
                // A long tool name plus another path does not fit on one line. Drop the path to the next line (do not clip horizontally).
                body = body.child(
                    div().flex().child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family(ui::code_font(cx))
                            .text_size(px(12.))
                            .text_color(theme.fg2)
                            .child(self.linked_text(args.clone(), cx)),
                    ),
                );
            }
        }
        // Edit tools: show the before/after diff inline in the transcript. The step title
        // already names the file, so the diff draws without its own path header.
        for diff in diffs {
            body = body.child(render_diff(diff, theme, ui::code_font(cx), false));
        }
        // Bash/Read etc.: output on a ⎿ line (already rounded to 100 lines at each end by cap_output). Long output is
        // collapsed by default, expanded by clicking the summary line (so reading code does not scroll the transcript away,
        // same as Thinking).
        if let Some(result) = result {
            // The summary shows the line count **before rounding**. Recounting from the displayed body would make
            // 2000 lines look like "201 lines", making the collapse dishonestly smaller.
            let shown_lines = result.lines().count().max(1);
            let line_count = result_lines.max(shown_lines);
            let collapsible =
                shown_lines > STEP_COLLAPSE_MIN_LINES || result.len() > STEP_COLLAPSE_MIN_BYTES;
            let expanded = self.is_step_expanded(index);
            // Keep the whole result in one region so multi-line copies preserve the original newlines.
            let mut row = div()
                .flex()
                .items_start()
                .gap(px(4.))
                .pt(px(3.))
                .font_family(ui::code_font(cx))
                .text_size(px(12.))
                .text_color(theme.fg2)
                .child(div().flex_none().child("⎿"));
            if collapsible {
                let header = div()
                    .id(("step-result", index))
                    .role(Role::Button)
                    .aria_label(i18n::t!("agent.result_lines", "n" => line_count))
                    .aria_expanded(expanded)
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .cursor_pointer()
                    .child(div().flex_none().text_size(px(10.)).child(if expanded {
                        "▾"
                    } else {
                        "▸"
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(step_result_summary(result.as_ref(), line_count)),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            cx.stop_propagation();
                            this.toggle_step(index, cx);
                        }),
                    );
                let mut column = div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .gap(px(3.))
                    .child(header);
                if expanded {
                    column = column.child(div().min_w_0().child(self.push_selectable(
                        result.clone(),
                        self.syntax_highlights(result_language, result.as_ref()),
                        cx,
                    )));
                }
                row = row.child(column);
            } else {
                row = row.child(div().flex_1().min_w_0().child(self.push_selectable(
                    result.clone(),
                    self.syntax_highlights(result_language, result.as_ref()),
                    cx,
                )));
            }
            body = body.child(row);
        }
        // Task / Agent tools: collapse the subagent steps they ran under this row (O17).
        if let Some(step_id) = id {
            body = body.children(self.render_subagent_steps(index, step_id, color, cx));
        }
        div()
            .flex()
            .gap(px(8.))
            .text_size(px(12.5))
            // Only fill when the theme defines the step surface (chat_step_bg). Default is no fill = previous appearance.
            // Subagent steps (rows collapsed inside the parent step) are inside the parent's surface, so do not fill them.
            .when_some(
                theme.chat_step_bg.filter(|_| parent.is_none()),
                |element, background| {
                    element
                        .bg(background)
                        .rounded(px(7.))
                        .px(px(10.))
                        .py(px(6.))
                },
            )
            .child(div().flex_none().text_color(claude_bullet()).child("⏺"))
            .child(body)
            .into_any_element()
    }
}
