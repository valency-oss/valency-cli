# Errors and their fixes

A command that fails exits 1. With `--json`, stdout holds one object,
`{"error": {"code": …, "message": …}}`. `code` is stable; find it below. Hub adds codes over time.
For a code that isn't listed here, show the researcher `message`.

Some errors carry more fields:

- `errors`: one entry per problem, each with `path` (such as `authors[1].email`), `code` and
  `message`.
- `paths` and `reason`: the files Hub refused, and why.
- `match`: where Hub already has the same archive.
- `submission_status`: where the submission stands now.
- `min_version`: the oldest CLI Hub accepts.

Exit 2 is a mistake in the command itself, such as an unknown flag (correct it from the list in
SKILL.md), or one of `not_a_terminal`, `valency_toml_exists` and `confirmation_needed`, below.
Exit 75 isn't an error. SKILL.md says what to do with it. Exit 141 means the program reading the
output, such as `head`, closed it early. The command stopped there, so run it again without the pipe.

## The token and the account

The researcher fixes these. Tell them what to do, then wait. Never ask for the token.

| Code | Meaning | Fix |
|---|---|---|
| `cli_token_missing` | `VALENCY_TOKEN` isn't set. | The researcher creates a token in Hub under Settings > Access tokens, with "Submit papers" on. On macOS or Linux they add `export VALENCY_TOKEN=<token>` to their shell profile. On Windows they run `[Environment]::SetEnvironmentVariable("VALENCY_TOKEN", "<token>", "User")` in PowerShell. Then they start a new terminal and agent session. |
| `cli_token_invalid` | Hub doesn't accept the token: it is mistyped, revoked or expired. | The researcher creates a new token, as for `cli_token_missing`. |
| `token_permission` | The token can't submit papers. | The researcher turns on "Submit papers" for the token in Hub settings. |
| `not_entitled` | The researcher's account doesn't have access to Hub. | The researcher contacts Valency. |
| `cli_upgrade_required` | This CLI is older than Hub accepts. | Ask the researcher to update it with the install command below. |

To update the CLI, the researcher runs the install command again. On macOS and Linux:

```sh
curl -fsSL https://hub.valency.io/install.sh | sh
```

On Windows, in PowerShell:

```powershell
powershell -ExecutionPolicy ByPass -c "irm https://hub.valency.io/install.ps1 | iex"
```

## Reaching Hub

| Code | Meaning | Fix |
|---|---|---|
| `rate_limited` | Hub or its network kept answering "too many requests" for more than a minute. The command exits 75. `submit` reports it as `"status": "incomplete"` with `"reason": "rate_limited"`. Other commands print this error. | Wait a minute or two, then run the same command again. |
| `hub_unreachable` | No answer from Hub: no network, a proxy, or a timeout. | Wait a minute, then run the same command again. If it keeps failing, tell the researcher. |
| `hub_unavailable` | Hub is briefly unavailable. | Wait a minute, then run the same command again. |
| `identity_unavailable` | Hub couldn't check the token just now. | Wait a minute, then run the same command again. |
| `upload_unavailable` | Hub can't take uploads just now. | Wait a minute, then run `valency submit` again. |
| `hub_response_invalid` | Something other than Hub answered, such as a proxy's or a sign-in page. | Tell the researcher. Check that `VALENCY_HUB_URL` is unset, or is the Hub they meant. |
| `hub_url_invalid` | `VALENCY_HUB_URL` isn't an https address. | The researcher fixes or unsets `VALENCY_HUB_URL`. |
| `request_invalid` | Hub couldn't read what the CLI sent. `errors` names the field. | Tell the researcher. Updating the CLI may fix it. |
| `request_too_large` | The request is larger than Hub accepts. | Tell the researcher. |

## The answers

Each entry in `errors` names a field in the answers file. Ask the researcher about each one, fix
the file, and run the same `valency init` command again. A failed run writes nothing, so add
`--yes` only when `valency.toml` already existed and the researcher agreed to replace it.

| Code | Meaning | Fix |
|---|---|---|
| `answers_invalid` | The `--answers` file isn't valid, for example broken JSON or an id that isn't a Hub id, or Hub refused one or more answers. | For the file, fix it at the line and column the message names. From Hub, fix each `errors[].path`. |
| `answers_unreadable` | The `--answers` file can't be read. | Check the path you passed. |
| `not_attested` | The answers don't confirm the attestation. | Ask the researcher the attestation question in SKILL.md. Set `attested` only if they say yes. |
| `not_a_terminal` | `valency init` ran without `--answers` and without a terminal. The command exits 2. | Pass `--answers <file>` or `--answers -`. |
| `cancelled` | The researcher stopped `init`'s questions at a terminal. Nothing was written. | Nothing to fix. Run it again when they're ready. |
| `prompt_failed` | `init`'s terminal questions failed. | Run it again, or pass `--answers`. |
| `authors_book_failed` | A warning, not an exit: the researcher's author book couldn't be read or updated. The message names the file: `~/.config/valency/authors.json`, or `%APPDATA%\valency\authors.json` on Windows. | Tell the researcher. They fix or delete that file. |
| `metadata_invalid` | Hub refused the answers when `submit` saved them. | Fix each `errors[].path`, then run `valency submit` again. |
| `title_invalid` | The `title` has no text. | Remove `title`, or ask the researcher for one. |
| `identifier_on_valency` | A `related` entry points at Valency itself. | Remove the entry that `errors[].path` names. |

## valency.toml

`check` and `submit` read `valency.toml` first.

| Code | Meaning | Fix |
|---|---|---|
| `valency_toml_missing` | The folder has no `valency.toml`. | Run `valency init --answers <file> --json`, after asking the researcher the questions in SKILL.md. |
| `valency_toml_invalid` | `valency.toml` doesn't parse, or its `[hub]` table holds an id that isn't a Hub id. The message gives the line and column. | Show the researcher the line. They fix that line first: `valency init` reads the existing file too, so it fails the same way until the line is fixed. |
| `valency_toml_unreadable` | `valency.toml` can't be read, for example because of its permissions. | Tell the researcher the message. They fix the file's permissions. |
| `valency_toml_exists` | `init` won't replace an existing `valency.toml` without `--yes`. The command exits 2. | Ask the researcher whether to replace their earlier answers. If they agree, use the `--yes` form. Its `[hub]` table is kept. |
| `valency_toml_unwritable` | `init` couldn't write `valency.toml`, or `submit` couldn't save its `[hub]` table. | Tell the researcher the message. Once they fix the folder's or file's permissions, or free disk space, run the same command again. |

## The folder

`check` and `submit` pack the folder before they contact Hub.

| Code | Meaning | Fix |
|---|---|---|
| `file_too_large` | One file is larger than Hub accepts. | If the paper doesn't need it, add it to `.hubignore`. |
| `archive_too_large` | The folder packs to more than Hub accepts. | Add large files the paper doesn't need to `.hubignore`. |
| `too_many_files` | The folder has more files or folders than Hub accepts. | Check that you are in the paper's folder. Add what the paper doesn't need to `.hubignore`. |
| `archive_unsafe` | Hub refused some files. `paths` lists them and `reason` says why. | Rename or remove them with the researcher, or add them to `.hubignore`. |
| `path_not_utf8` | A file name isn't valid UTF-8. | Rename the file, or add it to `.hubignore`. |
| `ignore_file_invalid` | A `.gitignore` or `.hubignore` can't be read. | Fix the file the message names. |
| `folder_unreadable` | A file or folder can't be read. | Fix its permissions with the researcher, or add it to `.hubignore`. |

## The submission

| Code | Meaning | Fix |
|---|---|---|
| `confirmation_needed` | `submit` needs a yes from the researcher, and `--yes` wasn't given. The command exits 2. With `--json`, `message` is the question. | Ask the researcher the question. If they say yes, run the same command with `--yes`. |
| `declined` | The researcher answered no at a terminal. Nothing changed on Hub. | Nothing to fix. Run `valency submit` again to be asked again. |
| `upload_failed` | Storage refused or dropped the upload. | Run `valency submit` again. It discards the upload and sends it again. |
| `hub_pointer_not_found` | Hub has no submission or paper with the id in `valency.toml`'s `[hub]` table for this token. | Check with the researcher that `VALENCY_HUB_URL` and the token are the ones they used before. If they discarded that submission on Hub, they delete the line the message names. |
| `submission_state_unknown` | Hub reported a submission state this CLI is too old to know. | Ask the researcher to update the CLI (see `cli_upgrade_required`), and give them `error.review_url` to check the submission. |
| `duplicate_file` | Hub already has this exact archive. `match` says where. | Tell the researcher what `match` names, and ask them to look at it on Hub before you run `valency submit` again. The same folder can be refused the same way again. |
| `wrong_status` | The submission changed on Hub while the command ran, for example in Hub's web form. | Run `valency submit` again. It reads where the submission stands now. |
| `etag_stale` | Someone saved changes on Hub between the CLI's read and its save. | Run `valency submit` again. |
| `etag_required` | The CLI saved without the version Hub needs. | Tell the researcher. Updating the CLI may fix it. |
| `not_found` | Hub has no such submission or paper for this account. | Tell the researcher. If they discarded it on Hub, the next `valency submit` reports `hub_pointer_not_found`, and they delete the line that message names to send the folder as a new paper. |
| `target_not_found` | The paper in `valency.toml`'s `[hub]` table isn't on Hub. | Ask the researcher. To send the folder as a separate new paper, they remove the `[hub]` table. |
| `target_forbidden` | That paper belongs to another account. Only the person who first submitted a paper can send a new version. | Ask the researcher, as for `target_not_found`. |
| `target_invalid` | That paper can't take a new version. | Ask the researcher, as for `target_not_found`. |
| `finalize_refused` | Hub wouldn't make the draft. `reason` says why. | Tell the researcher `reason`. If an earlier `submit` gave you a `review_url`, give them that too. |

## Installing the skill

| Code | Meaning | Fix |
|---|---|---|
| `skill_install_failed` | `valency skill install` couldn't write a skill folder. The message names it. | Tell the researcher. A file in the way, or the folder's permissions, are the usual cause. |

## A submission that failed

`valency submit --json` reports `"status": "failed"` when Hub couldn't read the paper. `failure.code`
says what went wrong, and `failure.disposition` says what to do next:

| Disposition | Fix |
|---|---|
| `retry` | The failure was on Hub's side. Run `valency submit` again. |
| `fix_and_resubmit` | Hub can't read the paper as sent. For example, `latex_no_root` means Hub found no main `.tex` file. Tell the researcher `failure.code`, fix the folder with them, and run `valency submit` again. |
| `rejected` | Hub refused the content. Give the researcher `review_url`, which explains why. |
