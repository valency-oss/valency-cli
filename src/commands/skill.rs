use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::json;

use crate::cli::CliError;
use crate::output::{self, errln, outln};

struct Skill {
    name: &'static str,
    files: &'static [(&'static str, &'static str)],
}

const SKILLS: [Skill; 2] = [
    Skill {
        name: "valency",
        files: &[
            ("SKILL.md", include_str!("../../skills/valency/SKILL.md")),
            (
                "references/reviews.md",
                include_str!("../../skills/valency/references/reviews.md"),
            ),
            (
                "references/uploads.md",
                include_str!("../../skills/valency/references/uploads.md"),
            ),
        ],
    },
    Skill {
        name: "valency-review-loop",
        files: &[(
            "SKILL.md",
            include_str!("../../skills/valency-review-loop/SKILL.md"),
        )],
    },
];

const VERSION_STAMP: &str = "{{CLI_VERSION}}";

const AGENT_SKILL_DIRS: [[&str; 2]; 2] = [[".agents", "skills"], [".claude", "skills"]];

pub fn installed_in(root: &Path) -> bool {
    AGENT_SKILL_DIRS
        .iter()
        .any(|[agent, skills]| root.join(agent).join(skills).join("valency").exists())
}

/// Whether the agents have the skills for every project, as the release installer leaves them.
pub fn installed_globally() -> bool {
    std::env::home_dir().is_some_and(|home| installed_in(&home))
}

pub enum Scope {
    Project,
    Global,
    /// `Global`, run by the release installer. Nobody asked for it by name, so it replaces only
    /// what valency installed.
    Installer,
}

impl Skill {
    fn files(&self) -> impl Iterator<Item = (&'static str, String)> {
        self.files.iter().map(|&(path, text)| {
            let text = if path == "SKILL.md" {
                text.replace(VERSION_STAMP, env!("CARGO_PKG_VERSION"))
            } else {
                text.to_owned()
            };
            (path, text)
        })
    }
}

/// Every skill's files as `valency skill` names them. The first skill's paths stay bare, as they
/// were when it was the only one; another skill's start with its folder.
fn printed_files() -> impl Iterator<Item = (String, String)> {
    SKILLS.iter().enumerate().flat_map(|(i, skill)| {
        skill.files().map(move |(path, text)| match i {
            0 => (path.to_owned(), text),
            _ => (format!("{}/{path}", skill.name), text),
        })
    })
}

pub fn print(json: bool) -> Result<(), CliError> {
    if json {
        let files: serde_json::Map<_, _> = printed_files()
            .map(|(path, text)| (path, text.into()))
            .collect();
        outln!("{}", json!({ "files": files }));
        return Ok(());
    }
    let mut out = String::new();
    for (path, text) in printed_files() {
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
        Scope::Global | Scope::Installer => {
            std::env::home_dir().ok_or_else(|| CliError::SkillInstall {
                path: PathBuf::from("~"),
                source: io::Error::new(io::ErrorKind::NotFound, "the home folder isn't set"),
            })?
        }
    };
    let mut installed = Vec::new();
    let mut kept = Vec::new();
    for [agent, skills] in AGENT_SKILL_DIRS {
        for skill in &SKILLS {
            let target = base.join(agent).join(skills).join(skill.name);
            if matches!(scope, Scope::Installer) && !free_or_ours(&target) {
                kept.push(target.display().to_string());
                continue;
            }
            replace_with_skill(&target, skill).map_err(|source| CliError::SkillInstall {
                path: target.clone(),
                source,
            })?;
            installed.push(match scope {
                Scope::Project => target.strip_prefix(".").unwrap_or(&target).to_owned(),
                Scope::Global | Scope::Installer => target,
            });
        }
    }
    let shown: Vec<String> = installed.iter().map(|p| p.display().to_string()).collect();
    if !shown.is_empty() {
        errln!(
            "Installed the Valency skills for your agents: {}",
            shown.join(", ")
        );
    }
    if !kept.is_empty() {
        errln!(
            "Left these as they were, because valency didn't install them: {}. To replace them, \
             run valency skill install --global.",
            kept.join(", ")
        );
    }
    if json {
        outln!("{}", json!({ "status": "installed", "paths": shown }));
    }
    Ok(())
}

/// Nothing is there, or a copy with the version stamp each installed SKILL.md has. A path that
/// can't be read counts as free, so that installing reports why.
fn free_or_ours(target: &Path) -> bool {
    match fs::symlink_metadata(target) {
        Ok(meta) => {
            meta.is_dir()
                && fs::read_to_string(target.join("SKILL.md"))
                    .is_ok_and(|text| text.contains("\n  cli_version: \""))
        }
        Err(_) => true,
    }
}

fn replace_with_skill(target: &Path, skill: &Skill) -> io::Result<()> {
    match fs::symlink_metadata(target) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(target)?,
        Ok(_) => {
            fs::remove_file(target).or_else(|first| fs::remove_dir(target).map_err(|_| first))?
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    for (path, text) in skill.files() {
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

    const SKILLS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/skills");

    fn skill_md(skill: &Skill) -> &'static str {
        assert_eq!(skill.files[0].0, "SKILL.md", "{}", skill.name);
        skill.files[0].1
    }

    fn texts() -> impl Iterator<Item = &'static str> {
        SKILLS.iter().flat_map(|s| s.files.iter().map(|&(_, t)| t))
    }

    #[test]
    fn embeds_every_file_in_the_skills_folder() {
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
        walk(Path::new(SKILLS_DIR), Path::new(SKILLS_DIR), &mut on_disk);
        let embedded: BTreeSet<String> = SKILLS
            .iter()
            .flat_map(|s| s.files.iter().map(|(p, _)| format!("{}/{p}", s.name)))
            .collect();
        assert_eq!(embedded, on_disk);
    }

    #[test]
    fn frontmatter_follows_the_agent_skills_rules() {
        for skill in &SKILLS {
            let name = skill.name;
            let rest = skill_md(skill)
                .strip_prefix("---\n")
                .expect("frontmatter first");
            let (front, body) = rest.split_once("\n---\n").expect("frontmatter closes");
            let value = |key: &str| {
                front
                    .lines()
                    .find_map(|line| line.strip_prefix(&format!("{key}: ")))
                    .unwrap_or_else(|| panic!("{name}: frontmatter has no {key}"))
            };
            assert_eq!(value("name"), name, "name matches the folder");
            let description = value("description");
            assert!(!description.is_empty() && description.chars().count() <= 1024);
            assert!(front.contains(&format!("  cli_version: \"{VERSION_STAMP}\"")));
            assert!(
                body.lines().count() < 150,
                "{name}: SKILL.md's body is over 150 lines; push what only some branches need into the CLI's help"
            );
        }
    }

    #[test]
    fn the_skills_point_to_each_other() {
        let [valency, review_loop] = &SKILLS;
        assert!(skill_md(valency).contains("`valency-review-loop`"));
        assert!(skill_md(review_loop).contains("`valency` skill"));
        assert!(skill_md(review_loop).contains("`references/reviews.md`"));
    }

    #[test]
    fn each_reference_file_stays_short_and_names_the_reviews_commands() {
        for (path, text) in SKILLS.iter().flat_map(|s| &s.files[1..]) {
            assert!(path.starts_with("references/"), "{path}");
            assert!(
                text.lines().count() < 150,
                "{path} is over 150 lines; push what only some branches need into the CLI's help"
            );
        }
        let valency = &SKILLS[0];
        let reviews = valency
            .files
            .iter()
            .find(|(path, _)| *path == "references/reviews.md")
            .expect("the reviews reference")
            .1;
        for expected in [
            "valency reviews status --json --wait 20m",
            "valency reviews done --json --version <id> --seen-review <review_id> --yes",
        ] {
            assert!(reviews.contains(expected), "{expected}");
        }
        assert!(skill_md(valency).contains("`references/reviews.md`"));
    }

    #[test]
    fn the_version_is_stamped_into_skill_md() {
        let stamp = format!("cli_version: \"{}\"", env!("CARGO_PKG_VERSION"));
        for (path, text) in printed_files() {
            assert!(!text.contains(VERSION_STAMP), "{path}");
            assert_eq!(text.contains(&stamp), path.ends_with("SKILL.md"), "{path}");
        }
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
            } else if word.starts_with('<') {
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
        let lines: Vec<String> = texts().flat_map(invocations).collect();
        assert!(lines.contains(&"valency submit --json --wait 90s".to_owned()));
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
        let named: Vec<&str> = texts()
            .flat_map(|text| text.split('`').skip(1).step_by(2))
            .filter_map(|span| span.strip_prefix("--"))
            .filter_map(|flag| flag.split(' ').next())
            .collect();
        assert!(
            named.contains(&"yes") && named.contains(&"json"),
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
            "valency skill install answers.json",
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

    fn names(text: &str) -> Vec<&str> {
        text.split('`')
            .skip(1)
            .step_by(2)
            .filter(|span| {
                span.contains('_')
                    && span
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            })
            .collect()
    }

    fn sent_by_hub_or_cli(name: &str, contract: &str, source: &str) -> bool {
        contract.contains(&format!("`{name}`"))
            || contract.contains(&format!("\"{name}\""))
            || source.contains(&format!("\"{name}\""))
            || source.contains(&format!("({name})"))
    }

    fn cli_source() -> String {
        fn walk(dir: &Path, out: &mut String) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs")
                    && !["wire.rs", "skill.rs", "fake.rs", "tests.rs"]
                        .iter()
                        .any(|name| path.ends_with(name))
                {
                    let text = fs::read_to_string(&path).unwrap();
                    let shipped = ["\n#[cfg(test)]\nmod tests", "\n#[cfg(test)]\npub mod fake"]
                        .iter()
                        .filter_map(|marker| text.find(marker))
                        .min()
                        .map_or(text.as_str(), |end| &text[..end]);
                    *out += shipped;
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
    fn every_code_and_field_the_skill_names_is_one_hub_or_the_cli_sends() {
        let contract = include_str!("../../contract/cli_v1.openapi.json");
        let source = cli_source();
        let named: Vec<&str> = texts().flat_map(names).collect();
        for expected in ["confirmation_needed", "review_url", "finalized_by"] {
            assert!(named.contains(&expected), "{expected}: {named:?}");
        }
        let unknown: Vec<_> = named
            .into_iter()
            .filter(|name| !sent_by_hub_or_cli(name, contract, &source))
            .collect();
        assert!(
            unknown.is_empty(),
            "not sent by Hub or the CLI: {unknown:?}"
        );
        assert!(!sent_by_hub_or_cli("skill_typo_code", contract, &source));
        assert!(
            !sent_by_hub_or_cli("brand_new", contract, &source),
            "a name only test code uses"
        );
    }
}
