use crate::{TerminalEvent, TerminalView};
use gpui::{
    div, prelude::*, px, svg, App, Context, Entity, EventEmitter, Global, Hsla, IntoElement,
    MouseButton, PromptButton, PromptLevel, Render, SharedString, StyleRefinement, Window,
};
use std::path::PathBuf;
use theme_core::Theme;
use ui::Tooltip;

/// Where to make a terminal and shell. ProjectSession is resolved and passed only once from Host.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalLaunch {
    pub cwd: Option<PathBuf>,
    pub shell: Option<(String, Vec<String>)>,
}

impl TerminalLaunch {
    /// launch (O25) with the shell selected in the settings. Only launch with cwd will match.
    /// If the shell is empty, do nothing (default of OS = mac / Linux is `$SHELL`, Windows is pwsh → powershell).
    pub fn with_shell(mut self, shell: Option<&TerminalShell>) -> Self {
        let Some(shell) = shell else {
            return self;
        };
        let program = shell.program.trim();
        if program.is_empty() || self.cwd.is_none() {
            return self;
        }
        self.shell = Some((program.to_string(), shell.args.clone()));
        self
    }
}

/// The shell and arguments selected in the settings (O25·`terminal_shell` / `terminal_shell_args`). workspace made from settings
/// Place it in global. It only works on the newly opened terminal (does not recreate the open terminal/runs the command)
/// (The terminal remains specified as [`TerminalDock::open_command`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalShell {
    pub program: String,
    pub args: Vec<String>,
}

impl Global for TerminalShell {}

/// One frequently used command (O25·Quick Commands).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickCommand {
    /// The name to appear on the button.
    pub name: String,
    /// Command to run in a new terminal (same as typing in a shell).
    pub command: String,
}

/// List of frequently used commands (`quick_commands`). workspace is created from the settings and placed in global.
/// Select ▶ on the dock to open a new terminal and run it there (if the project is SSH, then SSH).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuickCommands(pub Vec<QuickCommand>);

impl Global for QuickCommands {}

/// Notification from TerminalDock to shell.
pub enum TerminalDockEvent {
    OpenPath {
        path: String,
        line: u32,
    },
    /// Click URL on the terminal (raise `TerminalEvent::OpenUrl` as is).
    OpenUrl(String),
    Dismissed,
    /// Double-click the tab (rename/O24). The input field is provided by the parent (this crate does not know the editor).
    RenameRequested(Entity<TerminalView>),
    /// "▾" next to "+": Select a shell and open a new terminal. The list of contained shells and the picker are owned by the parent.
    /// (This crate does not know the settings or the picker). If selected, the parent calls [`TerminalDock::add_with_shell`].
    ChooseShell,
}

/// One dock tab (O24/split): Terminals placed side by side. If there is one, it is not divided.
struct TerminalTab {
    panes: Vec<Entity<TerminalView>>,
    /// The terminal in front of the tab (keystroke goes, ⌘W closes, CLI's "current terminal").
    focused: usize,
}

impl TerminalTab {
    fn single(terminal: Entity<TerminalView>) -> Self {
        Self {
            panes: vec![terminal],
            focused: 0,
        }
    }

    fn focused_pane(&self) -> &Entity<TerminalView> {
        &self.panes[self.focused.min(self.panes.len() - 1)]
    }
}

/// The number of devices that can be placed side-by-side on one tab (without making each one too narrow).
pub const MAX_PANES: usize = 4;

/// 1 Terminal tabs belonging to project. Own the life cycle of PTY and active index together.
/// Tabs can be split horizontally (one level, same as "split terminal" in O24, ⌘\, VSCode).
pub struct TerminalDock {
    tabs: Vec<TerminalTab>,
    /// Terminal located at Fleet. Retains the same PTY even if removed from the dock display list.
    detached: std::collections::BTreeMap<u64, Entity<TerminalView>>,
    active: usize,
    launch: TerminalLaunch,
    theme: Theme,
    /// Project color (frame/caret of search field on each terminal).
    accent: Hsla,
    /// Do you have the frequently used commands open (▶·O25 in the dock)?
    quick_open: bool,
    /// Close button tooltip (If not, "Close lower dock"/"Hide" floating terminal/O24).
    close_tip: Option<SharedString>,
    /// Do not launch PTY in testing ([`Self::use_test_terminals`]). It doesn't exist in the production build.
    #[cfg(feature = "test-support")]
    test_terminals: bool,
}

impl TerminalDock {
    pub fn new(launch: TerminalLaunch, theme: Theme) -> Self {
        Self {
            tabs: Vec::new(),
            detached: Default::default(),
            active: 0,
            launch,
            quick_open: false,
            close_tip: None,
            accent: theme.fg2,
            theme,
            #[cfg(feature = "test-support")]
            test_terminals: false,
        }
    }

    /// From now on, the terminal created by this Dock will not be PTY (due to the determinism of `gpui::test`).
    /// From the test, the route to increase the number of terminals via `start_session` (“add terminal” of Fleet)
    /// A mouth that allows you to pass through. It does not enter the production path.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn use_test_terminals(&mut self) {
        self.test_terminals = true;
    }

    /// For testing: Number of tabs and number of previous tab.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn debug_tabs(&self) -> (usize, usize) {
        (self.tabs.len(), self.active)
    }

    /// For testing: the number of devices in the previous tab and the number of the device in front of it.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn debug_panes(&self) -> (usize, usize) {
        self.tabs
            .get(self.active)
            .map(|tab| (tab.panes.len(), tab.focused))
            .unwrap_or((0, 0))
    }

    /// Terminals of dock tabs (from left, including splits).
    fn docked(&self) -> impl Iterator<Item = &Entity<TerminalView>> {
        self.tabs.iter().flat_map(|tab| tab.panes.iter())
    }

    /// Close button tooltip override (when placed other than the bottom dock/O24 floating terminal).
    pub fn with_close_tip(mut self, tip: impl Into<SharedString>) -> Self {
        self.close_tip = Some(tip.into());
        self
    }

    /// The project color for the terminals you will create and the terminals you currently have.
    pub fn with_accent(mut self, accent: Hsla) -> Self {
        self.accent = accent;
        self
    }

    /// When the project color changes (rail color change). Distribute it to your existing devices as well.
    pub fn set_accent(&mut self, accent: Hsla, cx: &mut Context<Self>) {
        self.accent = accent;
        let terminals: Vec<Entity<TerminalView>> = self
            .docked()
            .chain(self.detached.values())
            .cloned()
            .collect();
        for terminal in terminals {
            terminal.update(cx, |terminal, cx| terminal.set_accent(accent, cx));
        }
    }

    /// launch of the terminal to open the shell (guess the shell in settings/O25).
    fn shell_launch(&self, cx: &App) -> TerminalLaunch {
        self.launch
            .clone()
            .with_shell(cx.try_global::<TerminalShell>())
    }

    fn create_terminal(
        &self,
        launch: TerminalLaunch,
        cx: &mut Context<Self>,
    ) -> Entity<TerminalView> {
        let theme = self.theme.clone();
        let accent = self.accent;
        #[cfg(feature = "test-support")]
        if self.test_terminals {
            let terminal = cx.new(|cx| {
                let mut terminal = TerminalView::new_test(theme, cx);
                terminal.accent = accent;
                terminal
            });
            cx.subscribe(&terminal, Self::on_terminal_event).detach();
            return terminal;
        }
        let terminal = cx.new(|cx| {
            let mut terminal = TerminalView::new_with_shell(launch.cwd, launch.shell, theme, cx);
            terminal.accent = accent;
            terminal
        });
        cx.subscribe(&terminal, Self::on_terminal_event).detach();
        terminal
    }

    fn on_terminal_event(
        &mut self,
        _: Entity<TerminalView>,
        event: &TerminalEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            TerminalEvent::OpenPath { path, line } => {
                cx.emit(TerminalDockEvent::OpenPath {
                    path: path.clone(),
                    line: *line,
                });
            }
            TerminalEvent::OpenUrl(url) => cx.emit(TerminalDockEvent::OpenUrl(url.clone())),
            // Redraw the tab name (app title).
            TerminalEvent::TitleChanged => cx.notify(),
        }
    }

    /// Active terminal (None if not created). Read-only accessor used by focus following for project switching
    /// (Unlike [`Self::ensure_active`], it does not start PTY). If it's a split tab, it's the previous device.
    pub fn active_terminal(&self) -> Option<Entity<TerminalView>> {
        self.tabs
            .get(self.active)
            .map(|tab| tab.focused_pane().clone())
    }

    pub fn session(&self, id: u64) -> Option<Entity<TerminalView>> {
        self.detached.get(&id).cloned()
    }

    /// Are there any tabs left in the lower dock? (Collapse the dock after moving the last terminal to the editor area - O24).
    pub fn has_tabs(&self) -> bool {
        !self.tabs.is_empty()
    }

    /// The terminal in the lower dock (the order and division of tabs are from the left) and the active position within it (`terminal list` of CLI).
    /// Read only = Do not start PTY.
    pub fn tab_terminals(&self) -> (Vec<Entity<TerminalView>>, usize) {
        let terminals: Vec<Entity<TerminalView>> = self.docked().cloned().collect();
        let active = self
            .tabs
            .iter()
            .take(self.active)
            .map(|tab| tab.panes.len())
            .sum::<usize>()
            + self
                .tabs
                .get(self.active)
                .map(|tab| tab.focused.min(tab.panes.len() - 1))
                .unwrap_or(0);
        (terminals, active)
    }

    /// Fleet's Task Terminal placed on card (id order, CLI's `terminal list`).
    pub fn placed_terminals(&self) -> Vec<(u64, Entity<TerminalView>)> {
        self.detached
            .iter()
            .map(|(id, terminal)| (*id, terminal.clone()))
            .collect()
    }

    pub fn detached_sessions(&self) -> Vec<u64> {
        self.detached.keys().copied().collect()
    }

    /// Called only by explicit startup operations. Restoring a save arrangement or Render does not start shell.
    pub fn start_session(&mut self, id: u64, cx: &mut Context<Self>) -> Entity<TerminalView> {
        if let Some(terminal) = self.detached.get(&id) {
            return terminal.clone();
        }
        let terminal = self.create_terminal(self.shell_launch(cx), cx);
        self.detached.insert(id, terminal.clone());
        cx.notify();
        terminal
    }

    /// Take the previous terminal to Fleet. If it's a split tab, only that device will appear (the rest will remain on the tab).
    pub fn detach_active(&mut self, id: u64, cx: &mut Context<Self>) -> Entity<TerminalView> {
        self.ensure_active(cx);
        let tab = &mut self.tabs[self.active];
        let pane = tab.focused.min(tab.panes.len() - 1);
        let terminal = tab.panes.remove(pane);
        if tab.panes.is_empty() {
            self.tabs.remove(self.active);
            self.active = self.active.min(self.tabs.len().saturating_sub(1));
        } else {
            tab.focused = pane.min(tab.panes.len() - 1);
        }
        self.detached.insert(id, terminal.clone());
        cx.notify();
        terminal
    }

    pub fn attach_session(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(terminal) = self.detached.remove(&id) {
            self.tabs.push(TerminalTab::single(terminal));
            self.active = self.tabs.len() - 1;
            self.focus_active(window, cx);
            cx.notify();
        }
    }

    pub fn terminate_session(&mut self, id: u64, cx: &mut Context<Self>) {
        self.detached.remove(&id);
        cx.notify();
    }

    /// Number of terminals with processes running in front of them (both dock tabs and terminals placed at Fleet).
    /// ⌘Q·Confirmation when closing the last window (O4) is counted.
    pub fn busy_terminal_count(&self, cx: &App) -> usize {
        self.docked()
            .chain(self.detached.values())
            .filter(|terminal| terminal.read(cx).has_foreground_process())
            .count()
    }

    /// Does any terminal in dock have keyboard focus (focus tracking judgment for project switching)?
    pub fn contains_focus(&self, window: &Window, cx: &App) -> bool {
        self.docked().chain(self.detached.values()).any(|terminal| {
            terminal
                .read(cx)
                .focus_handle()
                .contains_focused(window, cx)
        })
    }

    pub fn ensure_active(&mut self, cx: &mut Context<Self>) -> Entity<TerminalView> {
        if self.tabs.is_empty() {
            let terminal = self.create_terminal(self.shell_launch(cx), cx);
            self.tabs.push(TerminalTab::single(terminal));
            self.active = 0;
        }
        self.active = self.active.min(self.tabs.len() - 1);
        self.tabs[self.active].focused_pane().clone()
    }

    /// A test route that does not start PTY and uses the actual terminal tab vector and active index.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn ensure_active_test(&mut self, cx: &mut Context<Self>) -> Entity<TerminalView> {
        if self.tabs.is_empty() {
            let theme = self.theme.clone();
            let accent = self.accent;
            let terminal = cx.new(|cx| {
                let mut terminal = TerminalView::new_test(theme, cx);
                terminal.accent = accent;
                terminal
            });
            cx.subscribe(&terminal, Self::on_terminal_event).detach();
            self.tabs.push(TerminalTab::single(terminal));
            self.active = 0;
        }
        self.active = self.active.min(self.tabs.len() - 1);
        self.tabs[self.active].focused_pane().clone()
    }

    pub fn focus_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let terminal = self.ensure_active(cx);
        window.focus(&terminal.read(cx).focus_handle(), cx);
    }

    pub fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let terminal = self.create_terminal(self.shell_launch(cx), cx);
        self.tabs.push(TerminalTab::single(terminal));
        self.active = self.tabs.len() - 1;
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Is it the terminal at hand (launch with the working folder = SSH, not the previous `ssh -tt …`? [`TerminalLaunch::with_shell`]
    /// The same line is drawn. Windows also specifies the default shell, so it cannot be determined by the presence or absence of shell).
    pub fn is_local(&self) -> bool {
        self.launch.cwd.is_some()
    }

    /// Open a new terminal with the selected shell (from "▾" - do not change the shell settings). `title` is the tab name
    /// ("Git Bash" "Ubuntu (WSL)"). SSH If it is the destination terminal, do nothing (the shell is the one you are connecting to).
    pub fn add_with_shell(
        &mut self,
        program: String,
        args: Vec<String>,
        title: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_local() {
            return;
        }
        let launch = TerminalLaunch {
            cwd: self.launch.cwd.clone(),
            shell: Some((program, args)),
        };
        self.open_command(launch, title, window, cx);
    }

    /// Split the tab in front horizontally (O24·C02): Open a new terminal to the right of the terminal in front and move keystroke there.
    /// One tab can be up to [`MAX_PANES`] (any more will be a new tab).
    pub fn split(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_active(cx);
        if self.tabs[self.active].panes.len() >= MAX_PANES {
            self.add(window, cx);
            return;
        }
        let terminal = self.create_terminal(self.shell_launch(cx), cx);
        let tab = &mut self.tabs[self.active];
        let position = tab.focused.min(tab.panes.len() - 1) + 1;
        tab.panes.insert(position, terminal);
        tab.focused = position;
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Bring the pressed terminal in front of the split tab (keystroke will be picked up by the terminal itself).
    fn set_focused_pane(&mut self, tab: usize, pane: usize, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get_mut(tab) {
            if pane < tab.panes.len() && tab.focused != pane {
                tab.focused = pane;
                cx.notify();
            }
        }
    }

    /// Run frequently used commands in a new terminal (O25). Since the command is entered after opening the shell, even if it is finished,
    /// The terminal returns to the shell and remains (you can read the output and continue typing).
    pub fn run_quick_command(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(command) = cx
            .try_global::<QuickCommands>()
            .and_then(|commands| commands.0.get(index).cloned())
        else {
            return;
        };
        self.quick_open = false;
        let terminal = self.create_terminal(self.shell_launch(cx), cx);
        terminal
            .read(cx)
            .send_input(&format!("{}\n", command.command));
        self.tabs.push(TerminalTab::single(terminal));
        self.active = self.tabs.len() - 1;
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Open a new tab in the terminal where you want to run the command (such as "Install" in Settings). `title` is the tab name
    /// (It is treated the same as a name given by a person = it appears before the title given by the app).
    pub fn open_command(
        &mut self,
        launch: TerminalLaunch,
        title: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let terminal = self.create_terminal(launch, cx);
        if title.is_some() {
            terminal.update(cx, |terminal, cx| terminal.set_custom_title(title, cx));
        }
        self.tabs.push(TerminalTab::single(terminal));
        self.active = self.tabs.len() - 1;
        self.focus_active(window, cx);
        cx.notify();
    }

    pub fn is_any_focused(&self, window: &Window, cx: &App) -> bool {
        self.docked()
            .any(|terminal| terminal.read(cx).focus_handle().is_focused(window))
    }

    pub fn focus_active_if_present(&self, window: &mut Window, cx: &mut App) {
        if let Some(tab) = self.tabs.get(self.active) {
            window.focus(&tab.focused_pane().read(cx).focus_handle(), cx);
        }
    }

    pub fn insert_text(&self, text: &str, window: &mut Window, cx: &mut App) {
        if let Some(tab) = self.tabs.get(self.active) {
            let terminal = tab.focused_pane();
            terminal.read(cx).insert_text(text);
            window.focus(&terminal.read(cx).focus_handle(), cx);
        }
    }

    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme.clone();
        let terminals: Vec<Entity<TerminalView>> = self
            .docked()
            .chain(self.detached.values())
            .cloned()
            .collect();
        for terminal in terminals {
            terminal.update(cx, |terminal, cx| terminal.set_theme(theme.clone(), cx));
        }
        cx.notify();
    }

    /// ProjectSession Compatible route before creation. After converting to session, dock itself will be switched, so it will no longer be necessary.
    pub fn reset_launch(&mut self, launch: TerminalLaunch, cx: &mut Context<Self>) {
        self.tabs.clear();
        self.detached.clear();
        self.active = 0;
        self.launch = launch;
        cx.notify();
    }

    pub fn emit_open_path(&mut self, path: String, line: u32, cx: &mut Context<Self>) {
        cx.emit(TerminalDockEvent::OpenPath { path, line });
    }

    fn switch_to(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index < self.tabs.len() {
            self.active = index;
            self.focus_active(window, cx);
            cx.notify();
        }
    }

    /// Before closing, check if there is a terminal with a process running in front of it (O4·Close = SIGHUP and stop).
    /// To confirm, use the OS dialog (`Window::prompt` and mac are sheets), and select ⏎ = Close / Esc = Cancel.
    /// Remember the closing target using Entity instead of the subscript so that the order may change while waiting for the answer.
    fn confirm_then(
        &mut self,
        terminals: Vec<Entity<TerminalView>>,
        tab_number: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
        close: fn(&mut Self, &[gpui::EntityId], &mut Window, &mut Context<Self>),
    ) {
        let targets: Vec<gpui::EntityId> = terminals
            .iter()
            .map(|terminal| terminal.entity_id())
            .collect();
        if !terminals
            .iter()
            .any(|terminal| terminal.read(cx).has_foreground_process())
        {
            close(self, &targets, window, cx);
            return;
        }
        let message = i18n::t!("terminal.close_busy_title", "n" => tab_number);
        let detail = i18n::t!("terminal.close_busy_detail");
        let answer = window.prompt(
            PromptLevel::Warning,
            &message,
            Some(&detail),
            &[
                PromptButton::ok(i18n::t!("terminal.close_busy_confirm")),
                PromptButton::cancel(i18n::t!("terminal.close_busy_cancel")),
            ],
            cx,
        );
        cx.spawn_in(window, async move |dock, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let closed = dock.update_in(cx, |dock, window, cx| close(dock, &targets, window, cx));
            if let Err(error) = closed {
                eprintln!("Can't close terminal (dock already missing): {error:#}");
            }
        })
        .detach();
    }

    /// Tab ×: Close all tab terminals (including splits).
    fn close(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        let terminals = tab.panes.clone();
        self.confirm_then(terminals, index + 1, window, cx, Self::close_terminals_now);
    }

    /// ⌘W / × of the divided terminal: Close only that terminal (if it is the last one, then all the tabs).
    fn close_pane(&mut self, tab: usize, pane: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(terminal) = self
            .tabs
            .get(tab)
            .and_then(|tab| tab.panes.get(pane))
            .cloned()
        else {
            return;
        };
        self.confirm_then(
            vec![terminal],
            tab + 1,
            window,
            cx,
            Self::close_terminals_now,
        );
    }

    /// Remove the terminal from the dock (fill in the remaining tabs/delete empty tabs). When all are gone, close the dock.
    /// If the previous tab remains, it remains as is, and if it disappears, the previous tab (or the first one if none) is moved to the front.
    fn close_terminals_now(
        &mut self,
        targets: &[gpui::EntityId],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let old_active = self.active;
        let mut kept = Vec::new();
        for (old_index, mut tab) in std::mem::take(&mut self.tabs).into_iter().enumerate() {
            let focused = tab.focused_pane().entity_id();
            tab.panes
                .retain(|terminal| !targets.contains(&terminal.entity_id()));
            if tab.panes.is_empty() {
                continue;
            }
            tab.focused = tab
                .panes
                .iter()
                .position(|terminal| terminal.entity_id() == focused)
                .unwrap_or_else(|| tab.focused.min(tab.panes.len() - 1));
            kept.push(old_index);
            self.tabs.push(tab);
        }
        if self.tabs.is_empty() {
            self.active = 0;
            cx.emit(TerminalDockEvent::Dismissed);
        } else {
            self.active = match kept.iter().position(|index| *index == old_active) {
                Some(position) => position,
                None => kept
                    .iter()
                    .rposition(|index| *index < old_active)
                    .unwrap_or(0),
            };
            self.focus_active(window, cx);
        }
        cx.notify();
    }
}

impl EventEmitter<TerminalDockEvent> for TerminalDock {}

impl Render for TerminalDock {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let active = self.active;
        let mut header = div()
            .flex()
            .items_center()
            .h(px(28.))
            .flex_none()
            .bg(theme.bg0)
            .border_t_1()
            .border_b_1()
            .border_color(theme.border);
        for (index, tab) in self.tabs.iter().enumerate() {
            let is_active = index == active;
            // Title given by the app (OSC 0 / 2, `✳ Claude Code`, etc.). If not, use consecutive numbers. The split tab is
            // Connect the names of the lined up terminals with ` │ `.
            let title = tab
                .panes
                .iter()
                .map(|terminal| {
                    terminal
                        .read(cx)
                        .display_title()
                        .map(str::to_string)
                        .unwrap_or_else(|| i18n::t!("terminal.tab_title", "n" => index + 1))
                })
                .collect::<Vec<_>>()
                .join(" │ ");
            header = header.child(
                div()
                    .id(("term-tab", index))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h_full()
                    .px(px(10.))
                    .border_r_1()
                    .border_color(theme.border)
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .text_color(if is_active { theme.fg0 } else { theme.fg2 })
                    .when(is_active, |element| element.bg(theme.bg1))
                    .hover(|style| style.bg(theme.bg1))
                    .child(
                        div()
                            .max_w(px(260.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(SharedString::from(title)),
                    )
                    .child(
                        div()
                            .id(("term-tab-close", index))
                            .flex_none()
                            .text_color(theme.fg2)
                            .hover(|style| style.text_color(theme.fg0))
                            .child("×")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.close(index, window, cx);
                                }),
                            ),
                    )
                    // The first time is to switch, and the second time (double click) is to ask to change the name (O24/if split, the terminal in front).
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                            if event.click_count >= 2 {
                                if let Some(terminal) =
                                    this.tabs.get(index).map(|tab| tab.focused_pane().clone())
                                {
                                    cx.emit(TerminalDockEvent::RenameRequested(terminal));
                                }
                            } else {
                                this.switch_to(index, window, cx);
                            }
                        }),
                    ),
            );
        }
        let quick_commands = cx
            .try_global::<QuickCommands>()
            .map(|commands| commands.0.clone())
            .unwrap_or_default();
        let header = header
            .child(
                div()
                    .id("term-add")
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(28.))
                    .h_full()
                    .text_color(theme.fg2)
                    .cursor_pointer()
                    .hover(|style| style.text_color(theme.fg0).bg(theme.bg1))
                    .child("+")
                    .tooltip(Tooltip::text(i18n::t!("terminal.add_tip"), theme.clone()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| this.add(window, cx)),
                    ),
            )
            // “▾”: Select a shell and open a new one (PowerShell / Command Prompt / Git Bash / WSL …).
            // Only the terminal at hand (SSH The shell at the end is the one you are connecting to).
            .when(self.is_local(), |header| {
                header.child(
                    div()
                        .id("term-add-shell")
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(18.))
                        .h_full()
                        .text_size(px(10.))
                        .text_color(theme.fg2)
                        .cursor_pointer()
                        .hover(|style| style.text_color(theme.fg0).bg(theme.bg1))
                        .child("▾")
                        .tooltip(Tooltip::text(
                            i18n::t!("terminal.add_shell_tip"),
                            theme.clone(),
                        ))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|_, _, _window, cx| {
                                cx.emit(TerminalDockEvent::ChooseShell)
                            }),
                        ),
                )
            })
            // Split horizontally (O24·⌘\). Open a new terminal to the right of the terminal in front of the previous tab.
            .when(!self.tabs.is_empty(), |header| {
                header.child(
                    div()
                        .id("term-split")
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(28.))
                        .h_full()
                        .text_color(theme.fg2)
                        .cursor_pointer()
                        .hover(|style| style.text_color(theme.fg0).bg(theme.bg1))
                        .child(
                            svg()
                                .path("icons/columns-2.svg")
                                .size(px(13.))
                                .text_color(theme.fg2),
                        )
                        .tooltip(Tooltip::text(
                            i18n::t!(
                                "terminal.split_tip",
                                "key" => keymap_core::keystroke_label_in(
                                    keymap_core::TERMINAL_CONTEXT,
                                    "cmd-\\"
                                )
                            ),
                            theme.clone(),
                        ))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| this.split(window, cx)),
                        ),
                )
            })
            // Frequently used commands (O25): Only when in settings ▶. Press to open the obi below.
            .when(!quick_commands.is_empty(), |header| {
                let open = self.quick_open;
                header.child(
                    div()
                        .id("term-quick")
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(28.))
                        .h_full()
                        .text_size(px(10.))
                        .text_color(if open { theme.fg0 } else { theme.fg2 })
                        .when(open, |element| element.bg(theme.bg1))
                        .cursor_pointer()
                        .hover(|style| style.text_color(theme.fg0).bg(theme.bg1))
                        .child("▶")
                        .tooltip(Tooltip::text(i18n::t!("terminal.quick_tip"), theme.clone()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| {
                                this.quick_open = !this.quick_open;
                                cx.notify();
                            }),
                        ),
                )
            })
            .child(div().flex_1())
            .child(
                div()
                    .id("term-close-dock")
                    .px(px(8.))
                    .text_color(theme.fg2)
                    .cursor_pointer()
                    .hover(|style| style.text_color(theme.fg0))
                    .child("×")
                    .tooltip(Tooltip::text(
                        self.close_tip
                            .clone()
                            .unwrap_or_else(|| i18n::t!("terminal.close_dock_tip", "key" => keymap_core::keystroke_label("cmd-j")).into()),
                        theme.clone(),
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_this, _, _window, cx| cx.emit(TerminalDockEvent::Dismissed)),
                    ),
            );
        let body = match self.tabs.get(active) {
            Some(tab) if tab.panes.len() == 1 => div().flex_1().min_h_0().overflow_hidden().child(
                tab.panes[0]
                    .clone()
                    .cached(StyleRefinement::default().size_full()),
            ),
            // Divide (O24): Equally divided horizontally. Add a thin heading (name/x) to each one, and make the name of the terminal in front darker.
            Some(tab) => {
                let mut row = div().flex_1().min_h_0().flex().flex_row();
                for (pane, terminal) in tab.panes.iter().enumerate() {
                    let focused = pane == tab.focused;
                    let name = terminal
                        .read(cx)
                        .display_title()
                        .map(SharedString::from)
                        .unwrap_or_else(|| {
                            SharedString::from(i18n::t!("terminal.pane_title", "n" => pane + 1))
                        });
                    row = row.child(
                        div()
                            .id(("term-pane", pane))
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .when(pane > 0, |element| {
                                element.border_l_1().border_color(theme.border)
                            })
                            // Bring the pressed terminal to the front (keystroke causes the terminal itself to take the focus).
                            .capture_any_mouse_down(cx.listener(move |this, _, _window, cx| {
                                this.set_focused_pane(active, pane, cx)
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .gap(px(6.))
                                    .h(px(20.))
                                    .px(px(8.))
                                    .bg(if focused { theme.bg1 } else { theme.bg0 })
                                    .border_b_1()
                                    .border_color(theme.border)
                                    .text_size(px(10.5))
                                    .text_color(if focused { theme.fg0 } else { theme.fg2 })
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .child(name),
                                    )
                                    .child(
                                        div()
                                            .id(("term-pane-close", pane))
                                            .flex_none()
                                            .text_color(theme.fg2)
                                            .cursor_pointer()
                                            .hover(|style| style.text_color(theme.fg0))
                                            .child("×")
                                            .tooltip(Tooltip::text(
                                                i18n::t!("terminal.pane_close_tip"),
                                                theme.clone(),
                                            ))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, window, cx| {
                                                    cx.stop_propagation();
                                                    this.close_pane(active, pane, window, cx);
                                                }),
                                            ),
                                    ),
                            )
                            .child(
                                div().flex_1().min_h_0().overflow_hidden().child(
                                    terminal
                                        .clone()
                                        .cached(StyleRefinement::default().size_full()),
                                ),
                            ),
                    );
                }
                row
            }
            None => div().flex_1(),
        };
        // The height is determined by the side where it is placed (workspace's lower dock/formation cell). If we have a fixed height here
        // It cannot be height dragged or expanded to fill the cell (fixed to 2026-07-27, removed 240px).
        //
        // **`size_full()`, not `flex_1()`** (2026-08-23/Windows discovered on the actual machine).
        // This view is inserted by the side that placed it as `.cached(...)`. gpui's cached is
        // **Make children `None` and request layout** ("caching skips rendering the contents
        // to measure them" — `gpui/src/view.rs`), therefore subtree of cached is laid out separately.
        // `flex_1()` does not work on root of isolated subtree (flex has no parent) = collapses to height 0,
        // The device's grid shrank to 24 cells and appeared **black inside**.
        // `size_full()` will fill the given area, so the intention of the person who placed it (above) will also be preserved.
        // Band of frequently used commands (▶ to open/close/O25): Press to run in a new terminal.
        let quick_strip = (self.quick_open && !quick_commands.is_empty()).then(|| {
            let mut strip = div()
                .id("term-quick-strip")
                .flex()
                .flex_none()
                .flex_wrap()
                .items_center()
                .gap(px(5.))
                .px(px(8.))
                .py(px(4.))
                .bg(theme.bg0)
                .border_b_1()
                .border_color(theme.border)
                .text_size(px(11.));
            for (index, command) in quick_commands.iter().enumerate() {
                strip = strip.child(
                    div()
                        .id(("term-quick-command", index))
                        .flex_none()
                        .px(px(7.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(theme.border)
                        .text_color(theme.fg1)
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.bg1).text_color(theme.fg0))
                        .child(SharedString::from(format!("▶ {}", command.name)))
                        .tooltip(Tooltip::text(command.command.clone(), theme.clone()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                this.run_quick_command(index, window, cx)
                            }),
                        ),
                );
            }
            strip
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.bg1)
            // When the terminal has focus, ⌘T / ⌘W (Windows / Linux is Ctrl+Shift+T / W). From the terminal
            // Receive the rising action here = do not close the editor tab on the back (O24·C18).
            .on_action(
                cx.listener(|this, _: &crate::actions::NewTab, window, cx| this.add(window, cx)),
            )
            // ⌘W closes only the terminal in front of you (or each tab if not split).
            .on_action(
                cx.listener(|this, _: &crate::actions::CloseTab, window, cx| {
                    let pane = this.tabs.get(this.active).map_or(0, |tab| tab.focused);
                    this.close_pane(this.active, pane, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::Split, window, cx| this.split(window, cx)),
            )
            .child(header)
            .children(quick_strip)
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fish() -> TerminalShell {
        TerminalShell {
            program: "/opt/homebrew/bin/fish".to_string(),
            args: vec!["-l".to_string()],
        }
    }

    /// O25: The settings shell replaces only the default of the terminal at hand (pwsh specification of Windows is also at hand).
    #[test]
    fn the_chosen_shell_replaces_only_local_defaults() {
        let local = TerminalLaunch {
            cwd: Some(PathBuf::from("/work/mycoder")),
            shell: None,
        };
        assert_eq!(
            local.clone().with_shell(Some(&fish())).shell,
            Some(("/opt/homebrew/bin/fish".to_string(), vec!["-l".to_string()]))
        );
        let windows_default = TerminalLaunch {
            cwd: Some(PathBuf::from(r"C:\work")),
            shell: Some(("pwsh".to_string(), Vec::new())),
        };
        assert_eq!(
            windows_default
                .with_shell(Some(&fish()))
                .shell
                .map(|(program, _)| program),
            Some("/opt/homebrew/bin/fish".to_string())
        );
        let blank = TerminalShell {
            program: "  ".to_string(),
            args: Vec::new(),
        };
        assert_eq!(
            local.clone().with_shell(Some(&blank)),
            local,
            "Empty is the default for OS"
        );
        assert_eq!(local.clone().with_shell(None), local);
    }
}
