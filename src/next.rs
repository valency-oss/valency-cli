use serde_json::{Map, Value, json};

const UPDATE: &str = "Update valency with valency upgrade. If it says it can't update \
                      itself, update it the way you installed it.";
const REINSTALL: &str = if cfg!(windows) {
    "Run valency upgrade again. If it fails the same way, run the install command again in \
     PowerShell, with the same VALENCY_INSTALL_DIR if you set one when you installed it: \
     powershell -ExecutionPolicy ByPass -c \"irm https://hub.valency.io/install.ps1 | iex\""
} else {
    "Run valency upgrade again. If it fails the same way, run the install command again, \
     with the same VALENCY_INSTALL_DIR if you set one when you installed it: \
     curl -fsSL https://hub.valency.io/install.sh | sh"
};
const AGAIN: &str = "Run the same command again.";
const WAIT: &str = "Wait a minute, then run the same command again.";
const MOVED_ON: &str = "Run the same command again; it reads where the submission stands now.";
const ANSWERS: &str = "Fix each answer that errors[].path names, or the line and column the \
                       message names, then run the same command again.";
const NEW_PAPER: &str = "To send this folder as a separate new paper, leave off --work, delete \
                         the [hub] table from valency.toml, or from the answers when they carry \
                         one, then run the command again.";
const WHICH_HUB: &str = "Check that VALENCY_HUB_URL is unset or names the Hub you meant, and that \
                         VALENCY_TOKEN is a token for the account you meant.";
macro_rules! token_step {
    ($action:literal) => {
        concat!(
            $action,
            " Use https://hub.valency.io/settings#access-tokens for the default Hub. \
             If VALENCY_HUB_URL is set, use that Hub's Settings > Access tokens. \
             Check access from an empty folder with valency init --questions --json."
        )
    };
}

const NEW_TOKEN: &str = if cfg!(windows) {
    token_step!(
        "Create a token with \"Submit papers\" enabled. In PowerShell, run \
         [Environment]::SetEnvironmentVariable(\"VALENCY_TOKEN\", \"<token>\", \"User\"), \
         then open a new terminal."
    )
} else {
    token_step!(
        "Create a token with \"Submit papers\" enabled, set VALENCY_TOKEN to it in your shell \
         profile, then open a new terminal."
    )
};
const REPORT: &str = "Update valency; if it still fails, send Valency the message.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    Agent,
    Researcher,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Next {
    pub step: &'static str,
    pub retry: bool,
    pub who: Who,
}

const fn agent(step: &'static str, retry: bool) -> Next {
    Next {
        step,
        retry,
        who: Who::Agent,
    }
}

const fn researcher(step: &'static str, retry: bool) -> Next {
    Next {
        step,
        retry,
        who: Who::Researcher,
    }
}

pub const TOKEN_MALFORMED: Next = researcher(
    "Copy the token into VALENCY_TOKEN again as a single line without whitespace. \
     Check access from an empty folder with valency init --questions --json.",
    false,
);
pub const UNKNOWN: Next = researcher(
    "Follow the message. A newer valency may know a more specific next step.",
    false,
);
pub const FILE_CHANGED: Next = agent(
    "Wait for whatever is writing the file, such as a LaTeX build, to finish, then run the same \
     command again.",
    true,
);
pub const VERSION_NOTE: Next = agent(
    "Shorten or fill in --version-note, or leave it off to send valency.toml's version_notes, \
     then run the command again.",
    false,
);

pub const ATTEST: Next = researcher(
    "Ask the researcher to confirm the attestation that valency init --help gives. Set \
     attested to true only if they do, then run the same command again.",
    false,
);
pub const COAUTHOR_EMAILS: Next = researcher(
    "Ask the researcher for the email of each co-author errors[].path names, add them to the \
     answers, then run the same command again.",
    false,
);
pub const RATE_LIMITED: Next = agent(
    "Wait a minute or two, then run the same command again.",
    true,
);
pub const PAPER_FLAG: Next = researcher(
    "Ask the researcher which file is the paper: a PDF, or the LaTeX main file. valency init \
     --questions --json lists the candidates in paper.candidates. Give it by its path in the \
     folder with --pdf or --tex, then run the command again.",
    false,
);
pub const PAPER_TOML: Next = researcher(
    "Ask the researcher which file is the paper: a PDF, or the LaTeX main file. Correct pdf or \
     tex in valency.toml, keeping one at most, or delete both to let Hub find the paper, then \
     run the command again. With both deleted, valency init --questions --json lists the \
     candidates in paper.candidates.",
    false,
);
pub const PAPER_ANSWERS: Next = researcher(
    "Ask the researcher which file is the paper: a PDF, or the LaTeX main file. valency init \
     --questions --json lists the candidates in paper.candidates. Correct pdf or tex in the \
     answers, keeping one at most, or remove both to let Hub find the paper, then run valency \
     init --answers again.",
    false,
);
pub const STOPPED: Next = agent(
    "Run the same command again; it continues where this run stopped.",
    true,
);

impl Next {
    pub fn add_to(self, object: &mut Map<String, Value>) {
        let who = match self.who {
            Who::Agent => "agent",
            Who::Researcher => "researcher",
        };
        for (key, value) in [
            ("next", json!(self.step)),
            ("retry", json!(self.retry)),
            ("who", json!(who)),
        ] {
            object.insert(key.to_owned(), value);
        }
    }
}

pub fn for_code(code: &str, status: Option<u16>) -> Next {
    match code {
        "cli_token_missing" | "cli_token_invalid" => researcher(NEW_TOKEN, false),
        "token_permission" => researcher(
            token_step!(
                "Turn on \"Submit papers\" for this token or set VALENCY_TOKEN to one with that permission."
            ),
            false,
        ),
        "not_entitled" => researcher("Contact Valency to get Hub access for this account.", false),
        "cli_upgrade_required" | "etag_required" => researcher(UPDATE, false),
        "upgrade_unavailable" => researcher("Update valency the way you installed it.", false),
        "no_stable_release" => researcher(
            "To move to another release candidate, run its installer: \
             https://github.com/valency-oss/valency-cli/releases lists each one with its install \
             command.",
            false,
        ),
        "update_check_failed" => agent(
            "Wait a minute, then run valency upgrade. If it keeps failing, check that \
             github.com is reachable through the network and any proxy.",
            true,
        ),
        "update_failed" => researcher(REINSTALL, true),
        "not_implemented" => researcher(
            "Update valency, and check that VALENCY_HUB_URL is unset or names the Hub you meant.",
            false,
        ),
        "request_invalid" | "request_too_large" => researcher(REPORT, false),
        "submission_state_unknown" => researcher(
            "Update valency, then run the same command again. Until then, the submission's review \
             link shows it on Hub.",
            false,
        ),

        "rate_limited" => RATE_LIMITED,
        "submission_cap_reached" => researcher(
            "Wait as long as the message says, until Hub takes new submissions from this account \
             again, then run the same command again.",
            false,
        ),
        "tls_untrusted" => researcher(
            "Install the system's CA certificates (on Debian or Ubuntu, apt-get install \
             ca-certificates), or, behind a proxy that inspects TLS, add its CA certificate to \
             the system's trust store. Then run the same command again.",
            false,
        ),
        "hub_unreachable" => agent(
            "Wait a minute, then run the same command again. If it keeps failing, check the \
             network and any proxy.",
            true,
        ),
        "hub_unavailable" | "identity_unavailable" | "upload_unavailable" => agent(WAIT, true),
        "hub_response_invalid" if matches!(status, Some(500..)) => agent(WAIT, true),
        "hub_response_invalid" => researcher(
            "Check that VALENCY_HUB_URL is unset or names the Hub you meant, and that no proxy or \
             sign-in page is in the way.",
            false,
        ),
        "hub_url_invalid" => researcher(
            "Set VALENCY_HUB_URL to the Hub's https:// address, or unset it to use \
             https://hub.valency.io.",
            false,
        ),
        "not_found" => researcher(WHICH_HUB, false),

        "answers_invalid" | "metadata_invalid" => agent(ANSWERS, false),
        "answers_unreadable" => agent(
            "Check the path given to --answers, then run the same command again.",
            false,
        ),
        "title_invalid" => agent(
            "Give `title` some text, or remove it to use the title Hub reads from the paper, then \
             run the same command again.",
            false,
        ),
        "identifier_on_valency" => agent(
            "Remove the `related` entry that points at Valency, then run the same command again.",
            false,
        ),
        "not_attested" => researcher(
            "Run valency init again once you can confirm the attestation.",
            false,
        ),
        "not_a_terminal" => agent(
            "Give the answers with --answers FILE, or --answers - to read stdin. \
             valency init --help shows the format.",
            false,
        ),
        "cancelled" => researcher("Run the same command again when you're ready.", true),
        "prompt_failed" => agent(
            "Run the same command again, or give the answers with --answers.",
            true,
        ),

        "valency_toml_missing" => {
            agent("Run valency init in the paper's folder to write it.", false)
        }
        "valency_toml_invalid" => researcher(
            "Fix valency.toml at the line and column the message names, then run the same \
             command again.",
            false,
        ),
        "valency_toml_unreadable" => researcher(
            "Fix valency.toml's permissions, then run the same command again.",
            false,
        ),
        "valency_toml_unwritable" => researcher(
            "Fix the permissions of valency.toml and its folder, or free disk space, then run \
             the same command again.",
            false,
        ),
        "valency_toml_exists" => researcher(
            "To replace it, run the same command at a terminal, or with --yes once the \
             researcher agrees. Its [hub] table is kept.",
            false,
        ),

        "file_too_large" => researcher(
            "Ask the researcher whether the paper needs the file. If it doesn't, list it in \
             .hubignore, then run the same command again.",
            false,
        ),
        "archive_too_large" => researcher(
            "Ask the researcher which large files the paper doesn't need, list them in .hubignore, \
             then run the same command again.",
            false,
        ),
        "too_many_files" => agent(
            "Run valency in the paper's folder, or list what the paper doesn't need in \
             .hubignore.",
            false,
        ),
        "archive_unsafe" => agent(
            "Rename or remove the files that `paths` lists, or list them in .hubignore, then run \
             the same command again.",
            false,
        ),
        "path_not_utf8" => agent(
            "Rename the file, or list it in .hubignore, then run the same command again.",
            false,
        ),
        "ignore_file_invalid" => agent(
            "Fix the ignore file the message names, then run the same command again.",
            false,
        ),
        "folder_unreadable" => researcher(
            "Fix the permissions of what the message names, or list it in .hubignore, then run \
             the same command again.",
            false,
        ),
        "skill_install_failed" => researcher(
            "Fix the permissions of the folder the message names, or move aside the file in its \
             way, then run the same command again.",
            false,
        ),

        "confirmation_needed" => researcher(
            "Ask the researcher the question in the message. To answer yes, run the same command \
             at a terminal, or with --yes once the researcher says yes.",
            false,
        ),
        "declined" => researcher("Run the same command again to be asked again.", true),
        "upload_failed" => agent(
            "Run the same command again; it starts the upload over.",
            true,
        ),
        "hub_pointer_not_found" => researcher(
            "Check that VALENCY_HUB_URL and VALENCY_TOKEN are the ones this paper was submitted \
             with. If it was discarded on Hub, delete what the message names from valency.toml, \
             then run the same command again.",
            false,
        ),
        "work_mismatch" => researcher(
            "Ask the researcher which paper this folder is. To go on with the one valency.toml \
             names, leave off --work. To send it as a new version of the --work paper instead, \
             delete the [hub] table from valency.toml, then run the same command again.",
            false,
        ),
        "versions_target_missing" => agent(
            "Pass --work WORK_KEY or run in a folder with a [hub].work entry in valency.toml.",
            false,
        ),
        "paper_file_invalid" => PAPER_FLAG,
        "archive_empty" => agent(
            "Change .hubignore or .gitignore so the paper's files are included, or add them to \
             the folder, then run the same command again.",
            false,
        ),
        "paper_choice_needed" => researcher(
            "Ask the researcher which file is the paper: one of the PDFs, or the LaTeX main file. \
             error.candidates lists them, PDFs first; prefer submitting PDFs over LaTeX files \
             where possible. Save the answer as pdf or tex in valency.toml, or pass --pdf or \
             --tex for one run, then run the command again.",
            false,
        ),
        "pdf_stale" => researcher(
            "Rebuild the PDF from the LaTeX source, then run the command again. Or choose for \
             this run: --pdf FILE sends the PDF as it is, and --tex FILE sends the LaTeX source. \
             To choose every time, set stale_pdf in valency.toml to allow or use_latex.",
            false,
        ),
        "config_invalid" => researcher(
            "Correct valency's config.toml, which the message names: stale_pdf is ask, allow, \
             use_latex or stop. Or delete the line, then run the command again.",
            false,
        ),
        "main_file_unsupported" => researcher(
            "This Hub doesn't take a chosen LaTeX main file yet. Leave off --tex and tex in \
             valency.toml to let Hub pick the main file, or send the built PDF with --pdf.",
            false,
        ),
        "dir_invalid" => agent(
            "Give the paper's folder as DIR, or leave DIR off to use the current folder.",
            false,
        ),
        "work_removed" => researcher(
            "Ask the researcher which paper this folder is. To submit it as a new paper, leave \
             off --work.",
            false,
        ),
        "duplicate_file" => researcher(
            "Look at the submission or paper on Hub that already has this archive (--json names \
             it in `match`) before sending this folder again; Hub refuses the same archive the \
             same way.",
            false,
        ),
        "wrong_status" | "etag_stale" | "conflict" => agent(MOVED_ON, true),
        "target_not_found" | "target_forbidden" | "target_invalid" => researcher(NEW_PAPER, false),
        "target_not_finalized" => researcher(
            "Open the paper on Hub and finalize the draft it has, then run the same command again.",
            false,
        ),
        "author_unnamed" => researcher(
            "Open the submission on Hub, give the author errors[].path names a name in the author \
             list, then run the same command again.",
            false,
        ),
        "duplicate_answer_invalid" => researcher(
            "Check the answer flags against Hub's question (--json lists its allowed_answers and \
             match.work.id), then run the same command again.",
            false,
        ),
        "question_not_found" => agent(
            "Run the same command without the answer flags; it shows the question Hub asks now.",
            false,
        ),
        "answer_refused" => researcher(
            "Hub didn't take the answer; `reason` says why. Fix the answer flags (note_required: \
             add --duplicate-note), or answer on Hub, then run the same command again.",
            false,
        ),
        "review_limit_reached" => researcher(
            "The upload is saved on Hub, not finalized, and this valency.toml's [hub] table names \
             it. Ask the researcher which they want: run the same command again in this folder \
             after next_review_at to finalize it with the review, or run it now with \
             --review-choice neither to finalize without one. Without this valency.toml, finish \
             or discard the upload on Hub at review_url.",
            false,
        ),
        "review_choice_unavailable" => researcher(
            "Open the submission on Hub at review_url, choose the review and DOI there, and \
             finalize it there; then run the same command again to link this folder. Or, to \
             finalize without sending a choice, remove review_choice from valency.toml and run \
             the command again without --review-choice and with --yes, which doesn't ask for one.",
            false,
        ),
        "finalize_refused" => researcher(
            "Open the submission on Hub; `reason` says why Hub won't make the draft.",
            false,
        ),

        "review_upload_not_granted" => researcher(
            "Uploading reviews needs approval from Valency. To ask for access, email \
             support@valency.io, then run the same command again.",
            false,
        ),
        "collection_edit_required" => researcher(
            "Ask the collection's owner or a manager to make you an editor, then run the same \
             command again.",
            false,
        ),
        "collection_not_found" => researcher(
            "Check the --collection id or address, and that VALENCY_HUB_URL and VALENCY_TOKEN are \
             for the Hub and account that have the collection.",
            false,
        ),
        "review_upload_not_found" => researcher(
            "List the collection's uploads with valency reviews uploads --collection ID_OR_URL. \
             The upload may be removed already. Only whoever uploaded it, and the collection's \
             owner and managers, can remove it.",
            false,
        ),
        "review_response_forbidden" => researcher(
            "Only the paper's submitter can respond to its reviews or mark them done. Ask them to \
             run the command with their own token, or to do it on Hub.",
            false,
        ),
        "review_not_author" => researcher(
            "Only the author who submitted this version can request a Valency review. Ask them to \
             run the command with their own token, or request it on Hub.",
            false,
        ),
        "review_request_closed" => researcher(
            "This target can no longer take a Valency review request: it is published, retracted, \
             replaced, or its upload failed. Submit a new version if you want a new review.",
            false,
        ),
        "review_retry_limit_reached" => researcher(
            "Valency's review of this target reached the 24-hour retry cap. Wait until \
             next_review_at, or check availability later if no time is given, before running the \
             same command again, or pass --review-choice neither to finalize without a review.",
            false,
        ),
        "review_responses_closed" => researcher(
            "This version no longer takes responses: it was published, retracted or replaced. \
             Its reviews stay readable with valency reviews show; respond on the paper's current \
             draft instead.",
            false,
        ),
        "review_target_moved" => agent(
            "The upload was finalized into a version, whose id is work_version_id when you can \
             see it. Check with valency reviews show --version <work_version_id> --json whether \
             the change already landed; if not, run the command again with that --version in \
             place of --submission, and the same response ids.",
            false,
        ),
        "review_response_id_conflict" => agent(
            "That response id already belongs to a different response. For a new response, \
             leave off --response-id or give a new UUID; to change a response, use valency \
             reviews edit.",
            false,
        ),
        "review_response_deleted" => agent(
            "That response id names a response that was deleted. For a new response, leave off \
             --response-id or give a new UUID.",
            false,
        ),
        "review_response_changed" => researcher(
            "The response changed since its revision was read. Read it again with valency \
             reviews show --finding <id> --json, check with the researcher that the change still \
             applies, then run the command with its current revision.",
            false,
        ),
        "review_revision_required" => agent(
            "Give the response's current revision with --if-revision; valency reviews show \
             --json lists it with each response you can edit.",
            false,
        ),
        "review_responses_no_review" => agent(
            "There is no review to mark done yet. Check where it stands with valency reviews \
             status.",
            false,
        ),
        "review_responses_stale" => researcher(
            "A review arrived that the done mark didn't name. Read every review with valency \
             reviews show, and once the researcher has, run valency reviews done again with a \
             --seen-review for each id in review_ids.",
            false,
        ),
        "review_finding_not_found" => agent(
            "That review has no finding review_finding_id names. Take the finding id from \
             valency reviews show --json, then run the command again.",
            false,
        ),

        _ => match status {
            Some(500..) => agent(WAIT, true),
            _ => UNKNOWN,
        },
    }
}

/// Hub asks its duplicate question of a run with no answer flag and no terminal. Only the
/// researcher knows the answer.
pub const DUPLICATE_QUESTION: Next = researcher(
    "Show the researcher the match and ask which it is: the same paper as theirs, updated, is \
     new-version; a separate paper is different-work, with a line on how it differs; the matched \
     paper itself is request-work. Then run the same command again with --answer-duplicate \
     <answer> --duplicate-work <match.work.id>, and --duplicate-note \"...\" where \
     allowed_answers says a note is needed. That run asks before it finishes with \
     valency.toml's answers: add --yes when the researcher agrees, as on the unattended path; \
     --yes alone never answers the duplicate question. Or the researcher answers it on Hub, \
     at review_url.",
    false,
);

/// Answer flags that don't fit together, found before the run sent anything.
pub const DUPLICATE_FLAGS: Next = agent(
    "Fix the answer flags as the message says, then run the same command again.",
    false,
);

/// The `finalize_refused` reason for an unanswered integrity question.
pub const INTEGRITY_RESPONSE_REQUIRED: &str = "integrity_response_required";

/// What a `finalize_refused` asks of the researcher, by Hub's `reason` and, for a question, how
/// it stands. The status says nothing about where Hub takes the answer, so each step points at
/// the submission's link rather than a part of a page; without it, or with one this CLI doesn't
/// know, the step is the one for a finalize on Hub.
/// `named` is whether Hub named the work, which it does only for this submission's own question:
/// a replacement held by its original's request has no answer here to change.
pub fn for_finalize_refused(
    reason: Option<&str>,
    status: Option<crate::hub::error::NoticeStatus>,
    named: bool,
) -> Next {
    use crate::hub::error::NoticeStatus as S;
    match (reason, status) {
        (Some(INTEGRITY_RESPONSE_REQUIRED), Some(S::Unanswered)) => researcher(
            "Open the submission on Hub and answer its question about the matching paper. Then \
             finish whatever the page marks as needed and finalize there, or leave that to this \
             command if Hub saved the answer without finalizing. Either way, run the same command \
             again: it finishes with valency.toml's answers, asking first (--yes agrees), or \
             links this folder to the paper. If it's that paper, ask Valency for it there \
             instead and wait for their reply.",
            false,
        ),
        (Some(INTEGRITY_RESPONSE_REQUIRED), Some(S::WorkRequested)) if named => researcher(
            "You asked Valency for the matching paper, so Hub won't finalize this one as a \
             separate paper. Wait for their reply, or change your answer on Hub, at the \
             submission's link. Either way, run the same command again afterwards; it finishes \
             the submission or links this folder to the paper.",
            false,
        ),
        (Some(INTEGRITY_RESPONSE_REQUIRED), Some(S::WorkRequested)) => researcher(
            "A request to Valency for the matching paper holds this submission. Wait for their \
             reply, then run the same command again.",
            false,
        ),
        (Some(INTEGRITY_RESPONSE_REQUIRED), _) => researcher(
            "Open the submission on Hub and answer its question about the matching paper, finish \
             whatever the page marks as needed, then finalize there. Then run the same command \
             again; it links this folder to the paper. If you asked Valency for the matching \
             paper, wait for their reply instead.",
            false,
        ),
        _ => for_code("finalize_refused", None),
    }
}

/// What the next run does with the same archive, by what Hub's `duplicate_file` matched.
pub fn for_duplicate(relationship: crate::hub::error::MatchRelationship) -> Next {
    use crate::hub::error::MatchRelationship as M;
    match relationship {
        M::OwnSubmission => researcher(
            "One of your submissions on Hub already has these files (--json names it in \
             `match`). Finish or discard it on Hub; until then, Hub refuses the same files \
             again.",
            false,
        ),
        M::SameAsCurrentVersion => agent(
            "Nothing changed since the version on Hub (--json names it in `match`), so there is \
             nothing to send.",
            false,
        ),
        M::OwnWork => researcher(
            "These files are already on Hub in one of your papers (--json names it in `match`), \
             so the next run is refused the same way. If that is this folder's paper, change the \
             paper first; if not, check that valency.toml's [hub] table or --work names the paper \
             you meant.",
            false,
        ),
        M::OtherWork | M::Unknown => for_code("duplicate_file", None),
    }
}

/// A `fix_and_resubmit` failure whose fix needs the researcher: another export of their file,
/// a shorter paper, a change to the paper's own source, or one of their answers. The rest are
/// mechanical, such as converting figures or naming the root file, and an agent can do them, as
/// it can for a code this CLI doesn't know yet. The names are Hub's `FailureCode` values
/// (`DISPOSITION_BY_FAILURE_CODE` in Hub's `pipeline_contracts`), which the vendored
/// contract doesn't list; Hub carrying who fixes a failure on the wire would replace this list.
fn fix_needs_researcher(code: &str) -> bool {
    code.starts_with("consistency_")
        || matches!(
            code,
            "invalid_pdf" | "parser_failed" | "document_too_large" | "invalid_latex"
        )
}

fn disposition_and_code(failure: Option<&crate::hub::Failure>) -> (crate::hub::Disposition, &str) {
    failure.map_or((crate::hub::Disposition::Unknown, ""), |f| {
        (f.disposition, f.code.as_str())
    })
}

/// `status` only reads: the way forward is `submit`, whose first run clears the failed
/// submission from `[hub]` and whose next sends the folder again.
pub fn for_failure_seen_by_status(failure: Option<&crate::hub::Failure>) -> Next {
    use crate::hub::Disposition;
    match disposition_and_code(failure) {
        (Disposition::Retry, _) => agent(
            "The failure was on Hub's side. Run valency submit to clear it from valency.toml, \
             then run valency submit again to send the folder.",
            false,
        ),
        (Disposition::FixAndResubmit, code) if fix_needs_researcher(code) => researcher(
            "Ask the researcher to fix the paper for what failure.code names, then run valency \
             submit to clear the failure from valency.toml, and valency submit again to send the \
             folder.",
            false,
        ),
        (Disposition::FixAndResubmit, _) => agent(
            "Fix the paper for what failure.code names, then run valency submit to clear the \
             failure from valency.toml, and valency submit again to send the folder.",
            false,
        ),
        _ => for_failure(failure),
    }
}

pub fn for_failure(failure: Option<&crate::hub::Failure>) -> Next {
    use crate::hub::Disposition;
    match disposition_and_code(failure) {
        (Disposition::Retry, _) => agent(AGAIN, true),
        (Disposition::FixAndResubmit, code) if fix_needs_researcher(code) => researcher(
            "Ask the researcher to fix the paper for what failure.code names, then run the same \
             command again.",
            false,
        ),
        (Disposition::FixAndResubmit, _) => agent(
            "Fix the paper for what failure.code names, then run the same command again.",
            false,
        ),
        (Disposition::Rejected, _) => researcher(
            "Open the submission's review link; it says why Hub refused this paper.",
            false,
        ),
        (Disposition::Unknown, _) => researcher(
            "Open the submission's review link to see what happened.",
            false,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_step_stderr_prints_replaces_any_in_hubs_body() {
        let mut body = json!({ "code": "x", "message": "m", "next": "Hub's" });
        RATE_LIMITED.add_to(body.as_object_mut().unwrap());
        assert_eq!(
            body,
            json!({ "code": "x", "message": "m", "next": RATE_LIMITED.step, "retry": true, "who": "agent" })
        );
    }

    #[test]
    fn every_error_code_in_the_contract_has_a_next_step() {
        let contract: Value =
            serde_json::from_str(include_str!("../contract/cli_v1.openapi.json")).unwrap();
        let mut codes = Vec::new();
        for op in contract["paths"].as_object().unwrap().values() {
            for op in op.as_object().unwrap().values() {
                for (status, response) in op["responses"].as_object().unwrap() {
                    if !status.starts_with(['4', '5']) {
                        continue;
                    }
                    let description = response["description"].as_str().unwrap_or("");
                    codes.extend(description.split('`').skip(1).step_by(2).map(str::to_owned));
                }
            }
        }
        codes.sort();
        codes.dedup();
        assert!(codes.len() > 20, "{codes:?}");
        let missing: Vec<_> = codes
            .iter()
            .filter(|code| for_code(code, None) == UNKNOWN)
            .collect();
        assert!(missing.is_empty(), "{missing:?}");
    }

    #[test]
    fn the_submission_cap_is_the_researchers_to_wait_out() {
        let next = for_code("submission_cap_reached", Some(429));
        assert_eq!((next.who, next.retry), (Who::Researcher, false));
        assert!(
            next.step.contains("Wait as long as the message says"),
            "{}",
            next.step
        );
    }

    #[test]
    fn an_unknown_code_falls_back_on_hubs_status() {
        assert_eq!(for_code("brand_new", Some(503)), agent(WAIT, true));
        assert_eq!(for_code("brand_new", Some(422)).who, Who::Researcher);
        assert!(!for_code("brand_new", None).retry);
    }

    #[test]
    fn a_fix_is_the_researchers_only_when_it_changes_their_paper_or_answers() {
        use crate::hub::{Disposition, Failure};
        let fix = |code: &str| {
            for_failure(Some(&Failure {
                code: code.into(),
                disposition: Disposition::FixAndResubmit,
            }))
            .who
        };
        for code in [
            "latex_no_root",
            "postscript_figures_unsupported",
            "brand_new_code",
        ] {
            assert_eq!(fix(code), Who::Agent, "{code}");
        }
        for code in [
            "document_too_large",
            "invalid_pdf",
            "consistency_invalid_license",
        ] {
            assert_eq!(fix(code), Who::Researcher, "{code}");
        }
        let seen_by_status = |code: &str| {
            for_failure_seen_by_status(Some(&Failure {
                code: code.into(),
                disposition: Disposition::FixAndResubmit,
            }))
            .who
        };
        assert_eq!(seen_by_status("invalid_pdf"), Who::Researcher);
        assert_eq!(seen_by_status("latex_no_root"), Who::Agent);
    }
}
