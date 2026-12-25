# Development

The Rust toolchain version is pinned in `rust-toolchain.toml`. Rustup installs it automatically on the first `cargo` command.

## Run the local checks

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
```

## Tests, contract, skill, and releases

- `tests/agent_workflow.rs` tests the piped JSON workflow from author import through question discovery, initialization, dry run, and status against a local fixture Hub.
- `cargo xtask local-hub` runs a stateful, OpenAPI-validated local Hub for smoke-testing a built binary or exercising an installed CLI and agent end-to-end. See [Run a paper through a local Hub](local-hub.md).
- `contract/cli_v1.openapi.json` is vendored from Hub's CLI API contract, and `contract/VENDORED_FROM` records the source commit and SHA-256. After updating the contract, run `cargo xtask gen-wire` to regenerate `src/hub/wire.rs`.
- The agent skills, `skills/valency` and `skills/valency-review-loop`, are embedded in the binary. To add a file or a skill, list it in `src/commands/skill.rs`. Tests verify that every file under `skills/` is embedded, and that every command, flag, and JSON field named in any of them matches the CLI and contract.
- Releases are built by [cargo-dist](https://github.com/axodotdev/cargo-dist) from `dist-workspace.toml`. The `release.yml` host job copies `dist-manifest.json` into the GitHub release so `valency upgrade` can read it. Keep that step when regenerating workflows with `dist generate`.
- dist can't run a step after an install, so `release.yml` runs `cargo xtask installer-skills` on the installers dist wrote. It adds the step that installs the agent skills, and fails if dist's scripts have changed. Keep that step too. `installers.yml` builds a release and runs both installers.

## Develop with Nix (optional)

`flake.nix` provides a development shell with the Rust toolchain from `rust-toolchain.toml`, cargo-deny, cargo-dist, and the `agentskills` validator. CI runs the Linux checks in this shell. Rustup remains supported.

```sh
nix develop
```

To enter the shell automatically with [direnv](https://direnv.net/), run `echo 'use flake' > .envrc` and then `direnv allow`. `.envrc` is ignored by git. Use [nix-direnv](https://github.com/nix-community/nix-direnv) for `use flake`: it caches the shell and keeps it from being garbage-collected.

`nix build` builds the CLI from `nix/package.nix` into `./result/bin/valency` and runs the test suite in the Nix sandbox. `nix flake check` builds the package and the shell.
