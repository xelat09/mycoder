//! Right-click menu for transcript links (requested by the user on 2026-11-12).
//!
//! Left-click still means "Open in mycoder". Right-click lets you choose how to open:
//! File = Open / Reveal in Finder / Open with default app / Copy path / Copy relative path,
//! URL = Open / Copy URL. Finder and default app apply only to local targets (passing an SSH path to
//! the local Finder is meaningless). Wording reuses the same i18n keys as the explorer and tab menus.

use super::*;

/// Right-click menu for a transcript link.
pub(crate) struct LinkMenu {
    /// Destination of the clicked link (resolved at render time).
    pub(crate) destination: LinkDestination,
    /// Click position (window coordinates); becomes the top-left of the menu.
    pub(crate) position: gpui::Point<Pixels>,
}

/// Action performed by one menu item.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum LinkMenuAction {
    Open,
    Reveal,
    OpenWithDefaultApp,
    CopyPath,
    CopyRelativePath,
}

impl AgentPanel {
    /// If the right-click was on a link, open the menu and return `true` (do nothing for anything else).
    pub(crate) fn open_link_menu_at(
        &mut self,
        position: gpui::Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((_, _, destination)) = self.link_at(position, cx) else {
            return false;
        };
        self.open_menu = None;
        self.close_selector_menu_state(cx);
        self.thread_menu = None;
        self.link_menu = Some(LinkMenu {
            destination,
            position,
        });
        cx.notify();
        true
    }

    /// Close the menu. Returns `true` if it was open.
    pub(crate) fn close_link_menu(&mut self, cx: &mut Context<Self>) -> bool {
        if self.link_menu.take().is_some() {
            cx.notify();
            return true;
        }
        false
    }

    /// For development (offscreen verification): open the menu with a destination passed directly.
    #[cfg(debug_assertions)]
    pub fn debug_open_link_menu(
        &mut self,
        path: PathBuf,
        position: gpui::Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.link_menu = Some(LinkMenu {
            destination: LinkDestination::File {
                path,
                line: None,
                column: None,
            },
            position,
        });
        cx.notify();
    }

    /// Items shown for a destination (top to bottom). One separator between "Open" and "Copy".
    pub(crate) fn link_menu_actions(&self, destination: &LinkDestination) -> Vec<LinkMenuAction> {
        match destination {
            LinkDestination::Url(_) => vec![LinkMenuAction::Open, LinkMenuAction::CopyPath],
            LinkDestination::File { path, .. } => {
                let mut actions = vec![
                    LinkMenuAction::Open,
                    LinkMenuAction::Reveal,
                    LinkMenuAction::OpenWithDefaultApp,
                    LinkMenuAction::CopyPath,
                ];
                if self.link_relative_path(path).is_some() {
                    actions.push(LinkMenuAction::CopyRelativePath);
                }
                actions
            }
        }
    }

    /// Path relative to the destination project's root (`None` if outside the root or the root itself).
    fn link_relative_path(&self, path: &Path) -> Option<String> {
        let root = self.dest_cwd.as_ref()?;
        let relative = path.strip_prefix(root).ok()?;
        let text = relative.to_string_lossy();
        (!text.is_empty()).then(|| text.into_owned())
    }

    /// Execute the item and close the menu.
    pub(crate) fn run_link_menu_action(
        &mut self,
        destination: LinkDestination,
        action: LinkMenuAction,
        cx: &mut Context<Self>,
    ) {
        self.link_menu = None;
        match (action, &destination) {
            (LinkMenuAction::Open, _) => self.activate_link(destination, cx),
            (LinkMenuAction::Reveal, LinkDestination::File { path, .. }) => {
                if let Err(error) = project::reveal_in_finder_local(path) {
                    eprintln!("Failed to reveal in Finder: {error:#}");
                }
            }
            (LinkMenuAction::OpenWithDefaultApp, LinkDestination::File { path, .. }) => {
                if let Err(error) = project::open_with_default_app_local(path) {
                    eprintln!("Failed to open with default app: {error:#}");
                }
            }
            (LinkMenuAction::CopyPath, LinkDestination::File { path, .. }) => {
                cx.write_to_clipboard(ClipboardItem::new_string(
                    path.to_string_lossy().into_owned(),
                ));
            }
            (LinkMenuAction::CopyPath, LinkDestination::Url(url)) => {
                cx.write_to_clipboard(ClipboardItem::new_string(url.to_string()));
            }
            (LinkMenuAction::CopyRelativePath, LinkDestination::File { path, .. }) => {
                if let Some(relative) = self.link_relative_path(path) {
                    cx.write_to_clipboard(ClipboardItem::new_string(relative));
                }
            }
            // Don't show Finder / default app / relative path for URLs (`link_menu_actions`).
            (_, LinkDestination::Url(_)) => {}
        }
        cx.notify();
    }

    /// Right-click menu for a transcript link. Surface matches the thread menu (bg2, border, 8px corners, shadow), with neutral colors.
    pub(crate) fn render_link_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.link_menu.as_ref()?;
        let destination = menu.destination.clone();
        let theme = self.theme.clone();
        let is_url = matches!(destination, LinkDestination::Url(_));
        let mut menu_box = div()
            .w(px(210.))
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .rounded(px(8.))
            .p(px(4.))
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(6.),
                gpui::hsla(0., 0., 0., 0.4),
            )
            .blur_radius(px(16.))])
            // Clicking outside the menu closes it (including outside the transcript/panel).
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.close_link_menu(cx);
            }));
        let mut previous: Option<LinkMenuAction> = None;
        for action in self.link_menu_actions(&destination) {
            let copies = matches!(
                action,
                LinkMenuAction::CopyPath | LinkMenuAction::CopyRelativePath
            );
            let previous_copies = matches!(
                previous,
                Some(LinkMenuAction::CopyPath | LinkMenuAction::CopyRelativePath)
            );
            if previous.is_some() && copies && !previous_copies {
                menu_box = menu_box.child(div().my(px(3.)).h(px(1.)).bg(theme.border));
            }
            previous = Some(action);
            let (id, label) = match action {
                LinkMenuAction::Open => ("link-menu-open", i18n::t!("explorer.ctx_open")),
                LinkMenuAction::Reveal => ("link-menu-reveal", i18n::t!("explorer.ctx_reveal")),
                LinkMenuAction::OpenWithDefaultApp => (
                    "link-menu-open-default",
                    i18n::t!("explorer.ctx_open_default"),
                ),
                LinkMenuAction::CopyPath if is_url => {
                    ("link-menu-copy-url", i18n::t!("link.ctx_copy_url"))
                }
                LinkMenuAction::CopyPath => {
                    ("link-menu-copy-path", i18n::t!("explorer.ctx_copy_path"))
                }
                LinkMenuAction::CopyRelativePath => (
                    "link-menu-copy-relative",
                    i18n::t!("tabs.ctx_copy_relative"),
                ),
            };
            let target = destination.clone();
            menu_box = menu_box.child(
                div()
                    .id(id)
                    .flex()
                    .items_center()
                    .px(px(9.))
                    .py(px(5.))
                    .rounded(px(5.))
                    .text_size(px(12.))
                    .text_color(theme.fg1)
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .child(label)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            cx.stop_propagation();
                            this.run_link_menu_action(target.clone(), action, cx);
                        }),
                    ),
            );
        }
        Some(
            gpui::deferred(
                gpui::anchored()
                    .position(menu.position)
                    .snap_to_window()
                    .child(menu_box),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }
}
