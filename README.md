# Valency CLI

![Valency CLI. Submit papers to Valency Hub from your terminal.](docs/assets/banner.png)

[![CI](https://github.com/valency-oss/valency-cli/actions/workflows/ci.yml/badge.svg)](https://github.com/valency-oss/valency-cli/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/valency-oss/valency-cli?include_prereleases)](https://github.com/valency-oss/valency-cli/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

[![Discord](https://img.shields.io/badge/Discord-Join-5865F2?logo=discord&logoColor=white)](https://discord.gg/xQBSbuAXEb)
[![X](https://img.shields.io/badge/X-@valencyio-000000?logo=x&logoColor=white)](https://x.com/valencyio)

`valency` submits a paper to [Valency Hub](https://hub.valency.io) from the folder it lives in.

## Highlights

- Guided setup through `valency init`, which checks your token, drafts authors from LaTeX, asks the Hub submission questions, and writes `valency.toml`.
- Deterministic `tar.gz` archiving that respects `.gitignore` and `.hubignore`, skips hidden files and symlinks, and detects when nothing changed.
- Resumable uploads through `valency submit`, which picks up where a stopped run left off and prints a review link on Hub.
- Machine-readable `--json` output, structured error recovery fields, and a built-in agent skill through `valency skill install`.
- Standalone native binaries for Linux, macOS, and Windows with no Python or Node runtime required.

## Installation

On macOS and Linux, run:

```sh
curl -fsSL https://hub.valency.io/install.sh | sh
```

On Windows in PowerShell, run:

```powershell
powershell -ExecutionPolicy ByPass -c "irm https://hub.valency.io/install.ps1 | iex"
```

The installer places `valency` in `~/.local/bin` by default (`%USERPROFILE%\.local\bin` on Windows) and adds that folder to your `PATH`. Open a new terminal and verify the install:

```sh
valency --version
```

## Quick start

1. In Valency Hub, open **Settings > Access tokens** and create a token with **Submit papers** enabled.
2. Export the token as `VALENCY_TOKEN`.

   On macOS and Linux, add this line to `~/.zshrc` or `~/.bashrc` and open a new terminal:

   ```sh
   export VALENCY_TOKEN="<token>"
   ```

   On Windows in PowerShell, save it for your user and open a new terminal:

   ```powershell
   [Environment]::SetEnvironmentVariable("VALENCY_TOKEN", "<token>", "User")
   ```

3. Move to your paper folder, initialize `valency.toml`, run a dry run, and submit:

   ```sh
   cd path/to/your-paper
   valency init
   valency submit --dry-run
   valency submit
   ```

4. Open the review link that `valency submit` prints in your terminal. Preview the rendered paper and click **Publish this version** on Hub.

The CLI creates an unpublished draft and never publishes on its own. Hub does not send an approval email for CLI submissions.

## Platforms and updates

### Supported platforms

| Platform | Target |
| --- | --- |
| Linux x86_64 | `x86_64-unknown-linux-musl` |
| Linux ARM64 | `aarch64-unknown-linux-musl` |
| macOS Apple Silicon | `aarch64-apple-darwin` |
| macOS Intel | `x86_64-apple-darwin` |
| Windows x86_64 | `x86_64-pc-windows-msvc` |

### Pinning, updating, and limits

- **Pin a version.** Run the installer from a specific GitHub release:
  `curl -fsSL https://github.com/valency-oss/valency-cli/releases/download/vX.Y.Z/valency-installer.sh | sh`
- **Custom install path.** Set `VALENCY_INSTALL_DIR` to change the target folder. Set `VALENCY_NO_MODIFY_PATH=1` to leave shell profiles unchanged.
- **Update.** Run `valency upgrade` to install the latest stable release. At a terminal, `valency` also checks once a day and prompts `Update now? [Y/n/s]`.
- **Package managers.** PyPI, npm, and Homebrew are not supported yet. Running `pip install valency` installs only an empty `0.0.1` placeholder.
- **macOS signing.** macOS binaries are ad-hoc signed and not notarized. Installing with `curl` works. Archives downloaded in a browser are blocked by macOS Gatekeeper.
- **Verify an archive.** Release archives from `v0.1.0-rc.3` onward include GitHub artifact attestations:
  `gh attestation verify valency-x86_64-pc-windows-msvc.zip --repo valency-oss/valency-cli`

## Documentation

| Guide | Purpose |
| --- | --- |
| [Getting started](docs/getting-started.md) | Complete walkthrough from install to publishing your first paper. |
| [Command reference](docs/commands.md) | Every command, flag, environment variable, exit code, and JSON field. |
| [`valency.toml` and packing](docs/valency-toml.md) | Schema for `valency.toml` and `--answers`, archive rules, size limits, and main-file selection. |
| [CI and AI agents](docs/ci-and-agents.md) | Unattended GitHub Actions workflows and AI agent setup with `valency skill`. |
| [Troubleshooting](docs/troubleshooting.md) | Fixes for common errors, duplicate prompts, Gatekeeper, and uninstall steps. |

## AI agents

Install the built-in skill so coding agents such as Claude Code or Codex can prepare and submit papers for you without reading your token:

```sh
valency skill install
```

Pass `--global` to install the skill for all projects, or run `valency skill` to print the skill text. See [CI and AI agents](docs/ci-and-agents.md) for the full agent workflow.

## Development

The Rust toolchain version is pinned in `rust-toolchain.toml`. Rustup installs it automatically on the first `cargo` command.

Run the local checks:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
```

- `tests/agent_workflow.rs` tests the piped JSON workflow from author import through question discovery, initialization, dry run, and status against a local fixture Hub.
- `contract/cli_v1.openapi.json` is vendored from Hub's CLI API contract, and `contract/VENDORED_FROM` records the source commit and SHA-256. After updating the contract, run `cargo xtask gen-wire` to regenerate `src/hub/wire.rs`.
- `skills/valency/SKILL.md` is embedded in the binary. Tests verify that every command, flag, and JSON field named in the skill matches the CLI and contract.
- Releases are built by [cargo-dist](https://github.com/axodotdev/cargo-dist) from `dist-workspace.toml`. The `release.yml` host job copies `dist-manifest.json` into the GitHub release so `valency upgrade` can read it. Keep that step when regenerating workflows with `dist generate`.

## License

MIT. See [LICENSE](LICENSE).
