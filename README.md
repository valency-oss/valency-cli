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

## Testing a release candidate

Until v0.1.0 ships, follow this section in place of [Install](#install) and [Connect to Hub](#connect-to-hub). The `hub.valency.io` installers work from v0.1.0. Use staging for terminal submissions. For a paper you want to publish on the public Hub today, use the browser submission form. [Submit on the public Hub](https://hub.valency.io/submit)

### Install a release candidate

Use the installers for **v0.1.0-rc.4** below, or choose a different version from GitHub. [All releases](https://github.com/valency-oss/valency-cli/releases)

**macOS and Linux**

```sh
curl -fsSL https://github.com/valency-oss/valency-cli/releases/download/v0.1.0-rc.4/valency-installer.sh | sh
```

**Windows PowerShell**

```powershell
powershell -ExecutionPolicy ByPass -c "irm https://github.com/valency-oss/valency-cli/releases/download/v0.1.0-rc.4/valency-installer.ps1 | iex"
```

**While the repository is private,** these installers can't download the binary. If you have access to the repository, sign in with the [GitHub CLI](https://cli.github.com) and install the archive by hand. On an Apple Silicon Mac, run these commands. For another platform, use the archive name from the release.

```sh
gh release download v0.1.0-rc.4 -R valency-oss/valency-cli -p 'valency-aarch64-apple-darwin.tar.xz'
tar -xf valency-aarch64-apple-darwin.tar.xz
mkdir -p ~/.local/bin
mv valency-aarch64-apple-darwin/valency ~/.local/bin/
```

On Windows, run these commands in PowerShell.

```powershell
gh release download v0.1.0-rc.4 -R valency-oss/valency-cli -p 'valency-x86_64-pc-windows-msvc.zip'
Expand-Archive valency-x86_64-pc-windows-msvc.zip -DestinationPath "$env:USERPROFILE\.local\bin" -Force
```

If `~/.local/bin` (on Windows, `%USERPROFILE%\.local\bin`) is not on your `PATH`, add it.

Open a new terminal and run `valency --version`. You should see `valency 0.1.0-rc.4`. To change release candidates, use the new release’s installer. `valency upgrade` follows stable releases, so it offers v0.1.0 when that ships.

### Connect to staging

Sign in to staging, choose **Create token**, and leave **Valency CLI → Submit papers** enabled. Copy the token. [Open staging access tokens](https://hub.staging.valency.io/account/settings#access-tokens)

In the terminal where you’ll run Valency, set the Hub address and paste your token at the hidden prompt. These settings last for this shell session.

**macOS and Linux (zsh or bash)**

```sh
export VALENCY_HUB_URL=https://hub.staging.valency.io
printf 'Staging token (input hidden): '
read -rs VALENCY_TOKEN && export VALENCY_TOKEN && printf '\n'
```

**Windows PowerShell**

```powershell
$env:VALENCY_HUB_URL = 'https://hub.staging.valency.io'
$env:VALENCY_TOKEN = [System.Net.NetworkCredential]::new('', (Read-Host 'Staging token' -AsSecureString)).Password
```

If `init` reports `not_found`, check `VALENCY_HUB_URL` in that terminal. An unset address selects production. Staging needs both the staging address and a token issued by staging. [Troubleshooting](docs/troubleshooting.md#init-reports-not_found-while-you-test-a-release-candidate)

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
- **Package managers.** PyPI, npm, and Homebrew are not supported yet. `pip install valency` installs only an empty `0.0.1` placeholder.
- **macOS signing.** macOS binaries are ad-hoc signed and not notarized. The `curl` installer works. macOS Gatekeeper blocks archives that you download in a browser. [Troubleshooting](docs/troubleshooting.md#macos-gatekeeper-blocks-a-downloaded-archive)

Release archives from `v0.1.0-rc.3` onward include GitHub artifact attestations. To verify a downloaded Apple Silicon archive, run this command.

```sh
gh attestation verify valency-aarch64-apple-darwin.tar.xz --repo valency-oss/valency-cli
```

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
