use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::{By, Choice, Chosen, Survey, check};
use crate::answers::StalePdf;
use crate::archive::{Listing, PackError};

/// A fresh git checkout writes every file within a few seconds, in no set order, so a PDF that
/// much older than a `.tex` file isn't called stale.
pub const STALE_TOLERANCE: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposal {
    /// The same-named PDF first, then the other top-level PDFs by name.
    pub pdfs: Vec<String>,
    /// The LaTeX main file Hub would read; `None` in a folder with no `.tex` files.
    pub tex: Option<String>,
}

impl Proposal {
    pub fn recommended(&self) -> Option<&str> {
        match self.pdfs.as_slice() {
            [pdf] => Some(pdf),
            _ => None,
        }
    }

    pub fn offers(&self, choice: &Choice) -> bool {
        matches!(choice, Choice::Pdf(pdf) if self.pdfs.contains(pdf))
    }

    /// Hub drafts a byline only from LaTeX, and an offered PDF is the paper the main file makes.
    pub fn draft_source(proposal: Option<&Proposal>, choice: Option<&Choice>) -> Option<Choice> {
        match (proposal, choice) {
            (Some(Proposal { tex: Some(tex), .. }), Some(choice))
                if proposal.is_some_and(|p| p.offers(choice)) =>
            {
                Some(Choice::Tex(tex.clone()))
            }
            _ => choice.cloned(),
        }
    }
}

/// With a LaTeX main file: the offered PDFs, then the main files. Otherwise the survey's.
pub fn candidates(survey: &Survey, proposal: Option<&Proposal>) -> Vec<Choice> {
    if !survey.has_main_file() {
        return survey.candidates();
    }
    let pdfs = proposal.map_or(&[][..], |p| &p.pdfs[..]);
    pdfs.iter()
        .cloned()
        .map(Choice::Pdf)
        .chain(survey.roots.iter().cloned().map(Choice::Tex))
        .collect()
}

pub fn needs_choice(survey: &Survey, proposal: Option<&Proposal>) -> bool {
    if survey.has_main_file() {
        candidates(survey, proposal).len() > 1
    } else {
        survey.ambiguous()
    }
}

/// The PDFs that could be the paper the main file Hub would read makes: one named after it, beside
/// it or in a `build/` or `out/` folder, and any at the folder's top level, less those the LaTeX
/// includes as figures. An ignore file doesn't hide them, as with `--pdf`.
pub fn proposal(root: &Path, listing: &Listing, survey: &Survey) -> Option<Proposal> {
    let Some(tex) = survey.roots.first() else {
        // With no `.tex` files Hub reads only a lone PDF, so several need a choice.
        return (survey.tex_files == 0 && survey.pdfs.len() > 1).then(|| Proposal {
            pdfs: survey.pdfs.clone(),
            tex: None,
        });
    };
    let (dir, file) = match tex.rsplit_once('/') {
        Some((dir, file)) => (Some(dir), file),
        None => (None, tex.as_str()),
    };
    let pdf = format!("{}.pdf", &file[..file.len() - ".tex".len()]);
    let beside = |rel: &str| dir.map_or_else(|| rel.to_owned(), |dir| format!("{dir}/{rel}"));
    let same_named = [
        beside(&pdf),
        beside(&format!("build/{pdf}")),
        beside(&format!("out/{pdf}")),
        format!("build/{pdf}"),
        format!("out/{pdf}"),
    ];
    let sendable = |path: String| {
        let chosen = Chosen {
            choice: Choice::Pdf(path),
            by: By::ValencyToml,
        };
        check(root, listing, &chosen)
            .ok()
            .map(|c| c.path().to_owned())
    };
    let mut top_level: Vec<String> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.to_ascii_lowercase().ends_with(".pdf"))
        .collect();
    top_level.sort();
    let same = same_named.into_iter().find_map(sendable);
    let mut pdfs: Vec<String> = same.iter().cloned().collect();
    for path in top_level {
        if let Some(path) = sendable(path)
            && !pdfs.contains(&path)
        {
            pdfs.push(path);
        }
    }
    if pdfs.is_empty() {
        return None;
    }
    // A name matches its own spelling, or any spelling when no offered PDF has its own.
    let mut hidden = Vec::new();
    for (figure, file_like) in figures(root, listing, dir.unwrap_or("")) {
        if pdfs.contains(&figure) {
            hidden.push(figure);
        } else if file_like {
            hidden.extend(
                pdfs.iter()
                    .filter(|p| p.eq_ignore_ascii_case(&figure))
                    .cloned(),
            );
        }
    }
    // A main file doesn't include its own output.
    pdfs.retain(|pdf| Some(pdf) == same.as_ref() || !hidden.contains(pdf));
    (!pdfs.is_empty()).then(|| Proposal {
        pdfs,
        tex: Some(tex.clone()),
    })
}

/// Bytes of each `.tex` file read for the files it names.
const FIGURE_SCAN_BYTES: u64 = 16 << 20;

/// The files any `.tex` file names in a brace argument, such as `\includegraphics{plot}`,
/// `\plotone{f1.pdf}` or `\includepdfmerge{a.pdf,1-3}`: each comma-separated name resolved
/// from the main file's folder and each `\graphicspath` folder, also with `.pdf` added.
/// Each name, and whether it is plainly a file name, which may then match in any case.
fn figures(root: &Path, listing: &Listing, base: &str) -> Vec<(String, bool)> {
    let mut names = Vec::new();
    let mut folders = vec![String::new()];
    for (name, rel) in listing.files() {
        if !name.to_ascii_lowercase().ends_with(".tex") {
            continue;
        }
        let mut bytes = Vec::new();
        let read = fs::File::open(root.join(rel))
            .and_then(|f| f.take(FIGURE_SCAN_BYTES).read_to_end(&mut bytes));
        if read.is_err() {
            continue;
        }
        let text = uncommented(&String::from_utf8_lossy(&bytes));
        for paths in arguments(&text, "graphicspath") {
            folders.extend(groups(&paths));
        }
        for (command, argument) in innermost_groups(&text) {
            if command.is_some_and(|c| NOT_FILES.contains(&c)) {
                continue;
            }
            let graphics = command.is_some_and(|c| GRAPHICS.contains(&c));
            names.extend(
                argument
                    .split(',')
                    .map(|name| name.trim().trim_matches('"').trim())
                    .filter(|name| !name.is_empty() && !name.contains('\\'))
                    .map(|name| {
                        let file_like = graphics
                            || name.contains('/')
                            || name.to_ascii_lowercase().ends_with(".pdf");
                        (name.to_owned(), file_like)
                    }),
            );
        }
    }
    let mut out = Vec::new();
    for (name, file_like) in &names {
        for folder in &folders {
            let joined = [base, folder.as_str(), name.as_str()]
                .iter()
                .filter(|part| !part.is_empty())
                .map(|part| part.trim_end_matches('/'))
                .collect::<Vec<_>>()
                .join("/");
            let Some(path) = normalized(&joined) else {
                continue;
            };
            if !path.to_ascii_lowercase().ends_with(".pdf") {
                out.push((format!("{path}.pdf"), *file_like));
            }
            out.push((path, *file_like));
        }
    }
    out
}

/// Commands whose arguments name no file.
const NOT_FILES: &[&str] = &[
    "documentclass",
    "usepackage",
    "RequirePackage",
    "begin",
    "end",
    "label",
    "ref",
    "eqref",
    "pageref",
    "autoref",
    "cref",
    "Cref",
    "cite",
    "citep",
    "citet",
    "citeauthor",
    "parencite",
    "textcite",
    "nocite",
    "bibliography",
    "bibliographystyle",
    "addbibresource",
    "externaldocument",
    "input",
    "include",
    "includeonly",
    "title",
    "author",
    "date",
    "part",
    "chapter",
    "section",
    "subsection",
    "subsubsection",
    "paragraph",
    "caption",
    "footnote",
    "textbf",
    "textit",
    "emph",
    "texttt",
    "url",
];

/// Commands whose arguments are file names.
const GRAPHICS: &[&str] = &[
    "includegraphics",
    "includepdf",
    "includepdfmerge",
    "includesvg",
    "includestandalone",
    "adjincludegraphics",
    "plotone",
    "plottwo",
    "graphicspath",
];

/// The command a `{...}` group starting at `start` follows, skipping `[...]` options and `*`.
fn command_before(text: &str, start: usize) -> Option<&str> {
    let mut before = &text[..start];
    loop {
        before = before.trim_end();
        if let Some(rest) = before.strip_suffix('*') {
            before = rest;
        } else if before.ends_with(']')
            && let Some(open) = before.rfind('[')
        {
            before = &before[..open];
        } else {
            break;
        }
    }
    let name_start = before
        .rfind(|c: char| !c.is_ascii_alphabetic())
        .map_or(0, |i| i + 1);
    let name = &before[name_start..];
    (!name.is_empty() && before[..name_start].ends_with('\\')).then_some(name)
}

/// The text of each `{...}` group that holds no other group, with the command it belongs to.
fn innermost_groups(text: &str) -> Vec<(Option<&str>, &str)> {
    let mut out = Vec::new();
    let mut open: Vec<(usize, bool)> = Vec::new();
    for (i, c) in text.char_indices() {
        match c {
            '{' => {
                if let Some(outer) = open.last_mut() {
                    outer.1 = true;
                }
                open.push((i, false));
            }
            '}' => {
                if let Some((start, nested)) = open.pop()
                    && !nested
                {
                    out.push((command_before(text, start), &text[start + 1..i]));
                }
            }
            _ => {}
        }
    }
    out
}

fn uncommented(text: &str) -> String {
    text.lines()
        .map(|line| {
            let mut escaped = false;
            for (i, c) in line.char_indices() {
                match c {
                    '%' if !escaped => return &line[..i],
                    '\\' => escaped = !escaped,
                    _ => escaped = false,
                }
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The mandatory argument of each `\command`, `\command*` or `\command[...]`.
fn arguments(text: &str, command: &str) -> Vec<String> {
    let needle = format!("\\{command}");
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(&needle) {
        rest = &rest[at + needle.len()..];
        if rest.starts_with(|c: char| c.is_ascii_alphabetic()) {
            continue;
        }
        let mut tail = rest.trim_start();
        tail = tail.strip_prefix('*').unwrap_or(tail).trim_start();
        if let Some(options) = tail.strip_prefix('[') {
            let Some(end) = options.find(']') else {
                continue;
            };
            tail = options[end + 1..].trim_start();
        }
        if let Some((arg, after)) = braced(tail) {
            out.push(arg.trim().to_owned());
            rest = after;
        }
    }
    out
}

/// `{...}` at the start of `text`, with nested braces, and what follows it.
fn braced(text: &str) -> Option<(&str, &str)> {
    let inner = text.strip_prefix('{')?;
    let mut depth = 1;
    for (i, c) in inner.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&inner[..i], &inner[i + 1..]));
                }
            }
            _ => {}
        }
    }
    None
}

/// `{a/}{b/}` as `a/` and `b/`.
fn groups(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text.trim_start();
    while let Some((group, after)) = braced(rest) {
        out.push(group.trim().to_owned());
        rest = after.trim_start();
    }
    out
}

/// `a/./b/../c` as `a/c`; `None` when it leaves the folder.
fn normalized(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

pub fn newer_tex(root: &Path, listing: &Listing, pdf: &str) -> Result<Option<String>, PackError> {
    let modified = |rel: &Path| {
        fs::metadata(root.join(rel))
            .and_then(|meta| meta.modified())
            .map_err(|source| PackError::Read {
                path: rel.to_path_buf(),
                source,
            })
    };
    let built = modified(&pdf.split('/').collect::<PathBuf>())?;
    let mut newest: Option<(SystemTime, &str)> = None;
    for (name, rel) in listing.files() {
        if !name.to_ascii_lowercase().ends_with(".tex") {
            continue;
        }
        let at = modified(rel)?;
        if at > built + STALE_TOLERANCE && newest.is_none_or(|(seen, _)| at > seen) {
            newest = Some((at, name));
        }
    }
    Ok(newest.map(|(_, name)| name.to_owned()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaleFrom {
    Default,
    Config,
    ValencyToml,
    Flag,
}

impl StaleFrom {
    pub fn key(self) -> &'static str {
        match self {
            StaleFrom::Default => "default",
            StaleFrom::Config => "config",
            StaleFrom::ValencyToml => "valency_toml",
            StaleFrom::Flag => "flag",
        }
    }
}

pub fn stale_setting(
    flag: Option<StalePdf>,
    toml: Option<StalePdf>,
    config: Option<StalePdf>,
) -> (StalePdf, StaleFrom) {
    flag.map(|s| (s, StaleFrom::Flag))
        .or(toml.map(|s| (s, StaleFrom::ValencyToml)))
        .or(config.map(|s| (s, StaleFrom::Config)))
        .unwrap_or((StalePdf::Ask, StaleFrom::Default))
}
