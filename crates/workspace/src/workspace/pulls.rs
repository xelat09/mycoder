//! GitHub pull-request review queue: the picker that lists PRs and hands one to the agent.

use crate::workspace::*;
use project::{CheckRollup, PrFilter, PullRequest};

/// Row id for the loading / error rows (never an index into `picker_pulls`).
const PULLS_PENDING_ROW: usize = usize::MAX;

/// Picker rows for `prs`: the id is the index into `picker_pulls`.
pub(crate) fn pulls_rows(prs: &[PullRequest]) -> Vec<PickerItem> {
    prs.iter()
        .enumerate()
        .map(|(index, pr)| {
            let checks = match pr.checks {
                CheckRollup::None => "",
                CheckRollup::Pending => " · checks pending",
                CheckRollup::Passing => " · checks pass",
                CheckRollup::Failing => " · checks fail",
            };
            let mut label = format!("#{} {}", pr.number, pr.title);
            if pr.draft {
                label.push_str(" [draft]");
            }
            let mut detail = format!("{} · {} → {}", pr.author, pr.head, pr.base);
            detail.push_str(checks);
            if !pr.review_decision.is_empty() {
                detail.push_str(&format!(" · {}", pr.review_decision.to_ascii_lowercase()));
            }
            PickerItem::new(index, label).with_detail(detail)
        })
        .collect()
}

/// Prompt handed to the agent for a PR; the agent fetches the diff itself with `gh`.
pub(crate) fn pull_review_prompt(pr: &PullRequest) -> String {
    format!(
        "Review {}\n{}\n\nFetch the diff with `gh pr diff {}` and review it. \
         Point out real problems (bugs, regressions, missing tests), not style. \
         End with a recommendation: approve, comment, or request changes.",
        pr.summary(),
        pr.url,
        pr.number
    )
}

impl Workspace {
    pub(crate) fn review_pulls_requested(
        &mut self,
        _: &ReviewPullsRequested,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_pulls(PrFilter::ReviewRequested, window, cx);
    }

    pub(crate) fn review_pulls_assigned(
        &mut self,
        _: &ReviewPullsAssigned,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_pulls(PrFilter::Assigned, window, cx);
    }

    pub(crate) fn review_pulls_authored(
        &mut self,
        _: &ReviewPullsAuthored,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_pulls(PrFilter::Authored, window, cx);
    }

    /// Open the pull-request picker for `filter` and fetch the list in the background. A response is
    /// applied only while its generation is current and the picker still shows pull requests.
    pub(crate) fn open_pulls(
        &mut self,
        filter: PrFilter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(worktree) = self.active_worktree() else {
            let color = self.theme.warn;
            self.push_toast(SharedString::from(i18n::t!("pulls.no_project")), color, cx);
            return;
        };
        let root = worktree.root().to_path_buf();
        let host = worktree.host().clone();
        self.overlays.pulls_generation = self.overlays.pulls_generation.wrapping_add(1);
        let generation = self.overlays.pulls_generation;
        self.open_picker(
            PickerMode::Pulls,
            i18n::t!("pulls.placeholder"),
            vec![PickerItem::new(
                PULLS_PENDING_ROW,
                i18n::t!("pulls.loading"),
            )],
            window,
            cx,
        );
        cx.spawn(async move |workspace, cx| {
            let prs = cx
                .background_executor()
                .spawn(async move { project::list_prs_on(host.as_ref(), &root, filter) })
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                if workspace.overlays.pulls_generation != generation
                    || workspace.overlays.picker_mode != PickerMode::Pulls
                {
                    return;
                }
                let Some(picker) = workspace.overlays.picker.clone() else {
                    return;
                };
                match prs {
                    Ok(prs) => {
                        let rows = pulls_rows(&prs);
                        workspace.overlays.picker_pulls = prs;
                        picker.update(cx, |picker, cx| picker.set_items(rows, cx));
                    }
                    Err(error) => {
                        workspace.overlays.picker_pulls.clear();
                        let row = PickerItem::new(
                            PULLS_PENDING_ROW,
                            i18n::t!("pulls.load_failed", "error" => error.to_string()),
                        );
                        picker.update(cx, |picker, cx| picker.set_items(vec![row], cx));
                    }
                }
            });
        })
        .detach();
    }

    /// Hand the selected PR to a fresh agent thread: the composer gets a review prompt.
    pub(crate) fn open_selected_pull(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pr) = self.overlays.picker_pulls.get(id).cloned() else {
            return;
        };
        self.close_picker(window, cx);
        self.activate_agent_tab(window, cx);
        let prompt = pull_review_prompt(&pr);
        let panel = self.active_session_mut().agent_panel.clone();
        panel.update(cx, |panel, cx| {
            panel.new_thread(cx);
            panel.prefill_composer(&prompt, cx);
            panel.focus_composer(window, cx);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pull(number: u64, checks: CheckRollup) -> PullRequest {
        PullRequest {
            number,
            title: format!("PR {number}"),
            author: "ada".to_string(),
            head: "feature".to_string(),
            base: "main".to_string(),
            draft: false,
            review_decision: String::new(),
            checks,
            url: format!("https://github.com/o/r/pull/{number}"),
        }
    }

    #[test]
    fn rows_use_the_list_index_as_id_and_show_checks() {
        let prs = [pull(7, CheckRollup::Pending), pull(8, CheckRollup::Failing)];
        let rows = pulls_rows(&prs);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, 0);
        assert_eq!(rows[1].id, 1);
        assert_eq!(rows[0].label.as_ref(), "#7 PR 7");
        assert!(rows[0].detail.as_ref().unwrap().contains("checks pending"));
        assert!(rows[1].detail.as_ref().unwrap().contains("checks fail"));
    }

    #[test]
    fn review_prompt_names_the_pr_and_asks_for_a_verdict() {
        let pr = pull(7, CheckRollup::None);
        let prompt = pull_review_prompt(&pr);
        assert!(prompt.contains("#7 PR 7"));
        assert!(prompt.contains(&pr.url));
        assert!(prompt.contains("gh pr diff 7"));
        assert!(prompt.contains("approve, comment, or request changes"));
    }
}
