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

/// Whether this run may check for a new version and ask about it.
pub struct Gate {
    daily: bool,
}

impl Gate {
    pub fn of(cli: &Cli) -> Gate {
        Gate::decide(cli, &env_set, at_terminal())
    }

    fn decide(cli: &Cli, set: &dyn Fn(&str) -> bool, terminal: bool) -> Gate {
        let command_may_ask = !matches!(
            cli.command,
            Command::Skill { .. }
                | Command::SelfManage { .. }
                | Command::Init {
                    answers: Some(_),
                    ..
                }
        );
        Gate {
            daily: may_ask(cli.json, cli.command.yes(), set, terminal)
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
    io::stdin().is_terminal() && io::stderr().is_terminal()
}

/// Asks about a newer version before the command, and checks for one while it runs.
pub async fn around(gate: Gate, command: impl Future<Output = Exit>) -> Exit {
    match gate.daily.then(Daily::from_env).flatten() {
        Some(daily) => {
            let input = Box::new(io::stdin().lock());
            daily.around(Timestamp::now(), input, command).await
        }
        None => command.await,
    }
}

/// Hub refused this version (426). Offers to update when someone can answer.
pub async fn offer_after_426(json: bool, yes: bool) {
    if !may_ask(json, yes, &env_set, at_terminal()) {
        return;
    }
    if let Ok(updater) = Updater::for_this_exe() {
        offer(&updater, &mut io::stdin().lock()).await;
    }
}

async fn offer(updater: &Updater, input: &mut dyn BufRead) {
    let hint = "Type y to update now, or n to stop:";
    if ask("Update now? [Y/n]", hint, false, input) == Answer::Yes {
        updater.update_and_say("Run the command again.").await;
    }
}

struct Daily {
    updater: Updater,
    cache: PathBuf,
    timeout: Duration,
}

impl Daily {
    /// Only for a copy the Valency installer put in place, which `self update` can replace.
    fn from_env() -> Option<Daily> {
        Some(Daily {
            updater: Updater::for_this_exe().ok()?,
            cache: crate::config::file("update-check.json").ok()?,
            timeout: CHECK_TIMEOUT,
        })
    }

    /// Takes the input to drop it before the command runs, which may read stdin itself.
    async fn around(
        &self,
        now: Timestamp,
        mut input: Box<dyn BufRead>,
        command: impl Future<Output = Exit>,
    ) -> Exit {
        let pending = self.start_check(now);
        let answer = self.prompt(now, &mut *input);
        drop(input);
        if answer == Some(Answer::Yes)
            && self
                .updater
                .update_and_say("Run the command again to use it.")
                .await
        {
            return Exit::Incomplete;
        }
        let exit = command.await;
        if let Some(pending) = pending {
            self.finish(pending);
        }
        exit
    }

    /// Claims today's check in the cache before fetching, so a check that fails or is cut
    /// short still counts as the day's one.
    fn start_check(&self, now: Timestamp) -> Option<Pending> {
        let mut cache = Cache::load(&self.cache);
        if !cache.due(now) {
            return None;
        }
        cache.checked_at = Some(now);
        cache.save(&self.cache).ok()?;
        Some(Pending::spawn(self.updater.releases.clone(), self.timeout))
    }

    fn finish(&self, pending: Pending) {
        if let Some(release) = pending.wait() {
            let mut cache = Cache::load(&self.cache);
            cache.latest = Some(release.version);
            let _ = cache.save(&self.cache);
        }
    }

    fn prompt(&self, now: Timestamp, input: &mut dyn BufRead) -> Option<Answer> {
        let mut cache = Cache::load(&self.cache);
        let current = &self.updater.current;
        let latest = cache.offer(current)?;
        let question = format!(
            "A new version of valency is available: {current} → {latest}. Update now? [Y/n/s]"
        );
        let hint =
            format!("Type y to update now, n to be asked again tomorrow, or s to skip {latest}:");
        let answer = ask(&question, &hint, true, input);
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

    /// The version to ask about: newer than this one, not skipped, and not asked about since
    /// the last check.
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
    /// On a thread of its own, so a command that blocks its thread on a prompt doesn't stall
    /// the check.
    fn spawn(releases: String, timeout: Duration) -> Pending {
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

async fn latest(releases: &str, timeout: Duration) -> Result<Release, String> {
    let bytes = download(
        &format!("{releases}/latest/download/dist-manifest.json"),
        timeout,
    )
    .await?;
    Release::from_manifest(&bytes, APP)
}

async fn download(url: &str, timeout: Duration) -> Result<Vec<u8>, String> {
    let failed = |e: reqwest::Error| format!("{url}: {}", crate::hub::error::chain(&e));
    let http = reqwest::Client::builder()
        .user_agent(concat!("valency-cli/", env!("CARGO_PKG_VERSION")))
        .timeout(timeout)
        .build()
        .map_err(failed)?;
    let response = http.get(url).send().await.map_err(failed)?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("{url} answered HTTP {}", status.as_u16()));
    }
    Ok(response.bytes().await.map_err(failed)?.to_vec())
}

/// What dist's installer records in `valency-receipt.json`.
#[derive(Debug, Deserialize)]
struct Receipt {
    install_prefix: PathBuf,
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
        exe.parent().is_some_and(|dir| {
            same(dir, &self.install_prefix) || same(dir, &self.install_prefix.join("bin"))
        })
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
        let path = Receipt::path().ok_or_else(|| {
            UpdateError::Unavailable("HOME isn't set, so it can't find its install receipt".into())
        })?;
        let exe = std::env::current_exe()
            .map_err(|e| UpdateError::Unavailable(format!("it can't find itself: {e}")))?;
        Updater::new(&path, exe)
    }

    fn new(receipt_path: &Path, exe: PathBuf) -> Result<Updater, UpdateError> {
        let receipt = match fs::read(receipt_path) {
            Ok(bytes) => serde_json::from_slice::<Receipt>(&bytes).map_err(|e| {
                UpdateError::Unavailable(format!(
                    "its install receipt, {}, can't be read: {e}",
                    receipt_path.display()
                ))
            })?,
            Err(_) => {
                return Err(UpdateError::Unavailable(format!(
                    "there's no install receipt at {}, so the Valency installer didn't install it",
                    receipt_path.display()
                )));
            }
        };
        if !receipt.installed(&exe) {
            return Err(UpdateError::Unavailable(format!(
                "this copy is {}, and the Valency installer put its copy in {}",
                exe.display(),
                receipt.install_prefix.display()
            )));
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

    /// Re-runs the latest release's installer into the directory the receipt names.
    pub async fn update(&self) -> Result<Outcome, UpdateError> {
        let release = latest(&self.releases, UPDATE_TIMEOUT)
            .await
            .map_err(UpdateError::Check)?;
        if release.version <= self.current {
            return Ok(Outcome::Latest(release.version));
        }
        errln!("Updating valency {} → {}", self.current, release.version);
        let url = format!("{}/download/{}/{INSTALLER}", self.releases, release.tag);
        let script = download(&url, UPDATE_TIMEOUT)
            .await
            .map_err(UpdateError::Install)?;
        self.install(&script)
            .map_err(|e| UpdateError::Install(e.to_string()))?;
        Ok(Outcome::Updated(release.version))
    }

    /// Prints the outcome; true when the new version is installed.
    async fn update_and_say(&self, then: &str) -> bool {
        match self.update().await {
            Ok(Outcome::Updated(version)) => {
                errln!("Updated valency {} → {version}. {then}", self.current);
                true
            }
            Ok(Outcome::Latest(version)) => {
                errln!("valency {version} is the latest release.");
                false
            }
            Err(err) => {
                errln!("{err}");
                false
            }
        }
    }

    fn install(&self, script: &[u8]) -> io::Result<()> {
        static RUNS: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "valency-{}-{}-{INSTALLER}",
            std::process::id(),
            RUNS.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_file(&path);
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .and_then(|mut file| io::Write::write_all(&mut file, script))?;
        // Windows won't overwrite a running executable, but it will rename one. The copy
        // left in its place keeps valency installed if the update is cut short.
        if cfg!(windows) {
            let aside = self.exe.with_extension("exe.old");
            let _ = fs::remove_file(&aside);
            fs::rename(&self.exe, &aside)?;
            fs::copy(&aside, &self.exe)?;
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
        match status {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => Err(io::Error::other(format!(
                "the installer exited with {status}"
            ))),
            Err(e) => Err(io::Error::other(format!("the installer didn't start: {e}"))),
        }
    }
}

#[derive(Debug)]
pub enum UpdateError {
    /// Not installed by the Valency installer, or not this copy.
    Unavailable(String),
    /// The latest release couldn't be found.
    Check(String),
    Install(String),
}

impl UpdateError {
    pub fn code(&self) -> &'static str {
        match self {
            UpdateError::Unavailable(_) => "self_update_unavailable",
            UpdateError::Check(_) => "update_check_failed",
            UpdateError::Install(_) => "update_failed",
        }
    }
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let code = self.code();
        match self {
            UpdateError::Unavailable(reason) => write!(
                f,
                "valency can't update itself: {reason} ({code}). \
                 Update it the way you installed it."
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
