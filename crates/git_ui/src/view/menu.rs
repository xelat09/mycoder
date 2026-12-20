//! Right-click menus for the Git workspace.

use super::*;

pub(super) fn change_context_menu(
    panel: &mut GitPanel,
    cx: &mut Context<GitPanel>,
) -> Option<AnyElement> {
    let menu = panel.change_menu.clone()?;
    let theme = panel.theme.clone();
    let path = menu.path.clone();
    let staged = menu.staged;
    let untracked = menu.untracked;
    let position = menu.position;
    let mut items: Vec<AnyElement> = Vec::new();
    if staged {
        let action_path = path.clone();
        items.push(menu_action(
            "ctx-unstage",
            "Unstage file",
            false,
            &theme,
            move |_this, cx| cx.emit(GitPanelEvent::Unstage(action_path.clone())),
            cx,
        ));
    } else {
        let action_path = path.clone();
        items.push(menu_action(
            "ctx-stage",
            "Stage file",
            false,
            &theme,
            move |_this, cx| cx.emit(GitPanelEvent::Stage(action_path.clone())),
            cx,
        ));
    }
    items.push(menu_action(
        "ctx-shelve",
        "Shelve changes",
        false,
        &theme,
        |_this, cx| cx.emit(GitPanelEvent::SaveShelf(None)),
        cx,
    ));
    items.push(menu_separator(&theme));
    {
        let action_path = path.clone();
        items.push(menu_action(
            "ctx-diff",
            "Open diff",
            false,
            &theme,
            move |_this, cx| cx.emit(GitPanelEvent::OpenDiff(action_path.clone())),
            cx,
        ));
    }
    {
        let action_path = path.clone();
        items.push(menu_action(
            "ctx-history",
            "File history",
            false,
            &theme,
            move |this, cx| this.show_history_for(action_path.clone(), staged, untracked, cx),
            cx,
        ));
    }
    {
        let action_path = path.clone();
        items.push(menu_action(
            "ctx-blame",
            "Blame",
            false,
            &theme,
            move |this, cx| this.show_blame_for(action_path.clone(), staged, untracked, cx),
            cx,
        ));
    }
    items.push(menu_separator(&theme));
    items.push(menu_action(
        "ctx-copy-path",
        "Copy path",
        false,
        &theme,
        move |_this, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(path.display().to_string()))
        },
        cx,
    ));

    let menu_box = div()
        .occlude()
        .w(px(210.))
        .rounded(px(7.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.bg2)
        .py(px(4.))
        .flex()
        .flex_col()
        .shadow(vec![gpui::BoxShadow::new(
            px(0.),
            px(8.),
            gpui::hsla(0., 0., 0., 0.45),
        )
        .blur_radius(px(20.))])
        .children(items);

    Some(
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _window, cx| {
                    this.change_menu = None;
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _window, cx| {
                    this.change_menu = None;
                    cx.notify();
                }),
            )
            .child(
                gpui::anchored()
                    .position(position)
                    .snap_to_window_with_margin(px(8.))
                    .child(menu_box),
            )
            .into_any_element(),
    )
}

fn menu_action(
    id: &'static str,
    label: &'static str,
    danger: bool,
    theme: &Theme,
    action: impl Fn(&mut GitPanel, &mut Context<GitPanel>) + 'static,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    div()
        .id(id)
        .mx(px(4.))
        .px(px(8.))
        .h(px(24.))
        .flex()
        .items_center()
        .rounded(px(4.))
        .text_size(TEXT_MD)
        .text_color(if danger { theme.err } else { theme.fg1 })
        .cursor_pointer()
        .hover(move |style| {
            style
                .bg(theme.bg3)
                .text_color(if danger { theme.err } else { theme.fg0 })
        })
        .child(SharedString::from(label))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _window, cx| {
                action(this, cx);
                this.change_menu = None;
                cx.notify();
            }),
        )
        .into_any_element()
}

fn menu_separator(theme: &Theme) -> AnyElement {
    div()
        .h(px(1.))
        .mx(px(8.))
        .my(px(4.))
        .bg(theme.border)
        .into_any_element()
}
