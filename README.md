# mycoder

A fast, native Linux code editor built around AI agents.

Based on [necoder](https://necoder.com), rebuilt for no reason gut driven.

## Status

Funny. Linux only (Wayland or X11) and built from source: there is no packaged
build and no update path. The OS keychain is unavailable on Linux, so
provider API keys are passed through the launch environment, and notification
sounds are silent. `docs/MANUAL.md` §1 has the details.

## Build from source

Prerequisites on Debian/Ubuntu (the same packages CI uses):

```sh
sudo apt install libwayland-dev libxkbcommon-x11-dev libx11-xcb-dev libxcb1-dev \
  libzstd-dev libasound2-dev libfontconfig1-dev libssl-dev lld
```

The Rust toolchain is pinned by `rust-toolchain.toml`; rustup fetches it.

```sh
cargo run -p mycoder --release
```

The first build compiles GPUI and is slow.

To open paths from a terminal, install the `mycodercli` shim from Settings, or
run `mycoder install-cli`.

## First 10 minutes

| Key | Action |
|---|---|
| `Ctrl+O` | Switch project / worktree |
| `Ctrl+P` / `Ctrl+Shift+P` | File finder / command palette |
| `Ctrl+Shift+A` | New agent thread |
| `Ctrl+J` | Toggle terminal |
| `Ctrl+Shift+F` | Search the project |
| `Ctrl+K Ctrl+T` | Theme selector |

## Documentation

| Document | What it covers |
|---|---|
| [`docs/MANUAL.md`](docs/MANUAL.md) | Using mycoder: modes, settings, keys, CLI |
| [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) | Crates and contracts |
| [`docs/UI-SPEC.md`](docs/UI-SPEC.md) | UI tokens, color rules, keys |
| [`docs/CHAT.md`](docs/CHAT.md) | Chat mode |
| [`docs/FLEET.md`](docs/FLEET.md) | Fleet and Captain |
| [`docs/RELEASE.md`](docs/RELEASE.md) | Release procedure |
| [`FEATURES.md`](FEATURES.md) | Living feature backlog |

## Agents

mycoder is an ACP agent workspace: threads run the agents you already use
(Claude Code, Codex, GitHub Copilot, OpenCode and others) inside the editor,
with permission modes, diff review, checkpoints and a todo board. Fleet runs
several agents in parallel under a Captain, and Chat holds conversations that
belong to no project. See `docs/MANUAL.md` §8.

## Privacy

No telemetry: mycoder does not collect or transmit your data.

No license: mycoder does not have a license.

No monetization: my coder is not making money.

