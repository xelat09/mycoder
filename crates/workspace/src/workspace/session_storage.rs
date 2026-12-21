//! Handing the local DB to a newly built window's sessions.

use super::*;

pub(crate) fn install_db_handles(
    workspace: &mut Workspace,
    storage_handle: Option<storage::Storage>,
    window_id: Option<String>,
    cx: &mut Context<Workspace>,
) {
    if let Some(handle) = storage_handle {
        // Pass the same handle to the Agent panel too (thread persistence, M12-1; share one worker).
        for (index, session) in workspace.project_sessions.sessions().enumerate() {
            if let Some(slot) = workspace.project_sessions.projects.get(index) {
                let scope = slot.task_space.id.0.clone();
                let legacy = slot.name.to_string();
                session.agent_panel.update(cx, |panel, cx| {
                    panel.set_storage_for_scope(handle.clone(), scope, &legacy, cx)
                });
            } else {
                session
                    .agent_panel
                    .update(cx, |panel, cx| panel.set_storage(handle.clone(), cx));
            }
            // The search tab's recent searches live in the same DB.
            if let Some(search) = &session.search_panel {
                search.update(cx, |panel, cx| panel.set_storage(handle.clone(), cx));
            }
        }
        workspace.persistence.session_writer =
            window_id.map(|id| WindowSessionWriter::new(handle.clone(), id));
        workspace.persistence.storage = Some(handle);
        workspace.restore_task_spaces(cx);
        if let Some(storage) = workspace.persistence.storage.clone() {
            let rows: Vec<(String, String)> = workspace
                .project_sessions
                .projects
                .iter()
                .map(|slot| {
                    (
                        slot.worktree.root().to_string_lossy().to_string(),
                        slot.name.to_string(),
                    )
                })
                .collect();
            // Best-effort bookkeeping for the Recent list: never block the UI thread on it.
            cx.background_executor()
                .spawn(async move {
                    for (path, name) in rows {
                        if let Err(error) = storage.record_local_project(&path, &name) {
                            eprintln!("could not record the recent project: {error:#}");
                        }
                    }
                })
                .detach();
        }
    }
}
