//! The Open launcher picker and its recent-project rows.

use super::*;
use crate::workspace::overlays::LAUNCHER_RECENT_LIMIT;

impl Workspace {
    pub(crate) fn show_launcher(
        &mut self,
        recents: Vec<(String, String, i64)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut rows: Vec<OpenRow> = vec![OpenRow::OpenFolder, OpenRow::OpenFile];
        let mut items = vec![
            PickerItem::new(0, i18n::t!("launcher.open_folder")),
            PickerItem::new(1, i18n::t!("launcher.open_file")),
        ];

        // Recent items (local, descending opened_at, up to LAUNCHER_RECENT_LIMIT).
        let mut recents: Vec<(PathBuf, String, i64)> = recents
            .into_iter()
            .map(|(path, name, at)| (PathBuf::from(path), name, at))
            .collect();
        recents.sort_by_key(|a| std::cmp::Reverse(a.2));
        recents.truncate(LAUNCHER_RECENT_LIMIT);

        let registry = cx.try_global::<agent_panel::RunningRegistry>();
        let running_dots = |root: &Path| -> Vec<Hsla> {
            registry
                .and_then(|registry| registry.0.get(root))
                .map(|threads| {
                    threads
                        .iter()
                        .filter(|(_, _, activity)| activity.is_signal())
                        .map(|(_, color, _)| *color)
                        .collect()
                })
                .unwrap_or_default()
        };

        for (path, name, _) in recents {
            let id = rows.len();
            let accent = self.recent_accent(Some(&path), &path.to_string_lossy());
            let dots = running_dots(&path);
            items.push(
                PickerItem::new(id, name)
                    .with_detail(path.display().to_string())
                    .with_match_detail()
                    .with_accent(accent)
                    .with_dots(dots),
            );
            rows.push(OpenRow::RecentLocal(path));
        }

        self.active_session_mut().picker_open_rows = rows;
        self.open_picker(
            PickerMode::OpenLauncher,
            i18n::t!("launcher.placeholder"),
            items,
            window,
            cx,
        );
    }
}
