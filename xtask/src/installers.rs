//! Has the installers that dist generates also install the agent skills. dist has no hook for a
//! step after the install, so this adds one to the scripts it wrote.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use clap::ValueEnum;

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum Kind {
    Shell,
    Powershell,
}

struct Installer {
    kind: Kind,
    file: &'static str,
    /// The line dist prints once the binary is in place.
    after: &'static str,
    step: &'static str,
}

const INSTALLERS: [Installer; 2] = [
    Installer {
        kind: Kind::Shell,
        file: "valency-installer.sh",
        after: "    say \"everything's installed!\"\n",
        step: r#"
    # Added by `cargo xtask installer-skills`. A failure here leaves valency installed.
    if [ "${VALENCY_NO_SKILLS:-0}" = "0" ] && [ -z "$UNMANAGED_INSTALL" ]; then
        if _skills="$("$_install_dir/valency" skill install --from-installer </dev/null 2>&1)"; then
            say "$_skills"
        else
            warn "$_skills"
            warn "valency is installed, but its agent skills aren't. To add them, run: valency skill install --global"
        fi
    fi
"#,
    },
    // The step doesn't redirect stderr: under Windows PowerShell 5.1, that turns a program's
    // messages into errors.
    Installer {
        kind: Kind::Powershell,
        file: "valency-installer.ps1",
        after: "  Write-Information \"everything's installed!\"\n",
        step: r#"
  # Added by `cargo xtask installer-skills`. A failure here leaves valency installed.
  if (-not $unmanaged_install -and (-not $env:VALENCY_NO_SKILLS -or $env:VALENCY_NO_SKILLS -eq "0")) {
    $skills_installed = $false
    try {
      & (Join-Path "$dest_dir" "valency.exe") skill install --from-installer
      $skills_installed = $LASTEXITCODE -eq 0
    } catch {
      Write-Warning "$_"
    }
    if (-not $skills_installed) {
      Write-Warning "valency is installed, but its agent skills aren't. To add them, run: valency skill install --global"
    }
  }

"#,
    },
];

pub fn add_skills(dir: &Path, only: Option<Kind>) -> Result<()> {
    for installer in INSTALLERS
        .iter()
        .filter(|installer| only.is_none_or(|kind| installer.kind == kind))
    {
        let path = dir.join(installer.file);
        let script =
            fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        fs::write(&path, installer.with_step(&script)?)?;
    }
    Ok(())
}

impl Installer {
    /// Fails when dist's script has changed, so a release can't quietly lose the step.
    fn with_step(&self, script: &str) -> Result<String> {
        ensure!(
            !script.contains(self.step),
            "{} has the step already",
            self.file
        );
        // The PowerShell script can have CRLF line endings.
        let crlf = script.contains("\r\n");
        let script = script.replace("\r\n", "\n");
        let found = script.matches(self.after).count();
        ensure!(
            found == 1,
            "{} has {found} lines that say everything's installed; expected 1. Update \
             xtask/src/installers.rs for this version of dist",
            self.file
        );
        let changed = script.replacen(self.after, &format!("{}{}", self.after, self.step), 1);
        Ok(if crlf {
            changed.replace('\n', "\r\n")
        } else {
            changed
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_step_follows_the_line_that_ends_the_install() {
        for installer in &INSTALLERS {
            let script = format!("before\n{}after\n", installer.after);
            assert_eq!(
                installer.with_step(&script).unwrap(),
                format!("before\n{}{}after\n", installer.after, installer.step)
            );
        }
    }

    #[test]
    fn crlf_line_endings_stay() {
        let installer = &INSTALLERS[1];
        let script = format!("before\n{}after\n", installer.after).replace('\n', "\r\n");
        let changed = installer.with_step(&script).unwrap();
        assert!(changed.contains("--from-installer\r\n"));
        assert!(!changed.replace("\r\n", "").contains('\n'));
    }

    #[test]
    fn a_script_without_the_line_or_with_the_step_is_refused() {
        for installer in &INSTALLERS {
            assert!(installer.with_step("another script\n").is_err());
            let once = installer.with_step(installer.after).unwrap();
            assert!(installer.with_step(&once).is_err());
        }
    }

    #[test]
    fn both_steps_run_a_command_the_cli_has() {
        let cli = include_str!("../../src/cli.rs");
        assert!(cli.contains("from_installer: bool"));
        for installer in &INSTALLERS {
            assert!(installer.step.contains("skill install --from-installer"));
            assert!(installer.step.contains("VALENCY_NO_SKILLS"));
        }
    }

    #[test]
    fn filtering_patches_one_installer_while_default_requires_both() {
        let dir = tempfile::tempdir().unwrap();
        let sh = dir.path().join(INSTALLERS[0].file);
        let ps1 = dir.path().join(INSTALLERS[1].file);

        fs::write(&sh, INSTALLERS[0].after).unwrap();
        assert!(add_skills(dir.path(), None).is_err());

        fs::write(&sh, INSTALLERS[0].after).unwrap();
        add_skills(dir.path(), Some(Kind::Shell)).unwrap();
        assert!(
            fs::read_to_string(&sh)
                .unwrap()
                .contains("--from-installer")
        );
        assert!(!ps1.exists());

        fs::write(&ps1, INSTALLERS[1].after).unwrap();
        add_skills(dir.path(), Some(Kind::Powershell)).unwrap();
        assert!(
            fs::read_to_string(&ps1)
                .unwrap()
                .contains("--from-installer")
        );

        fs::write(&sh, INSTALLERS[0].after).unwrap();
        fs::write(&ps1, INSTALLERS[1].after).unwrap();
        add_skills(dir.path(), None).unwrap();
        assert!(
            fs::read_to_string(&sh)
                .unwrap()
                .contains("--from-installer")
        );
        assert!(
            fs::read_to_string(&ps1)
                .unwrap()
                .contains("--from-installer")
        );
    }
}
