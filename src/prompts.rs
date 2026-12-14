use crate::answers::{
    Affiliation, AiUse, Ancillary, AncillaryAnswer, AncillaryItem, AncillaryRole, Answers,
    Attested, AttestedRelation, Author, Email, Fields, IdentifierScheme, LicenseId,
    MachineContributor, Orcid, OrgId, Person, ProofSystem, RelatedIdentifier, ReviewChoice,
    SchemaVersion, TemplateContributor,
};
use crate::cli::CliError;
use crate::commands::authors::{self, Draft, Placement};
use crate::hub::{Reference, User};
use crate::ui::roles::{RoleAction, RoleChoice};
use crate::ui::{PromptError, Ui};

pub const ATTESTATION: &str = "I am an author of this work or am authorized to submit it on \
                               behalf of an organization on its byline.";

const MAX_FIELDS: usize = 5;
const MAX_TOPICS: usize = 5;
const MAX_RELATED: usize = 20;
const MAX_VERSION_NOTES: usize = 2000;
const MAX_KEYWORDS: usize = 30;
const MAX_KEYWORD_CHARS: usize = 100;

fn tags(typed: &str) -> impl Iterator<Item = &str> {
    typed.split(',').map(str::trim).filter(|k| !k.is_empty())
}

/// Shown at the Authors step for a PDF, whose byline Hub can't draft.
pub const PDF_AUTHORS: &str = "Authors can't be drafted from a PDF, so the author list starts with \
                               your account name; add your co-authors here, or on Hub before you \
                               publish.";

/// `new_version`: `[hub]` names a paper already on Hub. Only a new version has version notes.
pub fn ask_all(
    ui: &impl Ui,
    reference: &Reference,
    draft: Draft,
    user: &User,
    new_version: bool,
    saved_choice: Option<ReviewChoice>,
) -> Result<Answers, CliError> {
    ui.section(1, "Publication");
    let license = license(ui, reference)?;
    let related = published_elsewhere(ui)?;
    let review_choice = review_choice(ui, saved_choice)?;
    ui.section(2, "Discovery");
    let fields = fields(ui, reference)?;
    let keywords = keywords(ui)?;
    ui.section(3, "Contributions");
    let ai = ai(ui, reference)?;
    let ancillary = ancillary(ui)?;
    ui.section(4, "Authors");
    if matches!(draft.source, authors::Source::Pdf(_)) {
        ui.say(PDF_AUTHORS);
    } else {
        ui.say(&authors::found_line(&draft));
    }
    let authors = authors(ui, draft, user)?;
    ui.section(5, "Confirmation");
    let version_notes = if new_version {
        version_notes(ui)?
    } else {
        None
    };
    while !ui.yes_no(
        ATTESTATION,
        "Required to submit. This confirmation is recorded with your submission.",
        false,
    )? {
        if ui.yes_no(
            "Stop without writing valency.toml?",
            "Your answers so far will be lost.",
            false,
        )? {
            return Err(CliError::NotAttested);
        }
    }
    Ok(Answers {
        schema_version: SchemaVersion,
        pdf: None,
        tex: None,
        license,
        related,
        fields,
        keywords,
        authors,
        ai,
        ancillary,
        version_notes,
        title: None,
        r#abstract: None,
        attested: Attested,
        review_choice: Some(review_choice),
        stale_pdf: None,
        hub: None,
    })
}

pub(crate) fn review_choice(
    ui: &impl Ui,
    saved: Option<ReviewChoice>,
) -> Result<ReviewChoice, PromptError> {
    let options: Vec<_> = ReviewChoice::ALL
        .iter()
        .map(|c| c.label().to_owned())
        .collect();
    let cursor = ReviewChoice::ALL
        .iter()
        .position(|c| *c == saved.unwrap_or(ReviewChoice::DEFAULT))
        .expect("ALL lists every choice");
    let i = ui.select(
        "Valency review and DOI",
        "valency submit asks Hub for these before it finalizes each upload from this folder. A \
         review uses your weekly allowance of Valency reviews on Hub. You confirm the DOI when you \
         publish on Hub.",
        &options,
        cursor,
    )?;
    Ok(ReviewChoice::ALL[i])
}

fn license(ui: &impl Ui, reference: &Reference) -> Result<LicenseId, PromptError> {
    let options: Vec<_> = reference
        .licenses
        .iter()
        .map(|l| format!("{}: {}", l.label, l.summary))
        .collect();
    let i = ui.select(
        "License",
        "The terms this work is published under. Read them before you agree to them.",
        &options,
        0,
    )?;
    let license = &reference.licenses[i];
    ui.say(&format!("  {} terms: {}", license.label, license.url));
    Ok(LicenseId(license.id.clone()))
}

const RELATIONS: [(&str, Option<AttestedRelation>); 4] = [
    ("I don't attest a relationship", None),
    (
        "This paper is a version of it (isVersionOf)",
        Some(AttestedRelation::IsVersionOf),
    ),
    (
        "This paper is a preprint of it (isPreprintOf)",
        Some(AttestedRelation::IsPreprintOf),
    ),
    (
        "This paper is identical to it (isIdenticalTo)",
        Some(AttestedRelation::IsIdenticalTo),
    ),
];

fn published_elsewhere(ui: &impl Ui) -> Result<Vec<RelatedIdentifier>, PromptError> {
    let mut related = Vec::new();
    if !ui.yes_no(
        "Has this paper been submitted or published elsewhere?",
        "Point to its journal, conference, or preprint record, and say how this paper relates \
         to it.",
        false,
    )? {
        return Ok(related);
    }
    let relations = labels(RELATIONS.map(|(label, _)| label));
    loop {
        let n = related.len() + 1;
        let scheme = match ui.select(
            &format!("Identifier type {n}"),
            "",
            &labels(["DOI", "URL"]),
            0,
        )? {
            0 => IdentifierScheme::Doi,
            _ => IdentifierScheme::Url,
        };
        let example = match scheme {
            IdentifierScheme::Doi => "For example 10.1234/example",
            IdentifierScheme::Url => "For example https://arxiv.org/abs/…",
        };
        let value = ui.text(&format!("DOI or URL {n}"), example, "", required)?;
        let relation = ui.select(
            "How does this paper relate to it?",
            "Valency can only issue its own DOI for a paper that is already published elsewhere \
             if you attest how this version relates to that record. If you don't attest one, \
             the paper still publishes on Valency. It just won't get a Valency DOI.",
            &relations,
            0,
        )?;
        related.push(RelatedIdentifier {
            scheme,
            value: value.trim().to_owned(),
            relation: None,
            attested_relation: RELATIONS[relation].1,
        });
        if related.len() == MAX_RELATED || !ui.yes_no("Add another?", "", false)? {
            return Ok(related);
        }
    }
}

fn fields(ui: &impl Ui, reference: &Reference) -> Result<Fields, PromptError> {
    let all: Vec<_> = reference
        .domains
        .iter()
        .flat_map(|d| d.fields.iter().map(move |f| (f, d)))
        .collect();
    let options: Vec<_> = all
        .iter()
        .map(|(f, d)| format!("{} ({})", f.label, d.label))
        .collect();
    let primary = ui.select(
        "Primary field",
        "Choose the closest field. Search by field name or domain.",
        &options,
        0,
    )?;
    let rest: Vec<_> = (0..all.len()).filter(|&i| i != primary).collect();
    let secondary = if rest.is_empty() {
        Vec::new()
    } else {
        ui.multi_select(
            "Other fields (optional)",
            &format!(
                "Primary: {}. Choose up to {} more, or Enter to skip.",
                all[primary].0.label,
                MAX_FIELDS - 1
            ),
            &rest.iter().map(|&i| options[i].clone()).collect::<Vec<_>>(),
            0,
            MAX_FIELDS - 1,
        )?
    };
    let chosen: Vec<&str> = std::iter::once(primary)
        .chain(secondary.iter().map(|&i| rest[i]))
        .map(|i| all[i].0.slug.as_str())
        .collect();
    let topics: Vec<_> = reference
        .topics
        .iter()
        .filter(|t| chosen.contains(&t.field_slug.as_str()))
        .collect();
    let picked = if topics.is_empty() {
        Vec::new()
    } else {
        ui.multi_select(
            "Topics (optional)",
            &format!(
                "Optional, order-independent, up to {MAX_TOPICS}. Scoped to the fields above."
            ),
            &topics.iter().map(|t| t.label.clone()).collect::<Vec<_>>(),
            0,
            MAX_TOPICS,
        )?
    };
    Ok(Fields {
        primary: chosen[0].to_owned(),
        secondary: chosen[1..].iter().map(|s| (*s).to_owned()).collect(),
        topics: picked.iter().map(|&i| topics[i].slug.clone()).collect(),
    })
}

fn keywords(ui: &impl Ui) -> Result<Vec<String>, PromptError> {
    let typed = ui.text(
        "Tags (optional)",
        "comma, separated, keywords. Free-form: your own words, not taxonomy slugs.",
        "",
        |s: &str| {
            let tags: Vec<_> = tags(s).collect();
            if tags.len() > MAX_KEYWORDS {
                Err(format!(
                    "Up to {MAX_KEYWORDS} tags; this is {}.",
                    tags.len()
                ))
            } else if let Some(long) = tags.iter().find(|t| t.chars().count() > MAX_KEYWORD_CHARS) {
                Err(format!(
                    "Keep each tag to {MAX_KEYWORD_CHARS} characters: {long:?} is longer."
                ))
            } else {
                Ok(())
            }
        },
    )?;
    Ok(tags(&typed).map(str::to_owned).collect())
}

fn ai(ui: &impl Ui, reference: &Reference) -> Result<AiUse, PromptError> {
    let mut contributors: Vec<TemplateContributor> = Vec::new();
    let mut cursor = 0;
    loop {
        let roles = reference
            .credit_roles
            .iter()
            .map(|role| RoleChoice {
                label: role.label.clone(),
                description: role.description.clone(),
                models: contributors
                    .iter()
                    .filter(|c| c.credit_roles.contains(&role.key))
                    .map(|c| contributor_name(c, reference).to_owned())
                    .collect(),
            })
            .collect::<Vec<_>>();
        match ui.role_grid(&roles, cursor)? {
            RoleAction::None => {
                ui.say("✓ AI contributors: none");
                return Ok(AiUse::None);
            }
            RoleAction::Done => {
                for contributor in &contributors {
                    ui.say(&format!(
                        "✓ {}: {}",
                        contributor_name(contributor, reference),
                        contributor.credit_roles.join(", ")
                    ));
                }
                return Ok(AiUse::Contributors(
                    contributors
                        .into_iter()
                        .map(MachineContributor::FromTemplate)
                        .collect(),
                ));
            }
            RoleAction::Assign(picked) => {
                cursor = picked.first().copied().unwrap_or(0);
                let names = picked
                    .iter()
                    .map(|&i| reference.credit_roles[i].label.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                let templates = reference
                    .machine_templates
                    .iter()
                    .map(|t| t.display_name.clone())
                    .collect::<Vec<_>>();
                let template = &reference.machine_templates[ui.select(
                    "Model or tool",
                    &format!("Add to: {names}. Type to search models and tools."),
                    &templates,
                    0,
                )?];
                let display_name = if template.requires_display_name {
                    Some(
                        ui.text("Name of the model or tool", "", "", required)?
                            .trim()
                            .to_owned(),
                    )
                } else {
                    None
                };
                let index = contributors
                    .iter()
                    .position(|c| c.template_id == template.id && c.display_name == display_name)
                    .unwrap_or_else(|| {
                        contributors.push(TemplateContributor {
                            template_id: template.id,
                            component_ids: template.components.iter().map(|c| c.id).collect(),
                            credit_roles: Vec::new(),
                            attribution_level: None,
                            display_name,
                        });
                        contributors.len() - 1
                    });
                for i in picked {
                    let key = &reference.credit_roles[i].key;
                    if !contributors[index].credit_roles.contains(key) {
                        contributors[index].credit_roles.push(key.clone());
                    }
                }
            }
            RoleAction::Remove(role) => {
                cursor = role;
                let key = &reference.credit_roles[role].key;
                let indices = contributors
                    .iter()
                    .enumerate()
                    .filter_map(|(i, c)| c.credit_roles.contains(key).then_some(i))
                    .collect::<Vec<_>>();
                let mut options = indices
                    .iter()
                    .map(|&i| contributor_name(&contributors[i], reference).to_owned())
                    .collect::<Vec<_>>();
                options.push("Keep all models".to_owned());
                let picked = ui.select(
                    &format!("Remove from {}", reference.credit_roles[role].label),
                    "Only this role changes. Other assignments are kept.",
                    &options,
                    options.len() - 1,
                )?;
                if let Some(&i) = indices.get(picked) {
                    contributors[i].credit_roles.retain(|r| r != key);
                    contributors.retain(|c| !c.credit_roles.is_empty());
                }
            }
        }
    }
}

fn contributor_name<'a>(contributor: &'a TemplateContributor, reference: &'a Reference) -> &'a str {
    contributor.display_name.as_deref().unwrap_or_else(|| {
        reference
            .machine_templates
            .iter()
            .find(|t| t.id == contributor.template_id)
            .map(|t| t.display_name.as_str())
            .unwrap_or("Model")
    })
}

const ANCILLARY_KINDS: [(&str, AncillaryRole, &str); 6] = [
    (
        "Code link",
        AncillaryRole::Code,
        "Repositories or archived releases of the code used in this work.",
    ),
    (
        "Data link",
        AncillaryRole::Data,
        "Datasets, model weights, or other data this work used or produced.",
    ),
    (
        "Formal proof (LEAN4 or Bend2)",
        AncillaryRole::FormalProof,
        "Link the proof where it's public, or register it by its SHA-256 if it isn't public \
         yet. Nothing is uploaded.",
    ),
    (
        "Registry entry (Palomar Registry or prove2.me)",
        AncillaryRole::FormalProofRegistry,
        "A solution on the Palomar Registry (its entry page) or prove2.me (its mission page).",
    ),
    (
        "ASTRA workflow",
        AncillaryRole::Astra,
        "Link the public astra.yaml or project .zip, or give its SHA-256 if it isn't public yet.",
    ),
    (
        "Other proof or workflow link",
        AncillaryRole::ProofLink,
        "Hosted somewhere else? Link to the repository or page where it lives.",
    ),
];

fn ancillary(ui: &impl Ui) -> Result<Ancillary, PromptError> {
    let answer = ui.select(
        "Do you have code, data, proofs, or workflows to share?",
        "Link the code, data, proofs, and workflows behind this work. Valency doesn't host or \
         serve these files; readers follow the links.",
        &labels([
            "Yes: register proofs or workflows, and add links to code and data",
            "No, nothing to add",
        ]),
        0,
    )?;
    if answer == 1 {
        return Ok(Ancillary {
            answer: AncillaryAnswer::No,
            items: Vec::new(),
        });
    }
    let mut options = labels(ANCILLARY_KINDS.map(|(label, ..)| label));
    options.push("Done".to_owned());
    let mut items = Vec::new();
    loop {
        let kind = ui.select(
            "Add to the ancillary data",
            "Valency checks each link after you finalize.",
            &options,
            if items.is_empty() {
                0
            } else {
                options.len() - 1
            },
        )?;
        let Some(&(label, role, help)) = ANCILLARY_KINDS.get(kind) else {
            if items.is_empty() {
                ui.say("  Nothing was added, so the answer is No.");
            }
            let answer = if items.is_empty() {
                AncillaryAnswer::No
            } else {
                AncillaryAnswer::Yes
            };
            return Ok(Ancillary { answer, items });
        };
        let proof_system = if role == AncillaryRole::FormalProof {
            match ui.select("Proof language", "", &labels(["LEAN4", "Bend2"]), 0)? {
                0 => Some(ProofSystem::Lean4),
                _ => Some(ProofSystem::Bend2),
            }
        } else {
            None
        };
        let takes_sha = matches!(role, AncillaryRole::FormalProof | AncillaryRole::Astra);
        let typed = ui.text(
            if takes_sha { "Link or SHA-256" } else { "Link" },
            help,
            "",
            required,
        )?;
        let typed = typed.trim().to_owned();
        let is_sha = takes_sha && typed.len() == 64 && typed.bytes().all(|b| b.is_ascii_hexdigit());
        items.push(AncillaryItem {
            role,
            proof_system,
            url: (!is_sha).then(|| typed.clone()),
            sha256: is_sha.then(|| typed.to_ascii_lowercase()),
        });
        ui.say(&format!("  Added {}.", label.to_lowercase()));
    }
}

fn authors(ui: &impl Ui, draft: Draft, user: &User) -> Result<Vec<Author>, PromptError> {
    if draft.source == authors::Source::Saved
        && draft.submitter == Placement::Matched
        && draft.authors.iter().all(|author| match author {
            Author::Person(person) => {
                !person.given_names.trim().is_empty() && person.email.is_some()
            }
            Author::Organization { .. } => true,
        })
    {
        for (i, author) in draft.authors.iter().enumerate() {
            ui.say(&format!(
                "  {}. {}",
                i + 1,
                authors::summary(author, &user.organizations)
            ));
        }
        if ui.select(
            "Authors from valency.toml",
            "Confirm the names, contact details, and byline order.",
            &labels(["Confirm author list", "Edit author list"]),
            0,
        )? == 0
        {
            return Ok(draft.authors);
        }
    }
    let mut list = draft.authors;
    let mut book = draft.book;
    if draft.submitter == Placement::Added && list.len() > 1 {
        let mut options: Vec<_> = list[1..]
            .iter()
            .map(|a| authors::summary(a, &user.organizations))
            .collect();
        options.push("None of them: list me first".to_owned());
        let last = options.len() - 1;
        let i = ui.select(
            "This is me: which of these authors are you?",
            "We couldn't match your account to anyone on the paper.",
            &options,
            last,
        )?;
        if i < last {
            list.remove(0);
            if let Author::Person(person) = &mut list[i] {
                authors::mark_submitter(person, user);
            }
        }
    }

    ui.say("Authors. Valency doesn't email your co-authors. You'll get a link to send them.");
    let mut i = 0;
    while i < list.len() {
        let line = authors::summary(&list[i], &user.organizations);
        let action = ui.select(
            &format!("Author {} of {}: {line}", i + 1, list.len()),
            "",
            &labels(["Keep", "Edit", "Remove"]),
            0,
        )?;
        if action == 2 {
            list.remove(i);
            continue;
        }
        if let Author::Person(person) = &mut list[i] {
            if action == 1 {
                edit(ui, person)?;
            }
            ask_missing_name(ui, person)?;
            ask_missing_email(ui, person)?;
        }
        i += 1;
    }

    loop {
        let mut options = vec![
            ("No, that's everyone", Add::Done),
            ("Add a co-author", Add::New),
        ];
        let has_submitter = list
            .iter()
            .any(|a| matches!(a, Author::Person(p) if p.submitter));
        if !has_submitter {
            options.push(("Add yourself", Add::Me));
        }
        if !book.is_empty() {
            options.push(("Add a co-author from your author book", Add::FromBook));
        }
        let listed: Vec<&str> = list
            .iter()
            .filter_map(|a| match a {
                Author::Organization { organization } => Some(organization.0.as_str()),
                Author::Person(_) => None,
            })
            .collect();
        let organizations: Vec<_> = user
            .organizations
            .iter()
            .filter(|o| o.can_publish && !listed.contains(&o.id.as_str()))
            .collect();
        if !organizations.is_empty() {
            options.push(("Add an organization you publish for", Add::Organization));
        }
        let picked = ui.select(
            "Add another author?",
            "",
            &labels(options.iter().map(|(label, _)| *label)),
            0,
        )?;
        match options[picked].1 {
            Add::Done if has_submitter || !listed.is_empty() => break,
            Add::Done => ui.say(
                "  Hub needs you on the byline, or an organization you publish for. \
                 Add yourself or an organization.",
            ),
            Add::Me => {
                let mut me = authors::person_from_account(user);
                ask_missing_name(ui, &mut me)?;
                list.insert(0, Author::Person(me));
            }
            Add::New => {
                let mut person = blank_person();
                edit(ui, &mut person)?;
                ask_missing_email(ui, &mut person)?;
                list.push(Author::Person(person));
            }
            Add::FromBook => {
                let entries: Vec<_> = book
                    .iter()
                    .map(|e| authors::summary(&Author::Person(e.person()), &[]))
                    .collect();
                let chosen = book.remove(ui.select("Co-author", "Type to filter.", &entries, 0)?);
                let mut person = chosen.person();
                ask_missing_email(ui, &mut person)?;
                list.push(Author::Person(person));
            }
            Add::Organization => {
                let names: Vec<_> = organizations.iter().map(|o| o.name.clone()).collect();
                let org = organizations[ui.select(
                    "Organization",
                    "The organization is listed as an author. Its name comes from its record.",
                    &names,
                    0,
                )?];
                list.push(Author::Organization {
                    organization: OrgId(org.id.clone()),
                });
            }
        }
    }

    if list.len() > 1 {
        for (n, author) in list.iter().enumerate() {
            ui.say(&format!(
                "  {}. {}",
                n + 1,
                authors::summary(author, &user.organizations)
            ));
        }
        if !ui.yes_no(
            "Is this the byline order?",
            "Check the order. It's locked once you submit.",
            true,
        )? {
            let n = list.len();
            let typed = ui.text(
                "Byline order",
                "The numbers above, in byline order, for example 2 1 3",
                "",
                move |s: &str| order(s, n).map(drop),
            )?;
            let order = order(&typed, n).expect("the prompt checked it");
            let mut slots: Vec<_> = list.into_iter().map(Some).collect();
            list = order
                .iter()
                .map(|&k| slots[k].take().expect("a permutation"))
                .collect();
        }
    }
    Ok(list)
}

enum Add {
    Done,
    Me,
    New,
    FromBook,
    Organization,
}

fn blank_person() -> Person {
    Person {
        given_names: String::new(),
        family_name: None,
        appears_as: None,
        email: None,
        orcid: None,
        submitter: false,
        affiliations: Vec::new(),
    }
}

fn edit(ui: &impl Ui, person: &mut Person) -> Result<(), PromptError> {
    person.given_names = ui
        .text("Given names", "", &person.given_names, required)?
        .trim()
        .to_owned();
    person.family_name = optional(ui.text(
        "Family name (optional)",
        "Leave it empty for a single-name author.",
        person.family_name.as_deref().unwrap_or(""),
        anything,
    )?);
    person.appears_as = optional(ui.text(
        "Appears as (optional)",
        "The name as printed on the paper. Leave it empty for \"given family\".",
        person.appears_as.as_deref().unwrap_or(""),
        anything,
    )?);
    if person.submitter {
        ui.say("  Your email is your Hub account's.");
    } else {
        let email = ui.text(
            "Email",
            "Required for every co-author.",
            person.email.as_ref().map_or("", Email::as_str),
            email,
        )?;
        person.email = email.parse().ok();
    }
    let orcid = ui.text(
        "ORCID (optional)",
        "For example 0000-0002-1825-0097",
        person.orcid.as_ref().map_or("", Orcid::as_str),
        orcid,
    )?;
    person.orcid = orcid.parse().ok();
    let affiliations: Vec<_> = person.affiliations.iter().map(|a| &*a.name).collect();
    let typed = ui.text(
        "Affiliations (optional)",
        "Separate them with ;",
        &affiliations.join("; "),
        anything,
    )?;
    person.affiliations = typed
        .split(';')
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .map(|name| {
            let country = person
                .affiliations
                .iter()
                .find(|a| a.name == name)
                .and_then(|a| a.country.clone());
            Affiliation {
                name: name.to_owned(),
                country,
            }
        })
        .collect();
    Ok(())
}

fn ask_missing_name(ui: &impl Ui, person: &mut Person) -> Result<(), PromptError> {
    if !person.given_names.trim().is_empty() {
        return Ok(());
    }
    let who = person.email.as_ref().map_or("this author", Email::as_str);
    person.given_names = ui
        .text(&format!("Given names for {who}"), "", "", required)?
        .trim()
        .to_owned();
    person.family_name = optional(ui.text(
        "Family name (optional)",
        "Leave it empty for a single-name author.",
        "",
        anything,
    )?);
    Ok(())
}

fn ask_missing_email(ui: &impl Ui, person: &mut Person) -> Result<(), PromptError> {
    if person.submitter || person.email.is_some() {
        return Ok(());
    }
    let typed = ui.text(
        &format!("Email for {}", authors::person_name(person)),
        "Co-authors need an email.",
        "",
        email,
    )?;
    person.email = typed.parse().ok();
    Ok(())
}

fn version_notes(ui: &impl Ui) -> Result<Option<String>, PromptError> {
    let typed = ui.text(
        "Version notes (optional)",
        "A short note describing what this version changes, shown publicly with the version \
         history, and frozen at finalize.",
        "",
        |s: &str| {
            let n = s.trim().chars().count();
            if n > MAX_VERSION_NOTES {
                Err(format!(
                    "Keep it to {MAX_VERSION_NOTES} characters; this is {n}."
                ))
            } else {
                Ok(())
            }
        },
    )?;
    Ok(optional(typed))
}

fn optional(typed: String) -> Option<String> {
    let typed = typed.trim();
    (!typed.is_empty()).then(|| typed.to_owned())
}

fn labels<'a>(items: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    items.into_iter().map(str::to_owned).collect()
}

fn anything(_: &str) -> Result<(), String> {
    Ok(())
}

fn required(s: &str) -> Result<(), String> {
    if s.trim().is_empty() {
        Err("This one is required.".to_owned())
    } else {
        Ok(())
    }
}

fn email(s: &str) -> Result<(), String> {
    s.parse::<Email>().map(drop)
}

fn orcid(s: &str) -> Result<(), String> {
    if s.trim().is_empty() {
        Ok(())
    } else {
        s.parse::<Orcid>().map(drop)
    }
}

fn order(s: &str, n: usize) -> Result<Vec<usize>, String> {
    let picked: Option<Vec<usize>> = s
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|w| !w.is_empty())
        .map(|w| {
            w.parse::<usize>()
                .ok()
                .filter(|k| (1..=n).contains(k))
                .map(|k| k - 1)
        })
        .collect();
    picked
        .filter(|picked| {
            let mut sorted = picked.clone();
            sorted.sort_unstable();
            sorted.into_iter().eq(0..n)
        })
        .ok_or_else(|| format!("Give each number from 1 to {n} once."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authors_book::BookEntry;
    use crate::commands::authors::merge;
    use crate::hub::fake;
    use crate::hub::{AuthorDraft, DraftAuthor};
    use crate::ui::fake::{Reply::*, Script};

    fn two_fields() -> Reference {
        let mut reference = fake::reference();
        reference.domains[0].fields.push(crate::hub::Field {
            slug: "atmospheric-science".into(),
            label: "Atmospheric Science".into(),
        });
        reference
    }

    fn draft_with(co_authors: &[(&str, Option<&str>)]) -> Draft {
        let authors = co_authors
            .iter()
            .map(|(name, email)| DraftAuthor {
                name: (*name).into(),
                email: email.map(Into::into),
                orcid: None,
                affiliations: vec![],
            })
            .collect();
        let paper = AuthorDraft {
            main_file: Some("main.tex".into()),
            authors,
        };
        merge(Some(paper), &fake::whoami(true).user, &[])
    }

    const TOO_MANY_TAGS: &str =
        "1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31";

    #[test]
    fn asks_the_wizards_questions_in_its_order() {
        let ui = Script::new([
            ("License", Pick("CC BY 4.0")),
            ("Has this paper", No),
            (
                "Valency review and DOI",
                Pick("Request a Valency review only"),
            ),
            ("Primary field", Pick("Oceanography")),
            ("Other fields", Picks(vec![])),
            ("Topics", Picks(vec!["Ocean mixing"])),
            ("Tags", Type(TOO_MANY_TAGS)),
            ("Tags", Type("ocean heat, , argo floats ")),
            ("AI contributors", Pick("None of my tools")),
            ("Do you have code", Pick("No, nothing to add")),
            ("Author 1 of 2", Pick("Keep")),
            ("Author 2 of 2", Pick("Keep")),
            ("Email for Charles Babbage", Type("charles")),
            ("Email for Charles Babbage", Type("cb@example.org")),
            ("Add another author?", Pick("No, that's everyone")),
            ("Is this the byline order?", Yes),
            ("Version notes", Type("")),
            ("I am an author", Yes),
        ]);
        let draft = draft_with(&[("Ada Lovelace", None), ("Charles Babbage", None)]);

        let answers = ask_all(
            &ui,
            &two_fields(),
            draft,
            &fake::whoami(true).user,
            true,
            None,
        )
        .unwrap();

        assert_eq!(
            ui.transcript(),
            [
                "? License",
                "  The terms this work is published under. Read them before you agree to them.",
                "> CC BY 4.0: Anyone may share and adapt this work, as long as they credit you.",
                "  CC BY 4.0 terms: https://creativecommons.org/licenses/by/4.0/",
                "? Has this paper been submitted or published elsewhere?",
                "  Point to its journal, conference, or preprint record, and say how this paper \
                 relates to it.",
                "> no",
                "? Valency review and DOI",
                "  valency submit asks Hub for these before it finalizes each upload from this \
                 folder. A review uses your weekly allowance of Valency reviews on Hub. You confirm \
                 the DOI when you publish on Hub.",
                "> Request a Valency review only",
                "? Primary field",
                "  Choose the closest field. Search by field name or domain.",
                "> Oceanography (Physical Sciences)",
                "? Other fields (optional)",
                "  Primary: Oceanography. Choose up to 4 more, or Enter to skip.",
                "> ",
                "? Topics (optional)",
                "  Optional, order-independent, up to 5. Scoped to the fields above.",
                "> Ocean mixing",
                "? Tags (optional)",
                "  comma, separated, keywords. Free-form: your own words, not taxonomy slugs.",
                "! Up to 30 tags; this is 31.",
                "? Tags (optional)",
                "  comma, separated, keywords. Free-form: your own words, not taxonomy slugs.",
                "> ocean heat, , argo floats ",
                "? AI contributors",
                "  Assign models to the CRediT roles they helped with.",
                "> None of my tools were AI.",
                "✓ AI contributors: none",
                "? Do you have code, data, proofs, or workflows to share?",
                "  Link the code, data, proofs, and workflows behind this work. Valency doesn't \
                 host or serve these files; readers follow the links.",
                "> No, nothing to add",
                "Found 2 authors in main.tex.",
                "Authors. Valency doesn't email your co-authors. You'll get a link to send them.",
                "? Author 1 of 2: Ada Lovelace (you), ada@example.edu, ORCID 0000-0002-1825-0097",
                "> Keep",
                "? Author 2 of 2: Charles Babbage, no email",
                "> Keep",
                "? Email for Charles Babbage",
                "  Co-authors need an email.",
                "! \"charles\" is not an email address",
                "? Email for Charles Babbage",
                "  Co-authors need an email.",
                "> cb@example.org",
                "? Add another author?",
                "> No, that's everyone",
                "  1. Ada Lovelace (you), ada@example.edu, ORCID 0000-0002-1825-0097",
                "  2. Charles Babbage, cb@example.org",
                "? Is this the byline order?",
                "  Check the order. It's locked once you submit.",
                "> yes",
                "? Version notes (optional)",
                "  A short note describing what this version changes, shown publicly with the \
                 version history, and frozen at finalize.",
                "> ",
                "? I am an author of this work or am authorized to submit it on behalf of an \
                 organization on its byline.",
                "  Required to submit. This confirmation is recorded with your submission.",
                "> yes",
            ]
        );
        let expected: Answers = toml::from_str(
            r#"
            schema_version = 1
            license = "CC-BY-4.0"
            keywords = ["ocean heat", "argo floats"]
            attested = true
            review_choice = "review_only"
            [fields]
            primary = "oceanography"
            topics = ["ocean-mixing"]
            [[authors]]
            given_names = "Ada"
            family_name = "Lovelace"
            email = "ada@example.edu"
            orcid = "0000-0002-1825-0097"
            me = true
            [[authors]]
            given_names = "Charles"
            family_name = "Babbage"
            email = "cb@example.org"
            [ai]
            none = true
            [ancillary]
            answer = "no"
            "#,
        )
        .unwrap();
        assert_eq!(answers, expected);
    }

    #[test]
    fn declining_the_attestation_writes_nothing() {
        let ui = Script::new([
            ("License", Pick("CC BY 4.0")),
            ("Has this paper", No),
            ("Valency review and DOI", Enter),
            ("Primary field", Pick("Oceanography")),
            ("Topics", Picks(vec![])),
            ("Tags", Type("")),
            ("AI contributors", Pick("None")),
            ("Do you have code", Pick("No")),
            ("Author 1 of 1", Pick("Keep")),
            ("Add another author?", Pick("No")),
            ("Version notes", Type("")),
            ("I am an author", No),
            ("Stop without writing", No),
            ("I am an author", No),
            ("Stop without writing", Yes),
        ]);
        let draft = merge(None, &fake::whoami(true).user, &[]);

        let err = ask_all(
            &ui,
            &fake::reference(),
            draft,
            &fake::whoami(true).user,
            true,
            None,
        )
        .unwrap_err();

        assert!(matches!(err, CliError::NotAttested), "{err:?}");
    }

    const PROOF_SHA: &str = "ABABABABABABABABABABABABABABABABABABABABABABABABABABABABABABABAB";

    #[test]
    fn related_records_ai_and_ancillary_answers_take_valency_tomls_shapes() {
        let ui = Script::new([
            ("Has this paper", Yes),
            ("Identifier type 1", Pick("DOI")),
            ("DOI or URL 1", Type(" 10.1234/abc ")),
            (
                "How does this paper relate",
                Pick("This paper is a preprint"),
            ),
            ("Add another?", Yes),
            ("Identifier type 2", Pick("URL")),
            ("DOI or URL 2", Type("https://arxiv.org/abs/2401.00001")),
            ("How does this paper relate", Pick("I don't attest")),
            ("Add another?", No),
            ("AI contributors", Pick("Software:")),
            ("Model or tool", Pick("Claude")),
            ("AI contributors", Pick("Continue")),
            ("Do you have code", Pick("Yes")),
            ("Add to the ancillary data", Pick("Code link")),
            ("Link", Type("https://github.com/ada/engine")),
            ("Add to the ancillary data", Pick("Formal proof")),
            ("Proof language", Pick("Bend2")),
            ("Link or SHA-256", Type(PROOF_SHA)),
            ("Add to the ancillary data", Pick("Done")),
        ]);
        let reference = fake::reference();

        let related = published_elsewhere(&ui).unwrap();
        let ai = ai(&ui, &reference).unwrap();
        let ancillary = ancillary(&ui).unwrap();

        assert_eq!(
            serde_json::to_value((related, ai, ancillary)).unwrap(),
            serde_json::json!([
                [
                    { "scheme": "doi", "value": "10.1234/abc", "attested_relation": "isPreprintOf" },
                    { "scheme": "url", "value": "https://arxiv.org/abs/2401.00001" },
                ],
                { "contributors": [{
                    "template_id": "00000000-0000-0000-0000-000000002b7e",
                    "component_ids": ["00000000-0000-0000-0000-000000003c8f"],
                    "credit_roles": ["Software"],
                }]},
                { "answer": "yes", "items": [
                    { "role": "code", "url": "https://github.com/ada/engine" },
                    { "role": "formal_proof", "proof_system": "bend2", "sha256": "ab".repeat(32) },
                ]},
            ])
        );
    }

    #[test]
    fn the_review_picks_the_submitter_edits_reorders_and_adds() {
        let user = fake::whoami(true).user;
        let ui = Script::new([
            ("This is me", Pick("A. Lovelace")),
            ("Author 1 of 2: Charles Babbage", Pick("Edit")),
            ("Given names", Type("Charles")),
            ("Family name", Type("Babbage")),
            ("Appears as", Type("C. Babbage")),
            ("Email", Type("cb@example.org")),
            ("ORCID", Type("0000-0002-1825-0098")),
            ("ORCID", Type("")),
            ("Affiliations", Type("Cambridge; Royal Society")),
            ("Author 2 of 2: A. Lovelace (you)", Pick("Keep")),
            ("Add another author?", Pick("Add an organization")),
            ("Organization", Pick("Analytical Engines")),
            ("Add another author?", Pick("Add a co-author")),
            ("Given names", Type("Mary")),
            ("Family name", Type("Somerville")),
            ("Appears as", Type("")),
            ("Email", Type("mary@example.org")),
            ("ORCID", Type("")),
            ("Affiliations", Type("")),
            ("Add another author?", Pick("No")),
            ("Is this the byline order?", No),
            ("Byline order", Type("2 1")),
            ("Byline order", Type("2 1 4 3")),
        ]);
        let draft = draft_with(&[("Charles Babbage", None), ("A. Lovelace", None)]);

        let list = authors(&ui, draft, &user).unwrap();

        let summaries: Vec<_> = list
            .iter()
            .map(|a| authors::summary(a, &user.organizations))
            .collect();
        assert_eq!(
            summaries,
            [
                "A. Lovelace (you), ada@example.edu, ORCID 0000-0002-1825-0097",
                "Charles Babbage, cb@example.org, Cambridge; Royal Society",
                "Mary Somerville, mary@example.org",
                "Analytical Engines Ltd (organization)",
            ]
        );
        let Author::Person(charles) = &list[1] else {
            panic!();
        };
        assert_eq!(charles.appears_as.as_deref(), Some("C. Babbage"));
        let transcript = ui.transcript();
        assert!(
            transcript.contains(&"! Give each number from 1 to 4 once.".to_owned()),
            "{transcript:#?}"
        );
    }

    #[test]
    fn the_byline_needs_the_submitter_or_an_organization() {
        let user = fake::whoami(true).user;
        let ui = Script::new([
            ("Author 1 of 2: Ada Lovelace (you)", Pick("Remove")),
            ("Author 1 of 1: Charles Babbage", Pick("Keep")),
            ("Add another author?", Pick("No, that's everyone")),
            ("Add another author?", Pick("Add yourself")),
            ("Add another author?", Pick("No, that's everyone")),
            ("Is this the byline order?", Yes),
        ]);
        let draft = draft_with(&[
            ("Ada Lovelace", None),
            ("Charles Babbage", Some("cb@example.org")),
        ]);

        let list = authors(&ui, draft, &user).unwrap();

        assert!(
            ui.transcript().contains(
                &"  Hub needs you on the byline, or an organization you publish for. \
              Add yourself or an organization."
                    .to_owned()
            )
        );
        assert_eq!(
            authors::summary(&list[0], &[]),
            "Ada Lovelace (you), ada@example.edu, ORCID 0000-0002-1825-0097"
        );
    }

    #[test]
    fn a_co_author_comes_from_the_book() {
        let user = fake::whoami(true).user;
        let book = vec![BookEntry {
            given_names: "Mary".into(),
            family_name: Some("Somerville".into()),
            appears_as: Some("M. Somerville".into()),
            email: None,
            orcid: None,
            affiliations: vec![],
        }];
        let draft = merge(None, &user, &book);
        let ui = Script::new([
            ("Author 1 of 1", Pick("Keep")),
            (
                "Add another author?",
                Pick("Add a co-author from your author book"),
            ),
            ("Co-author", Pick("Mary Somerville")),
            ("Email for Mary Somerville", Type("mary@example.org")),
            ("Add another author?", Pick("No")),
            ("Is this the byline order?", Yes),
        ]);

        let list = authors(&ui, draft, &user).unwrap();

        assert_eq!(list.len(), 2);
        assert_eq!(
            authors::summary(&list[1], &[]),
            "Mary Somerville, mary@example.org"
        );
        let Author::Person(mary) = &list[1] else {
            panic!();
        };
        assert_eq!(mary.appears_as, None);
    }

    #[test]
    fn a_second_field_and_its_topics_follow_the_primary() {
        let mut reference = two_fields();
        reference.topics.push(crate::hub::Topic {
            slug: "clouds".into(),
            label: "Clouds".into(),
            field_slug: "atmospheric-science".into(),
        });
        let ui = Script::new([
            ("Primary field", Pick("Atmospheric Science")),
            ("Other fields", Picks(vec!["Oceanography"])),
            ("Topics", Picks(vec!["Clouds", "Ocean mixing"])),
        ]);

        let fields = fields(&ui, &reference).unwrap();

        assert_eq!(fields.primary, "atmospheric-science");
        assert_eq!(fields.secondary, ["oceanography"]);
        assert_eq!(fields.topics, ["ocean-mixing", "clouds"]);
    }

    #[test]
    fn yes_with_nothing_added_is_no() {
        let ui = Script::new([
            ("Do you have code", Pick("Yes")),
            ("Add to the ancillary data", Pick("Done")),
        ]);

        let ancillary = ancillary(&ui).unwrap();

        assert_eq!(ancillary.answer, AncillaryAnswer::No);
        assert!(ancillary.items.is_empty());
    }

    #[test]
    fn an_account_with_no_name_is_asked_for_one() {
        let mut user = fake::whoami(true).user;
        user.name = None;
        user.given_name = None;
        user.family_name = None;
        let ui = Script::new([
            ("Author 1 of 1: (no name) (you)", Pick("Keep")),
            ("Given names for ada@example.edu", Type(" ")),
            ("Given names for ada@example.edu", Type("Ada")),
            ("Family name", Type("Lovelace")),
            ("Add another author?", Pick("No")),
        ]);

        let list = authors(&ui, merge(None, &user, &[]), &user).unwrap();

        assert_eq!(
            authors::summary(&list[0], &[]),
            "Ada Lovelace (you), ada@example.edu, ORCID 0000-0002-1825-0097"
        );
    }

    #[test]
    fn a_replaced_file_offers_its_review_choice_and_a_new_one_the_webs_default() {
        let ui = Script::new([("Valency review and DOI", Enter)]);
        assert_eq!(
            review_choice(&ui, Some(ReviewChoice::Neither)).unwrap(),
            ReviewChoice::Neither
        );
        assert_eq!(ui.transcript().last().unwrap(), "> Request neither");

        let ui = Script::new([("Valency review and DOI", Enter)]);
        assert_eq!(
            review_choice(&ui, None).unwrap(),
            ReviewChoice::ReviewAndDoi
        );
    }

    #[test]
    fn a_cancelled_prompt_stops_the_interview() {
        let ui = Script::new([("License", Cancel)]);
        let draft = merge(None, &fake::whoami(true).user, &[]);
        let err = ask_all(
            &ui,
            &fake::reference(),
            draft,
            &fake::whoami(true).user,
            true,
            None,
        )
        .unwrap_err();
        assert!(
            matches!(err, CliError::Prompt(PromptError::Cancelled)),
            "{err:?}"
        );
    }
    #[test]
    fn role_assignments_merge_models_and_remove_only_the_chosen_role() {
        let mut reference = fake::reference();
        reference.credit_roles.push(crate::hub::CreditRole {
            key: "Conceptualization".into(),
            label: "Concept".into(),
            description: "Research ideas".into(),
        });
        let mut second = reference.machine_templates[0].clone();
        second.id = uuid::Uuid::from_u128(999);
        second.display_name = "Codex".into();
        reference.machine_templates.push(second);
        let ui = Script::new([
            ("AI contributors", Pick("Apply a model")),
            ("Model or tool", Pick("Claude")),
            ("AI contributors", Pick("Software:")),
            ("Model or tool", Pick("Claude")),
            ("AI contributors", Pick("Concept:")),
            ("Model or tool", Pick("Codex")),
            ("AI contributors", Pick("Remove model from Software")),
            ("Remove from Software", Pick("Claude")),
            ("AI contributors", Pick("Continue")),
        ]);
        let AiUse::Contributors(list) = ai(&ui, &reference).unwrap() else {
            panic!("contributors expected")
        };
        assert_eq!(list.len(), 2);
        for contributor in list {
            let MachineContributor::FromTemplate(contributor) = contributor else {
                panic!("template expected")
            };
            assert_eq!(contributor.credit_roles, vec!["Conceptualization"]);
        }
    }

    #[test]
    fn a_complete_saved_byline_needs_only_one_confirmation() {
        let user = fake::whoami(true).user;
        let draft = Draft {
            source: authors::Source::Saved,
            authors: vec![Author::Person(authors::person_from_account(&user))],
            submitter: Placement::Matched,
            book: vec![],
        };
        let ui = Script::new([("Authors from valency.toml", Pick("Confirm author list"))]);
        let expected = draft.authors.clone();
        assert_eq!(authors(&ui, draft, &user).unwrap(), expected);
    }
}
