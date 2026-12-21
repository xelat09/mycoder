//! Resuming the cumulative cost baseline after a restart.
//!
//! A continued conversation reports its cumulative total, so the last total in the ledger is the
//! baseline to subtract. Reading it blocks on the storage worker: do that off the UI thread.

use super::*;

/// Resume `thread`'s cost meter from the ledger (background on the UI thread, inline elsewhere).
pub(crate) fn resume_cost_baseline(
    thread: &mut Thread,
    storage: Option<storage::Storage>,
    cx: &mut Context<AgentPanel>,
) {
    if storage::is_ui_thread() {
        let thread_id = thread.id.clone();
        cx.spawn(async move |panel, cx| {
            let stored = match storage {
                Some(storage) => {
                    let id = thread_id.clone();
                    match cx
                        .background_executor()
                        .spawn(async move { storage.last_session_cost(&id) })
                        .await
                    {
                        Ok(total) => total,
                        Err(error) => {
                            eprintln!(
                                "Could not read the conversation's cumulative cost: {error:#}"
                            );
                            None
                        }
                    }
                }
                None => None,
            };
            let _ = panel.update(cx, |panel, _cx| {
                if let Some(thread) = panel
                    .threads
                    .iter_mut()
                    .find(|thread| thread.id == thread_id)
                {
                    thread.usage.resume_from(stored);
                }
            });
        })
        .detach();
        return;
    }
    // Tests and other non-UI callers: blocking is fine.
    let stored = match storage
        .as_ref()
        .map(|storage| storage.last_session_cost(&thread.id))
    {
        Some(Ok(total)) => total,
        Some(Err(error)) => {
            eprintln!("Could not read the conversation's cumulative cost: {error:#}");
            None
        }
        None => None,
    };
    thread.usage.resume_from(stored);
}
