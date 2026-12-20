//! Second half of the development probes (see `probes.rs`).

use gpui::{Context, Focusable, Window};
use std::path::PathBuf;
use workspace::Workspace;

pub(super) fn second_half(
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
    extra_tabs: Option<Vec<PathBuf>>,
) {
    // Development: MYCODER_EXPLORER_PROBE="expand:src;menu:src/a.rs" drives the Explorer and the search palette
    // (commands separated by `;` run in order; `wait:<ms>` waits in place).
    #[cfg(debug_assertions)]
    if let Ok(script) = std::env::var("MYCODER_EXPLORER_PROBE") {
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
                    if let Err(error) = handle.update(cx, |workspace, window, cx| {
                        workspace.debug_explorer_probe(&command, window, cx);
                    }) {
                        eprintln!("EXPLORER_PROBE: no window: {error:#}");
                        return;
                    }
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(250))
                        .await;
                }
            })
            .detach();
        }
    }
    // Development: MYCODER_AGENT_FULLSCREEN_PROBE=1 drives the AI full-screen mode (⌘⇧⏎).
    if std::env::var("MYCODER_AGENT_FULLSCREEN_PROBE").is_ok_and(|value| value == "1") {
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(2600))
                    .await;
                let _ = handle.update(cx, |workspace, window, cx| {
                    workspace.debug_agent_full_screen(window, cx);
                });
            })
            .detach();
        }
    }
    // Development: MYCODER_HISTORY_PROBE="seed;open;query:rope" drives thread history (⌘⇧H, O15)
    // (after 2s; commands separated by `;` run in order; `wait:<ms>` waits in place). `1` = just open.
    #[cfg(debug_assertions)]
    if let Ok(script) = std::env::var("MYCODER_HISTORY_PROBE") {
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(2000))
                    .await;
                for command in script.split(';').map(str::trim) {
                    if command.is_empty() {
                        continue;
                    }
                    if let Some(milliseconds) = command.strip_prefix("wait:") {
                        let milliseconds = milliseconds.parse::<u64>().unwrap_or(500);
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(milliseconds))
                            .await;
                        continue;
                    }
                    let command = command.to_string();
                    if let Err(error) = handle.update(cx, |workspace, window, cx| {
                        workspace.debug_history_probe(&command, window, cx);
                    }) {
                        eprintln!("MYCODER_HISTORY_PROBE: no window: {error:#}");
                    }
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(250))
                        .await;
                }
            })
            .detach();
        }
    }
    // Development: MYCODER_TERM_LINK_PROBE="path:line" opens the terminal and fires a link-click-equivalent
    // event directly (verifies the emit → jump wiring, M13; coordinate-to-link hit testing is manual).
    if let Ok(probe) = std::env::var("MYCODER_TERM_LINK_PROBE") {
        if let Some((path, line)) = probe.rsplit_once(':') {
            if let (path, Ok(line)) = (path.to_string(), line.parse::<u32>()) {
                if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                    cx.spawn(async move |_workspace, cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(2500))
                            .await;
                        let _ = handle.update(cx, |workspace, window, cx| {
                            workspace.debug_terminal_link(path, line, window, cx);
                        });
                    })
                    .detach();
                }
            }
        }
    }
    // Development: MYCODER_PALETTE_PROBE="<query>" opens ⌘⇧P (after 2s, M13 render verification).
    // With MYCODER_PALETTE_CONFIRM=1, confirm the first candidate (all the way through dispatch).
    if let Ok(query) = std::env::var("MYCODER_PALETTE_PROBE") {
        let confirm = std::env::var("MYCODER_PALETTE_CONFIRM").is_ok_and(|v| v == "1");
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(2000))
                    .await;
                let _ = handle.update(cx, |workspace, window, cx| {
                    workspace.debug_palette_probe(query, confirm, window, cx);
                });
            })
            .detach();
        }
    }
    // Development: MYCODER_CONTEXT_PICKER=1 opens the Agents + context picker (render verification).
    #[cfg(debug_assertions)]
    if std::env::var("MYCODER_CONTEXT_PICKER").is_ok_and(|v| v == "1") {
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(2000))
                    .await;
                let _ = handle.update(cx, |workspace, window, cx| {
                    workspace.debug_open_context_picker(window, cx);
                });
            })
            .detach();
        }
    }
    // Development: MYCODER_SLASH_PROBE="/co" types into the Agent panel's composer to open `/` completion
    // (after 2s, O2 render verification). MYCODER_SLASH_PROBE_FAKE=1 uses a fake command list
    // (otherwise the real list comes from a pre-attached session; nothing is sent).
    #[cfg(debug_assertions)]
    if let Ok(text) = std::env::var("MYCODER_SLASH_PROBE") {
        let fake = std::env::var("MYCODER_SLASH_PROBE_FAKE").is_ok_and(|v| v == "1");
        let delay_ms = std::env::var("MYCODER_SLASH_PROBE_DELAY_MS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(2000);
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(delay_ms))
                    .await;
                if let Err(error) = handle.update(cx, |workspace, window, cx| {
                    workspace.debug_slash_probe(&text, fake, window, cx);
                }) {
                    eprintln!("MYCODER_SLASH_PROBE: no window: {error:#}");
                }
            })
            .detach();
        }
    }
    // Development: MYCODER_SHELL_PROBE=1|expanded runs the composer's `!` (shell mode, #37)
    // through the real path and captures the `!` line, hints, and intended chip (after 2s).
    #[cfg(debug_assertions)]
    if let Ok(mode) = std::env::var("MYCODER_SHELL_PROBE") {
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(2000))
                    .await;
                if let Err(error) = handle.update(cx, |workspace, window, cx| {
                    workspace.debug_shell_probe(&mode, window, cx);
                }) {
                    eprintln!("MYCODER_SHELL_PROBE: no window: {error:#}");
                }
            })
            .detach();
        }
    }
    // Development: MYCODER_USAGE_PROBE="limits;codex;seed;popover" assembles the usage display (O11)
    // (after 2s). Rate limits go through the thread's on_event; Codex values are set without starting app-server.
    // `seed` writes to the DB only when isolated via MYCODER_HOME.
    #[cfg(debug_assertions)]
    if let Ok(commands) = std::env::var("MYCODER_USAGE_PROBE") {
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(2000))
                    .await;
                if let Err(error) = handle.update(cx, |workspace, window, cx| {
                    workspace.debug_usage_probe(&commands, window, cx);
                }) {
                    eprintln!("MYCODER_USAGE_PROBE: no window: {error:#}");
                }
            })
            .detach();
        }
    }
    // Development: MYCODER_FINDER_PROBE=1 opens the ⌘P file finder (after 2s;
    // verifies the create action in an empty project). MYCODER_FINDER_CONFIRM=1 confirms the first candidate.
    if std::env::var("MYCODER_FINDER_PROBE").is_ok_and(|v| v == "1") {
        let confirm = std::env::var("MYCODER_FINDER_CONFIRM").is_ok_and(|v| v == "1");
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(2000))
                    .await;
                let _ = handle.update(cx, |workspace, window, cx| {
                    workspace.debug_file_finder_probe(confirm, window, cx);
                });
            })
            .detach();
        }
    }
    // Development: MYCODER_DROP_PROBE="move:<src>:<dir>"|"copy:<abs-src>:<dir>" directly exercises
    // the Explorer's drag-and-drop handling (after 2s, wiring verification).
    if let Ok(spec) = std::env::var("MYCODER_DROP_PROBE") {
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(2000))
                    .await;
                let _ = handle.update(cx, |workspace, window, cx| {
                    workspace.debug_drop_probe(&spec, window, cx);
                });
            })
            .detach();
        }
    }
    // Development: MYCODER_TODOS_PROBE=1 opens the Todo board (after 2s, M12-10 render verification).
    if std::env::var_os("MYCODER_TODOS_PROBE").is_some() {
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(2000))
                    .await;
                let _ = handle.update(cx, |workspace, window, cx| {
                    workspace.debug_open_todo_board(window, cx);
                });
            })
            .detach();
        }
    }
    // Development: MYCODER_DIFF_PROBE=1 opens a diff tab for the active file (after 2s).
    if std::env::var_os("MYCODER_DIFF_PROBE").is_some() {
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(2000))
                    .await;
                let _ = handle.update(cx, |workspace, window, cx| {
                    workspace.debug_open_diff(window, cx);
                });
            })
            .detach();
        }
    }
    // Development: MYCODER_OUTLINE_PROBE=1 opens the ⌘⇧O outline (after 2s, no LSP needed).
    if std::env::var_os("MYCODER_OUTLINE_PROBE").is_some() {
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(2000))
                    .await;
                let _ = handle.update(cx, |workspace, window, cx| {
                    workspace.debug_outline_probe(window, cx);
                });
            })
            .detach();
        }
    }
    // Development: MYCODER_REFERENCES_PROBE="row:col" runs a ⇧F12 find-references (after 8s by default).
    if let Ok(probe) = std::env::var("MYCODER_REFERENCES_PROBE") {
        if let Some((row, column)) = probe
            .split_once(':')
            .and_then(|(r, c)| Some((r.parse::<usize>().ok()?, c.parse::<usize>().ok()?)))
        {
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
                        workspace.debug_references_probe(row, column, window, cx);
                    });
                })
                .detach();
            }
        }
    }
    // Development: MYCODER_CODEACTION_PROBE="row:col" opens ⌘. (after 8s by default).
    if let Ok(probe) = std::env::var("MYCODER_CODEACTION_PROBE") {
        if let Some((row, column)) = probe
            .split_once(':')
            .and_then(|(r, c)| Some((r.parse::<usize>().ok()?, c.parse::<usize>().ok()?)))
        {
            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                let delay_ms = std::env::var("MYCODER_TYPE_PROBE_DELAY_MS")
                    .ok()
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or(8000);
                let confirm = std::env::var_os("MYCODER_CODEACTION_CONFIRM").is_some();
                cx.spawn(async move |_workspace, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(delay_ms))
                        .await;
                    let _ = handle.update(cx, |workspace, window, cx| {
                        workspace.debug_code_actions_probe(row, column, window, cx);
                    });
                    if confirm {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(2500))
                            .await;
                        let _ = handle.update(cx, |workspace, window, cx| {
                            workspace.debug_confirm_code_action(window, cx);
                        });
                        // the tail of resolve → apply → save.
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(1500))
                            .await;
                        let _ = handle.update(cx, |workspace, window, cx| {
                            workspace.debug_confirm_code_action(window, cx);
                        });
                    }
                })
                .detach();
            }
        }
    }
    // Development: MYCODER_MD_PREVIEW_PROBE=1 turns the active .md into a rendered preview.
    if std::env::var("MYCODER_MD_PREVIEW_PROBE").is_ok_and(|value| value == "1") {
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(500))
                    .await;
                let _ = handle.update(cx, |workspace, _window, cx| {
                    workspace.debug_markdown_preview(cx);
                });
            })
            .detach();
        }
    }
    // Development: MYCODER_FORMAT_PROBE=1 runs format → save after LSP initialization (after 8s by default).
    if std::env::var_os("MYCODER_FORMAT_PROBE").is_some() {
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
                    workspace.debug_format_probe(window, cx);
                });
            })
            .detach();
        }
    }
    // Development: MYCODER_HOTEXIT_AUTORESTORE=1 auto-clicks "Restore" on the restore bar (after 1.5s).
    if std::env::var_os("MYCODER_HOTEXIT_AUTORESTORE").is_some() {
        if let Some(handle) = window.window_handle().downcast::<Workspace>() {
            cx.spawn(async move |_workspace, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(1500))
                    .await;
                let _ = handle.update(cx, |workspace, window, cx| {
                    workspace.debug_restore_hot_exit(window, cx);
                });
            })
            .detach();
        }
    }
    if let Some(paths) = extra_tabs {
        workspace.open_paths(paths, window, cx);
    }
    // Development: MYCODER_BUFFER_SEARCH=<query> captures with the ⌘F bar open
    // (with MYCODER_BUFFER_REPLACE=<text>, also opens the replace row).
    if let Ok(query) = std::env::var("MYCODER_BUFFER_SEARCH") {
        let replace = std::env::var("MYCODER_BUFFER_REPLACE").ok();
        workspace.debug_open_buffer_search(query, replace, window, cx);
    } else {
        let handle = workspace.focus_handle(cx);
        window.focus(&handle, cx);
    }
}
