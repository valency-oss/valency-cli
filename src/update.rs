use std::fmt;
use std::fs;
use std::io::{self, BufRead, IsTerminal};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use jiff::{SignedDuration, Timestamp};
use semver::Version;
use serde::{Deserialize, Serialize};

use crate::cli::{Cli, Command};
use crate::exit::Exit;
use crate::output::{err, errln};
use crate::valency_toml::write_atomic;

mod manager;
pub use manager::Manager;

const RELEASES: &str = "https://github.com/valency-oss/valency-cli/releases";
const APP: &str = "valency";
const CHECK_EVERY: SignedDuration = SignedDuration::from_hours(24);
const CHECK_TIMEOUT: Duration = Duration::from_secs(2);
const UPDATE_TIMEOUT: Duration = Duration::from_secs(60);
const INSTALLER: &str = if cfg!(windows) {
    "valency-installer.ps1"
} else {
    "valency-installer.sh"
};

pub struct UpdateCheck {
    allowed: bool,
}

impl UpdateCheck {
    pub fn for_run(cli: &Cli) -> UpdateCheck {
        UpdateCheck::decide(cli, &env_set, at_terminal())
    }

    fn decide(cli: &Cli, set: &dyn Fn(&str) -> bool, terminal: bool) -> UpdateCheck {
        let command_may_ask = !matches!(
            cli.command,
            Command::Skill { .. }
                | Command::Authors {
                    command: crate::cli::AuthorsCommand::Show { .. }
                        | crate::cli::AuthorsCommand::Import { .. }
                }
                | Command::Upgrade
                | Command::Reviews { .. }
                | Command::Versions { .. }
                | Command::Init {
                    answers: Some(_),
                    ..
                }
        );
        UpdateCheck {
            allowed: may_ask(cli.json, cli.command.yes(), set, terminal)
                && command_may_ask
                && !set("VALENCY_NO_UPDATE_CHECK"),
        }
    }
}

fn may_ask(json: bool, yes: bool, set: &dyn Fn(&str) -> bool, terminal: bool) -> bool {
    terminal && !json && !yes && !["CI", "BUILD_NUMBER", "RUN_ID"].into_iter().any(set)
}

fn env_set(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| !value.is_empty())
}

fn at_terminal() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal() && io::stderr().is_terminal()
}

pub async fn run_with_update_check(
    check: UpdateCheck,
    command: impl Future<Output = Exit>,
) -> Exit {
    match check.allowed.then(Daily::from_env).flatten() {
        Some(daily) => {
            daily
                .run_with_update_check(Timestamp::now(), io::stdin().lock(), command)
                .await
        }
        None => command.await,
    }
}

pub async fn offer_after_426(json: bool, yes: bool) -> bool {
    if !may_ask(json, yes, &env_set, at_terminal()) {
        return false;
    }
    match Updater::for_this_exe() {
        Ok(updater) => offer(&updater, io::BufReader::new(io::stdin())).await,
        Err(_) => false,
    }
}

/// Reads the answer on a thread of its own: a command such as submit has already replaced
/// Ctrl-C's default, so a blocking read here would ignore it.
async fn offer(updater: &Updater, mut input: impl BufRead + Send + 'static) -> bool {
    let (sender, answer) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let hint = "Type y to update now, or n to stop:";
        let _ = sender.send(ask("Update now? [Y/n]", hint, false, &mut input));
    });
    let interrupted = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    let offered = async {
        answer.await == Ok(Answer::Yes)
            && matches!(
                updater.update_and_say("Run the command again.").await,
                Some(Outcome::Updated(_))
            )
    };
    tokio::select! {
        updated = offered => updated,
        () = interrupted => {
            errln!("");
            false
        }
    }
}

struct Daily {
    updater: Updater,
    cache: PathBuf,
    timeout: Duration,
}

impl Daily {
    fn from_env() -> Option<Daily> {
        Some(Daily {
            updater: Updater::for_this_exe().ok()?,
            cache: crate::config::file("update-check.json").ok()?,
            timeout: CHECK_TIMEOUT,
        })
    }

    async fn run_with_update_check(
        &self,
        now: Timestamp,
        input: impl BufRead,
        command: impl Future<Output = Exit>,
    ) -> Exit {
        let pending = self.claim_todays_check(now);
        if self.prompt(now, input) == Some(Answer::Yes) {
            let updated = self
                .updater
                .update_and_say("Run the command again to use it.")
                .await;
            if matches!(updated, Some(Outcome::Updated(_))) {
                return Exit::Incomplete;
            }
        }
        let exit = command.await;
        if let Some(pending) = pending {
            self.finish(pending);
        }
        exit
    }

    fn claim_todays_check(&self, now: Timestamp) -> Option<Pending> {
        let mut cache = Cache::load(&self.cache);
        if !cache.due(now) {
            return None;
        }
        cache.checked_at = Some(now);
        cache.save(&self.cache).ok()?;
        Some(Pending::on_own_thread(
            self.updater.releases.clone(),
            self.timeout,
        ))
    }

    fn finish(&self, pending: Pending) {
        if let Some(release) = pending.wait() {
            let mut cache = Cache::load(&self.cache);
            cache.latest = Some(release.version);
            let _ = cache.save(&self.cache);
        }
    }

    fn prompt(&self, now: Timestamp, mut input: impl BufRead) -> Option<Answer> {
        let current = &self.updater.current;
        let latest = Cache::load(&self.cache).offer(current)?;
        let question = format!(
            "A new version of valency is available: {current} → {latest}. Update now? [Y/n/s]"
        );
        let hint =
            format!("Type y to update now, n to be asked again tomorrow, or s to skip {latest}:");
        let answer = ask(&question, &hint, true, &mut input);
        let mut cache = Cache::load(&self.cache);
        match answer {
            Answer::Skip => cache.dismissed_version = Some(latest),
            Answer::Yes | Answer::Later => cache.asked_at = Some(now),
        }
        let _ = cache.save(&self.cache);
        Some(answer)
    }
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct Cache {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    checked_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    latest: Option<Version>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dismissed_version: Option<Version>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    asked_at: Option<Timestamp>,
}

impl Cache {
    fn load(path: &Path) -> Cache {
        fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let json = serde_json::to_vec_pretty(self).expect("the cache serializes");
        write_atomic(path, &json)
    }

    fn due(&self, now: Timestamp) -> bool {
        self.checked_at
            .is_none_or(|at| now < at || now.duration_since(at) >= CHECK_EVERY)
    }

    fn offer(&self, current: &Version) -> Option<Version> {
        let latest = self.latest.as_ref()?;
        let skipped = self.dismissed_version.as_ref().is_some_and(|d| latest <= d);
        let asked = self
            .asked_at
            .is_some_and(|asked| self.checked_at.is_none_or(|checked| checked <= asked));
        (latest > current && !skipped && !asked).then(|| latest.clone())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    Yes,
    Later,
    Skip,
}

fn ask(question: &str, hint: &str, may_skip: bool, input: &mut dyn BufRead) -> Answer {
    err!("{question} ");
    loop {
        let mut line = String::new();
        if matches!(input.read_line(&mut line), Ok(0) | Err(_)) {
            errln!("");
            return Answer::Later;
        }
        match line.trim().to_ascii_lowercase().as_str() {
            "" | "y" | "yes" => return Answer::Yes,
            "n" | "no" => return Answer::Later,
            "s" | "skip" if may_skip => return Answer::Skip,
            _ => err!("{hint} "),
        }
    }
}

struct Pending {
    found: mpsc::Receiver<Option<Release>>,
    deadline: Instant,
}

impl Pending {
    fn on_own_thread(releases: String, timeout: Duration) -> Pending {
        let (sender, found) = mpsc::channel();
        std::thread::spawn(move || {
            let release = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .ok()
                .and_then(|runtime| runtime.block_on(latest(&releases, timeout)).ok());
            let _ = sender.send(release);
        });
        Pending {
            found,
            deadline: Instant::now() + timeout,
        }
    }

    fn wait(self) -> Option<Release> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        self.found.recv_timeout(left).ok().flatten()
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Release {
    version: Version,
    tag: String,
}

impl Release {
    /// dist's `dist-manifest.json`. The tag can differ from the version (`v0.2.0`, `0.2.0`).
    fn from_manifest(bytes: &[u8], app: &str) -> Result<Release, String> {
        #[derive(Deserialize)]
        struct Manifest {
            announcement_tag: String,
            releases: Vec<ManifestRelease>,
        }
        #[derive(Deserialize)]
        struct ManifestRelease {
            app_name: String,
            app_version: Version,
        }
        let manifest: Manifest =
            serde_json::from_slice(bytes).map_err(|e| format!("the release manifest: {e}"))?;
        let release = manifest
            .releases
            .into_iter()
            .find(|r| r.app_name == app)
            .ok_or_else(|| format!("the release manifest doesn't list {app}"))?;
        Ok(Release {
            version: release.app_version,
            tag: manifest.announcement_tag,
        })
    }
}

/// GitHub's `latest` skips prereleases, so it answers 404 until there is a stable release.
async fn latest(releases: &str, timeout: Duration) -> Result<Release, UpdateError> {
    let url = format!("{releases}/latest/download/dist-manifest.json");
    let bytes = match download(&url, timeout).await {
        Ok(bytes) => bytes,
        Err(Download::NotFound) => return Err(UpdateError::NoStableRelease { url }),
        Err(Download::Failed(detail)) => return Err(UpdateError::Check(detail)),
    };
    Release::from_manifest(&bytes, APP).map_err(UpdateError::Check)
}

enum Download {
    NotFound,
    Failed(String),
}

async fn download(url: &str, timeout: Duration) -> Result<Vec<u8>, Download> {
    let failed =
        |e: reqwest::Error| Download::Failed(format!("{url}: {}", crate::hub::error::chain(&e)));
    let http = reqwest::Client::builder()
        .user_agent(concat!("valency-cli/", env!("CARGO_PKG_VERSION")))
        .timeout(timeout)
        .build()
        .map_err(failed)?;
    let response = http.get(url).send().await.map_err(failed)?;
    let status = response.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Err(Download::NotFound);
    }
    if !status.is_success() {
        return Err(Download::Failed(format!(
            "{url} answered HTTP {}",
            status.as_u16()
        )));
    }
    Ok(response.bytes().await.map_err(failed)?.to_vec())
}

#[derive(Debug, Deserialize)]
struct Receipt {
    install_prefix: PathBuf,
    #[serde(default)]
    binaries: Vec<String>,
    #[serde(default = "modifies_path")]
    modify_path: bool,
}

fn modifies_path() -> bool {
    true
}

impl Receipt {
    /// Where both installers write it: `$XDG_CONFIG_HOME`, then `~/.config`, or
    /// `%LOCALAPPDATA%` on Windows.
    fn path() -> Option<PathBuf> {
        let var = |name| std::env::var_os(name).filter(|value| !value.is_empty());
        let config = match var("XDG_CONFIG_HOME") {
            Some(dir) => PathBuf::from(dir),
            None if cfg!(windows) => PathBuf::from(var("LOCALAPPDATA")?),
            None => PathBuf::from(var("HOME")?).join(".config"),
        };
        Some(config.join(APP).join(format!("{APP}-receipt.json")))
    }

    /// The flat layout installs into the prefix; the others into its `bin`.
    fn installed(&self, exe: &Path) -> bool {
        let same = |a: &Path, b: &Path| match (fs::canonicalize(a), fs::canonicalize(b)) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        };
        let in_prefix = exe.parent().is_some_and(|dir| {
            same(dir, &self.install_prefix) || same(dir, &self.install_prefix.join("bin"))
        });
        let named = exe
            .file_name()
            .is_some_and(|name| self.binaries.iter().any(|b| name == b.as_str()));
        in_prefix && named
    }
}

pub struct Updater {
    pub current: Version,
    releases: String,
    receipt: Receipt,
    exe: PathBuf,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Updated(Version),
    Latest(Version),
}

impl Updater {
    pub fn for_this_exe() -> Result<Updater, UpdateError> {
        let exe = std::env::current_exe()
            .map_err(|e| UpdateError::Unavailable(format!("it can't find itself: {e}")))?;
        let exe = fs::canonicalize(&exe).unwrap_or(exe);
        let Some(path) = Receipt::path() else {
            let var = if cfg!(windows) {
                "LOCALAPPDATA"
            } else {
                "HOME"
            };
            return Err(unavailable(
                &exe,
                format!("{var} isn't set, so it can't find its install receipt"),
            ));
        };
        Updater::new(&path, exe)
    }

    /// A receipt that names this copy wins; only without one does a package manager's layout
    /// decide what the error says.
    fn new(receipt_path: &Path, exe: PathBuf) -> Result<Updater, UpdateError> {
        let receipt = match fs::read(receipt_path) {
            Ok(bytes) => serde_json::from_slice::<Receipt>(&bytes).map_err(|e| {
                unavailable(
                    &exe,
                    format!(
                        "its install receipt, {}, can't be read: {e}",
                        receipt_path.display()
                    ),
                )
            })?,
            Err(_) => {
                return Err(unavailable(
                    &exe,
                    format!(
                        "there's no install receipt at {}, so the Valency installer didn't \
                         install it",
                        receipt_path.display()
                    ),
                ));
            }
        };
        if !receipt.installed(&exe) {
            return Err(unavailable(
                &exe,
                format!(
                    "this copy is {}, and the Valency installer put its copy in {}",
                    without_verbatim_prefix(&exe),
                    receipt.install_prefix.display()
                ),
            ));
        }
        let releases = std::env::var("VALENCY_RELEASES_URL")
            .ok()
            .filter(|url| !url.is_empty())
            .unwrap_or_else(|| RELEASES.into());
        Ok(Updater {
            current: Version::parse(env!("CARGO_PKG_VERSION"))
                .expect("the crate version is semver"),
            releases: releases.trim_end_matches('/').to_owned(),
            receipt,
            exe,
        })
    }

    pub async fn update(&self) -> Result<Outcome, UpdateError> {
        let release = latest(&self.releases, UPDATE_TIMEOUT).await?;
        if release.version <= self.current {
            return Ok(Outcome::Latest(release.version));
        }
        errln!("Updating valency {} → {}", self.current, release.version);
        let url = format!("{}/download/{}/{INSTALLER}", self.releases, release.tag);
        let script = download(&url, UPDATE_TIMEOUT)
            .await
            .map_err(|err| match err {
                Download::NotFound => UpdateError::Install(format!("{url} answered HTTP 404")),
                Download::Failed(detail) => UpdateError::Install(detail),
            })?;
        self.install(&script)
            .map_err(|e| UpdateError::Install(e.to_string()))?;
        let exe = without_verbatim_prefix(&self.exe);
        match self.installed_version() {
            Some(Ok(installed)) if installed != release.version => Err(UpdateError::Install(
                format!("the installer finished, but {exe} is still valency {installed}"),
            )),
            Some(Err(printed)) => Err(UpdateError::Install(format!(
                "the installer finished, but {exe} --version printed {printed:?}"
            ))),
            _ => Ok(Outcome::Updated(release.version)),
        }
    }

    /// None when the copy can't be run; `Err` with what it printed when that isn't
    /// `valency <version>`.
    fn installed_version(&self) -> Option<Result<Version, String>> {
        let output = std::process::Command::new(&self.exe)
            .arg("--version")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|output| output.status.success())?;
        let printed = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        Some(
            printed
                .strip_prefix("valency ")
                .and_then(|version| Version::parse(version).ok())
                .ok_or(printed),
        )
    }

    async fn update_and_say(&self, then: &str) -> Option<Outcome> {
        let outcome = self.update().await;
        match &outcome {
            Ok(Outcome::Updated(version)) => {
                errln!("Updated valency {} → {version}. {then}", self.current);
            }
            Ok(Outcome::Latest(version)) => errln!("valency {version} is the latest release."),
            Err(err) => errln!("{err}\n{}", err.next().step),
        }
        outcome.ok()
    }

    fn install(&self, script: &[u8]) -> io::Result<()> {
        let aside = if cfg!(windows) {
            Some(move_running_exe_aside(&self.exe)?)
        } else {
            None
        };
        static RUNS: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "valency-{}-{}-{INSTALLER}",
            std::process::id(),
            RUNS.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_file(&path);
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let written = options
            .open(&path)
            .and_then(|mut file| io::Write::write_all(&mut file, script));
        if let Err(err) = written {
            let _ = fs::remove_file(&path);
            return Err(err);
        }
        let mut installer = if cfg!(windows) {
            let mut powershell = std::process::Command::new("powershell");
            powershell.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]);
            powershell
        } else {
            std::process::Command::new("sh")
        };
        installer
            .arg(&path)
            .env("VALENCY_INSTALL_DIR", &self.receipt.install_prefix)
            .stdout(Stdio::from(io::stderr()));
        if !self.receipt.modify_path {
            installer.env("VALENCY_NO_MODIFY_PATH", "1");
        }
        let status = installer.status();
        let _ = fs::remove_file(&path);
        let result = match status {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => Err(io::Error::other(format!(
                "the installer exited with {status}"
            ))),
            Err(e) => Err(io::Error::other(format!("the installer didn't start: {e}"))),
        };
        if let (Err(_), Some(aside)) = (&result, &aside) {
            let _ = fs::rename(aside, &self.exe);
        }
        result
    }
}

fn unavailable(exe: &Path, reason: String) -> UpdateError {
    match Manager::of(exe) {
        Some(manager) => UpdateError::Managed(manager),
        None => UpdateError::Unavailable(reason),
    }
}

/// On Windows, `fs::canonicalize` puts `\\?\` in front of `C:\` and `\\?\UNC\` in place of `\\`.
fn without_verbatim_prefix(path: &Path) -> String {
    let path = path.display().to_string();
    match path.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.to_owned(),
        Some(rest) if rest.starts_with(r"UNC\") => format!(r"\\{}", &rest[4..]),
        _ => path,
    }
}

/// Windows won't overwrite a running executable, but it will rename one.
fn move_running_exe_aside(exe: &Path) -> io::Result<PathBuf> {
    let aside = exe.with_extension("exe.old");
    let staged = exe.with_extension("exe.new");
    fs::copy(exe, &staged)?;
    let _ = fs::remove_file(&aside);
    if let Err(err) = fs::rename(exe, &aside) {
        let _ = fs::remove_file(&staged);
        return Err(err);
    }
    fs::rename(&staged, exe).inspect_err(|_| {
        let _ = fs::rename(&aside, exe);
    })?;
    Ok(aside)
}

#[derive(Debug)]
pub enum UpdateError {
    Unavailable(String),
    Managed(Manager),
    NoStableRelease { url: String },
    Check(String),
    Install(String),
}

impl UpdateError {
    pub fn code(&self) -> &'static str {
        match self {
            UpdateError::Unavailable(_) | UpdateError::Managed(_) => "upgrade_unavailable",
            UpdateError::NoStableRelease { .. } => "no_stable_release",
            UpdateError::Check(_) => "update_check_failed",
            UpdateError::Install(_) => "update_failed",
        }
    }

    pub fn next(&self) -> crate::next::Next {
        match self {
            UpdateError::Managed(manager) => manager.next(),
            _ => crate::next::for_code(self.code(), None),
        }
    }
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let code = self.code();
        match self {
            UpdateError::Unavailable(reason) => {
                write!(f, "valency can't update itself: {reason} ({code}).")
            }
            UpdateError::Managed(manager) => write!(
                f,
                "valency can't update itself: {} installed it. {} ({code}).",
                manager.name(),
                manager.instead()
            ),
            UpdateError::NoStableRelease { url } => write!(
                f,
                "valency upgrade moves only to stable releases, and github.com has no stable \
                 release of valency with a release manifest yet ({code}): {url} answered HTTP 404."
            ),
            UpdateError::Check(detail) => {
                write!(
                    f,
                    "Couldn't find the latest release of valency ({code}): {detail}"
                )
            }
            UpdateError::Install(detail) => write!(f, "The update failed ({code}): {detail}"),
        }
    }
}

#[cfg(test)]
mod tests;
