# Valency CLI

![Valency CLI. Submit papers to Valency Hub from your terminal.](docs/assets/banner.png)

[![CI](https://github.com/valency-oss/valency-cli/actions/workflows/ci.yml/badge.svg)](https://github.com/valency-oss/valency-cli/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/valency-oss/valency-cli?include_prereleases)](https://github.com/valency-oss/valency-cli/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Discord](https://img.shields.io/badge/Discord-Join-5865F2?logo=discord&logoColor=white)](https://discord.gg/xQBSbuAXEb)
[![X](https://img.shields.io/badge/X-@valencyio-000000?logo=x&logoColor=white)](https://x.com/valencyio)

Submit a PDF or LaTeX project to Valency Hub from the folder where you write. The CLI prepares a **private draft** and gives you a link to review it. You decide when to publish in the browser.

## Install

**macOS and Linux**

```sh
curl -fsSL https://hub.valency.io/install.sh | sh
```

**Windows PowerShell**

```powershell
powershell -ExecutionPolicy ByPass -c "irm https://hub.valency.io/install.ps1 | iex"
```

Open a new terminal and run `valency --version`. To install a specific version, use the installer attached to that release. [All releases](https://github.com/valency-oss/valency-cli/releases)

## Connect to Hub

In Valency Hub, open **Settings > Access tokens**, choose **Create token**, and leave **Valency CLI → Submit papers** enabled. Copy the token. [Open Valency Hub](https://hub.valency.io)

Save the token as `VALENCY_TOKEN`, then open a new terminal. Never commit the token to a repository.

**macOS and Linux:** add this line to `~/.zshrc` or `~/.bashrc`.

```sh
export VALENCY_TOKEN="<token>"
```

**Windows PowerShell:** save the token for your user.

```powershell
[Environment]::SetEnvironmentVariable("VALENCY_TOKEN", "<token>", "User")
```

## Prepare your first draft

**1. Start in the paper’s folder.** For a PDF, a folder containing just `paper.pdf` is enough.

```sh
cd path/to/your-paper
valency init
```

`init` checks your answers with Hub and saves them in `valency.toml`. Your PDF stays beside it. When the folder has no `.tex` files and `paper.pdf` is its only PDF, Valency picks that PDF automatically, so the TOML can omit its filename.

```text
your-paper/
├── paper.pdf       ← your manuscript
└── valency.toml    ← your submission answers
```

For a PDF, the author list starts with your account name unless you already saved a byline. Add your co-authors in the Authors step. For a LaTeX project, Valency can draft the byline from the source. If both a main `.tex` file and a top-level PDF are present, `init` asks which one to use.

**2. Preview the upload.** This lists the files, identifies the manuscript, and checks your answers with Hub. You can edit `valency.toml` and repeat the preview.

```sh
valency submit --dry-run
```

By default, `submit` packs the folder and respects `.gitignore` and `.hubignore`. To send just one PDF from a folder with other files, use `--pdf paper.pdf` on both the preview and the submission.

**3. Upload when you’re ready.** This sends the files and prints the link to your private draft. Open the link to review the rendered paper.

```sh
valency submit
```

If a run stops partway through, repeat the same command in the same folder to resume. Include `--pdf` again if you used it. To see where the paper stands, run `valency status`.

## Automation and CI

`valency skill install` adds the submission workflow to the current project for Codex, Claude Code, and other agents. For scripts, `--json` produces machine-readable output and `init --answers FILE` accepts prepared answers. [CI and AI agents](docs/ci-and-agents.md)

## Documentation

| If you want to… | Read |
| --- | --- |
| Walk through the submission questions and browser review | [Getting started](docs/getting-started.md) |
| Look up a flag, exit code, or JSON field | [Command reference](docs/commands.md) |
| Edit the byline, choose the main file, or exclude files | [`valency.toml` and packing](docs/valency-toml.md) |
| Resolve a token, upload, or installation error | [Troubleshooting](docs/troubleshooting.md) |

## Platforms, updates, and installation options

- **Platforms.** Native binaries are available for Apple Silicon and Intel Macs, ARM64 and x86-64 Linux, and x86-64 Windows. No Python or Node runtime is needed.
- **Install folder.** The installer adds `~/.local/bin` (Windows uses `%USERPROFILE%\.local\bin`) to your `PATH` by default. Set `VALENCY_INSTALL_DIR` to choose another folder, or `VALENCY_NO_MODIFY_PATH=1` to manage `PATH` yourself.
- **Updates.** Run `valency upgrade` to install the latest stable release. At a terminal, `valency` also checks once a day and asks `Update now? [Y/n/s]`. Set `VALENCY_NO_UPDATE_CHECK=1` to turn the check off.
- **Package managers.** Not supported yet. See [Package managers](#package-managers).
- **macOS signing.** macOS binaries are ad-hoc signed and not notarized. The `curl` installer works. macOS Gatekeeper blocks archives that you download in a browser. [Troubleshooting](docs/troubleshooting.md#macos-gatekeeper-blocks-a-downloaded-archive)

Release archives include GitHub artifact attestations. To verify a downloaded Apple Silicon archive, run this command.

```sh
gh attestation verify valency-aarch64-apple-darwin.tar.xz --repo valency-oss/valency-cli
```

### Package managers

A copy that a package manager installed is updated by that package manager. `valency upgrade` tells you the command to run.

**Homebrew.** Not available yet.

**PyPI (pip, uv, pipx).** Install with `pip install valency`, `uv tool install valency`, or `pipx install valency`, or run it without installing with `uvx valency`. The wheel holds the same native binary as the installers, so no Python code runs. To update, run `pip install --upgrade valency`, `uv tool upgrade valency`, or `pipx upgrade valency`. `uvx valency@latest` fetches the newest release. Wheels exist only for the five platforms above. On any other platform, use the `curl` or PowerShell installer.

**npm, Scoop, winget, and crates.io.** Not available. Use the `curl` or PowerShell installer.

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
- Releases are built by [cargo-dist](https://github.com/axodotdev/cargo-dist) from `dist-workspace.toml`. The `release.yml` host job copies `dist-manifest.json` into the GitHub release so `valency upgrade` can read it. The `build-wheels` and `publish-pypi` jobs at the end of `release.yml` turn the release archives into PyPI wheels with `scripts/wheels.py` and publish them through PyPI trusted publishing. Keep these changes when regenerating workflows with `dist generate`.

## License

MIT. See [LICENSE](LICENSE).
