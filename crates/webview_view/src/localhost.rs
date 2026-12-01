//! localhost — the boundary for showing development servers (such as `http://localhost:<port>`) in a **Web tab**.
//!
//! A Web tab is not a general-purpose browser (it does not cross the FEATURES §9 never: "a general webview for extensions/API use").
//! Only **http(s) on this machine's loopback** may be loaded as the top-level document; navigation elsewhere and
//! new windows are cancelled and handed to the default browser. There is no address bar for arbitrary URLs
//! (the only input is the palette command "Preview: Open localhost…", which also only allows this range).
//!
//! The host is matched **exactly**. With a partial match (e.g. `ends_with("localhost")`), WebView2's internal
//! host for serving artifacts, `http://mycoder-artifact.localhost/`, and `localhost.example.com` would slip through.
//! `*.localhost` is also excluded — in WKWebView, subdomain resolution is left to the OS and is not guaranteed to be loopback,
//! and it can be confused with the artifact's internal host.
//!
//! The check runs through the WHATWG URL parser (`url` crate). Spoofed userinfo such as `http://localhost@evil.example/` and
//! alternate spellings such as `http://0x7f.1/` are resolved to a host the same way a browser does.
//!
//! This module holds only pure logic that neither the OS nor wry knows about (so it can be verified in CI on any OS).

use std::net::{Ipv4Addr, Ipv6Addr};
use url::{Host, Url};

/// Whether a URL may be loaded in a Web tab as the top-level document (loopback http(s), any port).
pub fn is_allowed(url: &str) -> bool {
    Url::parse(url).is_ok_and(|url| is_allowed_url(&url))
}

fn is_allowed_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && match url.host() {
            // The parser has already lowercased it (`LOCALHOST` becomes `localhost`). Reject a trailing `.`.
            Some(Host::Domain(domain)) => domain == "localhost",
            Some(Host::Ipv4(address)) => address == Ipv4Addr::LOCALHOST,
            Some(Host::Ipv6(address)) => address == Ipv6Addr::LOCALHOST,
            None => false,
        }
}

/// Convert an allowed URL to the canonical form used for tab identity (`http://localhost:3000` → `http://localhost:3000/`).
/// `None` if out of range.
pub fn normalize(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    is_allowed_url(&parsed).then(|| parsed.to_string())
}

/// The port when an http(s) URL's host points to "the machine that produced the URL" (defaults to the scheme's default port).
/// All loopback addresses (`127.0.0.0/8`, `::1`, IPv4-mapped `::ffff:127.x`) and unspecified addresses (`0.0.0.0` /
/// `[::]`, which browsers connect to locally), plus `localhost` and `*.localhost` (browsers resolve these to loopback).
///
/// Turn a string typed into the palette into a URL. Accepted:
///
/// - Just a port number (`3000` / `:3000`) → `http://localhost:3000/`
/// - localhost without a scheme (`localhost:5173/app` / `127.0.0.1:8080` / `[::1]:4000`) → prepend `http://`
/// - A full URL within the allowed range (`https://localhost:8443/`)
///
/// Anything else (external hosts, `file:`, etc.) returns `None`.
pub fn parse_input(input: &str) -> Option<String> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }
    let port = input.strip_prefix(':').unwrap_or(input);
    if port.chars().all(|character| character.is_ascii_digit()) {
        let port: u16 = port.parse().ok()?;
        if port == 0 {
            return None;
        }
        return normalize(&format!("http://localhost:{port}/"));
    }
    if input.contains("://") {
        normalize(input)
    } else {
        normalize(&format!("http://{input}"))
    }
}

/// How to handle navigation within a Web tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Navigation {
    /// Load it inside the Web tab as-is.
    Allow,
    /// Cancel and open in the default browser (external http(s)).
    OpenInBrowser,
    /// Just cancel (`file:`, `javascript:`, custom schemes that launch apps, etc.).
    Block,
}

/// Handling of top-level document navigation. Navigation inside an iframe does not go through here (see the `webview_view` notes).
pub fn navigation(url: &str) -> Navigation {
    // An empty page and srcdoc replace the document; they do not navigate away.
    if url == "about:blank" || url == "about:srcdoc" {
        return Navigation::Allow;
    }
    let Ok(parsed) = Url::parse(url) else {
        return Navigation::Block;
    };
    if is_allowed_url(&parsed) {
        Navigation::Allow
    } else if matches!(parsed.scheme(), "http" | "https") {
        Navigation::OpenInBrowser
    } else {
        Navigation::Block
    }
}

/// Handling of new windows (`target="_blank"`, `window.open`). Web tabs do not create windows, so
/// even localhost targets are handed to the default browser. Non-http(s) URLs are not opened.
pub fn new_window(url: &str) -> Navigation {
    match Url::parse(url) {
        Ok(parsed) if matches!(parsed.scheme(), "http" | "https") => Navigation::OpenInBrowser,
        _ => Navigation::Block,
    }
}

/// The short label shown in the tab or toolbar (`http://localhost:5173/app/` → `localhost:5173/app`).
/// Keep the query and fragment (needed to distinguish what is being viewed).
pub fn display_label(url: &str) -> String {
    let Ok(parsed) = Url::parse(url) else {
        return url.to_string();
    };
    let host = parsed.host_str().unwrap_or_default();
    let mut label = match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    };
    let path = parsed.path().trim_end_matches('/');
    label.push_str(path);
    if let Some(query) = parsed.query() {
        label.push('?');
        label.push_str(query);
    }
    if let Some(fragment) = parsed.fragment() {
        label.push('#');
        label.push_str(fragment);
    }
    label
}

/// Open in the default browser (http(s) only, without going through a shell). The implementation is shared with artifacts:
/// [`crate::sandbox::open_in_browser`] also holds the check that rejects the artifact's internal host.
///
/// Development: in debug builds, setting `MYCODER_WEBVIEW_BROWSER_LOG=<file>` appends URLs to that file
/// without launching a browser (so isolated verification does not add tabs to the user's own browser).
pub fn open_in_browser(url: &str) {
    #[cfg(debug_assertions)]
    if let Some(log) = std::env::var_os("MYCODER_WEBVIEW_BROWSER_LOG") {
        use std::io::Write as _;
        match std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
        {
            Ok(mut file) => {
                if let Err(error) = writeln!(file, "{url}") {
                    eprintln!("WEBVIEW_BROWSER_LOG: cannot write: {error}");
                }
            }
            Err(error) => eprintln!("WEBVIEW_BROWSER_LOG: cannot open: {error}"),
        }
        return;
    }
    crate::sandbox::open_in_browser(url);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_hosts_are_allowed_on_any_port() {
        for url in [
            "http://localhost:3000/",
            "http://localhost/",
            "https://localhost:8443/app?x=1#top",
            "http://127.0.0.1:5173/",
            "http://[::1]:4000/",
            // Alternate spellings normalized by the parser are accepted with browser-equivalent interpretation.
            "http://LOCALHOST:3000/",
            "http://0x7f.0.0.1:3000/",
            "http://127.1/",
            "http://[0:0:0:0:0:0:0:1]:8080/",
        ] {
            assert!(is_allowed(url), "{url}");
        }
    }

    #[test]
    fn everything_else_is_refused() {
        for url in [
            "https://example.com/",
            "http://localhost.example.com/",
            "http://example.com/localhost",
            "http://127.0.0.1.nip.io/",
            "http://127.0.0.2/",
            "http://[::ffff:127.0.0.1]/",
            "http://localhost./",
            "http://app.localhost:3000/",
            // Spoofed userinfo: the host is evil.example.
            "http://localhost@evil.example/",
            "http://127.0.0.1:3000@evil.example/",
            "http://evil.example#@localhost/",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "ws://localhost:3000/",
            "not a url",
        ] {
            assert!(!is_allowed(url), "{url}");
        }
    }

    /// WebView2 uses `http://mycoder-artifact.localhost/` to serve artifacts. A partial match would
    /// let a Web tab open it, so we only accept an exact match.
    #[test]
    fn the_artifact_host_is_not_mistaken_for_localhost() {
        let spoof = format!("http://{}.localhost/timer.html", crate::sandbox::SCHEME);
        assert!(!is_allowed(&spoof));
        assert_eq!(navigation(&spoof), Navigation::OpenInBrowser);
        assert_eq!(normalize(&spoof), None);
        assert_eq!(
            parse_input(&format!("{}.localhost", crate::sandbox::SCHEME)),
            None
        );
    }

    #[test]
    fn user_input_becomes_a_loopback_url() {
        assert_eq!(
            parse_input("3000").as_deref(),
            Some("http://localhost:3000/")
        );
        assert_eq!(
            parse_input(" :5173 ").as_deref(),
            Some("http://localhost:5173/")
        );
        assert_eq!(
            parse_input("localhost:5173/app").as_deref(),
            Some("http://localhost:5173/app")
        );
        assert_eq!(
            parse_input("127.0.0.1:8080").as_deref(),
            Some("http://127.0.0.1:8080/")
        );
        assert_eq!(
            parse_input("[::1]:4000/a?b=1").as_deref(),
            Some("http://[::1]:4000/a?b=1")
        );
        assert_eq!(
            parse_input("https://localhost:8443").as_deref(),
            Some("https://localhost:8443/")
        );
        for refused in [
            "",
            "0",
            "70000",
            "example.com",
            "https://example.com/",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "localhost.example.com:3000",
        ] {
            assert_eq!(parse_input(refused), None, "{refused}");
        }
    }

    #[test]
    fn navigation_keeps_the_top_document_on_localhost() {
        assert_eq!(navigation("http://localhost:3000/about"), Navigation::Allow);
        assert_eq!(navigation("about:blank"), Navigation::Allow);
        assert_eq!(
            navigation("https://github.com/login"),
            Navigation::OpenInBrowser
        );
        assert_eq!(navigation("file:///etc/passwd"), Navigation::Block);
        assert_eq!(navigation("vscode://open?x"), Navigation::Block);
        assert_eq!(navigation("javascript:alert(1)"), Navigation::Block);
        assert_eq!(navigation("data:text/html,hi"), Navigation::Block);
    }

    #[test]
    fn new_windows_always_leave_for_the_browser() {
        assert_eq!(
            new_window("http://localhost:3000/other"),
            Navigation::OpenInBrowser
        );
        assert_eq!(
            new_window("https://example.com/"),
            Navigation::OpenInBrowser
        );
        assert_eq!(new_window("file:///etc/passwd"), Navigation::Block);
        assert_eq!(new_window("about:blank"), Navigation::Block);
    }

    #[test]
    fn labels_drop_only_the_scheme_and_trailing_slash() {
        assert_eq!(display_label("http://localhost:5173/"), "localhost:5173");
        assert_eq!(
            display_label("http://localhost:5173/app/"),
            "localhost:5173/app"
        );
        assert_eq!(
            display_label("https://127.0.0.1:8443/a?b=1#c"),
            "127.0.0.1:8443/a?b=1#c"
        );
        assert_eq!(display_label("http://[::1]:4000/"), "[::1]:4000");
    }
}
