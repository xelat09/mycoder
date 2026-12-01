//! Confirmation probe that sends `providers/set` to the real adapter (claude-agent-acp) and checks the reflection with `providers/list`
//! (issue #38 H3). **Does not open session or send prompt** — Destination and keys are fake (`example.invalid` and
//! Dummy string) and nothing goes to the API.
//!
//! Usage: `cargo run -p acp_client --example probe_providers [adapter executable file]`
//! (Same resolution as thread for default startup: public registry cache version → built-in catalog)
use acp_client::connections::ProviderRoute;
use std::collections::BTreeMap;

fn main() {
    let host = host::LocalHost::shared();
    let kind = acp_client::AgentKind::by_label("Claude Code").expect("Built-in agent");
    let cwd = std::env::temp_dir();
    let registry = acp_client::registry::load_cached();
    let mut command = kind
        .resolve_command_on(host.as_ref(), cwd, None, registry.as_ref())
        .expect("Failed to resolve")
        .expect("Claude Code's ACP adapter is not installed");
    if let Some(path) = std::env::args().nth(1) {
        command.path = std::path::PathBuf::from(path);
        command.args.clear();
    }
    println!("Start: {} {:?}", command.path.display(), command.args);

    let route = ProviderRoute {
        base_url: "https://example.invalid/anthropic".to_string(),
        headers: BTreeMap::from([(
            "Authorization".to_string(),
            "Bearer mycoder-probe-dummy".to_string(),
        )]),
    };
    let probe = futures::executor::block_on(acp_client::probe_providers(&command, &route))
        .expect("Unable to verify providers/*");
    if !probe.advertised {
        println!("This adapter does not advertise agentCapabilities.providers (pass in env)");
        return;
    }
    println!("providers/list (before set): {}", probe.before);
    println!("providers/list (after set): {}", probe.after);
    let current = &probe.after["providers"][0]["current"];
    let reflected = current["apiType"] == "anthropic" && current["baseUrl"] == route.base_url;
    println!(
        "{}",
        if reflected {
            "\u{53cd}\u{6620}\u{3055}\u{308c}\u{305f}: providers/set \u{306e}\u{5b9b}\u{5148}\u{304c} providers/list \u{306e} current \u{306b}\u{51fa}\u{305f}\u{ff08}\u{30d8}\u{30c3}\u{30c0}\u{306f}\u{8fd4}\u{3089}\u{306a}\u{3044}\u{ff09}"
        } else {
            "\u{53cd}\u{6620}\u{3055}\u{308c}\u{3066}\u{3044}\u{306a}\u{3044}"
        }
    );
    if !reflected {
        std::process::exit(1);
    }
}
