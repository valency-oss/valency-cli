use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::json;

use crate::cli::CliError;
use crate::output::{self, errln, outln};

const FILES: &[(&str, &str)] = &[
    ("SKILL.md", include_str!("../../skills/valency/SKILL.md")),
    (
        "references/answers.md",
        include_str!("../../skills/valency/references/answers.md"),
    ),
    (
        "references/errors.md",
        include_str!("../../skills/valency/references/errors.md"),
    ),
];

const VERSION_STAMP: &str = "{{CLI_VERSION}}";

const AGENT_SKILL_DIRS: [[&str; 2]; 2] = [[".agents", "skills"], [".claude", "skills"]];

pub enum Scope {
    Project,
    Global,
}

fn files() -> impl Iterator<Item = (&'static str, String)> {
    FILES.iter().map(|&(path, text)| {
        let text = if path == "SKILL.md" {
            text.replace(VERSION_STAMP, env!("CARGO_PKG_VERSION"))
        } else {
            text.to_owned()
        };
        (path, text)
    })
}

pub fn print(json: bool) -> Result<(), CliError> {
    if json {
        let files: serde_json::Map<_, _> = files()
            .map(|(path, text)| (path.to_owned(), text.into()))
            .collect();
        outln!("{}", json!({ "files": files }));
        return Ok(());
    }
    let mut out = String::new();
    for (path, text) in files() {
        if path != "SKILL.md" {
            out += &format!("\n<!-- {path} -->\n\n");
        }
        out += &text;
    }
    output::stdout(format_args!("{out}"));
    Ok(())
}

pub fn install(scope: Scope, json: bool) -> Result<(), CliError> {
    let base = match scope {
        Scope::Project => PathBuf::from("."),
        Scope::Global => std::env::home_dir().ok_or_else(|| CliError::SkillInstall {
            path: PathBuf::from("~"),
            source: io::Error::new(io::ErrorKind::NotFound, "the home folder isn't set"),
        })?,
    };
    let mut installed = Vec::new();
    for [agent, skills] in AGENT_SKILL_DIRS {
        let target = base.join(agent).join(skills).join("valency");
        replace_with_skill(&target).map_err(|source| CliError::SkillInstall {
            path: target.clone(),
            source,
        })?;
        installed.push(match scope {
            Scope::Project => target.strip_prefix(".").unwrap_or(&target).to_owned(),
            Scope::Global => target,
        });
    }
    let shown: Vec<String> = installed.iter().map(|p| p.display().to_string()).collect();
    errln!(
        "Installed the Valency skill for your agents: {}",
        shown.join(", ")
    );
    if json {
        outln!("{}", json!({ "status": "installed", "paths": shown }));
    }
    Ok(())
}

fn replace_with_skill(target: &Path) -> io::Result<()> {
    match fs::symlink_metadata(target) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(target)?,
        Ok(_) => {
            fs::remove_file(target).or_else(|first| fs::remove_dir(target).map_err(|_| first))?
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    for (path, text) in files() {
        let dest = target.join(path);
        fs::create_dir_all(dest.parent().expect("a file in the skill folder"))?;
        fs::write(dest, text)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use clap::{Command, CommandFactory};

    use super::*;
    use crate::cli::Cli;

    const SKILL_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/skills/valency");

    fn skill_md() -> &'static str {
        FILES[0].1
    }

    #[test]
    fn embeds_every_file_in_the_skill_folder() {
        fn walk(dir: &Path, root: &Path, out: &mut BTreeSet<String>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, root, out);
                } else {
                    let rel = path.strip_prefix(root).unwrap();
                    let parts: Vec<_> = rel.iter().map(|p| p.to_str().unwrap()).collect();
                    out.insert(parts.join("/"));
                }
            }
        }
        let mut on_disk = BTreeSet::new();
        walk(Path::new(SKILL_DIR), Path::new(SKILL_DIR), &mut on_disk);
        let embedded: BTreeSet<String> = FILES.iter().map(|(p, _)| p.to_string()).collect();
        assert_eq!(embedded, on_disk);
    }

    #[test]
    fn frontmatter_follows_the_agent_skills_rules() {
        let rest = skill_md().strip_prefix("---\n").expect("frontmatter first");
        let (front, body) = rest.split_once("\n---\n").expect("frontmatter closes");
        let value = |key: &str| {
            front
                .lines()
                .find_map(|line| line.strip_prefix(&format!("{key}: ")))
                .unwrap_or_else(|| panic!("frontmatter has no {key}"))
        };
        assert_eq!(value("name"), "valency", "name matches the folder");
        let description = value("description");
        assert!(!description.is_empty() && description.chars().count() <= 1024);
        assert!(front.contains(&format!("  cli_version: \"{VERSION_STAMP}\"")));
        assert!(
            body.lines().count() < 500,
            "SKILL.md's body is over 500 lines"
        );
    }

    #[test]
    fn the_version_is_stamped_into_skill_md() {
        let stamped: Vec<_> = files().collect();
        assert!(
            stamped[0]
                .1
                .contains(&format!("cli_version: \"{}\"", env!("CARGO_PKG_VERSION")))
        );
        for (path, text) in &stamped {
            assert!(!text.contains(VERSION_STAMP), "{path}");
        }
    }

    #[test]
    fn every_relative_link_resolves_to_an_embedded_file() {
        let embedded: BTreeSet<&str> = FILES.iter().map(|(p, _)| *p).collect();
        let mut links = 0;
        for (path, text) in FILES {
            let dir = Path::new(path).parent().unwrap();
            for target in text.split("](").skip(1).filter_map(|s| s.split(')').next()) {
                if target.contains("://") {
                    continue;
                }
                let resolved = dir.join(target);
                let parts: Vec<_> = resolved.iter().map(|p| p.to_str().unwrap()).collect();
                assert!(
                    embedded.contains(parts.join("/").as_str()),
                    "{path} links to {target}"
                );
                links += 1;
            }
        }
        assert!(links > 0);
    }

    #[test]
    fn the_answers_example_is_an_answers_file_init_accepts() {
        let answers_md = FILES
            .iter()
            .find(|(p, _)| *p == "references/answers.md")
            .unwrap()
            .1;
        let example = answers_md
            .split_once("```json\n")
            .and_then(|(_, rest)| rest.split_once("```"))
            .expect("a json example")
            .0;
        let answers: crate::answers::Answers = serde_json::from_str(example).unwrap();
        assert!(answers.hub.is_none());
        assert!(matches!(
            answers.ai,
            crate::answers::AiUse::Contributors(ref c) if c.len() == 1
        ));
    }

    fn invocations(text: &str) -> Vec<String> {
        let mut found = Vec::new();
        let mut in_block = false;
        for line in text.lines() {
            if line.trim_start().starts_with("```") {
                in_block = !in_block;
                continue;
            }
            if in_block {
                if line.trim_start().starts_with("valency ") {
                    found.push(line.trim().to_owned());
                }
                continue;
            }
            for (i, span) in line.split('`').enumerate() {
                if i % 2 == 1 && span.starts_with("valency ") {
                    found.push(span.to_owned());
                }
            }
        }
        found
    }

    fn check_invocation(root: &Command, line: &str) -> Result<(), String> {
        let globals: Vec<_> = root.get_arguments().filter(|a| a.is_global_set()).collect();
        let mut command = root;
        let mut words = line.split_whitespace().skip(1);
        while let Some(word) = words.next() {
            if let Some(long) = word.strip_prefix("--") {
                let arg = command
                    .get_arguments()
                    .chain(globals.iter().copied())
                    .find(|a| a.get_long() == Some(long))
                    .ok_or_else(|| {
                        format!("`{line}`: `valency {}` has no --{long}", command.get_name())
                    })?;
                if arg.get_action().takes_values()
                    && !matches!(words.next(), Some(value) if !value.starts_with("--"))
                {
                    return Err(format!("`{line}`: --{long} needs a value"));
                }
            } else if let Some(sub) = command.find_subcommand(word) {
                command = sub;
            } else if command.get_positionals().next().is_none() {
                return Err(format!(
                    "`{line}`: `{word}` isn't a subcommand of `{}`",
                    command.get_name()
                ));
            }
        }
        Ok(())
    }

    #[test]
    fn every_command_in_the_skill_exists_with_its_flags() {
        let mut root = Cli::command();
        root.build();
        let lines: Vec<String> = FILES.iter().flat_map(|(_, t)| invocations(t)).collect();
        assert!(lines.contains(&"valency submit --yes --json --wait 90s".to_owned()));
        let errors: Vec<String> = lines
            .iter()
            .filter_map(|line| check_invocation(&root, line).err())
            .collect();
        assert!(errors.is_empty(), "{errors:#?}");
    }

    #[test]
    fn every_flag_the_skill_names_on_its_own_exists() {
        fn longs(command: &Command, out: &mut BTreeSet<String>) {
            out.extend(
                command
                    .get_arguments()
                    .filter_map(|a| a.get_long())
                    .map(String::from),
            );
            for sub in command.get_subcommands() {
                longs(sub, out);
            }
        }
        let mut root = Cli::command();
        root.build();
        let mut known = BTreeSet::new();
        longs(&root, &mut known);
        let named: Vec<&str> = FILES
            .iter()
            .flat_map(|(_, text)| text.split('`').skip(1).step_by(2))
            .filter_map(|span| span.strip_prefix("--"))
            .filter(|flag| !flag.contains(' '))
            .collect();
        assert!(
            named.contains(&"answers") && named.contains(&"yes"),
            "{named:?}"
        );
        let missing: Vec<_> = named.iter().filter(|f| !known.contains(**f)).collect();
        assert!(missing.is_empty(), "no such flag: {missing:?}");
    }

    #[test]
    fn the_command_check_refuses_what_the_cli_lacks() {
        let mut root = Cli::command();
        root.build();
        for line in [
            "valency publish",
            "valency submit --approve",
            "valency submit --wait",
            "valency init answers.json",
            "valency skill install --everywhere",
            "valency submit --wait --typo",
        ] {
            assert!(check_invocation(&root, line).is_err(), "{line}");
        }
        for line in [
            "valency skill install --global",
            "valency init --answers - --yes --json",
        ] {
            assert_eq!(check_invocation(&root, line), Ok(()), "{line}");
        }
    }

    fn documented_codes(text: &str) -> Vec<&str> {
        text.lines()
            .filter_map(|line| line.strip_prefix("| `")?.split_once("` |"))
            .map(|(code, _)| code)
            .filter(|code| {
                code.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            })
            .collect()
    }

    const LANDING_IN_OPEN_PRS: &[&str] = &[
        "valency_toml_missing",
        "valency_toml_invalid",
        "valency_toml_unreadable",
        "valency_toml_unwritable",
        "rate_limited",
        "confirmation_needed",
        "declined",
        "upload_failed",
        "hub_pointer_not_found",
        "submission_state_unknown",
        "not_a_terminal",
        "valency_toml_exists",
        "hub_work_invalid",
        "not_attested",
        "cancelled",
        "prompt_failed",
        "answers_unreadable",
        "authors_book_failed",
    ];

    fn sent_by_hub_or_cli(code: &str, contract: &str, source: &str) -> bool {
        contract.contains(&format!("`{code}`")) || source.contains(&format!("\"{code}\""))
    }

    fn cli_source() -> String {
        fn walk(dir: &Path, out: &mut String) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs")
                    && !path.ends_with("hub/wire.rs")
                    && !path.ends_with("commands/skill.rs")
                {
                    *out += &fs::read_to_string(&path).unwrap();
                }
            }
        }
        let mut out = String::new();
        walk(
            Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src")),
            &mut out,
        );
        out
    }

    #[test]
    fn every_error_code_in_the_skill_is_one_hub_or_the_cli_sends() {
        let contract = include_str!("../../contract/cli_v1.openapi.json");
        let source = cli_source();
        let errors_md = FILES
            .iter()
            .find(|(p, _)| *p == "references/errors.md")
            .unwrap()
            .1;
        let codes = documented_codes(errors_md);
        assert!(codes.contains(&"cli_token_missing") && codes.contains(&"file_too_large"));
        let unknown: Vec<_> = codes
            .into_iter()
            .filter(|code| {
                !sent_by_hub_or_cli(code, contract, &source) && !LANDING_IN_OPEN_PRS.contains(code)
            })
            .collect();
        assert!(
            unknown.is_empty(),
            "not sent by Hub or the CLI: {unknown:?}"
        );
        assert!(!sent_by_hub_or_cli("skill_typo_code", contract, &source));
    }

    #[test]
    fn codes_still_landing_are_not_in_the_cli_yet() {
        let contract = include_str!("../../contract/cli_v1.openapi.json");
        let source = cli_source();
        let landed: Vec<_> = LANDING_IN_OPEN_PRS
            .iter()
            .filter(|code| sent_by_hub_or_cli(code, contract, &source))
            .collect();
        assert!(
            landed.is_empty(),
            "remove these from LANDING_IN_OPEN_PRS now that the CLI sends them: {landed:?}"
        );
    }
}
