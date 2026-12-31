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

The installer also adds two agent skills for all your projects, so Claude Code, Codex, and other agents can use `valency` right away. [Agent skills](#automation-and-ci)

Open a new terminal and run `valency --version`. To install a specific version, use the installer attached to that release. [All releases](https://github.com/valency-oss/valency-cli/releases)

## Connect to Hub

On the default Hub, open [Settings > Access tokens](https://hub.valency.io/settings#access-tokens). If you use a custom `VALENCY_HUB_URL`, open **Settings > Access tokens** on that Hub instead. Choose **Create token**, leave **Valency CLI → Submit papers** enabled, and copy the token.

Save the token as `VALENCY_TOKEN`, then open a new terminal. Never commit the token to a repository.

**macOS and Linux:** add this line to `~/.zshrc` or `~/.bashrc`.

```sh
export VALENCY_TOKEN="<token>"
```

**Windows PowerShell:** save the token for your user.

```powershell
[Environment]::SetEnvironmentVariable("VALENCY_TOKEN", "<token>", "User")
```

To check access, run `valency init --questions --json` in an empty folder. It writes nothing. In a paper folder it may send LaTeX excerpts to Hub to draft the author list.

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

`init` also asks whether to request a Valency review and a DOI. `submit` asks Hub for them before it finalizes each upload. A review uses your weekly allowance of Valency reviews on Hub, and you confirm the DOI when you publish. `submit --review-choice` chooses for one run without changing `valency.toml`. In a folder with no choice saved, `submit` asks once at a terminal and saves the answer.

For a PDF, the author list starts with your account name unless you already saved a byline. Add your co-authors in the Authors step. For a LaTeX project, Valency can draft the byline from the source. If both a main `.tex` file and a top-level PDF are present, `init` asks which one to use. When a PDF in the folder could be the paper that the LaTeX makes (one named after the main file, or any PDF at the folder's top level that the LaTeX doesn't include as a figure), `init` offers the PDF first, since PDFs are preferred over LaTeX files where possible, and still drafts the byline from the LaTeX.

**2. Preview the upload.** This lists the files, identifies the manuscript, and checks your answers with Hub. You can edit `valency.toml` and repeat the preview.

```sh
valency submit --dry-run
```

By default, `submit` packs the folder and respects `.gitignore` and `.hubignore`. To send just one PDF from a folder with other files, use `--pdf paper.pdf` on both the preview and the submission. When such a PDF is in the folder and `valency.toml` doesn't say which file is the paper, `submit` asks, and stops in scripts and CI until you choose. If that PDF is older than the LaTeX source, `submit` asks again before sending it; the `stale_pdf` setting changes that ([details](docs/valency-toml.md#a-pdf-older-than-its-source)).

**3. Upload when you’re ready.** This sends the files and prints the link to your private draft. Open the link to review the rendered paper.

```sh
valency submit
```

If a run stops partway through, repeat the same command in the same folder to resume. Include `--pdf` again if you used it. To see where the paper stands, run `valency status`.

If you asked for Valency's review, wait for it with `valency reviews status --wait 20m`, read it with `valency reviews show`, and reply as needed with `valency reviews respond`. After reading every review, run `valency reviews done` when you are finished responding. Publishing requires this acknowledgment even if you choose to post no replies. [Command reference](docs/commands.md#valency-reviews)

## Automation and CI

`valency` comes with two skills for Codex, Claude Code, and other agents: `valency` submits a paper and answers its review, and `valency-review-loop` repeats that until a review finds nothing major. The installer puts both in `~/.agents/skills` and `~/.claude/skills`, and `valency upgrade` updates them. To add them to one project instead, run `valency skill install` in it. For scripts, `--json` produces machine-readable output and `init --answers FILE` accepts prepared answers. [CI and AI agents](docs/ci-and-agents.md)

## Documentation

| If you want to… | Read |
| --- | --- |
| Walk through the submission questions and browser review | [Getting started](docs/getting-started.md) |
| Look up a flag, exit code, or JSON field | [Command reference](docs/commands.md) |
| Wait for, read, and respond to Valency's review | [`valency reviews`](docs/commands.md#valency-reviews) |
| Upload reviews to one of your collections, or take them back | [`valency reviews upload`](docs/commands.md#reviews-upload) |
| Find an earlier draft or published version and its review status | [`valency versions`](docs/commands.md#valency-versions) |
| Edit the byline, choose the main file, or exclude files | [`valency.toml` and packing](docs/valency-toml.md) |
| Resolve a token, upload, or installation error | [Troubleshooting](docs/troubleshooting.md) |
| Build, test, or release the CLI | [Development](docs/development.md) |

## Platforms, updates, and installation options

- **Platforms.** Native binaries are available for Apple Silicon and Intel Macs, ARM64 and x86-64 Linux, and x86-64 Windows. No Python or Node runtime is needed.
- **Install folder.** The installer adds `~/.local/bin` (Windows uses `%USERPROFILE%\.local\bin`) to your `PATH` by default. Set `VALENCY_INSTALL_DIR` to choose another folder, or `VALENCY_NO_MODIFY_PATH=1` to manage `PATH` yourself.
- **Updates.** Run `valency upgrade` to install the latest stable release. At a terminal, `valency` also checks once a day and asks `Update now? [Y/n/s]`. Set `VALENCY_NO_UPDATE_CHECK=1` to turn the check off.
- **Agent skills.** Set `VALENCY_NO_SKILLS=1` when you install or upgrade to leave `~/.agents` and `~/.claude` alone. Neither replaces a skill of the same name that `valency` didn't install.
- **Package managers.** See [Package managers](#package-managers).
- **macOS signing.** macOS binaries are ad-hoc signed and not notarized. The `curl` installer works. macOS Gatekeeper blocks archives that you download in a browser. [Troubleshooting](docs/troubleshooting.md#macos-gatekeeper-blocks-a-downloaded-archive)

Release archives include GitHub artifact attestations. To verify a downloaded Apple Silicon archive, run this command.

```sh
gh attestation verify valency-aarch64-apple-darwin.tar.xz --repo valency-oss/valency-cli
```

### Package managers

A copy that a package manager installed is updated by that package manager. `valency upgrade` tells you the command to run.

**Homebrew.** Not available yet.

**PyPI (pip, uv, pipx).** Not available yet. `pip install valency` installs only an empty `0.0.1` placeholder.

**Nix.** On Linux and Apple Silicon, run the CLI with `nix run github:valency-oss/valency-cli` or install it with `nix profile install github:valency-oss/valency-cli`. Nix builds it from source and runs the tests. These build the latest commit on main. To use a release, add its tag, as in `github:valency-oss/valency-cli/<tag>`. Update an install with `nix profile upgrade valency-cli`.

**npm, Scoop, winget, and crates.io.** Not available. Use the `curl` or PowerShell installer.

## Development

[Exercise the installed CLI against a local Hub](docs/local-hub.md).

## License

MIT. See [LICENSE](LICENSE).
