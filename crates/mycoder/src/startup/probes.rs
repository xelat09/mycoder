//! Development probes that run once the primary window has opened (debug builds only).

use gpui::{App, Context, Window, WindowHandle};
use std::path::PathBuf;
use workspace::Workspace;

use super::capture::maybe_capture_screenshot;
use super::probes_more::second_half;

/// Run every `MYCODER_*` development probe against the opened window, then capture if requested.
pub(crate) fn install(
    window: WindowHandle<Workspace>,
    extra_tabs: Option<Vec<PathBuf>>,
    cx: &mut App,
) {
    if let Err(error) = window.update(cx, |workspace, window, cx| {
        first_half(window, cx);
        second_half(workspace, window, cx, extra_tabs);
    }) {
        eprintln!("initialization failed: {error}");
    }
    // Development: MYCODER_TYPE_PROBE="row:col:text" (0-based) injects typing after startup
    // (verifies completion auto-trigger; waits for LSP init via MYCODER_TYPE_PROBE_DELAY_MS, default 5000).
    if let Ok(probe) = std::env::var("MYCODER_TYPE_PROBE") {
        let parts: Vec<&str> = probe.splitn(3, ':').collect();
        if let [row, column, text] = parts[..] {
            if let (Ok(row), Ok(column)) = (row.parse::<usize>(), column.parse::<usize>()) {
                let text = text.to_string();
                let delay_ms = std::env::var("MYCODER_TYPE_PROBE_DELAY_MS")
                    .ok()
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or(5000);
                let probe_window = window;
                cx.spawn(async move |cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(delay_ms))
                        .await;
                    let result = probe_window.update(cx, |workspace, window, cx| {
                        workspace.debug_type_probe(row, column, text, window, cx);
                    });
                    if let Err(error) = result {
                        eprintln!("type probe failed: {error:?}");
                    }
                })
                .detach();
            }
        }
    }
    // Development: MYCODER_HOVER_PROBE="row:col" (0-based) places the caret and shows a ⌘K ⌘I-equivalent hover.
    if let Ok(probe) = std::env::var("MYCODER_HOVER_PROBE") {
        if let Some((row, column)) = probe.split_once(':').and_then(|(row, column)| {
            Some((row.parse::<usize>().ok()?, column.parse::<usize>().ok()?))
        }) {
            let delay_ms = std::env::var("MYCODER_TYPE_PROBE_DELAY_MS")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(5000);
            let probe_window = window;
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(delay_ms))
                    .await;
                let result = probe_window.update(cx, |workspace, window, cx| {
                    workspace.debug_hover_probe(row, column, window, cx);
                });
                if let Err(error) = result {
                    eprintln!("hover probe failed: {error:?}");
                }
            })
            .detach();
        }
    }
    // Development: MYCODER_RAIL_PROBE=open-branch:<name>|remove-active drives rail flows for real (M10-2 verification).
    if let Ok(probe) = std::env::var("MYCODER_RAIL_PROBE") {
        let delay_ms = std::env::var("MYCODER_RAIL_PROBE_DELAY_MS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(400);
        let probe_window = window;
        cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(delay_ms))
                .await;
            let result = probe_window.update(cx, |workspace, window, cx| {
                workspace.debug_rail_probe(&probe, window, cx);
            });
            if let Err(error) = result {
                eprintln!("rail probe failed: {error:?}");
            }
        })
        .detach();
    }
    maybe_capture_screenshot(window, cx);
}

fn first_half(window: &mut Window, cx: &mut Context<Workspace>) {
    // Development: MYCODER_NAMING_CONFIRM=1 confirms the naming input with Enter after 1s (file creation verification).
    if std::env::var_os("MYCODER_NAMING_CONFIRM").is_some() {
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(1000))
                    .await;
                let _ = handle.update(cx, |workspace, window, cx| {
                    workspace.debug_confirm_naming(window, cx);
                });
            })
            .detach();
        }
    }
    // Development: MYCODER_RENAME_PROBE="row:col:newname" runs rename (after 8s by default).
    if let Ok(probe) = std::env::var("MYCODER_RENAME_PROBE") {
        let parts: Vec<&str> = probe.splitn(3, ':').collect();
        if let [row, column, name] = parts[..] {
            if let (Ok(row), Ok(column)) = (row.parse::<usize>(), column.parse::<usize>()) {
                let name = name.to_string();
                if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                    let delay_ms = std::env::var("MYCODER_TYPE_PROBE_DELAY_MS")
                        .ok()
                        .and_then(|value| value.parse::<u64>().ok())
                        .unwrap_or(8000);
                    cx.spawn(async move |_workspace, cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(delay_ms))
                            .await;
                        let _ = handle.update(cx, |workspace, window, cx| {
                            workspace.debug_rename_probe(row, column, name, window, cx);
                        });
                    })
                    .detach();
                }
            }
        }
    }
    // Development: MYCODER_INLINE_PROBE="<instruction>" selects all → ⌘I → run (after 2s, M12-8).
    // With MYCODER_INLINE_ACCEPT=1, wait for the suggestion and apply + save (accept round trip).
    if let Ok(instruction) = std::env::var("MYCODER_INLINE_PROBE") {
        if !instruction.trim().is_empty() {
            let accept = std::env::var("MYCODER_INLINE_ACCEPT").is_ok_and(|value| value == "1");
            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                cx.spawn(async move |_workspace, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(2000))
                        .await;
                    let _ = handle.update(cx, |workspace, window, cx| {
                        workspace.debug_inline_probe(instruction, accept, window, cx);
                    });
                })
                .detach();
            }
        }
    }
    // Development: MYCODER_SWITCHER_PROBE=<ms>[;<filter>] opens the ⌘O switcher (M12-12 render
    // verification; combined with ACP_PROBE it also captures running dots). After `;` is text typed once open
    // (to capture the selected row's destination lighting up on the rail, 2026-10-01).
    if let Ok(probe) = std::env::var("MYCODER_SWITCHER_PROBE") {
        let (delay, query) = match probe.split_once(';') {
            Some((delay, query)) => (delay.to_string(), Some(query.to_string())),
            None => (probe, None),
        };
        if let Ok(delay_ms) = delay.parse::<u64>() {
            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                cx.spawn(async move |_workspace, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(delay_ms))
                        .await;
                    let _ = handle.update(cx, |workspace, window, cx| {
                        workspace.debug_open_switcher(query.as_deref(), window, cx);
                    });
                })
                .detach();
            }
        }
    }
    // Development: MYCODER_LAUNCHER_PROBE=<ms>[;<filter>] opens the rail's "+" launcher
    // (render verification of filtering in the input field and recent items). After `;` is text to type into the field.
    if let Ok(probe) = std::env::var("MYCODER_LAUNCHER_PROBE") {
        let (delay, query) = match probe.split_once(';') {
            Some((delay, query)) => (delay.to_string(), Some(query.to_string())),
            None => (probe, None),
        };
        if let Ok(delay_ms) = delay.parse::<u64>() {
            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                cx.spawn(async move |_workspace, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(delay_ms))
                        .await;
                    let _ = handle.update(cx, |workspace, window, cx| {
                        workspace.debug_open_launcher(query.as_deref(), window, cx);
                    });
                })
                .detach();
            }
        }
    }
    // Development: MYCODER_TOOL_PROBE=<ms>[;<kind>][;<prefill>] opens a ⌘. tool
    // modal (render verification). kind = base64|url|json|jwt|regex|timestamp
    // (default base64); prefill "line" (default) selects the first line of the
    // active editor first so the input opens prefilled, anything else = empty.
    if let Ok(probe) = std::env::var("MYCODER_TOOL_PROBE") {
        let parts: Vec<String> = probe.split(';').map(str::to_string).collect();
        let delay_ms = parts
            .first()
            .and_then(|delay| delay.parse::<u64>().ok())
            .unwrap_or(1500);
        let kind = parts.get(1).cloned().unwrap_or_default();
        let select_line = parts
            .get(2)
            .map(|prefill| prefill == "line")
            .unwrap_or(true);
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(delay_ms))
                    .await;
                let _ = handle.update(cx, |workspace, window, cx| {
                    workspace.debug_tool_probe(&kind, select_line, window, cx);
                });
            })
            .detach();
        }
    }
    // Development: MYCODER_TOOLS_PROBE=<ms>[;<query>] opens the centered
    // quick-tools launcher (render verification); query filters the tiles.
    if let Ok(probe) = std::env::var("MYCODER_TOOLS_PROBE") {
        let parts: Vec<String> = probe.split(';').map(str::to_string).collect();
        let delay_ms = parts
            .first()
            .and_then(|delay| delay.parse::<u64>().ok())
            .unwrap_or(1500);
        let query = parts.get(1).cloned();
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(delay_ms))
                    .await;
                let _ = handle.update(cx, |workspace, window, cx| {
                    workspace.debug_open_tools_launcher(query.as_deref(), window, cx);
                });
            })
            .detach();
        }
    }
    // Development: MYCODER_FLASH_PROBE=<ms> repeatedly shows the project-switch flash
    // (loops at <ms> intervals so offscreen capture can catch it at any time; render verification only).
    if let Ok(interval) = std::env::var("MYCODER_FLASH_PROBE") {
        if let Ok(interval_ms) = interval.parse::<u64>() {
            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                cx.spawn(async move |_workspace, cx| loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(interval_ms))
                        .await;
                    if handle
                        .update(cx, |workspace, _window, cx| {
                            workspace.debug_project_flash(cx);
                        })
                        .is_err()
                    {
                        break;
                    }
                })
                .detach();
            }
        }
    }
    // Development: MYCODER_TAB_RENAME_PROBE=1 opens the Agent tab rename modal (after 2s, #4 render verification).
    if std::env::var("MYCODER_TAB_RENAME_PROBE").is_ok_and(|value| value == "1") {
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(2000))
                    .await;
                let _ = handle.update(cx, |workspace, _window, cx| {
                    workspace.debug_tab_rename(cx);
                });
            })
            .detach();
        }
    }
    // Development: MYCODER_TEAROFF_PROBE=1 directly drives a simulated tear-off (after 2s, mechanical verification of new-window creation).
    if std::env::var("MYCODER_TEAROFF_PROBE").is_ok_and(|value| value == "1") {
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(2000))
                    .await;
                let _ = handle.update(cx, |workspace, window, cx| {
                    workspace.debug_tear_off(window, cx);
                });
            })
            .detach();
        }
    }
    // Development: MYCODER_ACTIVITY_PROBE=1 seeds states on threads (after 2s, render verification of status display, #).
    if std::env::var("MYCODER_ACTIVITY_PROBE").is_ok_and(|value| value == "1") {
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(2000))
                    .await;
                let _ = handle.update(cx, |workspace, _window, cx| {
                    workspace.debug_set_activities(cx);
                });
            })
            .detach();
        }
    }
    // Development: MYCODER_QUESTION_PROBE=<ms> opens Fleet after <ms> and delivers a question to a thread
    // (O12: captures whether awaiting a question shows as needs-attention, toast, and status bar).
    if let Some(delay_ms) = std::env::var("MYCODER_QUESTION_PROBE")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
    {
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(delay_ms))
                    .await;
                if let Err(error) = handle.update(cx, |workspace, window, cx| {
                    workspace.debug_question_probe(window, cx);
                }) {
                    eprintln!("question probe: {error:#}");
                }
            })
            .detach();
        }
    }
    // Development: MYCODER_QUIT_PROBE=<ms> hits the same entry point as ⌘Q after <ms> (captures the O4 confirmation).
    // If nothing is running it really quits, so combine with MYCODER_ACTIVITY_PROBE=1.
    if let Some(delay_ms) = std::env::var("MYCODER_QUIT_PROBE")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
    {
        cx.spawn(async move |_workspace, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(delay_ms))
                .await;
            cx.update(workspace::request_quit);
        })
        .detach();
    }
    // Development: MYCODER_CONTROL_PROBE=1 synthesizes the Control tab acceptance scenario (5 simulated TaskSpaces, P3).
    if std::env::var("MYCODER_CONTROL_PROBE").is_ok_and(|value| value == "1") {
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(2000))
                    .await;
                let _ = handle.update(cx, |workspace, _window, cx| {
                    workspace.debug_seed_control(cx);
                });
            })
            .detach();
        }
    }
    // Development: MYCODER_FLEET_PROBE=<menu|menu-armed|terminal|tall|close-all> drives Fleet's
    // cleanup UI / bottom dock (acceptance verification of 2026-07-27). Run after CONTROL_PROBE.
    if let Ok(probe) = std::env::var("MYCODER_FLEET_PROBE") {
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(2600))
                    .await;
                let _ = handle.update(cx, |workspace, window, cx| {
                    workspace.debug_fleet_probe(&probe, window, cx);
                });
            })
            .detach();
        }
    }
    // Development: MYCODER_WORKTREE_DELETE_PROBE=worktree|branch opens the deletion confirmation dialog.
    if let Ok(mode) = std::env::var("MYCODER_WORKTREE_DELETE_PROBE") {
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(2600))
                    .await;
                let _ = handle.update(cx, |workspace, window, cx| {
                    workspace.debug_worktree_delete(&mode, window, cx);
                });
            })
            .detach();
        }
    }
    // Development: MYCODER_REVIEW_PROBE="open;wait:1500;expand" drives the change review
    // (commands separated by `;` run in order; `wait:<ms>` waits in place). Run after FLEET_PROBE.
    #[cfg(debug_assertions)]
    if let Ok(script) = std::env::var("MYCODER_REVIEW_PROBE") {
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(3200))
                    .await;
                for command in script.split(';').map(str::trim) {
                    if let Some(milliseconds) = command.strip_prefix("wait:") {
                        let milliseconds = milliseconds.parse::<u64>().unwrap_or(500);
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(milliseconds))
                            .await;
                        continue;
                    }
                    let command = command.to_string();
                    if let Err(error) = handle.update(cx, |workspace, window, cx| {
                        workspace.debug_review_probe(&command, window, cx);
                    }) {
                        eprintln!("review probe: {error:#}");
                    }
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(250))
                        .await;
                }
            })
            .detach();
        }
    }
    // Development: MYCODER_CHAT_PROBE="open;seed;wait:800;state" drives Chat mode
    // (commands separated by `;` run in order; `wait:<ms>` waits in place).
    #[cfg(debug_assertions)]
    if let Ok(script) = std::env::var("MYCODER_CHAT_PROBE") {
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(1800))
                    .await;
                for command in script.split(';').map(str::trim) {
                    if let Some(milliseconds) = command.strip_prefix("wait:") {
                        let milliseconds = milliseconds.parse::<u64>().unwrap_or(500);
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(milliseconds))
                            .await;
                        continue;
                    }
                    let command = command.to_string();
                    let _ = handle.update(cx, |workspace, window, cx| {
                        workspace.debug_chat_probe(&command, window, cx);
                    });
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(250))
                        .await;
                }
            })
            .detach();
        }
    }
    // Development: MYCODER_GIT_PROBE="open;row:0;type:fix;commit;wait:800;details" drives the Source Control
    // panel (commands separated by `;` run in order; `wait:<ms>` waits in place).
    #[cfg(debug_assertions)]
    if let Ok(script) = std::env::var("MYCODER_GIT_PROBE") {
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(1800))
                    .await;
                for command in script.split(';').map(str::trim) {
                    if let Some(milliseconds) = command.strip_prefix("wait:") {
                        let milliseconds = milliseconds.parse::<u64>().unwrap_or(500);
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(milliseconds))
                            .await;
                        continue;
                    }
                    let command = command.to_string();
                    let _ = handle.update(cx, |workspace, window, cx| {
                        workspace.debug_git_probe(&command, window, cx);
                    });
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(250))
                        .await;
                }
            })
            .detach();
        }
    }
    // Development: MYCODER_TERMINAL_PROBE="open;wait:1500;select:1,0-1,30;find:hit" drives the terminal in the bottom
    // dock (commands separated by `;` run in order; `wait:<ms>` waits in place). To send text to the terminal,
    // combine it with MYCODER_TERM_SCRIPT (statements run by sh at startup).
    #[cfg(debug_assertions)]
    if let Ok(script) = std::env::var("MYCODER_TERMINAL_PROBE") {
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(600))
                    .await;
                for command in script.split(';').map(str::trim) {
                    if let Some(milliseconds) = command.strip_prefix("wait:") {
                        let milliseconds = milliseconds.parse::<u64>().unwrap_or(500);
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(milliseconds))
                            .await;
                        continue;
                    }
                    let command = command.to_string();
                    if let Err(error) = handle.update(cx, |workspace, window, cx| {
                        workspace.debug_terminal_probe(&command, window, cx);
                    }) {
                        eprintln!("TERMINAL_PROBE: no window: {error:#}");
                    }
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(250))
                        .await;
                }
            })
            .detach();
        }
    }
}
