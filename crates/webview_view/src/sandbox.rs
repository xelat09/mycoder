//! sandbox — components for **displaying agent-generated HTML in a confined view** (`docs/CHAT.md` §3.3 / ROADMAP M16 C3).
//!
//! Project HTML previews exist to "view your own files", so they open with `file://`. But chat artifacts contain
//! **JavaScript written by the agent**; opened via `file://`, the page can read local files. Artifacts are therefore
//! served from a dedicated scheme, and four things are closed off at once
//! (merely installing a custom protocol is not isolation):
//!
//! 1. **Reachable files** — only inside that chat's `artifacts/` (`..` and symlinks cannot escape)
//! 2. **External communication** — CSP with `connect-src 'none'`; scripts and fonts only from fixed CDNs
//! 3. **Navigation** — no leaving the scheme; http(s) links are handed to the default browser
//! 4. **Native features** — no IPC handler. wry always puts a `window.ipc` shell in the page, but the native
//!    receiver (script message handler) is registered only when `ipc_handler` is passed — so
//!    `postMessage` has nowhere to go.
//!
//! Verified on a real WKWebView (2026-09-19, `MYCODER_WEBVIEW_PROBE_LOG`): https fetch, `file://`,
//! parent folders, encoded `..`, XHR, WebSocket, and external images were all blocked.
//!
//! Only pure logic that neither the OS nor wry knows lives here, so it can be verified on any OS in CI.

use std::path::{Component, Path, PathBuf};

/// Scheme used to serve artifacts. Page URLs are `mycoder-artifact://localhost/<relative path>`
/// (on Windows WebView2, wry rewrites this to `http://mycoder-artifact.localhost/…`).
pub const SCHEME: &str = "mycoder-artifact";

/// Content-Security-Policy applied to artifacts.
///
/// - `connect-src 'none'`: blocks all fetch / XHR / WebSocket (what is read cannot be sent out)
/// - `img-src` / `media-src` are restricted to self and `data:` / `blob:` (external images act as beacons)
/// - Scripts, styles, and fonts are limited to the minimum CDN set needed for a standalone HTML file
///   (artifacts using charts or Tailwind are common; the same list is in the chat prompt)
/// - `form-action` / `base-uri` / `frame-src` are closed
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; \
script-src 'unsafe-inline' 'unsafe-eval' https://cdnjs.cloudflare.com https://cdn.jsdelivr.net https://unpkg.com; \
style-src 'unsafe-inline' https://cdnjs.cloudflare.com https://cdn.jsdelivr.net https://unpkg.com https://fonts.googleapis.com; \
font-src data: https://fonts.gstatic.com https://cdnjs.cloudflare.com https://cdn.jsdelivr.net https://unpkg.com; \
img-src 'self' data: blob:; media-src 'self' data: blob:; \
connect-src 'none'; frame-src 'none'; object-src 'none'; form-action 'none'; base-uri 'none'";

/// URL pointing at `file` inside `root`. `None` if `file` is outside `root`.
pub fn url_for(root: &Path, file: &Path) -> Option<String> {
    let relative = file.strip_prefix(root).ok()?;
    let mut url = url::Url::parse(&format!("{SCHEME}://localhost/")).ok()?;
    {
        let mut segments = url.path_segments_mut().ok()?;
        segments.pop_if_empty();
        for component in relative.components() {
            match component {
                Component::Normal(name) => {
                    segments.push(&name.to_string_lossy());
                }
                _ => return None,
            }
        }
    }
    Some(url.into())
}

/// Result of serving a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Served {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

/// Resolve and read a request URL path (`/a/b.html`, percent-encoded) to a file inside `root`.
/// A path that escapes is **403**, not 404 (do not confuse "missing" with "hidden").
pub fn serve(root: &Path, request_path: &str) -> Served {
    let Some(path) = resolve(root, request_path) else {
        return Served {
            status: 403,
            content_type: "text/plain; charset=utf-8",
            body: b"forbidden".to_vec(),
        };
    };
    match std::fs::read(&path) {
        Ok(body) => Served {
            status: 200,
            content_type: content_type(&path),
            body,
        },
        Err(_) => Served {
            status: 404,
            content_type: "text/plain; charset=utf-8",
            body: b"not found".to_vec(),
        },
    }
}

/// Resolve a URL path to a real path inside `root`. `..`, absolute paths, and symlinks pointing outside give `None`.
pub fn resolve(root: &Path, request_path: &str) -> Option<PathBuf> {
    let decoded = percent_decode(request_path.split(['?', '#']).next().unwrap_or(""))?;
    let mut path = root.to_path_buf();
    for segment in decoded.split('/').filter(|segment| !segment.is_empty()) {
        // Encoded `..` or separators that appear after decoding (`%2e%2e`, `%2f`) are also rejected here.
        if segment == "." || segment == ".." || segment.contains(['\\', '\0']) {
            return None;
        }
        path.push(segment);
    }
    // Even if the literal path stays inside, an intermediate symlink can escape. Compare the real path.
    let real_root = std::fs::canonicalize(root).ok()?;
    match std::fs::canonicalize(&path) {
        Ok(real) => real.starts_with(&real_root).then_some(real),
        // A file that does not exist yet should be 404, so return the literal path (reading will fail).
        Err(_) => Some(path),
    }
}

/// Decode `%XX`. Invalid escapes and results that are not valid UTF-8 give `None`.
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

/// Content-Type from the extension. Unknown types use `application/octet-stream`
/// (do not let the browser guess; used together with `X-Content-Type-Options: nosniff`).
pub fn content_type(path: &Path) -> &'static str {
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "woff2" => "font/woff2",
        "txt" | "md" | "csv" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Whether navigation to this URL is allowed inside the WebView. Only artifact-scheme URLs are allowed.
pub fn is_internal(url: &str) -> bool {
    url == "about:blank"
        || url.starts_with(&format!("{SCHEME}://localhost/"))
        // WebView2 presents custom schemes as `http(s)://<scheme>.localhost/`.
        || url.starts_with(&format!("http://{SCHEME}.localhost/"))
        || url.starts_with(&format!("https://{SCHEME}.localhost/"))
}

/// Whether a link that was not opened inside may be handed to the default browser (only `http` / `https`;
/// `file:`, `javascript:`, and custom schemes that launch apps are not passed through).
pub fn opens_in_browser(url: &str) -> bool {
    !is_internal(url) && (url.starts_with("https://") || url.starts_with("http://"))
}

/// Open in the default browser. Do not go through a shell (so `&` and `;` in the URL are not interpreted).
pub fn open_in_browser(url: &str) {
    if !opens_in_browser(url) {
        return;
    }
    let mut command = child_process::command("xdg-open");
    if let Err(error) = command.arg(url).spawn() {
        eprintln!("cannot open link in browser: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        base: PathBuf,
        root: PathBuf,
    }

    impl Fixture {
        fn new(tag: &str) -> Fixture {
            let base = std::env::temp_dir().join(format!(
                "mycoder_webview_sandbox_{tag}_{}_{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|elapsed| elapsed.as_nanos())
                    .unwrap_or(0)
            ));
            let root = base.join("chat/artifacts");
            std::fs::create_dir_all(&root).expect("root");
            std::fs::write(root.join("timer.html"), "<p>timer</p>").expect("page");
            std::fs::write(base.join("chat/\u{4f1a}\u{8a71}.md"), "# log").expect("export");
            std::fs::write(base.join("secret.txt"), "secret").expect("secret");
            Fixture { base, root }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    #[test]
    fn a_file_inside_the_root_is_served_with_its_type() {
        let fixture = Fixture::new("serve");
        let served = serve(&fixture.root, "/timer.html");
        assert_eq!(served.status, 200);
        assert_eq!(served.content_type, "text/html; charset=utf-8");
        assert_eq!(served.body, b"<p>timer</p>");
        assert_eq!(serve(&fixture.root, "/missing.html").status, 404);
        // Query strings and fragments are ignored.
        assert_eq!(serve(&fixture.root, "/timer.html?v=2#top").status, 200);
    }

    /// Neither exporting a conversation in the same folder nor any file outside it can ever reach the served root.
    #[test]
    fn nothing_outside_the_root_is_reachable() {
        let fixture = Fixture::new("escape");
        for path in [
            "/../\u{4f1a}\u{8a71}.md",
            "/../../secret.txt",
            "/%2e%2e/%2e%2e/secret.txt",
            "/..%2f..%2fsecret.txt",
            "/a/../../secret.txt",
            "/%00",
            "/bad%zzescape",
        ] {
            assert_eq!(serve(&fixture.root, path).status, 403, "{path}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_does_not_lead_out_of_the_root() {
        let fixture = Fixture::new("symlink");
        std::os::unix::fs::symlink(
            fixture.base.join("secret.txt"),
            fixture.root.join("leak.txt"),
        )
        .expect("symlink");
        assert_eq!(serve(&fixture.root, "/leak.txt").status, 403);
    }

    #[test]
    fn urls_are_built_relative_to_the_root_and_escaped() {
        let root = Path::new("/docs/mycoder/2026-09-18 \u{30bf}\u{30a4}\u{30de}\u{30fc}/artifacts");
        assert_eq!(
            url_for(root, &root.join("timer.html")).as_deref(),
            Some("mycoder-artifact://localhost/timer.html")
        );
        assert_eq!(
            url_for(root, &root.join("\u{56f3} 1.html")).as_deref(),
            Some("mycoder-artifact://localhost/%E5%9B%B3%201.html")
        );
        assert_eq!(url_for(root, Path::new("/etc/passwd")), None);
    }

    #[test]
    fn the_built_url_resolves_back_to_the_same_file() {
        let fixture = Fixture::new("roundtrip");
        let file = fixture.root.join("\u{56f3} 1.html");
        std::fs::write(&file, "x").expect("file");
        let url = url_for(&fixture.root, &file).expect("url");
        let path = url
            .strip_prefix("mycoder-artifact://localhost")
            .expect("prefix");
        assert_eq!(serve(&fixture.root, path).status, 200);
    }

    #[test]
    fn only_the_artifact_scheme_navigates_and_only_web_links_leave() {
        assert!(is_internal("mycoder-artifact://localhost/timer.html"));
        assert!(is_internal("http://mycoder-artifact.localhost/timer.html"));
        assert!(is_internal("about:blank"));
        for url in [
            "https://example.com/",
            "file:///etc/passwd",
            "mycoder-artifact://evil.example/timer.html",
            "javascript:alert(1)",
        ] {
            assert!(!is_internal(url), "{url}");
        }
        assert!(opens_in_browser("https://example.com/a?b=1&c=2"));
        assert!(!opens_in_browser("file:///etc/passwd"));
        assert!(!opens_in_browser("javascript:alert(1)"));
        assert!(!opens_in_browser("vscode://open?x"));
    }

    #[test]
    fn the_policy_closes_the_network_but_keeps_inline_pages_working() {
        assert!(CONTENT_SECURITY_POLICY.contains("connect-src 'none'"));
        assert!(CONTENT_SECURITY_POLICY.contains("default-src 'none'"));
        assert!(CONTENT_SECURITY_POLICY.contains("script-src 'unsafe-inline'"));
        assert!(!CONTENT_SECURITY_POLICY.contains("img-src *"));
    }
}
