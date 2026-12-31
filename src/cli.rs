use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Parser, Subcommand};
use uuid::Uuid;

use crate::answers::{HubPointer, ReviewChoice, StalePdf};
use crate::archive::PackError;
use crate::authors_book::AuthorsBook;
use crate::commands;
use crate::commands::init::{AnswersError, AnswersSource};
use crate::exit::Exit;
use crate::hub::error::{ApiError, DuplicateMatch, MatchRelationship, NoticeStatus, coded};
use crate::hub::{CollectionId, Hub, HubError, UploadError, WorkId, WorkKey};
use crate::next::{self, Next};
use crate::output::{errln, outln};
use crate::paper::{Choice, PaperError};
use crate::ui::{PromptError, Terminal};
use crate::update::{self, UpdateError};
use crate::valency_toml::FileError;

const MAIN_HELP: &str = "\
Hub access:
  Open https://hub.valency.io/settings#access-tokens for the default Hub.
  If VALENCY_HUB_URL is set, use that Hub's Settings > Access tokens.
  Create a token with \"Submit papers\" enabled and set VALENCY_TOKEN to it.
  Check access from an empty folder with
  valency init --questions --json

Exit codes:
  0    Done.
  1    Failed. The error's code says why.
  2    A usage error: a bad flag, a DIR that isn't a folder (dir_invalid), a file that can't
       be the paper (paper_file_invalid), a folder that would send no files (archive_empty),
       a question valency can't ask without a terminal (not_a_terminal,
       valency_toml_exists, confirmation_needed, paper_choice_needed), or a PDF older than
       its LaTeX source (pdf_stale).
  75   Not finished. Follow next. Repeat unchanged only when retry is true. After a lost
       review reply, reuse its response_id to avoid a duplicate. After a terminal update,
       run the command again on the new version.
  141  The program reading the output closed the pipe early, as head does. The command
       stopped there.

With --json, a failure prints {\"error\": {...}} on stdout, with the fields below. A bad flag
prints only its reason, on stderr.
  code     Names the failure. Stable.
  message  What went wrong.
  next     What to do next.
  retry    true when running the same command again, unchanged, can succeed.
  who      \"researcher\" when only the researcher can do the next step: a token, their
           account, permissions, their files, or a yes only they can give. Otherwise \"agent\".
For results with a top-level status, look for next, retry and who beside it.
A review wait timeout has status incomplete and stop.reason wait_expired.

Using an agent? `valency skill` prints its instructions; `valency skill install` adds them for your agents.";

const UPDATED_EXIT: &str = "At a terminal, it also exits 75 after valency updated itself; run it again on the new version.";

fn with_rate_limit_exit(what: &str, exit_2: Option<&str>) -> String {
    let exit_2 = exit_2.map(|line| format!("{line}\n")).unwrap_or_default();
    format!(
        "{what}\n\n{exit_2}Exit 75: Hub is rate limiting requests. {}\n{UPDATED_EXIT}",
        next::RATE_LIMITED.step
    )
}

fn init_help() -> String {
    with_rate_limit_exit(
        "Writes valency.toml, and adds its authors to your author book. In a Git repository, it adds\n\
         valency.toml to .gitignore, because it holds author emails.\n\
         Sends the answers to Hub, which checks them before valency.toml is written.\n\
         Without --answers, it asks the questions at a terminal. When the folder could be read more\n\
         than one way (a LaTeX main file and a PDF at the top level, several main files, or several\n\
         PDFs and no .tex file), it first asks which file is the paper and writes pdf or tex. Beside\n\
         a LaTeX main file, the PDFs offered are one named after it (main.pdf for main.tex, beside it\n\
         or in a build/ or out/ folder) and every PDF at the folder's top level, less those the\n\
         LaTeX includes as figures. PDFs come first, and one is selected: prefer submitting PDFs\n\
         over LaTeX files where possible. \"Another file…\" takes a path. It confirms a saved\n\
         author list when available. Otherwise it sends Hub the start of each .tex file (the first\n\
         64 KiB of up to 16 files), or only the chosen one, to draft the author list; an offered\n\
         PDF drafts from the main file, and another PDF drafts none. When Hub refuses\n\
         those answers, it saves them in .valency-answers.json in this folder; init --answers on\n\
         that file removes it once valency.toml is written.\n\n\
         With --questions, writes nothing. It reads Hub's lists, your account and your author book,\n\
         and sends Hub the start of each .tex file to draft the author list. With --json, it prints\n\
         {\"reference\": {...}, \"draft\": {...}, \"paper\": {...}, \"review_choice\": {\"options\": [...], \"suggested\": ...}}: everything an agent asks the\n\
         researcher about. paper has ambiguous, candidates (each {\"pdf\": path} or {\"tex\": path};\n\
         PDFs first, a single offered PDF with \"recommended\": true), chosen (from\n\
         --pdf or --tex, else valency.toml) and hub_reads ({\"format\", \"main_file\"}).\n\
         Only ask when paper.needs_choice is true. ambiguous describes the folder and stays true\n\
         even after a choice. Pass --pdf or --tex to draft authors, then include pdf or tex in the answers.\n\
         Without --json, it lists the same on stderr.",
        Some(
            "Exit 2: no terminal and no --answers (not_a_terminal), or valency.toml exists with no \
             --yes\nand no terminal to ask on (valency_toml_exists). --questions needs no terminal;\n\
             it exits 2 with --answers or --yes. A DIR that isn't a folder exits 2 (dir_invalid).",
        ),
    )
}

const SUBMIT_HELP: &str = "\
Writes valency.toml's [hub] table, which links this folder to its submission and paper on Hub,
review_choice when it asks for one, and pdf or tex when it asks which file is the paper. In a Git
repository, it adds valency.toml to .gitignore, unless the file is committed already.
Sends Hub the files `valency submit --dry-run` lists, as one archive, and valency.toml's answers.
Hub makes an unpublished draft; you preview and publish it on Hub.

With --dry-run, writes nothing and sends no files: it lists the files, has Hub check the answers,
and says what submit would do. Hub reads the paper only after the upload, so a dry run can't tell
whether Hub will find a duplicate or fail to parse it.

Hub reads the paper as LaTeX when a .tex file is a LaTeX main file, picking the shortest path
when several are. With no .tex files, it reads the folder's only PDF, when that is at the top
level. To choose, pass --pdf FILE, which sends only that PDF, or --tex FILE, which sends the
folder and has Hub read that main file; or set pdf or tex in valency.toml. The flag wins for
that run. --pdf may name a PDF an ignore file lists, such as build/main.pdf, and the dry run
says so; --tex can't, since the folder is sent as it is. The archive sent decides whether
anything changed, so switching between --pdf and the folder asks to send a new version. Choosing
another main file for unchanged files changes nothing on Hub. A Hub that can't take --tex gets
the folder without the main file named when Hub would pick that file itself (the shortest path);
for another main file, it stops the run before anything is sent (main_file_unsupported). --pdf
works with any Hub.

With no pdf or tex in valency.toml, a folder needs a choice when a PDF could be the paper beside
its LaTeX main file: one named after it (main.pdf for main.tex, beside it or in a build/ or out/
folder there or at the folder's top), or any PDF at the folder's top level, ignored or not,
unless the LaTeX names it in a brace argument, as \\includegraphics{plot} does. So does a folder
with several PDFs and no .tex file. At a terminal, submit asks which file is the paper, with a
PDF selected (prefer submitting PDFs over LaTeX files where possible), or \"Another file…\" for a
path. It saves the answer as pdf or tex. With --yes, --json or no terminal, it stops before
anything is sent (paper_choice_needed), listing the candidates.

When the PDF it would send, from valency.toml or that question, is older than a .tex file in
the folder (by more than 5 seconds), stale_pdf decides: ask (the default; at a terminal, ask
whether to send it anyway, the PDF selected, send the LaTeX source, or stop to rebuild; otherwise
stop), allow (send the PDF anyway and say it is older), use_latex (send the folder instead and
say why) or stop (stop with pdf_stale). --stale-pdf sets it for one run, over
stale_pdf in valency.toml, over stale_pdf in your config.toml (~/.config/valency/config.toml;
on Windows, %APPDATA%\\valency\\config.toml). --pdf FILE confirms the PDF for that run, so it
skips this check.

With --work WORK_ID, a folder whose valency.toml has no [hub] table, such as a fresh CI checkout,
sends a new version of that paper, as if [hub] named it; once submit acts, it writes [hub] as
usual. A paper this token can't see or add a version to fails with Hub's own error, and a paper
removed from Hub stops it (work_removed): --work never sends a new paper.

--version-note TEXT gives the version notes, what changed, for this run only: it replaces
valency.toml's version_notes in what is sent and leaves valency.toml as it is, so running an old
command line again doesn't change the file. Hub keeps notes with any version, the first too. With
--dry-run, Hub checks them with the other answers, and the dry run says they come from the flag.
Empty after trimming, or over 2000 characters, exits 1 (answers_invalid) before anything is sent.
A run that sends nothing, as when nothing changed, sends no notes either.

Before it finalizes, submit asks Hub for the Valency review and a DOI that valency.toml's
review_choice names. --review-choice CHOICE (review_and_doi, review_only or neither) replaces it
for this run only and leaves valency.toml as it is; another value exits 2 before anything is sent.
Explicit neither requests no review and no DOI. If both the flag and saved choice are absent,
an interactive run asks once and saves review_choice. With --yes, --json or no terminal, the
missing choice leaves Hub's settings alone. If Hub refuses
the review at its weekly limit (review_limit_reached), a run at a terminal without --yes or --json
asks whether to finalize now without it. Any other run exits 1 with the upload open: run it
again after next_review_at, or now with --review-choice neither. With --json, review_choice's
source says where the choice came from: flag or valency_toml (a --json run never asks).

In CI or a script, run submit --yes --json --wait DURATION. The README's Automation and CI
section shows a full job.

Hub may ask whether the paper duplicates one already on Hub before it finalizes. At a terminal,
submit shows the paper Hub matched and asks. Otherwise it exits 2 (confirmation_needed, reason
integrity_response_required), with the match, finding_id, allowed_answers and answer_with in
--json. The researcher's answer goes on the next run: --answer-duplicate new-version (this is a
new version of that paper, their own; can't be undone), different-work (a separate paper; with
--duplicate-note when allowed_answers says note_required) or request-work (it is that paper:
ask Valency for it), with --duplicate-work naming match.work.id, so the answer applies only to a
question about that paper. --yes never answers it, and a terminal always gets the prompt, even
with --yes or --json. Or the researcher answers it on Hub, at the submission's link.

With --json, status is finalized, unchanged, failed or incomplete. Failed and incomplete results
carry next, retry and who beside status. unchanged has linked: true when Hub already had these
files as one of your papers and this run linked the folder to it (exit 0). With --dry-run,
status is ready, and plan gives the action submit would take, whether it may ask a question
first, and a message. paper gives how Hub will read it: format (pdf, latex or null), main_file,
chosen_by (flag, valency_toml or null), applies (false when submit would send no files),
warnings, proposed ({pdfs, recommended, tex, message} when submit would ask which file is the
paper) and stale ({pdf, newer_tex, setting, setting_from, message} when the PDF is older than its
source).

Exit 2: submit needs a yes, with no terminal and no --yes, or an answer to Hub's duplicate
question (confirmation_needed). The question is the error's message. Also when the answer
flags don't fit Hub's question (duplicate_answer_invalid), when --work names another paper
than valency.toml's [hub] table, or [hub] holds a submission for a new paper (work_mismatch),
when DIR isn't a folder (dir_invalid), when both --pdf and --tex are given, or when the chosen
file isn't a file in DIR of that kind, is a symlink, is hidden or in a symlinked folder, is
ignored for --tex, or for --tex isn't a LaTeX main file (paper_file_invalid). Also when the
folder would send no files, as when .hubignore leaves none (archive_empty); a dry run refuses
it too, and nothing is uploaded. Also when the researcher must choose the paper
(paper_choice_needed), or the PDF is older than its source and stale_pdf stops (pdf_stale).
Exit 75: stopped before it finished, at the --wait limit, on Ctrl-C, or because Hub is rate
limiting requests. Run the same command again: it asks Hub where the submission stands and
does only what is left. At a terminal, it also exits 75 after valency updated itself; run the
same command again on the new version.";

const UPGRADE_HELP: &str = "\
When a newer release exists, writes it over this copy by running that release's installer into
the folder valency's install receipt names. The installer also updates your shell profiles or
user Path when the receipt says it changed them at install, and on Windows the old copy stays
beside the new one as valency.exe.old. It installs the new version's agent skills into
~/.agents/skills and ~/.claude/skills too, unless VALENCY_NO_SKILLS=1 is set. Sends nothing to
Hub; it reads the latest release from github.com/valency-oss/valency-cli.

A copy that Homebrew, pip, uv, pipx or Nix installed fails with upgrade_unavailable and names
that package manager's update command, for example brew upgrade valency.

With --json, prints {\"current\": \"0.1.0\", \"latest\": \"0.2.0\", \"updated\": true}, where current is
the version that ran. A failure prints the usual {\"error\": {...}}.

Exit 1 when valency can't update itself (upgrade_unavailable), there is no stable release yet
(no_stable_release), it can't find the latest release (update_check_failed) or the installer
fails (update_failed). It exits 2 only for bad arguments, and never exits 75.";

fn status_help() -> String {
    with_rate_limit_exit(
        "Writes nothing. Reads valency.toml's [hub] table, or the paper --work names, and asks Hub\n\
         where it stands, with GETs only. Exits 0 whenever Hub answers, whatever the state. With\n\
         no [hub] table it checks the folder offline, names the manuscript when it can, and\n\
         suggests valency init or valency submit --dry-run. A [hub] pointer Hub doesn't have\n\
         exits 1 (hub_pointer_not_found). A DIR that isn't a folder\n\
         exits 2 (dir_invalid).\n\n\
         With --json, prints {\"status\", \"message\", \"submission_id\", \"review_url\", \"work_id\",\n\
         \"title\"}, with null for what doesn't apply. status is not_submitted, waiting_for_upload,\n\
         processing, in_review, waiting_for_approval, failed, on_hub, removed or unknown. failed\n\
         adds failure, next, retry and who. on_hub means the paper is on Hub with no new version\n\
         in progress: its latest version is finalized and waiting for approval, or published;\n\
         Hub doesn't say which here. Once submit finalizes, [hub] names the paper, so status\n\
         reports on_hub and links to the paper's management page when Hub supplies its browser origin.",
        None,
    )
}

const SKILL_HELP: &str = "Writes nothing. Sends nothing to Hub.";

const VERSIONS_HELP: &str = r#"Lists visible versions newest first. Drafts have no version number.
Use valency reviews show --version <ID> to read one round of reviews.

With --json, prints one object with "work_id" and "versions". Each entry includes
"work_version_id", "version_number", "lifecycle", "created_at", "published_at",
"version_notes", "review_status", "review_ids" and "responses_pending"."#;

const REVIEWS_HELP: &str = "\
Reads Valency's review of a paper on Hub, and the researcher's responses to it: status says
where the review stands, show prints it. respond, edit, delete and done send the researcher's
responses and the statement that they are done.

The target is valency.toml's [hub] table in this folder or DIR: its open upload, or else its
paper. --work WORK_KEY reads a paper by its UUID or Hub identifier (W_7h3pd2qa, or W_7h3pd2qa_v2
for version 2), --version WORK_VERSION_ID one exact version, and --submission SUBMISSION_ID an
upload, followed into its version once finalized. For the same target, use --version with
target.work_version_id or --submission with target.submission_id while still an upload.

When reviews status reports ready, next gives the reviews show command for that target.
responses_pending means publishing awaits acknowledgment with valency reviews done, even
when every finding has a reply.";

const REVIEWS_EXIT_75: &str = "\
Exit 75: stopped before the answer was settled, at the --wait limit, on Ctrl-C, or because Hub
is rate limiting requests or unavailable. Follow next and who. Run the same command again
only if retry is true. For awaiting_upload, finish the upload first. Once --json's
target.work_version_id names a version, use it as --version to keep reading that one, and add
--request with request.id when it names one; until then, keep the same target flags, or
--submission for an upload.";

fn reviews_status_help() -> String {
    format!(
        "Writes nothing. Reads the target's reviews from Hub, with GETs only: where its Valency review \
         request stands, and each visible review's id. Without --wait it reads once and exits 0 \
         whatever the state. With --wait DURATION it keeps checking, every 5 seconds for the first 5 \
         minutes and every 30 seconds after, and exits 0 once the review is ready, or 1 when it \
         won't be: not_requested, failed, cancelled, unavailable or unknown. --wait 0 checks once. \
         The review usually takes a few minutes; 20m is a good wait. --request REQUEST_ID tracks \
         that request, using review_choice.review_request_id from submit or request.id from status when available.\n\n\
         With --json, prints one object: status (not_requested, awaiting_upload, awaiting_parse, \
         awaiting_request, requested, sent, running, delivering, ready, failed, cancelled, \
         unavailable, unknown, or incomplete when it stopped short), message, target, title, \
         review_url, author_team, pre_request, request, review_ids, responses_done, \
         responses_pending, valency_review, items (null here), counts, filters, stop, next, \
         retry and who. \
         When ready, next gives the exact show command. responses_pending means acknowledgment is outstanding.\n\
         stop is {{\"reason\", \"last_status\", \"retry_after_seconds\"}} when status is \
         incomplete; reason is wait_expired, interrupted, rate_limited or hub_unavailable.\n\n\
         Exit 2: no target to read (review_target_missing), or DIR isn't a folder (dir_invalid).\n\
         {REVIEWS_EXIT_75}"
    )
}

fn reviews_request_help() -> String {
    format!(
        "Ensures a Valency review is requested for the target: creates a new request when none \
         has been made or after a failed or cancelled review, and returns the existing active or \
         delivered review (or waiting-for-parse status) without duplicating it.\n\n\
         Without a target flag, resolves valency.toml's [hub] table; --work resolves the latest \
         draft; --version or --submission targets that exact draft or open upload directly. \
         On an open upload, any saved DOI choice is preserved.\n\n\
         With --wait DURATION, keeps checking after requesting until the review is ready, using \
         the same status output and exit codes as valency reviews status --wait.\n\n\
         Without --wait and with --json, prints one object: status (requested, existing, \
         awaiting_parse or unknown), message, target, request, review_url, next, retry and who.\n\n\
         Exit 1: Hub refused the request (for example review_not_author, review_request_closed, \
         review_limit_reached, review_retry_limit_reached, or review_target_moved).\n\
         Exit 2: no target to resolve (review_target_missing), or DIR isn't a folder (dir_invalid).\n\
         {REVIEWS_EXIT_75}"
    )
}

const REVIEWS_WRITE_HELP: &str = "\
At a terminal, without --json, it asks for what the flags leave out (unless response flags are
given, or the confirmation is answered ahead by flag, in which case every input is a flag) and
shows what it will send before sending it. Otherwise nothing is asked: give every input as a flag and an exact target,
--version or --submission, so a rerun can't reach another draft (review_exact_target_required).
A missing flag exits 2 and names it (review_input_required); a value Hub won't take exits 2
(review_input_invalid).";

const REVIEWS_BODY_HELP: &str = "\
A reply is Markdown with TeX, 1 to 10,000 characters: give it with --body TEXT, or --body-file
FILE (- for stdin), which keeps the text's line breaks and drops one final line break. A reply
that starts with - goes as --body=-TEXT or in a file. Relative files resolve from the folder you
run valency in, before DIR.";

const REVIEWS_WRITE_EXIT: &str = "\
Exit 75: stopped on Ctrl-C or at a no, before anything was sent (interrupted), or Hub's answer to
a write was lost, also on Ctrl-C while it was out (review_write_uncertain). For a post with
--response-id, or a --batch file, run the same command again, unchanged: the same response id
replays it instead of posting it twice. For a post whose id was made up, the error's
response_id is the one to reuse: run it again with --response-id set to it, the same target,
--review, --finding, --status and reply (retry is false, since the command must change). For an
edit, a delete or the done mark, read the target back with valency reviews show --json before
running it again. Also when Hub is rate limiting requests.
Exit 1: Hub refused the write; the error's code says why, such as review_response_changed for a
stale --if-revision, or review_target_moved for an upload that has become a version.";

fn reviews_respond_help() -> String {
    format!(
        "Sends Hub the researcher's responses to review findings. Each response states a stance \
         (addressed, will_address, clarified or disputed) and a reply. Replies are the \
         researcher's words: they may show with the review once the version is published, except \
         replies to requested changes, which stay with the author team.\n\n\
         At a terminal with no response flags, it walks the findings that need a response (or \
         those the filters pick), and for each asks the stance and the reply, ending the reply \
         with .send on a line of its own (or .cancel; ..send and ..cancel type those lines), \
         shows it, and posts it once you agree. At the end, when every finding that asks for a \
         response has one, it offers to mark the responses done.\n\n\
         One response: --review REVIEW_ID --finding FINDING_ID --status STANCE and --body or \
         --body-file. --response-id UUID names it; without it, a new one is made and printed. \
         Sending the same id again replays the post: Hub answers with the response it has, and \
         --json's status is replayed instead of posted. Any finding can be answered; Hub's web \
         page shows replies on weaknesses, questions and requested changes only.\n\n\
         Many: --batch FILE|- with an exact target reads a file such as {{\"version\": 1, \
         \"responses\": [{{\"response_id\": \"<UUID>\", \"review_id\": \"<REVIEW_ID>\", \
         \"finding_id\": \"weakness-1\", \"status\": \"will_address\", \"body\": \"<reply>\"}}]}}, \
         1 to 100 entries with distinct response ids. Every entry is checked before the first is \
         sent, then they are posted in order, stopping at the first that fails. --json prints \
         {{\"status\": complete|failed|incomplete, \"target\", \"results\": [{{\"index\", \
         \"review_id\", \"finding_id\", \"response_id\", \"status\": posted|replayed|failed|\
         uncertain|not_attempted, \"response\", \"error\"}}], \"retry_after_seconds\", \"next\", \
         \"retry\", \"who\"}}; next, retry and who follow the item it stopped at, and a rate \
         limit stops it incomplete (exit 75). Running it again with the same file is safe.\n\n\
         One response, with --json, prints {{\"status\", \"target\", \"review_id\", \
         \"response_id\", \"response\", \"responses_done\", \"next\", \"retry\", \"who\"}}. \
         The filters other than --review and --finding pick findings for the walk only; with one \
         response they exit 2.\n\n\
         {REVIEWS_WRITE_HELP}\n\n{REVIEWS_BODY_HELP}\n\n{REVIEWS_WRITE_EXIT}"
    )
}

fn reviews_edit_help() -> String {
    format!(
        "Sends Hub a change to one of the researcher's responses: its stance, its reply, or both, \
         if the response is still at --if-revision (its revision in --json). At a terminal it \
         picks the response, shows it, and asks what to keep. Without one, it needs --version or \
         --submission, --review, --response, --if-revision and --status or a body. With --json it \
         prints the response as it now stands, with its new revision, status edited. A revision \
         may start with -.\n\n\
         {REVIEWS_WRITE_HELP}\n\n{REVIEWS_BODY_HELP}\n\n{REVIEWS_WRITE_EXIT}"
    )
}

fn reviews_delete_help() -> String {
    format!(
        "Sends Hub the deletion of one of the researcher's responses, if it is still at \
         --if-revision. Deleting can't be undone. At a terminal it picks the response, shows it \
         and asks first. Without one, or with --json, it needs --version or --submission, \
         --review, --response, --if-revision and --yes (confirmation_needed without it).\n\n\
         {REVIEWS_WRITE_HELP}\n\n{REVIEWS_WRITE_EXIT}"
    )
}

fn reviews_done_help() -> String {
    format!(
        "Sends Hub the researcher's statement that they read these reviews and finished \
         responding, which publishing waits for; --undo clears it. Hub accepts the acknowledgment \
         even when findings remain unanswered, so only the researcher can say so. At a terminal it \
         reads every review, lists them with how many findings still have no \
         response, and asks. Otherwise, and with --yes, it needs an exact target and a \
         --seen-review for each review the researcher read (every id in --json's review_ids): a \
         review that arrived since is refused (review_responses_stale), so a newer review is \
         never marked read unseen. --undo --yes clears the mark. Under --json nothing is asked, \
         so --yes is needed there too.\n\n\
         {REVIEWS_WRITE_HELP}\n\n{REVIEWS_WRITE_EXIT}"
    )
}

fn reviews_show_help() -> String {
    format!(
        "Writes nothing. Reads the target's reviews from Hub, with GETs only, and prints them: each \
         review's summary and opinion, then its findings grouped as strengths, weaknesses, \
         questions, requested changes and comments, critical first. Each line gives the finding's \
         id, severity, where its responses stand (NEEDS RESPONSE, or the latest response's stance) \
         and title. --full, or --finding ID, adds each finding's text, evidence, suggested edits and \
         responses, with their ids and revisions.\n\n\
         The filters pick findings: values of one flag are alternatives, and different flags must \
         all match. Repeat a flag for each value; --kind, --severity and --response-state also \
         take values joined with commas, while --review and --finding take one id each time. --severity none is a finding with \
         no severity; --min-severity major is major or critical. --needs-response is a weakness, \
         question or requested change with no response yet, on a review that takes responses. \
         --review and --finding must name ids the target shows (exit 2, review_selection_invalid). \
         Filters never change the status or the done mark.\n\n\
         --wait works as for reviews status, then reads the reviews in full. With --json, prints \
         the same object as reviews status, with items: each review, with only the findings the \
         filters keep, every one whole with its response_state (needs_response, unanswered, \
         addressed, will_address, clarified, disputed or unknown) and responses (each with id and \
         revision), plus counts (reviews_total, reviews_shown, findings_total, findings_shown, \
         needs_response across all reviews, needs_response_shown in the filtered view) and the \
         filters given. responses_pending means acknowledgment is outstanding, even with zero unanswered findings.\n\n\
         Exit 2: no target (review_target_missing), an id the target doesn't show \
         (review_selection_invalid), or DIR isn't a folder (dir_invalid).\n\
         {REVIEWS_EXIT_75}"
    )
}

const UPLOAD_APPROVAL: &str =
    "Uploading reviews needs approval from Valency. To ask for access, email support@valency.io.";

fn reviews_upload_help() -> String {
    format!(
        "{UPLOAD_APPROVAL}\n\n\
         Sends Hub OCRS 0.9.3 reviews of papers in one of your collections, where you are its \
         owner, a manager or an editor. Only the people named on the collection can read them. \
         Each file is one review of at most 1,000,000 bytes, and names its paper by arXiv id, DOI \
         or Valency id. A folder sends its own .json files in name order, without its subfolders \
         or hidden files.\n\n\
         Hub answers for each file, and a refused file doesn't stop the others. Hub stores a file \
         once in a collection, so the same command is safe to run again: after a stop it \
         continues, as a new upload with its own id.\n\n\
         With --json, prints one object: status (uploaded, some_refused or incomplete), message, \
         upload_id, collection, remove_command, counts (stored, already_uploaded, refused, \
         not_confirmed), files, stop, next, retry and who. Each of files has file, outcome (as in \
         counts), review {{\"id\", \"paper_title\", \"url\"}} and error {{\"code\", \"message\", \
         \"path\"}}, whose path is the place in the file.\n\n\
         Exit 1: a file was refused, also one that can't be opened, or Hub refused the upload \
         (review_upload_not_granted, \
         collection_edit_required, collection_not_found).\n\
         Exit 2: a PATH that doesn't exist, or a folder that can't be read or has no .json files \
         (review_input_invalid).\n\
         Exit 75: stopped partway, on Ctrl-C, or because Hub was rate limiting requests or \
         couldn't be reached. Follow next; the same command continues it. When Hub can't be \
         reached to start the upload, it exits 1 with retry true.\n{UPDATED_EXIT}"
    )
}

fn reviews_uploads_help() -> String {
    with_rate_limit_exit(
        "Writes nothing. Lists the newest 200 uploads that hold a review, newest first: each one's \
         id, when it was made, how many reviews it holds and whether you made it. The \
         collection's owner, managers and editors can list them.\n\n\
         With --json, prints one object: status (listed), message, collection, uploads (each with \
         upload_id, created_at, reviews and uploaded_by_you), next, retry and who.\n\n\
         Exit 1: Hub refused it (collection_edit_required, collection_not_found).",
        None,
    )
}

fn reviews_remove_upload_help() -> String {
    with_rate_limit_exit(
        "Removes an upload and every review it stored, for good. It says how many reviews of \
         which collection that is, and asks first. A paper's other reviews, and those of other \
         uploads, stay. Whoever made the upload can remove it, and so can the collection's owner \
         and managers. Without a terminal, or with --json, it needs --yes (confirmation_needed \
         without it, whose message is the question).\n\n\
         With --json, prints one object: status (removed), message, upload_id, collection, \
         reviews (how many went), next, retry and who.\n\n\
         Exit 1: there's no such upload, or you can't remove it (review_upload_not_found).",
        Some(
            "Exit 75: stopped at a no or on Ctrl-C before anything was removed (interrupted), or \
             Hub's answer was lost (review_upload_removal_unconfirmed). Running the same command \
             again is safe: review_upload_not_found then means it was removed.",
        ),
    )
}

const SKILL_INSTALL_HELP: &str = "\
Installs two skills: valency, to submit a paper and answer its review, and valency-review-loop, to
repeat that until nothing major is left. The curl and PowerShell installers, and valency upgrade,
already do this for your home folder. Writes .agents/skills/valency,
.agents/skills/valency-review-loop, .claude/skills/valency and .claude/skills/valency-review-loop
in this folder, or in your home folder with --global, replacing any that are there. Sends nothing
to Hub.";

fn init_long_help() -> String {
    format!(
        "{}\n\n{}\nExample:\n{}",
        init_help(),
        crate::answers::FORMAT,
        crate::answers::EXAMPLE
    )
}

#[derive(Debug, Parser)]
#[command(name = "valency", version, about = "Submit papers to Valency Hub", after_help = MAIN_HELP)]
pub struct Cli {
    /// Print one JSON object on stdout; messages still go to stderr
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Answer the submission questions and write valency.toml
    #[command(after_help = init_help(), after_long_help = init_long_help())]
    Init {
        /// Read the answers as JSON from FILE, or from stdin with -, instead of asking.
        /// `valency init --help` shows the format
        #[arg(long, value_name = "FILE|-")]
        answers: Option<PathBuf>,

        /// Replace an existing valency.toml; its [hub] table is kept
        #[arg(long)]
        yes: bool,

        /// Print what the questions need, from Hub and your author book, and write nothing:
        /// the licenses, fields, topics, credit roles, AI templates, review/DOI choices, and the
        /// author draft
        #[arg(long, conflicts_with_all = ["answers", "yes"])]
        questions: bool,

        /// With --questions: draft the authors as if this PDF, by its path in DIR, is the paper
        #[arg(
            long,
            value_name = "FILE",
            requires = "questions",
            conflicts_with = "tex"
        )]
        pdf: Option<String>,

        /// With --questions: draft the authors from this LaTeX main file, by its path in DIR
        #[arg(long, value_name = "FILE", requires = "questions")]
        tex: Option<String>,

        /// The paper's folder; defaults to this one. Runs as if started in DIR, except that
        /// --answers FILE still resolves from the folder you run valency in
        #[arg(value_name = "DIR")]
        dir: Option<PathBuf>,
    },

    /// Submit this folder to Hub, or finish a submission an earlier run started
    #[command(after_help = SUBMIT_HELP)]
    Submit {
        /// List the files, check the answers with Hub and say what submit would do, writing
        /// and uploading nothing. Omit --yes and --wait with --dry-run
        #[arg(long, conflicts_with_all = ["wait", "yes"])]
        dry_run: bool,

        /// Stop after this long, for example 90s or 10m, and exit 75; run it again to continue
        #[arg(long, value_name = "DURATION", value_parser = crate::duration::parse)]
        wait: Option<Duration>,

        /// Answer yes to submit's question, which it asks before it sends a new version, finishes a
        /// submission waiting in review on Hub (replacing edits made there), or sends a paper
        /// removed from Hub again as a new paper
        #[arg(long)]
        yes: bool,

        /// Send this folder as a new version of the paper with this work id, when valency.toml
        /// has no [hub] table, as in a fresh CI checkout
        #[arg(long, value_name = "WORK_ID")]
        work: Option<Uuid>,

        /// Answer Hub's possible-duplicate question, if it asks one: new-version (this paper is a
        /// new version of your matched paper; can't be undone), different-work (a separate
        /// paper; may need --duplicate-note) or request-work (it is the matched paper; ask
        /// Valency for it). --yes never answers it
        #[arg(
            long,
            value_name = "ANSWER",
            requires = "duplicate_work",
            conflicts_with = "dry_run"
        )]
        answer_duplicate: Option<DuplicateFlag>,

        /// The work id of the paper Hub matched (its error's match.work.id): the answer is
        /// sent only for a question about this paper
        #[arg(long, value_name = "WORK_ID", requires = "answer_duplicate")]
        duplicate_work: Option<Uuid>,

        /// With different-work, how it differs; with request-work, a note to Valency staff
        #[arg(long, value_name = "TEXT", requires = "answer_duplicate")]
        duplicate_note: Option<String>,

        /// With request-work, which entry of the matched paper's byline you are (its position)
        #[arg(long, value_name = "N", requires = "answer_duplicate")]
        duplicate_author: Option<i64>,

        /// The paper is this PDF, by its path in DIR: send only it, even when a .gitignore or
        /// .hubignore lists it, as with build/main.pdf. Overrides pdf and tex in valency.toml
        #[arg(long, value_name = "FILE", conflicts_with = "tex")]
        pdf: Option<String>,

        /// The paper is LaTeX, with this main file, by its path in DIR: send the folder, and have
        /// Hub read this file. Overrides pdf and tex in valency.toml
        #[arg(long, value_name = "FILE")]
        tex: Option<String>,

        /// What changed in this version, at most 2000 characters, shown with it on Hub. Replaces
        /// valency.toml's version_notes for this run, and doesn't write valency.toml
        #[arg(long, value_name = "TEXT", allow_hyphen_values = true)]
        version_note: Option<String>,

        /// Ask Hub for a Valency review and a DOI (review_and_doi), a review only (review_only)
        /// or neither, before it finalizes. Replaces valency.toml's review_choice for this run,
        /// and doesn't write valency.toml
        #[arg(long, value_name = "CHOICE", value_enum)]
        review_choice: Option<ReviewChoice>,

        /// When the PDF to send is older than a .tex file in the folder: ask (at a terminal;
        /// otherwise stop), allow (send it anyway), use_latex (send the folder instead), or stop.
        /// Replaces stale_pdf in valency.toml and in your config.toml for this run
        #[arg(long, value_name = "WHAT", value_enum)]
        stale_pdf: Option<StalePdf>,

        /// The paper's folder; defaults to this one. Runs as if started in DIR
        #[arg(value_name = "DIR")]
        dir: Option<PathBuf>,
    },

    /// Say where this folder's paper stands on Hub, without changing anything
    #[command(after_help = status_help())]
    Status {
        /// Read the paper with this work id, and ignore valency.toml's [hub] table
        #[arg(long, value_name = "WORK_ID")]
        work: Option<Uuid>,

        /// The paper's folder; defaults to this one. Runs as if started in DIR
        #[arg(value_name = "DIR")]
        dir: Option<PathBuf>,
    },

    /// List the visible versions of a paper and their review status
    #[command(after_help = VERSIONS_HELP)]
    Versions {
        /// The paper's UUID or Hub identifier. Defaults to [hub].work in valency.toml
        #[arg(long, value_name = "WORK_KEY", value_parser = work_key)]
        work: Option<WorkKey>,

        /// The paper's folder. Defaults to the current folder
        #[arg(value_name = "DIR")]
        dir: Option<PathBuf>,
    },

    /// Print the agent skills' instructions, or install the skills
    #[command(after_help = SKILL_HELP)]
    Skill {
        #[command(subcommand)]
        command: Option<SkillCommand>,
    },

    /// Prepare, import, or inspect the author list in valency.toml
    Authors {
        #[command(subcommand)]
        command: AuthorsCommand,
    },

    /// Update valency to the latest release, with the installer that installed it
    #[command(after_help = UPGRADE_HELP)]
    Upgrade,

    /// Wait for Valency's review, read it, and respond to its findings
    #[command(after_help = REVIEWS_HELP)]
    Reviews {
        #[command(subcommand)]
        command: ReviewsCommand,
    },
}

fn work_key(raw: &str) -> Result<WorkKey, String> {
    WorkKey::parse(raw)
}

fn collection_id(raw: &str) -> Result<CollectionId, String> {
    CollectionId::parse(raw)
}

#[derive(Debug, Clone, clap::Args)]
pub struct TargetArgs {
    /// The paper with this UUID or Hub identifier, such as W_7h3pd2qa (its newest draft you can
    /// see) or W_7h3pd2qa_v2 (version 2)
    #[arg(long, value_name = "WORK_KEY", value_parser = work_key, conflicts_with_all = ["version", "submission"])]
    pub work: Option<WorkKey>,

    /// This exact version, as --json's target.work_version_id names it
    #[arg(long, value_name = "WORK_VERSION_ID", conflicts_with = "submission")]
    pub version: Option<Uuid>,

    /// This upload, followed into the version it became once finalized
    #[arg(long, value_name = "SUBMISSION_ID")]
    pub submission: Option<Uuid>,
}

impl From<TargetArgs> for commands::reviews::TargetFlags {
    fn from(args: TargetArgs) -> Self {
        commands::reviews::TargetFlags {
            work: args.work,
            version: args.version,
            submission: args.submission,
        }
    }
}

#[derive(Debug, Clone, clap::Args)]
pub struct FilterArgs {
    /// Only this review's findings (repeatable)
    #[arg(long = "review", value_name = "REVIEW_ID")]
    pub review: Vec<Uuid>,

    /// Only this finding, shown in full (repeatable)
    #[arg(long = "finding", value_name = "FINDING_ID")]
    pub finding: Vec<String>,

    /// Only findings of this kind (repeatable)
    #[arg(long, value_name = "KIND", value_enum, value_delimiter = ',')]
    pub kind: Vec<commands::reviews::KindFlag>,

    /// Only findings of this severity, or none for those without one (repeatable)
    #[arg(
        long,
        value_name = "LEVEL",
        value_enum,
        value_delimiter = ',',
        conflicts_with = "min_severity"
    )]
    pub severity: Vec<commands::reviews::SeverityFlag>,

    /// Only findings at this severity or above; leaves out those without one
    #[arg(long, value_name = "LEVEL", value_enum)]
    pub min_severity: Option<commands::reviews::Level>,

    /// Only findings whose responses stand like this (repeatable)
    #[arg(
        long,
        value_name = "STATE",
        value_enum,
        value_delimiter = ',',
        conflicts_with = "needs_response"
    )]
    pub response_state: Vec<commands::reviews::StateFlag>,

    /// Only findings that still need a response: --response-state needs_response
    #[arg(long)]
    pub needs_response: bool,
}

impl From<FilterArgs> for commands::reviews::FilterFlags {
    fn from(args: FilterArgs) -> Self {
        commands::reviews::FilterFlags {
            reviews: args.review,
            findings: args.finding,
            kinds: args.kind,
            severities: args.severity,
            min_severity: args.min_severity,
            states: args.response_state,
            needs_response: args.needs_response,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum ReviewsCommand {
    /// Say where the target's Valency review stands, or wait until it is ready
    #[command(after_help = reviews_status_help())]
    Status {
        #[command(flatten)]
        target: TargetArgs,

        /// Track this review request, using review_choice.review_request_id from submit or request.id from status when available
        #[arg(long, value_name = "REQUEST_ID")]
        request: Option<Uuid>,

        /// Keep checking until the review is ready, for up to this long, such as 20m; exit 75 if it
        /// isn't ready by then
        #[arg(long, value_name = "DURATION", value_parser = crate::duration::parse)]
        wait: Option<Duration>,

        /// The paper's folder; defaults to this one. Runs as if started in DIR
        #[arg(value_name = "DIR")]
        dir: Option<PathBuf>,
    },

    /// Request a Valency review for the target, or retry after a failed or cancelled review
    #[command(after_help = reviews_request_help())]
    Request {
        #[command(flatten)]
        target: TargetArgs,

        /// Keep checking until the review is ready, for up to this long, such as 20m; exit 75 if it
        /// isn't ready by then
        #[arg(long, value_name = "DURATION", value_parser = crate::duration::parse)]
        wait: Option<Duration>,

        /// The paper's folder; defaults to this one. Runs as if started in DIR
        #[arg(value_name = "DIR")]
        dir: Option<PathBuf>,
    },

    /// Print the target's reviews and findings, filtered
    #[command(after_help = reviews_show_help())]
    Show {
        #[command(flatten)]
        target: TargetArgs,

        /// Track this review request, using review_choice.review_request_id from submit or request.id from status when available
        #[arg(long, value_name = "REQUEST_ID")]
        request: Option<Uuid>,

        /// Wait until the review is ready, for up to this long, such as 20m, then print it
        #[arg(long, value_name = "DURATION", value_parser = crate::duration::parse)]
        wait: Option<Duration>,

        #[command(flatten)]
        filters: FilterArgs,

        /// Print every finding in full: its text, evidence, suggested edits and responses
        #[arg(long)]
        full: bool,

        /// The paper's folder; defaults to this one. Runs as if started in DIR
        #[arg(value_name = "DIR")]
        dir: Option<PathBuf>,
    },

    /// Respond to review findings: one at a time at a terminal, or from flags or a batch file
    #[command(after_help = reviews_respond_help())]
    Respond {
        #[command(flatten)]
        target: TargetArgs,

        #[command(flatten)]
        filters: FilterArgs,

        /// The new response's id, a UUID; sending it again replays the post. Made up when left off
        #[arg(long, value_name = "UUID", conflicts_with = "batch")]
        response_id: Option<Uuid>,

        /// The response's stance
        #[arg(long, value_name = "STANCE", value_enum, conflicts_with = "batch")]
        status: Option<crate::hub::ResponseStance>,

        /// The reply, Markdown with TeX. A reply starting with - goes as --body=-TEXT, or in a
        /// file with --body-file
        #[arg(long, value_name = "TEXT", conflicts_with_all = ["body_file", "batch"])]
        body: Option<String>,

        /// Read the reply from FILE, or from stdin with -
        #[arg(long, value_name = "FILE|-", conflicts_with = "batch")]
        body_file: Option<PathBuf>,

        /// Post every response in this JSON file, or stdin with -, in order
        #[arg(
            long,
            value_name = "FILE|-",
            conflicts_with_all = ["work", "review", "finding", "kind", "severity", "min_severity", "response_state", "needs_response"]
        )]
        batch: Option<PathBuf>,

        /// The paper's folder; defaults to this one. Runs as if started in DIR, except that
        /// --body-file and --batch still resolve from the folder you run valency in
        #[arg(value_name = "DIR")]
        dir: Option<PathBuf>,
    },

    /// Change the stance or reply of one of the researcher's responses
    #[command(after_help = reviews_edit_help())]
    Edit {
        #[command(flatten)]
        target: TargetArgs,

        /// The review the response is on
        #[arg(long, value_name = "REVIEW_ID")]
        review: Option<Uuid>,

        /// The response to change
        #[arg(long, value_name = "RESPONSE_ID")]
        response: Option<Uuid>,

        /// The response's revision as last read; Hub refuses the change if it has moved on
        #[arg(long, value_name = "REVISION", allow_hyphen_values = true)]
        if_revision: Option<String>,

        /// The new stance
        #[arg(long, value_name = "STANCE", value_enum)]
        status: Option<crate::hub::ResponseStance>,

        /// The new reply, Markdown with TeX. A reply starting with - goes as --body=-TEXT, or in
        /// a file with --body-file
        #[arg(long, value_name = "TEXT", conflicts_with = "body_file")]
        body: Option<String>,

        /// Read the new reply from FILE, or from stdin with -
        #[arg(long, value_name = "FILE|-")]
        body_file: Option<PathBuf>,

        /// The paper's folder; defaults to this one. Runs as if started in DIR, except that
        /// --body-file still resolves from the folder you run valency in
        #[arg(value_name = "DIR")]
        dir: Option<PathBuf>,
    },

    /// Delete one of the researcher's responses
    #[command(after_help = reviews_delete_help())]
    Delete {
        #[command(flatten)]
        target: TargetArgs,

        /// The review the response is on
        #[arg(long, value_name = "REVIEW_ID")]
        review: Option<Uuid>,

        /// The response to delete
        #[arg(long, value_name = "RESPONSE_ID")]
        response: Option<Uuid>,

        /// The response's revision as last read; Hub refuses the delete if it has moved on
        #[arg(long, value_name = "REVISION", allow_hyphen_values = true)]
        if_revision: Option<String>,

        /// Answer yes to "Delete this response?", once the researcher has
        #[arg(long)]
        yes: bool,

        /// The paper's folder; defaults to this one. Runs as if started in DIR
        #[arg(value_name = "DIR")]
        dir: Option<PathBuf>,
    },

    /// Mark the responses done once the researcher has read every review, or clear the mark
    #[command(after_help = reviews_done_help())]
    Done {
        #[command(flatten)]
        target: TargetArgs,

        /// A review the researcher read (repeat for each id in review_ids)
        #[arg(long, value_name = "REVIEW_ID", conflicts_with = "undo")]
        seen_review: Vec<Uuid>,

        /// Clear the done mark instead
        #[arg(long)]
        undo: bool,

        /// Answer yes to the question, once the researcher has; needs --seen-review or --undo
        #[arg(long)]
        yes: bool,

        /// The paper's folder; defaults to this one. Runs as if started in DIR
        #[arg(value_name = "DIR")]
        dir: Option<PathBuf>,
    },

    /// Upload OCRS reviews to one of your collections, from files or a folder of .json files.
    /// Needs approval from Valency
    #[command(after_help = reviews_upload_help())]
    Upload {
        /// A review file, or a folder of .json files
        #[arg(value_name = "PATH", required = true)]
        paths: Vec<PathBuf>,

        /// The collection's id, or the address of its page on Hub
        #[arg(long, value_name = "ID_OR_URL", value_parser = collection_id)]
        collection: CollectionId,
    },

    /// List the uploads of reviews in one of your collections
    #[command(after_help = reviews_uploads_help())]
    Uploads {
        /// The collection's id, or the address of its page on Hub
        #[arg(long, value_name = "ID_OR_URL", value_parser = collection_id)]
        collection: CollectionId,
    },

    /// Remove an upload and every review it stored
    #[command(after_help = reviews_remove_upload_help())]
    RemoveUpload {
        /// The upload's id, as reviews upload and reviews uploads print it
        #[arg(value_name = "UPLOAD_ID")]
        upload: Uuid,

        /// Answer yes to the question, once the person whose reviews they are has
        #[arg(long)]
        yes: bool,
    },
}

impl ReviewsCommand {
    fn dir(&self) -> Option<&Path> {
        match self {
            Self::Status { dir, .. }
            | Self::Request { dir, .. }
            | Self::Show { dir, .. }
            | Self::Respond { dir, .. }
            | Self::Edit { dir, .. }
            | Self::Delete { dir, .. }
            | Self::Done { dir, .. } => dir.as_deref(),
            Self::Upload { .. } | Self::Uploads { .. } | Self::RemoveUpload { .. } => None,
        }
    }

    fn yes(&self) -> bool {
        matches!(
            self,
            Self::Delete { yes: true, .. }
                | Self::Done { yes: true, .. }
                | Self::RemoveUpload { yes: true, .. }
        )
    }

    fn launch_dir_path(&mut self) -> Option<&mut PathBuf> {
        match self {
            Self::Respond {
                batch: Some(file), ..
            }
            | Self::Respond {
                body_file: Some(file),
                ..
            }
            | Self::Edit {
                body_file: Some(file),
                ..
            } => Some(file),
            _ => None,
        }
    }
}

impl Command {
    fn dir(&self) -> Option<&Path> {
        match self {
            Command::Init { dir, .. }
            | Command::Submit { dir, .. }
            | Command::Status { dir, .. }
            | Command::Versions { dir, .. } => dir.as_deref(),
            Command::Authors { command } => command.dir(),
            Command::Reviews { command } => command.dir(),
            Command::Skill { .. } | Command::Upgrade => None,
        }
    }

    pub fn yes(&self) -> bool {
        matches!(
            self,
            Command::Init { yes: true, .. } | Command::Submit { yes: true, .. }
        ) || matches!(self, Command::Authors {command} if command.yes())
            || matches!(self, Command::Reviews {command} if command.yes())
    }
}

#[derive(Debug, Subcommand)]
pub enum AuthorsCommand {
    /// Extract authors from LaTeX via Hub and save the byline to valency.toml
    Draft {
        /// Replace an existing byline without asking
        #[arg(long)]
        yes: bool,
        #[arg(value_name = "DIR")]
        dir: Option<PathBuf>,
    },
    /// Import a JSON author array or {"authors": [...]} into valency.toml
    Import {
        /// JSON file, or - for stdin; uses init's author format
        #[arg(value_name = "FILE|-")]
        file: PathBuf,
        /// Replace an existing byline without asking
        #[arg(long)]
        yes: bool,
        #[arg(value_name = "DIR")]
        dir: Option<PathBuf>,
    },
    /// Show the saved byline; no token or network required
    Show {
        #[arg(value_name = "DIR")]
        dir: Option<PathBuf>,
    },
}
impl AuthorsCommand {
    fn dir(&self) -> Option<&Path> {
        match self {
            Self::Draft { dir, .. } | Self::Import { dir, .. } | Self::Show { dir } => {
                dir.as_deref()
            }
        }
    }
    pub fn yes(&self) -> bool {
        matches!(
            self,
            Self::Draft { yes: true, .. } | Self::Import { yes: true, .. }
        )
    }
}

#[derive(Debug, Subcommand)]
pub enum SkillCommand {
    /// Install the agent skills for the agents in this folder, or for all your projects
    #[command(after_help = SKILL_INSTALL_HELP)]
    Install {
        /// Install into .agents/skills and .claude/skills in this folder (the default)
        #[arg(long, conflicts_with = "global")]
        project: bool,

        /// Install into ~/.agents/skills and ~/.claude/skills
        #[arg(long)]
        global: bool,

        /// Run by the release installer: --global, but leaves a skill that valency didn't install
        #[arg(long, hide = true, conflicts_with_all = ["project", "global"])]
        from_installer: bool,
    },
}

/// What a `finalize_refused` for `integrity_response_required` means, in place of Hub's
/// "Answer it on Hub, then finalize again", which reads as "run the command again". It names the
/// paper when Hub does.
fn integrity_question(err: &ApiError) -> String {
    let paper = matched_paper(err);
    if err.notice_status == Some(NoticeStatus::WorkRequested) {
        // Hub's own words say whose request holds it and whether changing the answer helps.
        return format!(
            "Hub thinks this paper may duplicate {paper}. {}",
            coded(&err.message, "finalize_refused")
        );
    }
    format!(
        "Hub thinks this paper may duplicate {paper}, and asks you about it before it finalizes \
         (finalize_refused)."
    )
}

/// Hub's body for its question, with where to answer it and the flags' form.
fn question_json(err: &ApiError, review_url: &str) -> serde_json::Map<String, serde_json::Value> {
    let mut error = err.body.as_object().cloned().unwrap_or_default();
    error.insert("review_url".into(), review_url.into());
    if let Some(question) = &err.question {
        let answers: Vec<_> = question.allowed.iter().map(|(a, _)| a.flag()).collect();
        let work = matched_work(err).map_or("<WORK_ID>".to_owned(), |w| w.to_string());
        error.insert(
            "answer_with".into(),
            format!(
                "--answer-duplicate <{}> --duplicate-work {work}",
                answers.join("|")
            )
            .into(),
        );
    }
    error
}

/// The answers, the work id and the links, under a question's first line.
fn write_question(f: &mut fmt::Formatter<'_>, err: &ApiError, review_url: &str) -> fmt::Result {
    if let Some(question) = &err.question {
        write!(
            f,
            "\n  answers: {}",
            commands::submit::allowed_flags(question)
        )?;
    }
    if let Some(work) = matched_work(err) {
        write!(f, "\n  --duplicate-work {work}")?;
    }
    if !review_url.is_empty() {
        write!(f, "\nThe submission: {review_url}")?;
    }
    match err.duplicate.as_ref().and_then(|m| m.work_url.as_ref()) {
        Some(url) => write!(f, "\nThe matching paper: {url}"),
        None => Ok(()),
    }
}

/// Hub's duplicate question, put to whoever runs the CLI without a terminal.
fn question_unanswered(err: &ApiError) -> String {
    format!(
        "Hub thinks this paper may duplicate {}, and asks which it is before it finalizes \
         (confirmation_needed).",
        matched_paper(err)
    )
}

fn matched_work(err: &ApiError) -> Option<uuid::Uuid> {
    err.duplicate
        .as_ref()
        .and_then(|m| m.work.as_ref())
        .map(|(work, _)| work.0)
}

/// The paper Hub's question is about, as a sentence names it: "your paper "<title>" (version
/// N)", another researcher's as a paper already on Hub, or none named.
pub(crate) fn matched_paper(err: &ApiError) -> String {
    match &err.duplicate {
        Some(DuplicateMatch {
            relationship,
            work: Some((_, title)),
            work_version,
            ..
        }) => {
            let version = match work_version {
                Some(n) => format!("version {n}"),
                None => "an unpublished draft".to_owned(),
            };
            if *relationship == MatchRelationship::OwnWork {
                format!("your paper \"{title}\" ({version})")
            } else {
                format!("\"{title}\" ({version}), a paper already on Hub")
            }
        }
        _ => "a paper already on Hub".to_owned(),
    }
}

/// `--answer-duplicate`'s values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum DuplicateFlag {
    NewVersion,
    DifferentWork,
    RequestWork,
}

impl From<DuplicateFlag> for crate::hub::QuestionAnswer {
    fn from(flag: DuplicateFlag) -> Self {
        match flag {
            DuplicateFlag::NewVersion => crate::hub::QuestionAnswer::NewVersion,
            DuplicateFlag::DifferentWork => crate::hub::QuestionAnswer::DifferentWork,
            DuplicateFlag::RequestWork => crate::hub::QuestionAnswer::RequestWork,
        }
    }
}

#[derive(Debug)]
pub enum CliError {
    Pack(PackError),
    TokenMissing,
    TokenMalformed,
    HubUrlInvalid(String),
    Hub(HubError),
    ValencyTomlMissing,
    ValencyToml(FileError),
    VersionsTargetMissing,
    TomlWrite {
        path: PathBuf,
        source: io::Error,
    },
    Upload {
        err: UploadError,
        review_url: String,
    },
    /// Hub asks its duplicate question, and there is neither an answer flag nor a terminal.
    QuestionUnanswered {
        err: Box<ApiError>,
        review_url: String,
    },
    /// The answer flags don't fit: why, and Hub's question when it asked one.
    DuplicateAnswer {
        why: String,
        asked: Option<(Box<ApiError>, String)>,
    },
    /// Hub won't finalize until the researcher acts on the submission, so it carries the link.
    FinalizeRefused {
        err: Box<ApiError>,
        review_url: String,
    },
    ReviewLimitReached {
        err: Box<ApiError>,
        review_url: String,
    },
    ReviewChoiceUnavailable {
        review_url: String,
    },
    ConfirmationNeeded(String),
    NotATerminal,
    ValencyTomlExists,
    WorkMismatch {
        flag: Uuid,
        hub: HubPointer,
    },
    WorkRemoved {
        work: Uuid,
        title: String,
    },
    DirInvalid {
        path: PathBuf,
        source: io::Error,
    },
    TokenCannotSubmit {
        hint: Option<String>,
    },
    NotAttested,
    Answers(AnswersError),
    Prompt(PromptError),
    Update(UpdateError),
    SkillInstall {
        path: PathBuf,
        source: io::Error,
    },
    Paper(PaperError),
    /// The folder would send no files. `ignored`: an ignore file left them out.
    ArchiveEmpty {
        ignored: bool,
    },
    /// Hub predates `main_file`: it would pick the LaTeX main file itself.
    MainFileUnsupported {
        tex: String,
    },
    PaperChoiceNeeded {
        pdfs: Vec<String>,
        tex: Option<String>,
    },
    PdfStale {
        pdf: String,
        newer: String,
    },
    Config(FileError),
    Review(commands::reviews::ReviewError),
}

impl From<commands::reviews::ReviewError> for CliError {
    fn from(err: commands::reviews::ReviewError) -> Self {
        CliError::Review(err)
    }
}

impl From<PromptError> for CliError {
    fn from(err: PromptError) -> Self {
        CliError::Prompt(err)
    }
}

impl From<UpdateError> for CliError {
    fn from(err: UpdateError) -> Self {
        CliError::Update(err)
    }
}

impl From<PackError> for CliError {
    fn from(err: PackError) -> Self {
        CliError::Pack(err)
    }
}

impl From<FileError> for CliError {
    fn from(err: FileError) -> Self {
        match err {
            FileError::Io { source, .. } if source.kind() == std::io::ErrorKind::NotFound => {
                CliError::ValencyTomlMissing
            }
            err => CliError::ValencyToml(err),
        }
    }
}

impl From<HubError> for CliError {
    fn from(err: HubError) -> Self {
        CliError::Hub(err)
    }
}

impl CliError {
    pub(crate) fn code(&self) -> &str {
        match self {
            CliError::Pack(err) => err.code(),
            CliError::TokenMissing => "cli_token_missing",
            CliError::TokenMalformed => "cli_token_invalid",
            CliError::HubUrlInvalid(_) => "hub_url_invalid",
            CliError::Hub(err) => err.code(),
            CliError::ValencyTomlMissing => "valency_toml_missing",
            CliError::ValencyToml(FileError::Io { .. }) => "valency_toml_unreadable",
            CliError::ValencyToml(FileError::Parse { .. }) => "valency_toml_invalid",
            CliError::VersionsTargetMissing => "versions_target_missing",
            CliError::TomlWrite { .. } => "valency_toml_unwritable",
            CliError::Upload { err, .. } => err.code(),
            CliError::FinalizeRefused { err, .. } => &err.code,
            CliError::ReviewLimitReached { err, .. } => &err.code,
            CliError::ReviewChoiceUnavailable { .. } => "review_choice_unavailable",
            CliError::QuestionUnanswered { .. } => "confirmation_needed",
            CliError::DuplicateAnswer { .. } => "duplicate_answer_invalid",
            CliError::ConfirmationNeeded(_) => "confirmation_needed",
            CliError::NotATerminal => "not_a_terminal",
            CliError::ValencyTomlExists => "valency_toml_exists",
            CliError::WorkMismatch { .. } => "work_mismatch",
            CliError::WorkRemoved { .. } => "work_removed",
            CliError::DirInvalid { .. } => "dir_invalid",
            CliError::TokenCannotSubmit { .. } => "token_permission",
            CliError::NotAttested => "not_attested",
            CliError::Answers(err) => err.code(),
            CliError::Prompt(PromptError::Cancelled) => "cancelled",
            CliError::Prompt(PromptError::Io(_)) => "prompt_failed",
            CliError::Update(err) => err.code(),
            CliError::SkillInstall { .. } => "skill_install_failed",
            CliError::Paper(_) => "paper_file_invalid",
            CliError::ArchiveEmpty { .. } => "archive_empty",
            CliError::MainFileUnsupported { .. } => "main_file_unsupported",
            CliError::PaperChoiceNeeded { .. } => "paper_choice_needed",
            CliError::PdfStale { .. } => "pdf_stale",
            CliError::Config(_) => "config_invalid",
            CliError::Review(err) => err.code(),
        }
    }

    pub(crate) fn next(&self) -> Next {
        match self {
            CliError::TokenMalformed => next::TOKEN_MALFORMED,
            CliError::Hub(err) => err.next(),
            CliError::FinalizeRefused { err, .. } => next::for_finalize_refused(
                err.reason.as_deref(),
                err.notice_status,
                err.duplicate.is_some(),
            ),
            CliError::QuestionUnanswered { .. } => next::DUPLICATE_QUESTION,
            CliError::DuplicateAnswer { asked: None, .. } => next::DUPLICATE_FLAGS,
            CliError::Answers(err) if err.is_attestation() => next::ATTEST,
            CliError::Answers(err) if err.is_version_note() => next::VERSION_NOTE,
            CliError::Pack(PackError::ChangedWhilePacked { .. }) => next::FILE_CHANGED,
            CliError::Update(err) => err.next(),
            CliError::Paper(err) => match err.by {
                crate::paper::By::Flag | crate::paper::By::Prompt => next::PAPER_FLAG,
                crate::paper::By::ValencyToml => next::PAPER_TOML,
                crate::paper::By::Answers => next::PAPER_ANSWERS,
            },
            CliError::Review(err) => err.next(),
            _ => next::for_code(self.code(), None),
        }
    }

    pub(crate) fn json(&self) -> serde_json::Value {
        let message = match self {
            CliError::Hub(err) => return err.json(),
            CliError::FinalizeRefused { err, review_url } => {
                let mut error = err.body.as_object().cloned().unwrap_or_default();
                error.insert("review_url".into(), review_url.as_str().into());
                if err.reason.as_deref() == Some(next::INTEGRITY_RESPONSE_REQUIRED) {
                    error.insert("message".into(), integrity_question(err).into());
                }
                self.next().add_to(&mut error);
                return serde_json::json!({ "error": error });
            }
            CliError::ReviewLimitReached { err, review_url } => {
                let mut error = err.body.as_object().cloned().unwrap_or_default();
                error.insert("review_url".into(), review_url.as_str().into());
                self.next().add_to(&mut error);
                return serde_json::json!({ "error": error });
            }
            CliError::ReviewChoiceUnavailable { review_url } => {
                let mut error = serde_json::Map::new();
                error.insert("code".into(), self.code().into());
                error.insert("message".into(), self.to_string().into());
                error.insert("review_url".into(), review_url.as_str().into());
                self.next().add_to(&mut error);
                return serde_json::json!({ "error": error });
            }
            CliError::QuestionUnanswered { err, review_url } => {
                let mut error = question_json(err, review_url);
                error.insert("code".into(), self.code().into());
                error.insert("message".into(), question_unanswered(err).into());
                self.next().add_to(&mut error);
                return serde_json::json!({ "error": error });
            }
            CliError::DuplicateAnswer {
                asked: Some((err, review_url)),
                ..
            } => {
                let mut error = question_json(err, review_url);
                error.insert("code".into(), self.code().into());
                error.insert("message".into(), self.to_string().into());
                self.next().add_to(&mut error);
                return serde_json::json!({ "error": error });
            }
            CliError::ConfirmationNeeded(question) => question.clone(),
            CliError::Review(err) => {
                let mut error = serde_json::Map::new();
                error.insert("code".into(), self.code().into());
                error.insert("message".into(), self.to_string().into());
                err.extra(&mut error);
                self.next().add_to(&mut error);
                return serde_json::json!({ "error": error });
            }
            _ => self.to_string(),
        };
        let mut error = serde_json::Map::new();
        error.insert("code".into(), self.code().into());
        error.insert("message".into(), message.into());
        match self {
            CliError::PaperChoiceNeeded { pdfs, tex } => {
                let mut candidates: Vec<serde_json::Value> = pdfs
                    .iter()
                    .map(|pdf| match pdfs.len() {
                        1 => serde_json::json!({ "pdf": pdf, "recommended": true }),
                        _ => serde_json::json!({ "pdf": pdf }),
                    })
                    .collect();
                candidates.extend(tex.iter().map(|tex| serde_json::json!({ "tex": tex })));
                error.insert("candidates".into(), candidates.into());
            }
            CliError::PdfStale { pdf, newer } => {
                error.insert("pdf".into(), pdf.as_str().into());
                error.insert("newer_tex".into(), newer.as_str().into());
            }
            _ => {}
        }
        self.next().add_to(&mut error);
        serde_json::json!({ "error": error })
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CliError::Pack(err) => f.write_str(&coded(&err.to_string(), err.code())),
            CliError::TokenMissing => write!(f, "VALENCY_TOKEN isn't set (cli_token_missing)."),
            CliError::TokenMalformed => write!(
                f,
                "VALENCY_TOKEN has spaces or other characters a token never has \
                 (cli_token_invalid)."
            ),
            CliError::HubUrlInvalid(reason) => {
                write!(
                    f,
                    "VALENCY_HUB_URL isn't a Hub address (hub_url_invalid): {reason}"
                )
            }
            CliError::Hub(err) => err.fmt(f),
            CliError::ValencyTomlMissing => write!(
                f,
                "There's no valency.toml in this folder (valency_toml_missing)."
            ),
            CliError::ValencyToml(err) => f.write_str(&coded(&err.to_string(), self.code())),
            CliError::TomlWrite { path, source } => write!(
                f,
                "Couldn't update {} (valency_toml_unwritable): {source}",
                path.display()
            ),
            CliError::Upload { err, review_url } => {
                write!(f, "{err} (upload_failed). The submission: {review_url}")
            }
            CliError::FinalizeRefused { err, review_url } => {
                if err.reason.as_deref() == Some(next::INTEGRITY_RESPONSE_REQUIRED) {
                    write!(
                        f,
                        "{}\n  reason: {}\nThe submission: {review_url}",
                        integrity_question(err),
                        next::INTEGRITY_RESPONSE_REQUIRED
                    )?;
                    match err.duplicate.as_ref().and_then(|m| m.work_url.as_ref()) {
                        Some(url) => write!(f, "\nThe matching paper: {url}"),
                        None => Ok(()),
                    }
                } else {
                    write!(
                        f,
                        "{}\nThe submission: {review_url}",
                        HubError::Api(err.clone())
                    )
                }
            }
            CliError::ReviewLimitReached { err, review_url } => write!(
                f,
                "{}\nThe submission, still open on Hub: {review_url}",
                HubError::Api(err.clone())
            ),
            CliError::ReviewChoiceUnavailable { review_url } => write!(
                f,
                "Hub didn't take this run's review and DOI choice for this submission, \
                 which is still open, so it wasn't finalized (review_choice_unavailable). This Hub \
                 may not take the choice from the CLI yet.\nThe submission: {review_url}"
            ),
            CliError::QuestionUnanswered { err, review_url } => {
                write!(f, "{}", question_unanswered(err))?;
                write_question(f, err, review_url)
            }
            CliError::DuplicateAnswer { why, asked } => {
                write!(
                    f,
                    "{} (duplicate_answer_invalid).",
                    why.trim_end_matches('.')
                )?;
                match asked {
                    Some((err, review_url)) => {
                        write!(
                            f,
                            "\nHub asks if this paper duplicates {}.",
                            matched_paper(err)
                        )?;
                        write_question(f, err, review_url)
                    }
                    None => Ok(()),
                }
            }
            CliError::ConfirmationNeeded(question) => write!(
                f,
                "{question}\nThere's no terminal to answer on (confirmation_needed)."
            ),
            CliError::NotATerminal => write!(
                f,
                "There's no terminal to ask the questions on (not_a_terminal)."
            ),
            CliError::WorkMismatch { flag, hub } => {
                let holds = match (hub.work, hub.submission) {
                    (Some(work), _) => format!("names work {work}"),
                    (None, Some(submission)) => {
                        format!("names submission {submission}, for a new paper")
                    }
                    (None, None) => "is empty".to_owned(),
                };
                write!(
                    f,
                    "--work {flag} doesn't match valency.toml's [hub] table, which {holds} \
                     (work_mismatch)."
                )
            }
            CliError::DirInvalid { path, source } => write!(
                f,
                "Can't run in {}: {source} (dir_invalid).",
                path.display()
            ),
            CliError::WorkRemoved { work, title } => write!(
                f,
                "\"{title}\" ({work}), the paper --work names, was removed from Hub \
                 (work_removed)."
            ),
            CliError::ValencyTomlExists => {
                write!(f, "valency.toml already exists (valency_toml_exists).")
            }
            CliError::TokenCannotSubmit { hint } => write!(
                f,
                "{} can't submit papers (token_permission).",
                crate::hub::named_token(hint.as_deref())
            ),
            CliError::NotAttested => write!(
                f,
                "valency.toml needs the attestation (not_attested), so it wasn't written."
            ),
            CliError::Answers(err) => err.fmt(f),
            CliError::Prompt(err) => f.write_str(&coded(&err.to_string(), self.code())),
            CliError::Update(err) => err.fmt(f),
            CliError::SkillInstall { path, source } => write!(
                f,
                "Couldn't install the skill in {} (skill_install_failed): {source}",
                path.display()
            ),
            CliError::Paper(err) => err.fmt(f),
            CliError::ArchiveEmpty { ignored } => {
                let why = if *ignored {
                    "a .hubignore or .gitignore leaves no files"
                } else {
                    "it has no files besides valency.toml, hidden files and symlinks"
                };
                write!(
                    f,
                    "Nothing in this folder would be sent: {why} (archive_empty)."
                )
            }
            CliError::MainFileUnsupported { tex } => write!(
                f,
                "This Hub can't take {tex} as the LaTeX main file (main_file_unsupported), so \
                 nothing was sent. It would pick the main file itself."
            ),
            CliError::PaperChoiceNeeded { pdfs, tex } => {
                let pdfs = commands::submit::paper_choice::either(pdfs);
                match tex {
                    Some(tex) => write!(
                        f,
                        "This folder has a LaTeX main file, {tex}, and {pdfs} could be the paper \
                         too. valency.toml doesn't say which is the paper, so nothing was sent \
                         (paper_choice_needed). {}",
                        commands::submit::paper_choice::WHY_PDF,
                    ),
                    None => write!(
                        f,
                        "{pdfs} could each be the paper, and valency.toml doesn't say which, so \
                         nothing was sent (paper_choice_needed)."
                    ),
                }
            }
            CliError::PdfStale { pdf, newer } => write!(
                f,
                "{pdf} is older than {newer}, so it may not match the LaTeX source, and nothing \
                 was sent (pdf_stale)."
            ),
            CliError::Config(err) => write!(f, "{err} (config_invalid)."),
            CliError::VersionsTargetMissing => write!(
                f,
                "This folder has no linked Hub work (versions_target_missing)."
            ),
            CliError::Review(err) => err.fmt(f),
        }
    }
}

pub async fn run(cli: Cli) -> Exit {
    update::run_with_update_check(update::UpdateCheck::for_run(&cli), command(cli)).await
}

/// DIR works as `cd DIR` would: file flags are made absolute first, from where valency was
/// started, then every path the command uses resolves inside DIR.
fn enter_dir(cli: &mut Cli) -> Result<(), CliError> {
    let Some(dir) = cli.command.dir().map(Path::to_owned) else {
        return Ok(());
    };
    let input = match &mut cli.command {
        Command::Init {
            answers: Some(file),
            ..
        }
        | Command::Authors {
            command: AuthorsCommand::Import { file, .. },
        } => Some(file),
        Command::Reviews { command } => command.launch_dir_path(),
        _ => None,
    };
    if let Some(file) = input
        && file.as_os_str() != "-"
        && file.is_relative()
    {
        *file = std::env::current_dir()
            .map_err(|source| CliError::DirInvalid {
                path: dir.clone(),
                source,
            })?
            .join(&*file);
    }
    let not_a_dir = || io::Error::new(io::ErrorKind::NotADirectory, "not a folder");
    if !dir.is_dir() {
        let source = match std::fs::metadata(&dir) {
            Err(err) => err,
            Ok(_) => not_a_dir(),
        };
        return Err(CliError::DirInvalid { path: dir, source });
    }
    std::env::set_current_dir(&dir).map_err(|source| CliError::DirInvalid { path: dir, source })
}

async fn command(mut cli: Cli) -> Exit {
    let yes = cli.command.yes();
    if let Err(err) = enter_dir(&mut cli) {
        return report(&err, cli.json, yes).await;
    }
    let result = match cli.command {
        Command::Init {
            questions: true,
            pdf,
            tex,
            ..
        } => questions(cli.json, paper_flag(pdf, tex)).await,
        Command::Init {
            answers, yes, dir, ..
        } => init(answers, yes, dir, cli.json).await,
        Command::Submit {
            dry_run: true,
            work,
            pdf,
            tex,
            version_note,
            review_choice,
            stale_pdf,
            ..
        } => {
            let work = work.map(WorkId);
            let paper = commands::submit::dry_run::PaperFlags {
                choice: paper_flag(pdf, tex),
                stale_pdf,
                config_stale_pdf: match crate::config::stale_pdf() {
                    Ok(setting) => setting,
                    Err(err) => return report(&CliError::Config(err), cli.json, false).await,
                },
            };
            let dry_run = match Hub::from_env() {
                Ok(hub) => {
                    commands::submit::dry_run::dry_run(
                        &hub,
                        Path::new("."),
                        cli.json,
                        work,
                        paper,
                        version_note.as_deref(),
                        review_choice,
                    )
                    .await
                }
                Err(err) => Err(err),
            };
            match dry_run {
                Ok(exit) => return exit,
                Err(err) => Err(err),
            }
        }
        Command::Submit {
            wait,
            yes,
            work,
            answer_duplicate,
            duplicate_work,
            duplicate_note,
            duplicate_author,
            pdf,
            tex,
            version_note,
            review_choice,
            stale_pdf,
            ..
        } => {
            let paper = paper_flag(pdf, tex);
            let config_stale_pdf = match crate::config::stale_pdf() {
                Ok(setting) => setting,
                Err(err) => return report(&CliError::Config(err), cli.json, yes).await,
            };
            let deadline = wait.and_then(|wait| tokio::time::Instant::now().checked_add(wait));
            let ui = Terminal::new(yes);
            let submitted = match Hub::from_env() {
                Ok(hub) => {
                    let interrupt = async {
                        if tokio::signal::ctrl_c().await.is_err() {
                            std::future::pending::<()>().await;
                        }
                    };
                    let work = work.map(WorkId);
                    let duplicate =
                        answer_duplicate.map(|answer| commands::submit::DuplicateAnswer {
                            answer: answer.into(),
                            work: WorkId(duplicate_work.expect("clap requires it")),
                            note: duplicate_note,
                            author_position: duplicate_author,
                        });
                    commands::submit::submit(
                        &hub,
                        Path::new("."),
                        &ui,
                        interrupt,
                        deadline,
                        commands::submit::SubmitOptions {
                            work,
                            duplicate,
                            paper,
                            version_note,
                            review_choice,
                            stale_pdf,
                            config_stale_pdf,
                            ask: !yes
                                && !cli.json
                                && std::io::IsTerminal::is_terminal(&std::io::stdout()),
                        },
                    )
                    .await
                }
                Err(err) => Err(err),
            };
            match submitted {
                Ok(outcome) => return commands::submit::report(&outcome, &ui, cli.json),
                Err(err) => Err(err),
            }
        }
        Command::Skill { command: None } => commands::skill::print(cli.json),
        Command::Skill {
            command:
                Some(SkillCommand::Install {
                    global,
                    from_installer,
                    ..
                }),
        } => {
            let scope = if from_installer {
                commands::skill::Scope::Installer
            } else if global {
                commands::skill::Scope::Global
            } else {
                commands::skill::Scope::Project
            };
            commands::skill::install(scope, cli.json)
        }
        Command::Upgrade => commands::upgrade::upgrade(cli.json).await,
        Command::Authors { command } => commands::author_tools::run(command, cli.json).await,
        Command::Versions { work, .. } => {
            commands::versions::run(Path::new("."), work, cli.json).await
        }
        Command::Reviews { command } => match reviews(command, cli.json).await {
            Ok(exit) => return exit,
            Err(err) => Err(err),
        },
        Command::Status { work, dir } => {
            let work = work.map(WorkId);
            let status = commands::submit::status::status(
                Hub::from_env,
                Path::new("."),
                cli.json,
                work,
                dir.as_deref(),
            )
            .await;
            match status {
                Ok(exit) => return exit,
                Err(err) => Err(err),
            }
        }
    };
    match result {
        Ok(()) => Exit::Ok,
        Err(err) => report(&err, cli.json, yes).await,
    }
}

async fn ctrl_c() {
    if tokio::signal::ctrl_c().await.is_err() {
        std::future::pending::<()>().await;
    }
}

async fn reviews(command: ReviewsCommand, json: bool) -> Result<Exit, CliError> {
    use commands::reviews::{
        BodySource, ChangeOptions, DoneOptions, ReadOptions, RespondOptions, Wait, jitter,
    };
    let hub = Hub::from_env()?;
    let ui = Terminal::new(command.yes());
    let root = Path::new(".");
    let wait = |wait| Wait {
        wait,
        jitter: Box::new(jitter),
    };
    match command {
        ReviewsCommand::Status {
            target,
            request,
            wait: duration,
            ..
        } => {
            let options = ReadOptions {
                target: target.into(),
                request,
                wait: wait(duration),
                show: None,
                json,
            };
            commands::reviews::read(&hub, &ui, root, options, ctrl_c()).await
        }
        ReviewsCommand::Request {
            target,
            wait: duration,
            ..
        } => {
            let options = commands::reviews::RequestOptions {
                target: target.into(),
                wait: wait(duration),
                json,
            };
            commands::reviews::request(&hub, &ui, root, options, ctrl_c()).await
        }
        ReviewsCommand::Show {
            target,
            request,
            wait: duration,
            filters,
            full,
            ..
        } => {
            let options = ReadOptions {
                target: target.into(),
                request,
                wait: wait(duration),
                show: Some((filters.into(), full)),
                json,
            };
            commands::reviews::read(&hub, &ui, root, options, ctrl_c()).await
        }
        ReviewsCommand::Respond {
            target,
            filters,
            response_id,
            status,
            body,
            body_file,
            batch,
            ..
        } => {
            let options = RespondOptions {
                target: target.into(),
                filters: filters.into(),
                response_id,
                status,
                body: BodySource::new(body, body_file),
                batch,
                json,
            };
            commands::reviews::respond(&hub, &ui, root, options, ctrl_c()).await
        }
        ReviewsCommand::Edit {
            target,
            review,
            response,
            if_revision,
            status,
            body,
            body_file,
            ..
        } => {
            let options = ChangeOptions {
                target: target.into(),
                review,
                response,
                revision: if_revision,
                status,
                body: BodySource::new(body, body_file),
                json,
            };
            commands::reviews::edit(&hub, &ui, root, options, ctrl_c()).await
        }
        ReviewsCommand::Delete {
            target,
            review,
            response,
            if_revision,
            yes,
            ..
        } => {
            let options = ChangeOptions {
                target: target.into(),
                review,
                response,
                revision: if_revision,
                status: None,
                body: None,
                json,
            };
            commands::reviews::delete(&hub, &ui, root, options, yes, ctrl_c()).await
        }
        ReviewsCommand::Done {
            target,
            seen_review,
            undo,
            yes,
            ..
        } => {
            let options = DoneOptions {
                target: target.into(),
                seen: seen_review,
                undo,
                json,
            };
            commands::reviews::done(&hub, &ui, root, options, yes, ctrl_c()).await
        }
        ReviewsCommand::Upload { paths, collection } => {
            let options = commands::reviews::UploadOptions {
                paths,
                collection,
                json,
            };
            commands::reviews::upload(&hub, &ui, options, ctrl_c()).await
        }
        ReviewsCommand::Uploads { collection } => {
            commands::reviews::list_uploads(&hub, collection, json).await
        }
        ReviewsCommand::RemoveUpload { upload, yes } => {
            commands::reviews::remove_upload(&hub, &ui, upload, yes, json, ctrl_c()).await
        }
    }
}

fn paper_flag(pdf: Option<String>, tex: Option<String>) -> Option<Choice> {
    pdf.map(Choice::Pdf).or(tex.map(Choice::Tex))
}

async fn init(
    answers: Option<PathBuf>,
    yes: bool,
    dir: Option<PathBuf>,
    json: bool,
) -> Result<(), CliError> {
    let options = commands::init::Options {
        answers: answers.map(AnswersSource::from_arg),
        yes,
        json,
        dir,
    };
    let root = Path::new(".");
    let ui = Terminal::new(yes);
    let Some(ready) = commands::init::prepare(root, &ui, &options, io::stdin())? else {
        return Ok(());
    };
    let hub = Hub::from_env()?;
    let book = AuthorsBook::open();
    let install_skill = || commands::skill::install(commands::skill::Scope::Project, false);
    let offer: Option<&dyn Fn() -> Result<(), CliError>> =
        (!commands::skill::installed_globally()).then_some(&install_skill);
    commands::init::init(&hub, root, &ui, book, ready, json, offer).await
}

async fn questions(json: bool, paper: Option<Choice>) -> Result<(), CliError> {
    let hub = Hub::from_env()?;
    commands::questions::questions(&hub, Path::new("."), AuthorsBook::open(), json, paper).await
}

async fn report(err: &CliError, json: bool, yes: bool) -> Exit {
    if crate::ui::theme::interactive_output() {
        errln!(
            "\n  {} {err}\n\n  {}\n",
            crate::ui::theme::error().apply_to("!"),
            err.next().step
        );
    } else {
        errln!("{err}\n{}", err.next().step);
    }
    if json {
        outln!("{}", err.json());
    }
    if let CliError::Hub(HubError::UpgradeRequired(_)) = err
        && update::offer_after_426(json, yes).await
    {
        return Exit::Incomplete;
    }
    Exit::from(err)
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn command_tree_is_valid() {
        Cli::command().debug_assert();
    }

    fn refusal(reason: Option<&str>) -> Box<ApiError> {
        let body = serde_json::json!({ "error": {
            "code": "finalize_refused",
            "message": "Hub has a question about this submission. Answer it on Hub, then finalize again.",
            "reason": reason,
        }});
        match crate::hub::fake::api_error_body(422, body) {
            HubError::Api(err) => err,
            other => panic!("{other:?}"),
        }
    }

    /// A refusal from a Hub whose review page saves the answer: it says how the question stands
    /// and, when it can, which paper it is about.
    fn question(status: &str, matched: Option<serde_json::Value>) -> CliError {
        let mut error = serde_json::json!({
            "code": "finalize_refused",
            "message": "Hub has a question about this submission. Answer it on Hub, then finalize again.",
            "reason": "integrity_response_required",
            "notice_status": status,
        });
        if let Some(matched) = matched {
            error["match"] = matched;
        }
        let err = match crate::hub::fake::api_error_body(422, serde_json::json!({ "error": error }))
        {
            HubError::Api(err) => err,
            other => panic!("{other:?}"),
        };
        CliError::FinalizeRefused {
            err,
            review_url: "https://hub.valency.io/submit/s".into(),
        }
    }

    fn matched(relationship: &str, version: Option<i64>, url: Option<&str>) -> serde_json::Value {
        serde_json::json!({
            "relationship": relationship,
            "work": {
                "id": "173efc33-fd58-47ab-9224-365de04c08fc",
                "title": "Seasonal drift of freshwater lenses",
                "state": if version.is_some() { "PUBLISHED" } else { "UNPUBLISHED" },
                "valency_identifier": version.map(|_| "W_7h3pd2qa"),
                "version_number": version,
                "url": url,
            },
        })
    }

    #[test]
    fn a_question_from_a_hub_that_saves_answers_names_the_paper_and_sends_the_researcher_back() {
        let err = question(
            "unanswered",
            Some(matched(
                "own_work",
                Some(2),
                Some("https://hub.valency.io/works/W_7h3pd2qa"),
            )),
        );
        assert_eq!(
            err.to_string(),
            "Hub thinks this paper may duplicate your paper \"Seasonal drift of freshwater \
             lenses\" (version 2), and asks you about it before it finalizes (finalize_refused).\n  \
             reason: integrity_response_required\nThe submission: \
             https://hub.valency.io/submit/s\nThe matching paper: \
             https://hub.valency.io/works/W_7h3pd2qa"
        );
        assert_eq!(
            err.next().step,
            "Open the submission on Hub and answer its question about the matching paper. Then finish whatever the page marks as needed and finalize there, or leave that to this command if Hub saved the answer without finalizing. Either way, run the same command again: it finishes with valency.toml's answers, asking first (--yes agrees), or links this folder to the paper. If it's that paper, ask Valency for it there instead and wait for their reply."
        );
        let json = err.json();
        let error = &json["error"];
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .starts_with("Hub thinks this paper may duplicate your paper \"Seasonal drift")
        );
        assert_eq!(error["notice_status"], "unanswered");
        assert_eq!(error["match"]["relationship"], "own_work");
        assert_eq!(error["match"]["work"]["version_number"], 2);
        assert_eq!(
            error["match"]["work"]["url"],
            "https://hub.valency.io/works/W_7h3pd2qa"
        );
        assert_eq!(error["review_url"], "https://hub.valency.io/submit/s");
        assert_eq!(
            (&error["who"], &error["retry"]),
            (&"researcher".into(), &false.into())
        );
    }

    #[test]
    fn a_question_about_someone_elses_draft_names_it_without_a_version_or_a_link() {
        let err = question("unanswered", Some(matched("other_work", None, None)));
        let text = err.to_string();
        assert!(
            text.starts_with(
                "Hub thinks this paper may duplicate \"Seasonal drift of freshwater lenses\" (an \
                 unpublished draft), a paper already on Hub,"
            ),
            "{text}"
        );
        assert!(!text.contains("The matching paper"), "{text}");
    }

    #[test]
    fn a_matched_title_prints_on_one_line_without_control_characters() {
        let mut work = matched("other_work", Some(1), None);
        work["work"]["title"] = "Seasonal drift\n\u{1b}[31mof lenses".into();
        let text = question("unanswered", Some(work)).to_string();
        assert!(
            text.starts_with(
                "Hub thinks this paper may duplicate \"Seasonal drift [31mof lenses\""
            ),
            "{text}"
        );
        assert!(!text.contains('\u{1b}'), "{text}");
        let mut work = matched("other_work", Some(1), None);
        work["work"]["title"] = "Seasonal \u{202E}drift\u{2066} of lenses".into();
        let text = question("unanswered", Some(work)).to_string();
        assert!(text.contains("\"Seasonal drift of lenses\""), "{text}");
    }

    #[test]
    fn a_question_waiting_on_a_request_says_to_wait_or_change_the_answer() {
        let mut body = matched("own_work", Some(1), None);
        body["relationship"] = "own_work".into();
        let own = question("work_requested", Some(body));
        if let CliError::FinalizeRefused { err, .. } = &own {
            assert!(err.duplicate.is_some());
        }
        assert_eq!(
            own.next().step,
            "You asked Valency for the matching paper, so Hub won't finalize this one as a separate paper. Wait for their reply, or change your answer on Hub, at the submission's link. Either way, run the same command again afterwards; it finishes the submission or links this folder to the paper."
        );

        // A replacement held by its original's request: Hub names no work, and there is no
        // answer here to change.
        let held = question("work_requested", None);
        assert_eq!(
            held.next().step,
            "A request to Valency for the matching paper holds this submission. Wait for their \
             reply, then run the same command again."
        );
        assert!(
            held.to_string().starts_with(
                "Hub thinks this paper may duplicate a paper already on Hub. Hub has a question"
            ),
            "{held}"
        );
        assert_eq!(held.next().who, next::Who::Researcher);
    }

    #[test]
    fn an_older_hub_or_an_unknown_status_keeps_finalizing_on_hub() {
        let older = CliError::FinalizeRefused {
            err: refusal(Some("integrity_response_required")),
            review_url: "u".into(),
        };
        let unknown = question("asked_twice", None);
        for err in [older, unknown] {
            assert!(
                err.next().step.contains("then finalize there"),
                "{}",
                err.next().step
            );
        }
    }

    #[test]
    fn an_integrity_refusal_says_where_the_question_is_and_links_it() {
        let url = "https://hub.valency.io/submit/7c1e2f4a-3b5d-4e6f-8a9b-0c1d2e3f4a5b";
        let err = CliError::FinalizeRefused {
            err: refusal(Some("integrity_response_required")),
            review_url: url.into(),
        };
        assert_eq!(
            err.to_string(),
            format!(
                "Hub thinks this paper may duplicate a paper already on Hub, and asks you about \
                 it before it finalizes (finalize_refused).\n  reason: \
                 integrity_response_required\nThe submission: {url}"
            )
        );
        let json = err.json();
        let error = &json["error"];
        assert_eq!(error["code"], "finalize_refused");
        assert_eq!(
            error["message"],
            "Hub thinks this paper may duplicate a paper already on Hub, and asks you about it \
             before it finalizes (finalize_refused)."
        );
        assert_eq!(error["reason"], "integrity_response_required");
        assert_eq!(error["review_url"], url);
        assert_eq!(error["who"], "researcher");
        assert_eq!(error["retry"], false);
        assert!(
            error["next"]
                .as_str()
                .unwrap()
                .contains("answer its question about the matching paper"),
            "{error}"
        );
        assert_eq!(Exit::from(&err), Exit::Error);
    }

    #[test]
    fn another_finalize_refusal_keeps_hubs_words_and_adds_the_link() {
        let err = CliError::FinalizeRefused {
            err: refusal(Some("version_bounds_exceeded")),
            review_url: "https://hub.valency.io/submit/x".into(),
        };
        assert_eq!(
            err.to_string(),
            "Hub has a question about this submission. Answer it on Hub, then finalize again \
             (finalize_refused).\n  reason: version_bounds_exceeded\nThe submission: \
             https://hub.valency.io/submit/x"
        );
        assert_eq!(err.next(), next::for_code("finalize_refused", None));
        let json = err.json();
        assert_eq!(
            json["error"]["review_url"],
            "https://hub.valency.io/submit/x"
        );
        assert_eq!(
            json["error"]["message"],
            "Hub has a question about this submission. Answer it on Hub, then finalize again."
        );
    }

    #[test]
    fn every_error_the_cli_makes_has_a_next_step() {
        use crate::archive::PackError;
        use crate::valency_toml::FileError;

        let io = || io::Error::other("x");
        let path = PathBuf::from("x");
        let answers =
            |source: AnswersSource| CliError::Answers(source.read(&b"{"[..]).unwrap_err());
        let errors = [
            CliError::FinalizeRefused {
                err: refusal(None),
                review_url: "u".into(),
            },
            CliError::FinalizeRefused {
                err: refusal(Some("version_bounds_exceeded")),
                review_url: "u".into(),
            },
            CliError::FinalizeRefused {
                err: refusal(Some(next::INTEGRITY_RESPONSE_REQUIRED)),
                review_url: "u".into(),
            },
            CliError::Pack(PackError::IgnoreFile {
                message: "x".into(),
            }),
            CliError::Pack(PackError::FileTooLarge {
                path: path.clone(),
                size: 2,
                limit: 1,
            }),
            CliError::Pack(PackError::ArchiveTooLarge { limit: 1 }),
            CliError::Pack(PackError::TooManyFiles {
                kind: "files",
                limit: 1,
            }),
            CliError::Pack(PackError::Read {
                path: path.clone(),
                source: io(),
            }),
            CliError::Pack(PackError::NonUtf8 { path: path.clone() }),
            CliError::Pack(PackError::ChangedWhilePacked { path: path.clone() }),
            CliError::TokenMissing,
            CliError::TokenMalformed,
            CliError::HubUrlInvalid("x".into()),
            CliError::Hub(HubError::Network("x".into())),
            CliError::Hub(HubError::Untrusted("x".into())),
            CliError::Hub(HubError::RateLimited { retry_after: None }),
            CliError::Hub(HubError::unexpected(200, "x")),
            CliError::Hub(HubError::Unsendable(vec![])),
            CliError::ValencyTomlMissing,
            CliError::ValencyToml(FileError::Io {
                path: path.clone(),
                source: io(),
            }),
            CliError::ValencyToml(FileError::Parse {
                path: path.clone(),
                line: 1,
                column: 1,
                message: "x".into(),
            }),
            CliError::TomlWrite {
                path: path.clone(),
                source: io(),
            },
            CliError::Upload {
                err: UploadError::Network("x".into()),
                review_url: "u".into(),
            },
            CliError::ConfirmationNeeded("?".into()),
            CliError::NotATerminal,
            CliError::ValencyTomlExists,
            CliError::WorkMismatch {
                flag: uuid::Uuid::nil(),
                hub: HubPointer::default(),
            },
            CliError::WorkRemoved {
                work: uuid::Uuid::nil(),
                title: "x".into(),
            },
            CliError::DirInvalid {
                path: path.clone(),
                source: io(),
            },
            CliError::TokenCannotSubmit { hint: None },
            CliError::NotAttested,
            answers(AnswersSource::Stdin),
            answers(AnswersSource::File("/nonexistent/answers.json".into())),
            CliError::Prompt(PromptError::Cancelled),
            CliError::Prompt(PromptError::Io(io())),
            CliError::Update(UpdateError::Unavailable("x".into())),
            CliError::Update(UpdateError::Check("x".into())),
            CliError::Update(UpdateError::Install("x".into())),
            CliError::SkillInstall {
                path: path.clone(),
                source: io(),
            },
            CliError::PaperChoiceNeeded {
                pdfs: vec!["main.pdf".into()],
                tex: Some("main.tex".into()),
            },
            CliError::PdfStale {
                pdf: "main.pdf".into(),
                newer: "main.tex".into(),
            },
            CliError::Config(FileError::Parse {
                path: path.clone(),
                line: 1,
                column: 1,
                message: "x".into(),
            }),
        ];
        use commands::reviews::ReviewError;
        let reviews = [
            ReviewError::TargetMissing,
            ReviewError::PointerGone {
                submission: crate::hub::SubmissionId(uuid::Uuid::nil()),
                work: None,
            },
            ReviewError::ExactTargetRequired,
            ReviewError::InputRequired {
                missing: "--x".into(),
                why: "x",
            },
            ReviewError::InputInvalid("x".into()),
            ReviewError::SelectionInvalid {
                what: "x".into(),
                visible: vec![],
            },
            ReviewError::Interrupted,
            ReviewError::Uncertain {
                cause: commands::reviews::UncertainCause::HubUnreachable,
                status: None,
                scope: crate::hub::ReviewScope::Version(crate::hub::WorkVersionId(
                    uuid::Uuid::nil(),
                )),
                write: commands::reviews::Write::Done,
            },
            ReviewError::RemovalUnconfirmed {
                upload: crate::hub::ReviewUploadId(uuid::Uuid::nil()),
                cause: commands::reviews::UncertainCause::HubUnreachable,
            },
        ]
        .map(CliError::Review);
        for err in errors.into_iter().chain(reviews) {
            assert_ne!(err.next(), next::UNKNOWN, "{}", err.code());
        }
        let changed = CliError::Pack(PackError::ChangedWhilePacked { path: "x".into() }).json();
        assert_eq!(
            (
                &changed["error"]["code"],
                &changed["error"]["retry"],
                &changed["error"]["who"]
            ),
            (&"folder_unreadable".into(), &true.into(), &"agent".into())
        );
        let unreadable = CliError::Pack(PackError::Read {
            path: "x".into(),
            source: io(),
        })
        .json();
        assert_eq!(
            (&unreadable["error"]["retry"], &unreadable["error"]["who"]),
            (&false.into(), &"researcher".into())
        );
        for code in [
            "hub_pointer_not_found",
            "submission_state_unknown",
            "declined",
        ] {
            assert_ne!(next::for_code(code, None), next::UNKNOWN, "{code}");
        }
    }

    #[test]
    fn a_file_too_large_reads_in_sizes_and_is_the_researchers_call() {
        let err = CliError::Pack(PackError::FileTooLarge {
            path: "data/simulation.h5".into(),
            size: 110_100_480,
            limit: 104_857_600,
        });
        assert_eq!(
            err.to_string(),
            "data/simulation.h5 is 110.1 MB, over Hub's limit of 104.9 MB per file \
             (file_too_large)."
        );
        assert_eq!(err.next().who, next::Who::Researcher);
        let just_over = CliError::Pack(PackError::FileTooLarge {
            path: "fig.tif".into(),
            size: 104_857_601,
            limit: 104_857_600,
        });
        assert_eq!(
            just_over.to_string(),
            "fig.tif is 1 byte over Hub's limit of 104.9 MB per file (file_too_large)."
        );
    }
}
