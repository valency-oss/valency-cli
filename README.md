# valency-cli

`valency` submits a paper to [Valency Hub](https://hub.valency.io) from the folder it lives in.

```text
valency init      answer the submission questions; writes valency.toml
valency check     check the folder and valency.toml with Hub
valency submit    submit the folder; run it again to finish a stopped submit
```

The CLI is not usable yet. `valency check` lists the files `submit` will send and the archive's
SHA-256, without contacting Hub. Every other command answers `not implemented yet` and exits 1.

`submit` sends the folder as a tar.gz. It leaves out hidden files (`.git/`, `.env`), anything
matched by a `.gitignore` or `.valencyignore` in the folder (even when the folder is not a git
repository), symlinks, and `valency.toml`. The archive depends only on file paths and contents,
so an unchanged folder always has the same SHA-256. A file over 100 MiB, or an archive over 50 MiB,
stops the command with an error.

## Configuration

| Variable          | Meaning                                                        |
| ----------------- | -------------------------------------------------------------- |
| `VALENCY_TOKEN`   | Your personal access token from Hub settings. Required.        |
| `VALENCY_HUB_URL` | The Hub to talk to. Defaults to `https://hub.valency.io`.      |

## Exit codes

| Code | Meaning                                                                   |
| ---- | ------------------------------------------------------------------------- |
| 0    | Done: finalized, nothing changed, or the check passed.                    |
| 1    | Failed. With `--json`, `error.code` on stdout says why.                   |
| 2    | Bad flags, or no terminal and no `--answers`.                             |
| 75   | Stopped before the submission was finalized. Run the same command again. |

## Development

The toolchain is pinned in `rust-toolchain.toml`; rustup installs it on the first `cargo` run.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
```

`cargo xtask gen-wire --spike <openapi.json>` prints the Rust types typify generates for Hub's
submission metadata, author and finalize schemas. Pass `--root <schema>` to pick other schemas.

## License

MIT
