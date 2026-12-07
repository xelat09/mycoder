//! links — URL opening and Markdown link resolution.
//!
//! All http(s) links (agent transcripts, terminal, Markdown preview, settings) open in the default
//! browser via [`Workspace::open_url`]. There is no in-app web rendering; local `.html` / `.pdf`
//! files are handed to the system handler (`project::open_with_default_app_local`).

use crate::workspace::*;

/// Resolve a Markdown link target to a file path (`base` = the folder of that `.md` file).
/// URLs (with a scheme such as `https:`), in-page anchors (`#…`), and empty targets return `None`. Drop `?` / `#` and beyond,
/// and decode escapes such as `%20`.
pub(crate) fn resolve_link_path(base: Option<&Path>, destination: &str) -> Option<PathBuf> {
    let destination = destination.trim();
    let without_suffix = destination
        .split(['#', '?'])
        .next()
        .unwrap_or_default()
        .trim();
    if without_suffix.is_empty() || has_scheme(without_suffix) {
        return None;
    }
    let decoded = percent_decode(without_suffix).unwrap_or_else(|| without_suffix.to_string());
    let path = PathBuf::from(&decoded);
    if path.is_absolute() {
        return Some(path);
    }
    base.map(|base| base.join(path))
}

/// Whether the string has a scheme such as `mailto:` / `https:` (a Windows drive `C:\` is not treated as a scheme).
fn has_scheme(text: &str) -> bool {
    let Some((scheme, _)) = text.split_once(':') else {
        return false;
    };
    scheme.len() > 1
        && scheme
            .chars()
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "+-.".contains(character))
}

/// Decode `%XX`. Invalid escapes or results that are not valid UTF-8 return `None` (the caller uses the original text).
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = text.get(index + 1..index + 3)?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

impl Workspace {
    /// Open a URL that came from a project (session).
    pub(crate) fn open_url_from_session(
        &mut self,
        _session_index: usize,
        url: &str,
        cx: &mut Context<Self>,
    ) {
        self.open_url(url, cx);
    }

    /// Open a URL in the default browser (the only entry point).
    ///
    /// It does not take a Window, so it can be called directly from event subscribers without a Window (agent panel, terminal).
    pub(crate) fn open_url(&mut self, url: &str, cx: &mut Context<Self>) {
        if let Err(error) = crate::crash::open_url(url) {
            eprintln!("could not open URL: {error:#}");
            let color = self.accent();
            self.push_toast(
                i18n::t!("link.open_failed", "target" => url).into(),
                color,
                cx,
            );
        }
    }

    /// Open a link from a Markdown preview. URLs go to the default browser via [`Self::open_url`];
    /// file links open that file (`.md` files stay in preview). In-page anchors and unknown schemes do nothing.
    pub(crate) fn on_preview_link(
        &mut self,
        editor: &Entity<EditorView>,
        event: &editor_view::PreviewLinkClicked,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let destination = event.destination.trim();
        if destination.starts_with("http://") || destination.starts_with("https://") {
            let session_index = self.project_sessions.active;
            self.open_url_from_session(session_index, destination, cx);
            return;
        }
        let base = editor
            .read(cx)
            .buffer()
            .path()
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        let Some(path) = resolve_link_path(base.as_deref(), destination) else {
            return;
        };
        // Do not silently drop a link that cannot be found; report that it could not be opened.
        if !path.is_file() {
            let color = self.accent();
            self.push_toast(
                i18n::t!("link.open_failed", "target" => path.display().to_string()).into(),
                color,
                cx,
            );
            return;
        }
        self.record_nav_position(cx);
        if lang::language_for_path(&path) == Some(lang::LanguageId::Markdown) {
            self.open_file_then(path, window, cx, |editor, cx| {
                editor.set_rendered_markdown(true, cx)
            });
        } else {
            self.open_file(path, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_links_resolve_against_the_file_folder() {
        let base = Path::new("/tmp/wiki");
        assert_eq!(
            resolve_link_path(Some(base), "sub/page.md"),
            Some(PathBuf::from("/tmp/wiki/sub/page.md"))
        );
        assert_eq!(
            resolve_link_path(Some(base), "../up.md"),
            Some(PathBuf::from("/tmp/wiki/../up.md"))
        );
        assert_eq!(
            resolve_link_path(Some(base), "/etc/hosts"),
            Some(PathBuf::from("/etc/hosts"))
        );
        assert_eq!(
            resolve_link_path(Some(base), "pic%20.png"),
            Some(PathBuf::from("/tmp/wiki/pic .png"))
        );
        assert_eq!(resolve_link_path(None, "page.md"), None);
    }

    #[test]
    fn urls_and_anchors_are_not_files() {
        assert_eq!(
            resolve_link_path(Some(Path::new("/tmp")), "https://x/y"),
            None
        );
        assert_eq!(
            resolve_link_path(Some(Path::new("/tmp")), "mailto:a@b"),
            None
        );
        assert_eq!(resolve_link_path(Some(Path::new("/tmp")), "#anchor"), None);
        assert_eq!(resolve_link_path(Some(Path::new("/tmp")), ""), None);
        // `?` / `#` and beyond are dropped, not treated as part of the path.
        assert_eq!(
            resolve_link_path(Some(Path::new("/tmp")), "page.md?t=1#top"),
            Some(PathBuf::from("/tmp/page.md"))
        );
    }
}
