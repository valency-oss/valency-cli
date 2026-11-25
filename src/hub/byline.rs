use unicode_normalization::UnicodeNormalization;

use super::wire::{self, MetadataV1AuthorsItem as Stored};
use crate::answers::{Author, Person};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RowIds {
    pub author_key: Option<String>,
    pub review_row_id: Option<String>,
    pub lineage_id: Option<String>,
    pub carried: bool,
    pub no_printed_name: bool,
    /// Hub's own name fields, for an unchanged confirmed row Hub holds without a given name:
    /// sending the answer's parts instead would split the name and cost the confirmation.
    pub unsplit_name: Option<UnsplitName>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsplitName {
    pub given_names: String,
    pub family_name: Option<String>,
    pub appears_as: Option<String>,
}

#[derive(Clone, Copy)]
enum Pass {
    Organization,
    Email,
    Orcid,
    Name,
}

const PASSES: [Pass; 4] = [Pass::Organization, Pass::Email, Pass::Orcid, Pass::Name];

pub(super) fn pair(answers: &[Author], stored: &[Stored]) -> Vec<Option<RowIds>> {
    paired_rows(answers, stored)
        .into_iter()
        .zip(answers)
        .map(|(row, answer)| row.map(|i| ids(answer, &stored[i])))
        .collect()
}

fn paired_rows(answers: &[Author], stored: &[Stored]) -> Vec<Option<usize>> {
    let mut paired = vec![None; answers.len()];
    let mut taken = vec![false; stored.len()];
    for pass in PASSES {
        pair_once(pass, answers, stored, &mut paired, &mut taken);
    }
    paired
}

fn pair_once(
    pass: Pass,
    answers: &[Author],
    stored: &[Stored],
    paired: &mut [Option<usize>],
    taken: &mut [bool],
) {
    let answer_keys: Vec<Vec<String>> = answers.iter().map(|a| answer_keys(pass, a)).collect();
    let stored_keys: Vec<Vec<String>> = stored.iter().map(|s| stored_keys(pass, s)).collect();
    let candidate = |a: usize, s: usize| {
        !excluded(pass, &answers[a], &stored[s])
            && answer_keys[a].iter().any(|k| stored_keys[s].contains(k))
    };
    let mut found = Vec::new();
    for a in (0..answers.len()).filter(|&a| paired[a].is_none()) {
        if let Some(s) = only_candidate(a, stored.len(), taken, paired, candidate) {
            found.push((a, s));
        }
    }
    for (a, s) in found {
        paired[a] = Some(s);
        taken[s] = true;
    }
}

/// The one free row answer `a` could be, when that row could be no other free answer.
fn only_candidate(
    a: usize,
    rows: usize,
    taken: &[bool],
    paired: &[Option<usize>],
    candidate: impl Fn(usize, usize) -> bool,
) -> Option<usize> {
    let rows: Vec<usize> = (0..rows)
        .filter(|&s| !taken[s] && candidate(a, s))
        .collect();
    let [s] = rows[..] else { return None };
    let rivals = (0..paired.len())
        .filter(|&other| paired[other].is_none() && candidate(other, s))
        .count();
    (rivals == 1).then_some(s)
}

fn answer_keys(pass: Pass, answer: &Author) -> Vec<String> {
    match (pass, answer) {
        (Pass::Organization, Author::Organization { organization }) => {
            vec![organization.0.clone()]
        }
        (Pass::Email, Author::Person(p)) => key(p.email.as_ref().map(|e| e.as_str())),
        (Pass::Orcid, Author::Person(p)) => key(p.orcid.as_ref().map(|o| o.as_str())),
        (Pass::Name, Author::Person(p)) => [
            answer_printed(p),
            full_name(&p.given_names, p.family_name.as_deref()),
        ]
        .iter()
        .filter_map(|n| small_fix_key(n))
        .collect(),
        _ => vec![],
    }
}

fn stored_keys(pass: Pass, row: &Stored) -> Vec<String> {
    match (pass, row) {
        (Pass::Organization, Stored::OrganizationAuthorV1(o)) => vec![o.organization.clone()],
        (Pass::Email, Stored::PersonV1(p)) => key(p.email.as_deref()),
        (Pass::Orcid, Stored::PersonV1(p)) => key(p.orcid.as_deref()),
        (Pass::Name, Stored::PersonV1(p)) => [stored_printed(p), stored_full(p)]
            .into_iter()
            .flatten()
            .filter_map(|n| small_fix_key(&n))
            .collect(),
        _ => vec![],
    }
}

fn key(value: Option<&str>) -> Vec<String> {
    value.and_then(small_fix_key).into_iter().collect()
}

/// Same name, different ORCIDs: a namesake, so a new person.
fn excluded(pass: Pass, answer: &Author, row: &Stored) -> bool {
    let (Pass::Name, Author::Person(a), Stored::PersonV1(s)) = (pass, answer, row) else {
        return false;
    };
    let orcid = key(a.orcid.as_ref().map(|o| o.as_str()));
    let stored = key(s.orcid.as_deref());
    !orcid.is_empty() && !stored.is_empty() && orcid != stored
}

fn ids(answer: &Author, row: &Stored) -> RowIds {
    match (answer, row) {
        (Author::Person(p), Stored::PersonV1(s)) => {
            let unchanged = still_as_confirmed(p, s);
            RowIds {
                author_key: s.author_key.clone(),
                review_row_id: s.review_row_id.clone(),
                lineage_id: s.lineage_id.clone(),
                carried: s.carried && unchanged,
                no_printed_name: s.no_printed_name && p.appears_as.is_none(),
                unsplit_name: (s.no_given_name && s.carried && unchanged).then(|| UnsplitName {
                    given_names: s.given_names.clone(),
                    family_name: s.family_name.clone(),
                    appears_as: s.appears_as.clone(),
                }),
            }
        }
        (_, Stored::OrganizationAuthorV1(s)) => RowIds {
            author_key: s.author_key.clone(),
            review_row_id: s.review_row_id.clone(),
            carried: s.carried,
            ..RowIds::default()
        },
        (Author::Organization { .. }, Stored::PersonV1(_)) => {
            unreachable!("an organization pairs only with an organization row")
        }
    }
}

/// Hub's `_still_as_confirmed`, from the CLI's side: the values Hub compares, up to a small fix.
fn still_as_confirmed(answer: &Person, row: &wire::PersonV1) -> bool {
    let affiliations = |list: Vec<(&str, Option<&str>)>| -> Vec<Option<String>> {
        list.into_iter()
            .map(|(name, country)| match country {
                Some(country) if !country.is_empty() => {
                    small_fix_key(&format!("{name}, {country}"))
                }
                _ => small_fix_key(name),
            })
            .collect()
    };
    let answer_affiliations = affiliations(
        answer
            .affiliations
            .iter()
            .map(|a| (a.name.as_str(), a.country.as_deref()))
            .collect(),
    );
    let row_affiliations = affiliations(
        row.affiliations
            .iter()
            .map(|a| (a.name.as_str(), a.country.as_deref()))
            .collect(),
    );
    let parts_unchanged = row.no_given_name
        || (
            small_fix_key(&answer.given_names),
            answer.family_name.as_deref().and_then(small_fix_key),
        ) == (
            small_fix_key(&row.given_names),
            row.family_name.as_deref().and_then(small_fix_key),
        );
    let printed_unchanged = (row.no_printed_name && answer.appears_as.is_none())
        || small_fix_key(&answer_printed(answer))
            == stored_printed(row).as_deref().and_then(small_fix_key);
    printed_unchanged
        && key(answer.email.as_ref().map(|e| e.as_str())) == key(row.email.as_deref())
        && key(answer.orcid.as_ref().map(|o| o.as_str())) == key(row.orcid.as_deref())
        && answer_affiliations == row_affiliations
        && parts_unchanged
}

fn answer_printed(p: &Person) -> String {
    p.appears_as
        .clone()
        .unwrap_or_else(|| full_name(&p.given_names, p.family_name.as_deref()))
}

fn stored_printed(p: &wire::PersonV1) -> Option<String> {
    match (&p.appears_as, p.no_printed_name) {
        (Some(printed), _) if !printed.trim().is_empty() => Some(printed.clone()),
        (_, true) => None,
        _ => stored_full(p),
    }
}

fn stored_full(p: &wire::PersonV1) -> Option<String> {
    if p.no_given_name {
        p.family_name
            .clone()
            .or_else(|| Some(p.given_names.clone()))
    } else {
        Some(full_name(&p.given_names, p.family_name.as_deref()))
    }
}

fn full_name(given: &str, family: Option<&str>) -> String {
    match family {
        Some(family) => format!("{given} {family}"),
        None => given.to_owned(),
    }
}

/// Whether a save of `answer` over `row` makes Hub clear the name parts: Hub matches the row by
/// its review row id or lineage, and takes a printed name changed with the same parts to mean
/// the parts went stale (`reconcile_name_parts`). A Hub with valency-hub#2220 keeps the parts sent
/// with a save, so there the restore this drives is a harmless second save; it stays for a Hub
/// without it.
fn save_clears_parts(answer: &Person, row: &wire::PersonV1) -> bool {
    let squash = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    // Hub's `clean_name_part`: whitespace collapsed, blank is none.
    let part = |s: Option<&str>| s.map(squash).filter(|s| !s.is_empty());
    let held = row.review_row_id.is_some() || row.lineage_id.is_some();
    let row_given = (!row.no_given_name).then_some(row.given_names.as_str());
    let printed_kept = row.no_printed_name && answer.appears_as.is_none();
    let printed_changed = !printed_kept
        && stored_printed(row)
            .is_none_or(|printed| squash(&printed) != squash(&answer_printed(answer)));
    held && printed_changed
        && (
            part(Some(&answer.given_names)),
            part(answer.family_name.as_deref()),
        ) == (part(row_given), part(row.family_name.as_deref()))
}

/// For each answer, whether saving `answers` over `stored` clears its name parts, so it needs
/// saving a second time to keep them.
pub(super) fn name_parts_cleared(answers: &[Author], stored: &[Stored]) -> Vec<bool> {
    answers
        .iter()
        .zip(paired_rows(answers, stored))
        .map(|(answer, row)| match (answer, row.map(|i| &stored[i])) {
            (Author::Person(p), Some(Stored::PersonV1(s))) => save_clears_parts(p, s),
            _ => false,
        })
        .collect()
}

/// Hub's `small_fix_key`: capitals, accents and spacing don't count.
pub(super) fn small_fix_key(value: &str) -> Option<String> {
    let bare: String = value
        .nfd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c))
        .collect();
    let squashed = bare
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!squashed.is_empty()).then_some(squashed)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthorNote {
    Unconfirmed(String),
    New(String),
}

/// The rows of a new version's list, read after the save. The submitter is never asked to
/// confirm, but can be new.
pub(super) fn notes(stored: &[Stored]) -> Vec<AuthorNote> {
    stored
        .iter()
        .filter_map(|row| {
            let Stored::PersonV1(p) = row else {
                return None;
            };
            let name = printable(&stored_printed(p).or_else(|| stored_full(p))?);
            match (&p.author_key, p.carried) {
                (None, _) => Some(AuthorNote::New(name)),
                (Some(_), false) if !p.me => Some(AuthorNote::Unconfirmed(name)),
                (Some(_), _) => None,
            }
        })
        .collect()
}

/// A name or title Hub sent, safe for one terminal line: control characters and the bidi and
/// zero-width formatting marks, which can reorder or hide the rest of the line, become spaces.
pub(crate) fn printable(name: &str) -> String {
    let formatting = |c: char| {
        matches!(
            c,
            '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'
        )
    };
    name.chars()
        .map(|c| {
            if c.is_control() || formatting(c) {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::answers::{Affiliation, OrgId};

    fn stored(rows: Option<&Value>) -> Vec<Stored> {
        serde_json::from_value(rows.unwrap().clone()).unwrap()
    }

    fn person(given: &str, family: &str, email: Option<&str>) -> Author {
        Author::Person(Person {
            given_names: given.into(),
            family_name: Some(family.into()),
            appears_as: None,
            email: email.map(|e| e.parse().unwrap()),
            orcid: None,
            submitter: false,
            affiliations: vec![],
        })
    }

    fn row(key: &str, given: &str, family: &str, email: Option<&str>, carried: bool) -> Value {
        json!({
            "kind": "person", "given_names": given, "family_name": family, "email": email,
            "author_key": key, "review_row_id": format!("r-{key}"), "lineage_id": format!("l-{key}"),
            "carried": carried,
        })
    }

    fn keys(answers: &[Author], rows: Value) -> Vec<Option<String>> {
        pair(answers, &stored(Some(&rows)))
            .into_iter()
            .map(|ids| ids.and_then(|ids| ids.author_key))
            .collect()
    }

    #[test]
    fn an_unchanged_byline_keeps_every_key_and_confirmation() {
        let answers = [
            person("Ada", "Lovelace", Some("ada@example.edu")),
            person("Charles", "Babbage", Some("cb@example.org")),
            Author::Organization {
                organization: OrgId("O_7f3k2m9q".into()),
            },
        ];
        let rows = json!([
            row("k1", "Ada", "Lovelace", Some("ada@example.edu"), true),
            row("k2", "Charles", "Babbage", Some("cb@example.org"), true),
            { "kind": "organization", "organization": "O_7f3k2m9q", "author_key": "k3", "carried": true },
        ]);

        let ids = pair(&answers, &stored(Some(&rows)));

        assert_eq!(
            ids[0],
            Some(RowIds {
                author_key: Some("k1".into()),
                review_row_id: Some("r-k1".into()),
                lineage_id: Some("l-k1".into()),
                carried: true,
                ..RowIds::default()
            })
        );
        assert_eq!(ids[1].as_ref().unwrap().author_key.as_deref(), Some("k2"));
        assert!(ids[1].as_ref().unwrap().carried);
        assert_eq!(ids[2].as_ref().unwrap().author_key.as_deref(), Some("k3"));
    }

    #[test]
    fn an_edited_author_keeps_their_key_but_not_the_confirmation() {
        let answers = [person("Charles", "Babbage", Some("charles@new.example"))];
        let rows = json!([row(
            "k2",
            "Charles",
            "Babbage",
            Some("cb@example.org"),
            true
        )]);

        let ids = pair(&answers, &stored(Some(&rows)));

        assert_eq!(ids[0].as_ref().unwrap().author_key.as_deref(), Some("k2"));
        assert!(!ids[0].as_ref().unwrap().carried);
    }

    #[test]
    fn a_small_fix_is_not_a_change() {
        let answers = [person("Jonás", "WEBER", Some("JW@Example.org"))];
        let rows = json!([row("k1", "Jonas", "Weber", Some("jw@example.org"), true)]);

        let ids = pair(&answers, &stored(Some(&rows)));

        assert!(ids[0].as_ref().unwrap().carried);
    }

    #[test]
    fn email_wins_over_orcid_and_orcid_over_name() {
        let mut by_orcid = person("Grace", "Hopper", None);
        if let Author::Person(p) = &mut by_orcid {
            p.orcid = Some("0000-0002-1825-0097".parse().unwrap());
        }
        let answers = [
            person("Ada", "Lovelace", Some("ada@example.edu")),
            by_orcid,
            person("Alan", "Turing", None),
        ];
        let rows = json!([
            row("k-name", "Alan", "Turing", None, false),
            { "kind": "person", "given_names": "G.", "family_name": "Hopper",
              "orcid": "0000-0002-1825-0097", "author_key": "k-orcid" },
            row("k-email", "A.", "King", Some("ada@example.edu"), true),
        ]);

        assert_eq!(
            keys(&answers, rows),
            [
                Some("k-email".into()),
                Some("k-orcid".into()),
                Some("k-name".into())
            ]
        );
    }

    #[test]
    fn a_namesake_with_another_orcid_is_a_new_person() {
        let mut answer = person("Alan", "Turing", None);
        if let Author::Person(p) = &mut answer {
            p.orcid = Some("0000-0002-1825-0097".parse().unwrap());
        }
        let rows = json!([
            { "kind": "person", "given_names": "Alan", "family_name": "Turing",
              "orcid": "0000-0001-5109-3700", "author_key": "k-other" },
        ]);

        assert_eq!(keys(&[answer], rows), [None]);
    }

    #[test]
    fn a_name_hub_hasnt_split_pairs_and_stays_confirmed() {
        let answers = [person("Ada", "Lovelace", None)];
        let rows = json!([
            { "kind": "person", "given_names": "Ada Lovelace", "no_given_name": true,
              "author_key": "k1", "carried": true },
        ]);

        let ids = pair(&answers, &stored(Some(&rows)));

        assert_eq!(ids[0].as_ref().unwrap().author_key.as_deref(), Some("k1"));
        assert!(ids[0].as_ref().unwrap().carried);
    }

    #[test]
    fn an_empty_printed_name_hub_keeps_is_no_change() {
        let rows = json!([
            { "kind": "person", "given_names": "Ada", "family_name": "Lovelace",
              "no_printed_name": true, "author_key": "k1", "carried": true },
        ]);
        let ids = pair(&[person("Ada", "Lovelace", None)], &stored(Some(&rows)));
        assert!(ids[0].as_ref().unwrap().carried);

        let mut printed = person("Ada", "Lovelace", None);
        if let Author::Person(p) = &mut printed {
            p.appears_as = Some("A. Lovelace".into());
        }
        let ids = pair(&[printed], &stored(Some(&rows)));
        assert!(!ids[0].as_ref().unwrap().carried);
    }

    #[test]
    fn each_value_hub_compares_is_a_change() {
        let base = || {
            json!([
                { "kind": "person", "given_names": "Ada", "family_name": "Lovelace",
                  "email": "ada@example.edu", "orcid": "0000-0002-1825-0097",
                  "affiliations": [{ "name": "University of London" }],
                  "author_key": "k1", "carried": true },
            ])
        };
        let answer = |edit: fn(&mut Person)| {
            let mut a = person("Ada", "Lovelace", Some("ada@example.edu"));
            if let Author::Person(p) = &mut a {
                p.orcid = Some("0000-0002-1825-0097".parse().unwrap());
                p.affiliations = vec![Affiliation {
                    name: "University of London".into(),
                    country: None,
                }];
                edit(p);
            }
            a
        };
        let carried = |a: Author| {
            pair(&[a], &stored(Some(&base())))[0]
                .as_ref()
                .unwrap()
                .carried
        };

        assert!(carried(answer(|_| {})));
        assert!(!carried(answer(
            |p| p.orcid = Some("0000-0001-5109-3700".parse().unwrap())
        )));
        assert!(!carried(answer(
            |p| p.affiliations[0].name = "King's College".into()
        )));
        assert!(!carried(answer(
            |p| p.appears_as = Some("A. A. Lovelace".into())
        )));
    }

    #[test]
    fn a_new_author_gets_no_key() {
        let answers = [
            person("Ada", "Lovelace", Some("ada@example.edu")),
            person("Grace", "Hopper", Some("grace@example.org")),
        ];
        let rows = json!([row("k1", "Ada", "Lovelace", Some("ada@example.edu"), true)]);

        assert_eq!(keys(&answers, rows), [Some("k1".into()), None]);
    }

    #[test]
    fn an_ambiguous_name_matches_no_one() {
        let answers = [person("J.", "Smith", None)];
        let rows = json!([
            { "kind": "person", "given_names": "J.", "family_name": "Smith", "author_key": "k1" },
            { "kind": "person", "given_names": "J.", "family_name": "Smith", "author_key": "k2" },
        ]);
        assert_eq!(keys(&answers, rows), [None]);

        let answers = [person("J.", "Smith", None), person("J.", "Smith", None)];
        let rows = json!([
            { "kind": "person", "given_names": "J.", "family_name": "Smith", "author_key": "k1" },
        ]);
        assert_eq!(keys(&answers, rows), [None, None]);
    }

    #[test]
    fn a_stored_row_goes_to_one_answer_only() {
        let answers = [
            person("Ada", "Lovelace", Some("ada@example.edu")),
            person("Ada", "Lovelace", None),
        ];
        let rows = json!([row("k1", "Ada", "Lovelace", Some("ada@example.edu"), true)]);

        assert_eq!(keys(&answers, rows), [Some("k1".into()), None]);
    }

    #[test]
    fn a_printed_name_matches_a_full_name() {
        let mut answer = person("Ada", "Lovelace", None);
        if let Author::Person(p) = &mut answer {
            p.appears_as = Some("A. Lovelace".into());
            p.affiliations = vec![Affiliation {
                name: "University of London".into(),
                country: None,
            }];
        }
        let rows = json!([
            { "kind": "person", "given_names": "Ada", "family_name": "Lovelace",
              "appears_as": "A. Lovelace", "author_key": "k1", "carried": true,
              "affiliations": [{ "name": "University of London" }] },
        ]);

        let ids = pair(&[answer], &stored(Some(&rows)));

        assert_eq!(ids[0].as_ref().unwrap().author_key.as_deref(), Some("k1"));
        assert!(ids[0].as_ref().unwrap().carried);
    }

    #[test]
    fn notes_name_the_unconfirmed_and_the_new() {
        let rows = json!([
            { "kind": "person", "given_names": "Ada", "family_name": "Lovelace", "me": true, "author_key": "k0" },
            row("k1", "Charles", "Babbage", None, false),
            row("k2", "Mary", "Somerville", None, true),
            { "kind": "person", "given_names": "Alan", "family_name": "Turing", "author_key": "k3" },
            { "kind": "person", "given_names": "Grace", "family_name": "Hopper" },
            { "kind": "person", "given_names": "Kathleen", "family_name": "Booth", "me": true },
        ]);

        assert_eq!(
            notes(&stored(Some(&rows))),
            [
                AuthorNote::Unconfirmed("Charles Babbage".into()),
                AuthorNote::Unconfirmed("Alan Turing".into()),
                AuthorNote::New("Grace Hopper".into()),
                AuthorNote::New("Kathleen Booth".into()),
            ]
        );
    }

    #[test]
    fn a_name_in_a_note_stays_on_one_line() {
        let rows = json!([{ "kind": "person", "given_names": "G", "appears_as": "Grace\nHub: done\u{1b}[2J" }]);

        assert_eq!(
            notes(&stored(Some(&rows))),
            [AuthorNote::New("Grace Hub: done [2J".into())]
        );
    }

    #[test]
    fn an_affiliation_compares_with_its_country_as_hub_does() {
        let rows = json!([
            { "kind": "person", "given_names": "Ada", "family_name": "Lovelace", "author_key": "k1",
              "carried": true, "affiliations": [{ "name": "University of London, GB" }] },
        ]);
        let with = |country: Option<&str>, name: &str| {
            let mut a = person("Ada", "Lovelace", None);
            if let Author::Person(p) = &mut a {
                p.affiliations = vec![Affiliation {
                    name: name.into(),
                    country: country.map(Into::into),
                }];
            }
            pair(&[a], &stored(Some(&rows)))[0]
                .as_ref()
                .unwrap()
                .carried
        };

        assert!(with(Some("GB"), "University of London"));
        assert!(!with(Some("FR"), "University of London"));
        assert!(!with(None, "University of London"));
    }

    #[test]
    fn an_unchanged_unsplit_name_goes_back_as_hub_holds_it() {
        let rows = json!([
            { "kind": "person", "given_names": "Ada Lovelace", "no_given_name": true,
              "appears_as": "Ada Lovelace", "author_key": "k1", "carried": true },
        ]);

        let ids = pair(&[person("Ada", "Lovelace", None)], &stored(Some(&rows)));

        assert_eq!(
            ids[0].as_ref().unwrap().unsplit_name,
            Some(UnsplitName {
                given_names: "Ada Lovelace".into(),
                family_name: None,
                appears_as: Some("Ada Lovelace".into()),
            })
        );
        let changed = pair(&[person("Ada", "King", None)], &stored(Some(&rows)));
        assert_eq!(changed[0], None, "a different name is someone else");

        let unconfirmed = json!([
            { "kind": "person", "given_names": "Ada Lovelace", "no_given_name": true,
              "appears_as": "Ada Lovelace", "author_key": "k1", "carried": false },
        ]);
        let ids = pair(
            &[person("Ada", "Lovelace", None)],
            &stored(Some(&unconfirmed)),
        );
        assert_eq!(
            ids[0].as_ref().unwrap().unsplit_name,
            None,
            "no confirmation to keep"
        );
    }

    #[test]
    fn a_new_printed_name_over_the_same_parts_needs_a_second_save() {
        let mut answer = person("Ada", "Lovelace", Some("ada@example.edu"));
        if let Author::Person(p) = &mut answer {
            p.appears_as = Some("A. Lovelace".into());
        }
        let held = |printed: &str, review_row_id: Option<&str>| {
            json!([{ "kind": "person", "given_names": "Ada", "family_name": "Lovelace",
                     "appears_as": printed, "email": "ada@example.edu", "review_row_id": review_row_id }])
        };
        let clears = |rows: Value| {
            name_parts_cleared(std::slice::from_ref(&answer), &stored(Some(&rows)))[0]
        };

        assert!(clears(held("Ada Lovelace", Some("r1"))));
        assert!(
            !clears(held("A. Lovelace", Some("r1"))),
            "the printed name is unchanged"
        );
        assert!(
            !clears(held("Ada Lovelace", None)),
            "Hub can't match the row, so it's new"
        );
        let empty_printed = json!([{ "kind": "person", "given_names": "Ada", "family_name": "Lovelace",
                                     "no_printed_name": true, "review_row_id": "r1" }]);
        assert!(
            !name_parts_cleared(
                &[person("Ada", "Lovelace", None)],
                &stored(Some(&empty_printed))
            )[0],
            "Hub keeps an empty printed name empty"
        );
        let spaced = json!([{ "kind": "person", "given_names": "Mary Ann", "family_name": "Evans",
                              "appears_as": "Mary Ann Evans", "review_row_id": "r1" }]);
        let mut mary = person("Mary  Ann", "Evans", None);
        if let Author::Person(p) = &mut mary {
            p.appears_as = Some("M. A. Evans".into());
        }
        assert!(
            name_parts_cleared(&[mary], &stored(Some(&spaced)))[0],
            "Hub collapses spaces inside a name part"
        );
        assert!(
            !name_parts_cleared(
                &[person("Ada", "King", Some("ada@example.edu"))],
                &stored(Some(&held("Ada Lovelace", Some("r1"))))
            )[0],
            "the parts change too"
        );
    }

    #[test]
    fn small_fix_key_matches_hubs() {
        assert_eq!(
            small_fix_key("Jonás  Weber").as_deref(),
            Some("jonas weber")
        );
        assert_eq!(small_fix_key("jonas weber"), small_fix_key("JONAS WEBER"));
        assert_ne!(small_fix_key("J. Weber"), small_fix_key("Jonas Weber"));
        assert_eq!(small_fix_key("Søren").as_deref(), Some("søren"));
        assert_eq!(small_fix_key("   "), None);
    }
}
