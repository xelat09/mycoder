//! Ports (O5): lists ports of dev servers running inside mycoder, and lets you open / stop them.
//!
//! Read **only when opened or on ↻** (no polling, no background residency). Runs the local `lsof` (LISTENing TCP) and
//! `ps` (parent/child relationships) once each, and reads the working folders of mycoder's descendant processes with `lsof -d cwd` once,
//! assigning each to the project / Task containing that folder (servers started by agents and servers started
//! in a terminal are treated the same). **Only mycoder descendants can be stopped** (re-checked right before stopping).
//! Ports belonging to other apps are folded under "Other processes" (you can open them but not stop them).
//!
//! On Windows only the local listing is unsupported (no lsof / ps).

use crate::workspace::*;
use std::collections::HashMap;

/// One LISTENing TCP port (one record from `lsof -Fpcn`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ListeningPort {
    pub(crate) pid: u32,
    pub(crate) command: String,
    pub(crate) port: u16,
    /// The address being listened on (`127.0.0.1` / `*` / `[::1]`, etc.).
    pub(crate) address: String,
}

/// One row of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PortRow {
    pub(crate) port: ListeningPort,
    /// Whether it is a mycoder descendant (i.e. can be stopped).
    pub(crate) ours: bool,
    /// Index of the rail containing the working folder (`None` if there is none).
    pub(crate) project: Option<usize>,
}

/// State of the Ports screen (Some only while open).
pub(crate) struct PortsState {
    focus: FocusHandle,
    previous_focus: Option<FocusHandle>,
    /// `None` = still reading.
    rows: Option<Result<Vec<PortRow>, SharedString>>,
    /// Whether the "other processes" ports are expanded.
    show_others: bool,
}

/// Reads `lsof -nP -iTCP -sTCP:LISTEN -Fpcn` (pure function). `p<pid>` / `c<command>` / `n<addr:port>`.
/// A process listening on the same port on both IPv4 and IPv6 is collapsed into one row.
pub(crate) fn parse_lsof_listen(text: &str) -> Vec<ListeningPort> {
    let mut ports: Vec<ListeningPort> = Vec::new();
    let mut pid = None;
    let mut command = String::new();
    for line in text.lines() {
        let (tag, value) = line.split_at(line.len().min(1));
        match tag {
            "p" => {
                pid = value.parse::<u32>().ok();
                command.clear();
            }
            "c" => command = value.to_string(),
            "n" => {
                let Some(pid) = pid else {
                    continue;
                };
                let Some((address, port)) = value.rsplit_once(':') else {
                    continue;
                };
                let Ok(port) = port.parse::<u16>() else {
                    continue;
                };
                if ports
                    .iter()
                    .any(|known| known.pid == pid && known.port == port)
                {
                    continue;
                }
                ports.push(ListeningPort {
                    pid,
                    command: command.clone(),
                    port,
                    address: address.to_string(),
                });
            }
            _ => {}
        }
    }
    ports.sort_by_key(|port| (port.port, port.pid));
    ports
}

/// Reads `ps -A -o pid=,ppid=` (pure function). pid → parent pid.
pub(crate) fn parse_ps_parents(text: &str) -> HashMap<u32, u32> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse().ok()?;
            let parent = fields.next()?.parse().ok()?;
            Some((pid, parent))
        })
        .collect()
}

/// Reads `lsof -a -d cwd -p <pids> -Fpn` (pure function). pid → working folder.
pub(crate) fn parse_lsof_cwd(text: &str) -> HashMap<u32, PathBuf> {
    let mut cwds = HashMap::new();
    let mut pid = None;
    for line in text.lines() {
        let (tag, value) = line.split_at(line.len().min(1));
        match tag {
            "p" => pid = value.parse::<u32>().ok(),
            "n" => {
                if let Some(pid) = pid {
                    cwds.insert(pid, PathBuf::from(value));
                }
            }
            _ => {}
        }
    }
    cwds
}

/// Whether `pid` is a descendant of `ancestor` (follows parents; stops even if there is a cycle).
pub(crate) fn is_descendant(pid: u32, ancestor: u32, parents: &HashMap<u32, u32>) -> bool {
    let mut current = pid;
    for _ in 0..256 {
        let Some(&parent) = parents.get(&current) else {
            return false;
        };
        if parent == ancestor {
            return true;
        }
        if parent == current || parent == 0 {
            return false;
        }
        current = parent;
    }
    false
}

/// The project containing the working folder (the deepest root). `roots` is in rail order.
pub(crate) fn project_for_cwd(cwd: &Path, roots: &[PathBuf]) -> Option<usize> {
    roots
        .iter()
        .enumerate()
        .filter(|(_, root)| cwd.starts_with(root))
        .max_by_key(|(_, root)| root.components().count())
        .map(|(index, _)| index)
}

/// Collects local ports (called in the background). `own_pid` = mycoder itself.
fn collect_ports(own_pid: u32, roots: &[PathBuf]) -> Result<Vec<PortRow>, String> {
    let run = |program: &str, args: &[&str]| -> Result<String, String> {
        let output = child_process::command(program)
            .args(args)
            .output()
            .map_err(|error| format!("{program}: {error}"))?;
        // lsof exits with 1 when there are no matches (empty output). Treat as an empty list.
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let listening = parse_lsof_listen(&run("lsof", &["-nP", "-iTCP", "-sTCP:LISTEN", "-Fpcn"])?);
    let parents = parse_ps_parents(&run("ps", &["-A", "-o", "pid=,ppid="])?);
    let ours: Vec<u32> = listening
        .iter()
        .map(|port| port.pid)
        .filter(|pid| is_descendant(*pid, own_pid, &parents))
        .collect();
    let cwds = if ours.is_empty() {
        HashMap::new()
    } else {
        let pids = ours
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        parse_lsof_cwd(&run("lsof", &["-a", "-d", "cwd", "-p", &pids, "-Fpn"])?)
    };
    Ok(listening
        .into_iter()
        .map(|port| {
            let ours = ours.contains(&port.pid);
            let project = cwds
                .get(&port.pid)
                .and_then(|cwd| project_for_cwd(cwd, roots));
            PortRow {
                port,
                ours,
                project,
            }
        })
        .collect())
}

/// Re-check right before stopping: is it still a mycoder descendant? (Don't kill an unrelated process due to pid reuse).
fn still_ours(pid: u32, own_pid: u32) -> bool {
    child_process::command("ps")
        .args(["-A", "-o", "pid=,ppid="])
        .output()
        .map(|output| {
            is_descendant(
                pid,
                own_pid,
                &parse_ps_parents(&String::from_utf8_lossy(&output.stdout)),
            )
        })
        .unwrap_or(false)
}

impl Workspace {
    /// Palette command "Ports: Open ports". Reads once when opened.
    pub(crate) fn show_ports(
        &mut self,
        _: &ShowPorts,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous_focus = window.focused(cx);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.overlays.ports = Some(PortsState {
            focus,
            previous_focus,
            rows: None,
            show_others: false,
        });
        self.refresh_ports(cx);
        cx.notify();
    }

    /// Reload (on open, ↻, or after stopping).
    pub(crate) fn refresh_ports(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.overlays.ports.as_mut() else {
            return;
        };
        state.rows = None;
        let roots: Vec<PathBuf> = self
            .project_sessions
            .projects
            .iter()
            .map(|slot| {
                paths::canonicalize(slot.worktree.root())
                    .unwrap_or_else(|_| slot.worktree.root().to_path_buf())
            })
            .collect();
        let own_pid = std::process::id();
        cx.spawn(async move |workspace, cx| {
            let rows = cx
                .background_executor()
                .spawn(async move { collect_ports(own_pid, &roots) })
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                if let Some(state) = workspace.overlays.ports.as_mut() {
                    state.rows = Some(rows.map_err(SharedString::from));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn close_ports(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.overlays.ports.take() else {
            return;
        };
        if let Some(previous) = state.previous_focus {
            window.focus(&previous, cx);
        }
        cx.notify();
    }

    /// Open: open that port's localhost in the default browser.
    fn open_port(&mut self, row: &PortRow, window: &mut Window, cx: &mut Context<Self>) {
        let url = format!("http://localhost:{}/", row.port.port);
        let session = row.project.unwrap_or(self.project_sessions.active);
        self.close_ports(window, cx);
        self.open_url_from_session(session, &url, cx);
    }

    /// Stop: re-verify it is a mycoder descendant, then SIGTERM. Reload.
    fn stop_port(&mut self, row: &PortRow, cx: &mut Context<Self>) {
        if !row.ours {
            return;
        }
        let pid = row.port.pid;
        let own_pid = std::process::id();
        cx.spawn(async move |workspace, cx| {
            let stopped: Result<(), ()> = cx
                .background_executor()
                .spawn(async move {
                    if !still_ours(pid, own_pid) {
                        return Err(());
                    }
                    #[cfg(unix)]
                    {
                        let Ok(target) = libc::pid_t::try_from(pid) else {
                            return Err(());
                        };
                        // SAFETY: Just sends SIGTERM to a pid re-verified as a mycoder descendant.
                        let result = unsafe { libc::kill(target, libc::SIGTERM) };
                        if result == 0 {
                            Ok(())
                        } else {
                            Err(())
                        }
                    }
                    #[cfg(not(unix))]
                    {
                        Err(())
                    }
                })
                .await;
            // Wait a bit for it to stop before reloading (reading too early shows it still there).
            cx.background_executor()
                .timer(std::time::Duration::from_millis(400))
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                if stopped.is_err() {
                    let color = workspace.accent();
                    workspace.push_toast(
                        i18n::t!("ports.stop_failed", "pid" => pid).into(),
                        color,
                        cx,
                    );
                }
                workspace.refresh_ports(cx);
            });
        })
        .detach();
    }

    /// Center modal (width 520). Ports inside mycoder as rows; other processes folded.
    pub(crate) fn render_ports(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let state = self.overlays.ports.as_ref()?;
        let theme = self.theme.clone();
        let mut body = div().flex().flex_col().gap(px(2.));
        match &state.rows {
            None => {
                body = body.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(theme.fg2)
                        .child(SharedString::from(i18n::t!("ports.loading"))),
                )
            }
            Some(Err(error)) => {
                body = body.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(theme.err)
                        .child(error.clone()),
                )
            }
            Some(Ok(rows)) => {
                let (ours, others): (Vec<&PortRow>, Vec<&PortRow>) =
                    rows.iter().partition(|row| row.ours);
                if ours.is_empty() {
                    body = body.child(
                        div()
                            .py(px(6.))
                            .text_size(px(11.5))
                            .text_color(theme.fg2)
                            .child(SharedString::from(i18n::t!("ports.empty"))),
                    );
                }
                for (index, row) in ours.into_iter().enumerate() {
                    body = body.child(self.render_port_row(("port-ours", index), row, true, cx));
                }
                if !others.is_empty() {
                    let open = state.show_others;
                    body = body.child(
                        div()
                            .id("ports-others")
                            .mt(px(8.))
                            .text_size(px(10.5))
                            .text_color(theme.fg2)
                            .cursor_pointer()
                            .hover(|style| style.text_color(theme.fg1))
                            .child(SharedString::from(format!(
                                "{} {}",
                                if open { "▾" } else { "▸" },
                                i18n::t!("ports.others", "count" => others.len())
                            )))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    if let Some(state) = this.overlays.ports.as_mut() {
                                        state.show_others = !state.show_others;
                                    }
                                    cx.notify();
                                }),
                            ),
                    );
                    if open {
                        for (index, row) in others.into_iter().enumerate() {
                            body = body.child(self.render_port_row(
                                ("port-other", index),
                                row,
                                false,
                                cx,
                            ));
                        }
                    }
                }
            }
        }
        let card = div()
            .w(px(520.))
            .max_h(px(480.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(16.))
            .rounded(px(10.))
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .track_focus(&state.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.close_ports(window, cx);
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg0)
                            .child(SharedString::from(i18n::t!("ports.title"))),
                    )
                    .child(
                        div()
                            .id("ports-refresh")
                            .px(px(6.))
                            .rounded(px(4.))
                            .text_size(px(12.))
                            .text_color(theme.fg1)
                            .cursor_pointer()
                            .hover(|style| style.bg(theme.bg3))
                            .child("↻")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| this.refresh_ports(cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .id("ports-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            );
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::hsla(0., 0., 0., 0.35))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_ports(window, cx)),
                )
                .child(card)
                .into_any_element(),
        )
    }

    fn render_port_row(
        &self,
        id: (&'static str, usize),
        row: &PortRow,
        ours: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let project = row
            .project
            .and_then(|index| self.project_sessions.projects.get(index));
        let (dot, place) = match project {
            Some(slot) => (slot.color, slot.task_space.title.clone()),
            None => (theme.fg2, SharedString::from(i18n::t!("ports.no_project"))),
        };
        let open_row = row.clone();
        let stop_row = row.clone();
        let button = |id: (&'static str, usize), label: String| {
            div()
                .id(id)
                .flex_none()
                .px(px(8.))
                .h(px(22.))
                .flex()
                .items_center()
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .text_size(px(11.))
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(SharedString::from(label))
        };
        div()
            .id(id)
            .flex()
            .items_center()
            .gap(px(8.))
            .min_h(px(32.))
            .px(px(6.))
            .rounded(px(6.))
            .hover(|style| style.bg(theme.bg3))
            .child(div().flex_none().size(px(7.)).rounded_full().bg(dot))
            .child(
                div()
                    .flex_none()
                    .w(px(64.))
                    .font_family(ui::code_font(cx))
                    .text_size(px(12.))
                    .text_color(theme.fg0)
                    .child(SharedString::from(format!(":{}", row.port.port))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(11.5))
                            .text_color(theme.fg1)
                            .child(SharedString::from(format!(
                                "{} · {} ({})",
                                place, row.port.command, row.port.pid
                            ))),
                    )
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(10.))
                            .text_color(theme.fg2)
                            .child(SharedString::from(row.port.address.clone())),
                    ),
            )
            .child(
                button((id.0, id.1 * 2), i18n::t!("ports.open")).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.open_port(&open_row, window, cx);
                    }),
                ),
            )
            .when(ours, |element| {
                element.child(
                    button((id.0, id.1 * 2 + 1), i18n::t!("ports.stop")).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.stop_port(&stop_row, cx);
                        }),
                    ),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lsof_listen_output_becomes_one_row_per_port() {
        let text = "p4242\ncnode\nn127.0.0.1:5173\nn[::1]:5173\np5151\ncpython3\nn*:8000\np99\ncpostgres\nnlocalhost:5432\n";
        let ports = parse_lsof_listen(text);
        assert_eq!(
            ports,
            vec![
                ListeningPort {
                    pid: 4242,
                    command: "node".into(),
                    port: 5173,
                    address: "127.0.0.1".into(),
                },
                ListeningPort {
                    pid: 99,
                    command: "postgres".into(),
                    port: 5432,
                    address: "localhost".into(),
                },
                ListeningPort {
                    pid: 5151,
                    command: "python3".into(),
                    port: 8000,
                    address: "*".into(),
                },
            ],
            "Same port on IPv4 and IPv6 is one row; sorted by port"
        );
    }

    #[test]
    fn only_descendants_of_mycoder_are_ours() {
        let parents =
            parse_ps_parents("  100     1\n  200   100\n  300   200\n  400     1\n  500   500\n");
        assert!(
            is_descendant(300, 100, &parents),
            "A grandchild is also a descendant"
        );
        assert!(is_descendant(200, 100, &parents));
        assert!(!is_descendant(400, 100, &parents), "Another app");
        assert!(!is_descendant(500, 100, &parents), "Stops even on a cycle");
        assert!(!is_descendant(999, 100, &parents), "Unknown pid");
    }

    /// Real processes: a port listened on by a test child is "inside mycoder" and attaches to its working folder's project.
    #[cfg(unix)]
    #[test]
    fn a_child_dev_server_is_found_with_its_project() {
        if child_process::command("lsof").arg("-v").output().is_err() {
            return; // environment without lsof
        }
        let root = std::env::temp_dir().join(format!("mycoder_ports_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let root = paths::canonicalize(&root).unwrap();
        let child = child_process::command("python3")
            .current_dir(&root)
            .args([
                "-c",
                "import socket,sys,time\ns=socket.socket()\ns.bind(('127.0.0.1',0))\ns.listen()\nprint(s.getsockname()[1],flush=True)\ntime.sleep(30)",
            ])
            .stdout(std::process::Stdio::piped())
            .spawn();
        let Ok(mut child) = child else {
            return; // environment without python3
        };
        let mut line = String::new();
        {
            use std::io::BufRead as _;
            let stdout = child.stdout.take().expect("stdout");
            std::io::BufReader::new(stdout)
                .read_line(&mut line)
                .unwrap();
        }
        let port: u16 = line.trim().parse().expect("port number");
        let rows = collect_ports(
            std::process::id(),
            &[PathBuf::from("/nowhere"), root.clone()],
        )
        .expect("Readable");
        let row = rows
            .iter()
            .find(|row| row.port.port == port)
            .unwrap_or_else(|| panic!("{port} should be in the list: {rows:?}"));
        assert!(row.ours, "Test child = mycoder descendant");
        assert_eq!(row.project, Some(1), "Project of the working folder");
        assert!(still_ours(row.port.pid, std::process::id()));
        child.kill().ok();
        child.wait().ok();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ports_belong_to_the_deepest_project_folder() {
        let cwds =
            parse_lsof_cwd("p4242\nfcwd\nn/work/mycoder-worktrees/rope/web\np5151\nfcwd\nn/tmp\n");
        let roots = vec![
            PathBuf::from("/work/mycoder"),
            PathBuf::from("/work/mycoder-worktrees/rope"),
        ];
        assert_eq!(
            project_for_cwd(&cwds[&4242], &roots),
            Some(1),
            "Inside the Task's worktree"
        );
        assert_eq!(project_for_cwd(&cwds[&5151], &roots), None);
        assert_eq!(
            project_for_cwd(Path::new("/work/mycoder/app"), &roots),
            Some(0)
        );
    }
}
