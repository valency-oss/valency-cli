use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const FORMAT: &str = r#"The answers file (--answers) is one JSON object. Look up each id and slug with
the `reference` that `valency init --questions --json` prints, except an organization's id, which
the researcher gives. Keys marked * are required.

  schema_version *    1
  pdf, tex            Which file is the paper, by its path in the folder; at most one. pdf
                      sends only that PDF. tex sends the folder, with that file as the LaTeX
                      main file. Leave both out to let Hub find the paper.
  license *           A license id from licenses.
  related             Where else the paper appears: a list of {scheme: "doi" or "url", value,
                      attested_relation}. attested_relation is optional: "isPreprintOf",
                      "isVersionOf" or "isIdenticalTo", as the researcher states it.
  fields.primary *    A field slug from domains[].fields.
  fields.secondary    Up to 10 more field slugs.
  fields.topics       Up to 10 topic slugs from topics.
  keywords            Short phrases.
  authors *           The byline, in order. Each entry is a person or an organization.
                      A person: given_names *, family_name, appears_as (the name as printed,
                      when it isn't "given family"), email (required for each co-author), orcid,
                      me, and affiliations: a list of {name *, country}.
                      me: true marks the researcher, on one person. Leave it off everyone when
                      the researcher submits for an organization on the byline.
                      An organization: {organization: the id of one of the researcher's Hub
                      organizations, from the researcher}, and no other key.
  ai *                {"none": true} when no AI tool contributed. Otherwise {"contributors": [...]},
                      one entry per tool: template_id * from machine_templates, component_ids
                      from that template's components, credit_roles * (at least one key from
                      credit_roles), attribution_level ("COLLABORATOR", the default, or
                      "AUTHOR"), and display_name, required when the template's
                      requires_display_name is true.
  ancillary *         {"answer": "no"} when no code, data or proofs go with the paper. Otherwise
                      {"answer": "yes", "items": [...]}, each item a role * and a url, or a
                      sha256 for an artifact that isn't public yet. role: code, data,
                      formal_proof (add proof_system: "lean4", the default, or "bend2"),
                      formal_proof_registry, proof_link or astra.
  version_notes       For a new version of a paper on Hub: what changed.
  review_choice       Valency's review and a DOI for each upload submit finishes from this
                      folder: "review_and_doi", "review_only" or "neither". A review uses
                      Hub's weekly allowance of Valency reviews; the DOI is confirmed when
                      the researcher publishes on Hub. Leave it out to leave the upload's
                      choice on Hub as it is.
  stale_pdf           What submit does when the PDF it would send is older than a .tex file
                      in the folder: "ask" (the default), "latex", "stop" or "pdf". Needs
                      valency v0.3.0 or later.
  title, abstract     Only to replace what Hub reads from the paper.
  attested *          true, once the researcher confirms: "I am an author of this work or am
                      authorized to submit it on behalf of an organization on its byline."
                      A researcher who sets up an unattended submission, such as a CI job or
                      an agent told to submit on its own, gives this confirmation by setting
                      it up; the run records theirs.
"#;

pub const NOT_ATTESTED: &str = "set `attested = true` to confirm you are an author of this work \
                                and have the right to submit it";

pub const EXAMPLE: &str = include_str!("answers.example.json");

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answers {
    pub schema_version: SchemaVersion,
    /// The paper is this PDF, alone. At most one of `pdf` and `tex`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pdf: Option<String>,
    /// The paper is the folder, with this LaTeX main file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tex: Option<String>,
    pub license: LicenseId,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub related: Vec<RelatedIdentifier>,
    pub fields: Fields,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    pub authors: Vec<Author>,
    pub ai: AiUse,
    pub ancillary: Ancillary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r#abstract: Option<String>,
    pub attested: Attested,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_choice: Option<ReviewChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_pdf: Option<StalePdf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub: Option<HubPointer>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
#[value(rename_all = "snake_case")]
pub enum ReviewChoice {
    ReviewAndDoi,
    ReviewOnly,
    Neither,
}

impl ReviewChoice {
    /// The web's.
    pub const DEFAULT: ReviewChoice = ReviewChoice::ReviewAndDoi;
    pub const ALL: [ReviewChoice; 3] = [
        ReviewChoice::ReviewAndDoi,
        ReviewChoice::ReviewOnly,
        ReviewChoice::Neither,
    ];

    pub fn key(self) -> &'static str {
        match self {
            ReviewChoice::ReviewAndDoi => "review_and_doi",
            ReviewChoice::ReviewOnly => "review_only",
            ReviewChoice::Neither => "neither",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ReviewChoice::ReviewAndDoi => "Request a Valency review and a DOI",
            ReviewChoice::ReviewOnly => "Request a Valency review only",
            ReviewChoice::Neither => "Request neither",
        }
    }

    pub fn review_and_doi(self) -> (bool, bool) {
        match self {
            ReviewChoice::ReviewAndDoi => (true, true),
            ReviewChoice::ReviewOnly => (true, false),
            ReviewChoice::Neither => (false, false),
        }
    }
}

/// What `submit` does when the PDF it would send is older than a `.tex` file in the folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
#[value(rename_all = "snake_case")]
pub enum StalePdf {
    /// At a terminal, ask whether to send the PDF or the LaTeX source; otherwise stop.
    Ask,
    /// Send the folder as LaTeX, and say why the PDF was skipped.
    Latex,
    /// Stop before anything is sent.
    Stop,
    /// Send the PDF anyway.
    Pdf,
}

impl StalePdf {
    pub fn key(self) -> &'static str {
        match self {
            StalePdf::Ask => "ask",
            StalePdf::Latex => "latex",
            StalePdf::Stop => "stop",
            StalePdf::Pdf => "pdf",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SchemaVersion;

impl SchemaVersion {
    const CURRENT: u32 = 1;
}

impl Serialize for SchemaVersion {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u32(Self::CURRENT)
    }
}

impl<'de> Deserialize<'de> for SchemaVersion {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match u32::deserialize(deserializer)? {
            Self::CURRENT => Ok(SchemaVersion),
            other => Err(serde::de::Error::custom(format!(
                "schema_version {other} is not one this valency understands (it writes {}); \
                 update valency",
                Self::CURRENT
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LicenseId(pub String);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelatedIdentifier {
    pub scheme: IdentifierScheme,
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relation: Option<Relation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attested_relation: Option<AttestedRelation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IdentifierScheme {
    Doi,
    Url,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Relation {
    IsVersionOf,
    IsPreprintOf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[expect(clippy::enum_variant_names, reason = "DataCite's relation type names")]
pub enum AttestedRelation {
    IsVersionOf,
    IsPreprintOf,
    IsIdenticalTo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fields {
    pub primary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secondary: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub topics: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "AuthorRepr", into = "AuthorRepr")]
pub enum Author {
    Person(Person),
    Organization { organization: OrgId },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Person {
    pub given_names: String,
    pub family_name: Option<String>,
    pub appears_as: Option<String>,
    pub email: Option<Email>,
    pub orcid: Option<Orcid>,
    pub submitter: bool,
    pub affiliations: Vec<Affiliation>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Affiliation {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OrgId(pub String);

/// One flat table, so an unknown key gets serde's "unknown field" error, which
/// an untagged enum would swallow.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AuthorRepr {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    given_names: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    family_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    appears_as: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    email: Option<Email>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    orcid: Option<Orcid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    me: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    affiliations: Option<Vec<Affiliation>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    organization: Option<OrgId>,
}

impl TryFrom<AuthorRepr> for Author {
    type Error = String;

    fn try_from(repr: AuthorRepr) -> Result<Self, String> {
        let AuthorRepr {
            given_names,
            family_name,
            appears_as,
            email,
            orcid,
            me,
            affiliations,
            organization,
        } = repr;
        if let Some(organization) = organization {
            let has_person_keys = given_names.is_some()
                || family_name.is_some()
                || appears_as.is_some()
                || email.is_some()
                || orcid.is_some()
                || me.is_some()
                || affiliations.is_some();
            if has_person_keys {
                return Err("an author with `organization` takes no other keys; \
                            give a person their own [[authors]] entry"
                    .into());
            }
            return Ok(Author::Organization { organization });
        }
        let Some(given_names) = given_names else {
            return Err(
                "an author needs `given_names`, or `organization` for an organization".into(),
            );
        };
        Ok(Author::Person(Person {
            given_names,
            family_name,
            appears_as,
            email,
            orcid,
            submitter: me.unwrap_or(false),
            affiliations: affiliations.unwrap_or_default(),
        }))
    }
}

impl From<Author> for AuthorRepr {
    fn from(author: Author) -> Self {
        match author {
            Author::Person(person) => AuthorRepr {
                given_names: Some(person.given_names),
                family_name: person.family_name,
                appears_as: person.appears_as,
                email: person.email,
                orcid: person.orcid,
                me: person.submitter.then_some(true),
                affiliations: Some(person.affiliations).filter(|list| !list.is_empty()),
                organization: None,
            },
            Author::Organization { organization } => AuthorRepr {
                given_names: None,
                family_name: None,
                appears_as: None,
                email: None,
                orcid: None,
                me: None,
                affiliations: None,
                organization: Some(organization),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Email(String);

impl Email {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for Email {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, String> {
        let value = raw.trim();
        let well_formed = match value.split_once('@') {
            Some((local, domain)) => {
                !local.is_empty()
                    && !domain.is_empty()
                    && !domain.contains('@')
                    && !value.chars().any(|c| c.is_whitespace() || c.is_control())
            }
            None => false,
        };
        if well_formed {
            Ok(Email(value.to_owned()))
        } else {
            Err(format!("{raw:?} is not an email address"))
        }
    }
}

impl TryFrom<String> for Email {
    type Error = String;

    fn try_from(raw: String) -> Result<Self, String> {
        raw.parse()
    }
}

impl From<Email> for String {
    fn from(email: Email) -> Self {
        email.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Orcid(String);

impl Orcid {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for Orcid {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, String> {
        let value = raw.trim();
        let value = strip_resolver_prefix(value).unwrap_or(value);
        let value = value.strip_suffix('/').unwrap_or(value);
        let canonical = match value.strip_suffix('x') {
            Some(base) => format!("{base}X"),
            None => value.to_owned(),
        };
        if is_valid_orcid(&canonical) {
            Ok(Orcid(canonical))
        } else {
            Err(format!(
                "{raw:?} is not a valid ORCID iD. An ORCID iD looks like 0000-0002-1825-0097, \
                 and its last character is a check digit"
            ))
        }
    }
}

/// `orcid.org/` with an optional `http(s)://` and `www.` before it, all or
/// nothing, as Hub matches it.
fn strip_resolver_prefix(value: &str) -> Option<&str> {
    let mut rest = value;
    for scheme in ["https://", "http://"] {
        if let Some(after) = strip_prefix_ignore_case(rest, scheme) {
            rest = after;
            break;
        }
    }
    let rest = strip_prefix_ignore_case(rest, "www.").unwrap_or(rest);
    strip_prefix_ignore_case(rest, "orcid.org/")
}

fn strip_prefix_ignore_case<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    let head = value.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &value[prefix.len()..])
}

/// Four hyphenated groups of four, the last character an ISO 7064 MOD 11-2
/// check over the first fifteen digits (`X` for 10).
fn is_valid_orcid(value: &str) -> bool {
    let bytes = value.as_bytes();
    let shaped = bytes.len() == 19
        && bytes.iter().enumerate().all(|(i, &b)| match i {
            4 | 9 | 14 => b == b'-',
            18 => b.is_ascii_digit() || b == b'X',
            _ => b.is_ascii_digit(),
        });
    if !shaped {
        return false;
    }
    let digits: Vec<u32> = bytes
        .iter()
        .filter(|b| b.is_ascii_digit())
        .take(15)
        .map(|b| u32::from(b - b'0'))
        .collect();
    let total = digits.iter().fold(0, |total, digit| (total + digit) * 2);
    let check = match (12 - total % 11) % 11 {
        10 => b'X',
        n => b'0' + n as u8,
    };
    bytes[18] == check
}

impl TryFrom<String> for Orcid {
    type Error = String;

    fn try_from(raw: String) -> Result<Self, String> {
        raw.parse()
    }
}

impl From<Orcid> for String {
    fn from(orcid: Orcid) -> Self {
        orcid.0
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "AiUseRepr", into = "AiUseRepr")]
pub enum AiUse {
    None,
    Contributors(Vec<MachineContributor>),
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AiUseRepr {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    none: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    contributors: Vec<MachineContributor>,
}

impl TryFrom<AiUseRepr> for AiUse {
    type Error = &'static str;

    fn try_from(repr: AiUseRepr) -> Result<Self, &'static str> {
        match (repr.none.unwrap_or(false), repr.contributors.is_empty()) {
            (true, true) => Ok(AiUse::None),
            (false, false) => Ok(AiUse::Contributors(repr.contributors)),
            (true, false) => Err("[ai] takes `none = true` or [[ai.contributors]], not both"),
            (false, true) => Err("[ai] needs `none = true` or at least one [[ai.contributors]]"),
        }
    }
}

impl From<AiUse> for AiUseRepr {
    fn from(ai: AiUse) -> Self {
        match ai {
            AiUse::None => AiUseRepr {
                none: Some(true),
                contributors: Vec::new(),
            },
            AiUse::Contributors(contributors) => AiUseRepr {
                none: None,
                contributors,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "MachineContributorRepr", into = "MachineContributorRepr")]
pub enum MachineContributor {
    Kept {
        author_id: String,
        credit_roles: Vec<String>,
    },
    FromTemplate(TemplateContributor),
}

#[derive(Debug, Clone, PartialEq)]
pub struct TemplateContributor {
    pub template_id: Uuid,
    pub component_ids: Vec<Uuid>,
    pub credit_roles: Vec<String>,
    pub attribution_level: Option<AttributionLevel>,
    pub display_name: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MachineContributorRepr {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    author_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    template_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    component_ids: Vec<Uuid>,
    credit_roles: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    attribution_level: Option<AttributionLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    display_name: Option<String>,
}

impl TryFrom<MachineContributorRepr> for MachineContributor {
    type Error = &'static str;

    fn try_from(repr: MachineContributorRepr) -> Result<Self, &'static str> {
        let MachineContributorRepr {
            author_id,
            template_id,
            component_ids,
            credit_roles,
            attribution_level,
            display_name,
        } = repr;
        match (author_id, template_id) {
            (Some(_), Some(_)) => {
                Err("an AI contributor takes `author_id` or `template_id`, not both")
            }
            (None, None) => Err(
                "an AI contributor needs `template_id` to add one from the catalog, \
                                 or `author_id` to keep one the work already credits",
            ),
            (Some(author_id), None) => {
                if component_ids.is_empty() && attribution_level.is_none() && display_name.is_none()
                {
                    Ok(MachineContributor::Kept {
                        author_id,
                        credit_roles,
                    })
                } else {
                    Err(
                        "an AI contributor kept by `author_id` takes only `credit_roles`; \
                         remove it and add a new one to change the model",
                    )
                }
            }
            (None, Some(template_id)) => {
                Ok(MachineContributor::FromTemplate(TemplateContributor {
                    template_id,
                    component_ids,
                    credit_roles,
                    attribution_level,
                    display_name,
                }))
            }
        }
    }
}

impl From<MachineContributor> for MachineContributorRepr {
    fn from(contributor: MachineContributor) -> Self {
        match contributor {
            MachineContributor::Kept {
                author_id,
                credit_roles,
            } => MachineContributorRepr {
                author_id: Some(author_id),
                template_id: None,
                component_ids: Vec::new(),
                credit_roles,
                attribution_level: None,
                display_name: None,
            },
            MachineContributor::FromTemplate(template) => MachineContributorRepr {
                author_id: None,
                template_id: Some(template.template_id),
                component_ids: template.component_ids,
                credit_roles: template.credit_roles,
                attribution_level: template.attribution_level,
                display_name: template.display_name,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AttributionLevel {
    Author,
    Collaborator,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ancillary {
    pub answer: AncillaryAnswer,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<AncillaryItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AncillaryAnswer {
    Yes,
    No,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AncillaryItem {
    pub role: AncillaryRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof_system: Option<ProofSystem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AncillaryRole {
    FormalProof,
    FormalProofRegistry,
    Astra,
    ProofLink,
    Code,
    Data,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProofSystem {
    Lean4,
    Bend2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attested;

impl Serialize for Attested {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bool(true)
    }
}

impl<'de> Deserialize<'de> for Attested {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if serde_json::Value::deserialize(deserializer)? == serde_json::Value::Bool(true) {
            Ok(Attested)
        } else {
            Err(serde::de::Error::custom(NOT_ATTESTED))
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HubPointer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submission: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<Uuid>,
}

impl fmt::Display for Orcid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Display for Email {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orcid_accepts_a_valid_check_digit() {
        let orcid: Orcid = "0000-0002-1825-0097".parse().unwrap();
        assert_eq!(orcid.as_str(), "0000-0002-1825-0097");
    }

    #[test]
    fn orcid_refuses_a_bad_check_digit() {
        let err = "0000-0002-1825-0098".parse::<Orcid>().unwrap_err();
        assert!(err.contains("check digit"), "{err}");
    }

    #[test]
    fn orcid_strips_the_url_and_uppercases_x() {
        let orcid: Orcid = " https://orcid.org/0000-0002-9079-593x/ ".parse().unwrap();
        assert_eq!(orcid.as_str(), "0000-0002-9079-593X");
        let orcid: Orcid = "www.ORCID.org/0000-0002-1825-0097".parse().unwrap();
        assert_eq!(orcid.as_str(), "0000-0002-1825-0097");
    }

    #[test]
    fn orcid_refuses_the_wrong_shape() {
        for raw in [
            "https://0000-0002-1825-0097",
            "www.0000-0002-1825-0097",
            "0000000218250097",
            "0000-0002-1825-009",
            "０000-0002-1825-0097",
            "",
        ] {
            assert!(raw.parse::<Orcid>().is_err(), "{raw:?}");
        }
    }

    #[test]
    fn email_needs_one_at_and_no_spaces() {
        assert_eq!(
            Email::from_str(" ada@example.edu ").unwrap().as_str(),
            "ada@example.edu"
        );
        for raw in [
            "ada",
            "@example.edu",
            "ada@",
            "a@b@c",
            "ada lovelace@example.edu",
        ] {
            assert!(raw.parse::<Email>().is_err(), "{raw:?}");
        }
    }

    fn answers_with_ai(ai: &str) -> Result<Answers, toml::de::Error> {
        toml::from_str(&format!(
            r#"
            schema_version = 1
            license = "CC-BY-4.0"
            attested = true
            [fields]
            primary = "oceanography"
            [[authors]]
            given_names = "Ada"
            [ancillary]
            answer = "no"
            {ai}
            "#
        ))
    }

    #[test]
    fn answers_ai_none_and_contributors_are_exclusive() {
        let both = "[ai]\nnone = true\n[[ai.contributors]]\ntemplate_id = \"2b7e0c9a-1d3f-4e5a-8b6c-7d8e9f0a1b2c\"\ncredit_roles = []";
        let err = answers_with_ai(both).unwrap_err();
        assert!(err.message().contains("not both"), "{err}");

        let neither = "[ai]";
        let err = answers_with_ai(neither).unwrap_err();
        assert!(err.message().contains("at least one"), "{err}");

        let none = answers_with_ai("[ai]\nnone = true").unwrap();
        assert_eq!(none.ai, AiUse::None);
    }

    #[test]
    fn answers_ai_contributor_is_kept_or_from_a_template() {
        let both = "[ai]\n[[ai.contributors]]\nauthor_id = \"a\"\ntemplate_id = \"2b7e0c9a-1d3f-4e5a-8b6c-7d8e9f0a1b2c\"\ncredit_roles = []";
        let err = answers_with_ai(both).unwrap_err();
        assert!(err.message().contains("not both"), "{err}");

        let neither = "[ai]\n[[ai.contributors]]\ncredit_roles = []";
        let err = answers_with_ai(neither).unwrap_err();
        assert!(err.message().contains("needs `template_id`"), "{err}");

        let renamed =
            "[ai]\n[[ai.contributors]]\nauthor_id = \"a\"\ndisplay_name = \"x\"\ncredit_roles = []";
        let err = answers_with_ai(renamed).unwrap_err();
        assert!(err.message().contains("takes only `credit_roles`"), "{err}");

        let kept = "[ai]\n[[ai.contributors]]\nauthor_id = \"a\"\ncredit_roles = [\"Software\"]";
        let ai = answers_with_ai(kept).unwrap().ai;
        let expected = MachineContributor::Kept {
            author_id: "a".into(),
            credit_roles: vec!["Software".into()],
        };
        assert_eq!(ai, AiUse::Contributors(vec![expected]));
    }

    #[test]
    fn answers_author_is_a_person_or_an_organization() {
        let mixed =
            "[ai]\nnone = true\n[[authors]]\norganization = \"O_7f3k2m9q\"\nemail = \"x@y.z\"";
        let err = answers_with_ai(mixed).unwrap_err();
        assert!(err.message().contains("takes no other keys"), "{err}");

        for key in ["me = false", "affiliations = []"] {
            let mixed =
                format!("[ai]\nnone = true\n[[authors]]\norganization = \"O_7f3k2m9q\"\n{key}");
            let err = answers_with_ai(&mixed).unwrap_err();
            assert!(
                err.message().contains("takes no other keys"),
                "{key}: {err}"
            );
        }
    }
}
