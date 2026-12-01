use std::fs;
use std::path::{Component, Path};

use crate::next::{Next, Who};

/// A package manager that installed this copy. It, not `valency upgrade`, updates the copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Manager {
    Homebrew,
    Nix,
    UvTool,
    Uvx,
    Pipx,
    UvPip,
    Pip,
}

impl Manager {
    /// `exe` is canonical, so a link in `~/.local/bin` or a Homebrew `bin` has already led to
    /// the copy in the manager's own folder.
    pub fn of(exe: &Path) -> Option<Manager> {
        let names: Vec<&str> = exe
            .components()
            .filter_map(|c| match c {
                Component::Normal(name) => name.to_str(),
                _ => None,
            })
            .collect();
        let follows = |pair: &[&str]| {
            names.windows(pair.len()).any(|window| {
                window
                    .iter()
                    .zip(pair)
                    .all(|(a, b)| a.eq_ignore_ascii_case(b))
            })
        };
        if exe.starts_with("/nix/store") {
            return Some(Manager::Nix);
        }
        if follows(&["Cellar", "valency"]) {
            return Some(Manager::Homebrew);
        }
        let installer = python_installer(exe)?;
        let prefix = exe.parent()?.parent()?;
        // pipx writes INSTALLER "uv" when it installs through uv, so its own file decides first.
        Some(if prefix.join("pipx_metadata.json").is_file() {
            Manager::Pipx
        } else if prefix.join("uv-receipt.toml").is_file() {
            Manager::UvTool
        } else if installer == "uv" && follows(&["archive-v0"]) {
            // uvx runs from an environment in uv's cache, not one the user made.
            Manager::Uvx
        } else if installer == "uv" {
            Manager::UvPip
        } else {
            Manager::Pip
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Manager::Homebrew => "Homebrew",
            Manager::Nix => "Nix",
            Manager::UvTool | Manager::Uvx | Manager::UvPip => "uv",
            Manager::Pipx => "pipx",
            Manager::Pip => "pip",
        }
    }

    /// What to do instead of `valency upgrade`. Nix has no one command: a profile, a flake or
    /// Home Manager may own the copy.
    pub fn instead(self) -> &'static str {
        match self {
            Manager::Homebrew => "Run brew upgrade valency instead",
            Manager::Nix => {
                "Update it through Nix instead, for example with nix profile upgrade valency-cli"
            }
            Manager::UvTool => "Run uv tool upgrade valency instead",
            Manager::Uvx => "Run uvx valency@latest instead",
            Manager::Pipx => "Run pipx upgrade valency instead",
            Manager::UvPip => "Run uv pip install --upgrade valency instead",
            Manager::Pip => "Run python -m pip install --upgrade valency instead",
        }
    }

    pub fn next(self) -> Next {
        let step = match self {
            Manager::Homebrew => "Run brew upgrade valency.",
            Manager::Nix => {
                "Update valency through Nix: run nix profile upgrade valency-cli, or update the flake \
                 or Home Manager configuration that installs it."
            }
            Manager::UvTool => "Run uv tool upgrade valency.",
            Manager::Uvx => "Run uvx valency@latest to use the latest release.",
            Manager::Pipx => "Run pipx upgrade valency.",
            Manager::UvPip => {
                "Run uv pip install --upgrade valency in the environment that has valency."
            }
            Manager::Pip => {
                "Run python -m pip install --upgrade valency with the Python that installed it."
            }
        };
        Next {
            step,
            retry: false,
            who: Who::Researcher,
        }
    }
}

/// A wheel puts the binary in its environment's scripts folder, `<prefix>/bin` or
/// `<prefix>\Scripts`; its `valency-*.dist-info` is in that prefix's site-packages, and the
/// dist-info's `INSTALLER` names the tool that wrote it. Its `RECORD` must list this copy: the
/// `valency 0.0.1` placeholder on PyPI has a dist-info but no binary.
fn python_installer(exe: &Path) -> Option<String> {
    let prefix = exe.parent()?.parent()?;
    let lib = |dir: &str| {
        fs::read_dir(prefix.join(dir))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.to_ascii_lowercase().starts_with("python"))
            })
            .flat_map(|entry| {
                ["site-packages", "dist-packages"].map(|packages| entry.path().join(packages))
            })
            .collect::<Vec<_>>()
    };
    let site_packages = lib("lib").into_iter().chain([
        prefix.join("Lib").join("site-packages"),
        prefix.join("site-packages"),
    ]);
    site_packages
        .flat_map(|dir| fs::read_dir(dir).into_iter().flatten().flatten())
        .filter(|entry| {
            entry.file_name().to_str().is_some_and(|name| {
                let name = name.to_ascii_lowercase();
                name.starts_with("valency-") && name.ends_with(".dist-info")
            })
        })
        .find(|dist_info| records(&dist_info.path(), exe))
        .map(|dist_info| {
            fs::read_to_string(dist_info.path().join("INSTALLER"))
                .map(|installer| installer.trim().to_owned())
                .unwrap_or_default()
        })
}

fn records(dist_info: &Path, exe: &Path) -> bool {
    let Some(name) = exe.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    fs::read_to_string(dist_info.join("RECORD")).is_ok_and(|record| {
        record.lines().any(|line| {
            let path = line.split(',').next().unwrap_or_default();
            path.rsplit(['/', '\\'])
                .next()
                .is_some_and(|file| file.eq_ignore_ascii_case(name))
        })
    })
}
