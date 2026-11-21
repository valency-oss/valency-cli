//! Pairs the authors in `valency.toml` with the rows Hub already holds, so the PATCH sends each
//! row's key and ids back and Hub keeps its person, confirmation and parser lineage. Hub decides
//! everything else at the save, as it does for the web: a row without a key is a new person.

use serde_json::Value;
use unicode_normalization::UnicodeNormalization;

use super::wire;
use crate::answers::{Author, Person};

/// What a row Hub holds keeps through the PATCH.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RowIds {
    pub author_key: Option<String>,
    pub review_row_id: Option<String>,
    pub lineage_id: Option<String>,
    pub carried: bool,
}

/// One author row from the metadata read.
#[derive(Debug, Clone)]
pub(super) enum Stored {
    Person(wire::PersonV1),
    Organization(wire::OrganizationAuthorV1),
}

pub(super) fn stored(authors: Option<&Value>) -> Vec<Stored> {
    let Some(Value::Array(rows)) = authors else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|row| match row.get("kind")?.as_str()? {
            "person" => serde_json::from_value(row.clone()).ok().map(Stored::Person),
            "organization" => serde_json::from_value(row.clone())
                .ok()
                .map(Stored::Organization),
            _ => None,
        })
        .collect()
}

/// Each answer's stored row, if one is clearly it: organizations by id, people by email, then
/// ORCID, then name. A stored row goes to at most one answer, and a value two candidates share
/// on either side matches neither.
pub(super) fn pair(answers: &[Author], stored: &[Stored]) -> Vec<Option<RowIds>> {
    let mut paired: Vec<Option<usize>> = vec![None; answers.len()];
    let mut taken = vec![false; stored.len()];
    let never = |_: usize, _: usize| false;

    let organization = |a: &Author| match a {
        Author::Organization { organization } => vec![organization.0.clone()],
        Author::Person(_) => vec![],
    };
    let stored_organization = |s: &Stored| match s {
        Stored::Organization(o) => vec![o.organization.clone()],
        Stored::Person(_) => vec![],
    };
    pair_by(
        answers,
        stored,
        &mut paired,
        &mut taken,
        organization,
        stored_organization,
        never,
    );

    let person = |f: fn(&Person) -> Vec<String>| {
        move |a: &Author| match a {
            Author::Person(p) => f(p),
            Author::Organization { .. } => vec![],
        }
    };
    let stored_person = |f: fn(&wire::PersonV1) -> Vec<String>| {
        move |s: &Stored| match s {
            Stored::Person(p) => f(p),
            Stored::Organization(_) => vec![],
        }
    };
    pair_by(
        answers,
        stored,
        &mut paired,
        &mut taken,
        person(|p| {
            p.email
                .iter()
                .filter_map(|e| small_fix_key(e.as_str()))
                .collect()
        }),
        stored_person(|p| {
            p.email
                .as_deref()
                .and_then(small_fix_key)
                .into_iter()
                .collect()
        }),
        never,
    );
    pair_by(
        answers,
        stored,
        &mut paired,
        &mut taken,
        person(|p| {
            p.orcid
                .iter()
                .filter_map(|o| small_fix_key(o.as_str()))
                .collect()
        }),
        stored_person(|p| {
            p.orcid
                .as_deref()
                .and_then(small_fix_key)
                .into_iter()
                .collect()
        }),
        never,
    );
    // A name is no match when both sides have an ORCID and they differ: a namesake.
    let orcid = |a: &Author| match a {
        Author::Person(p) => p.orcid.as_ref().and_then(|o| small_fix_key(o.as_str())),
        Author::Organization { .. } => None,
    };
    let stored_orcid = |s: &Stored| match s {
        Stored::Person(p) => p.orcid.as_deref().and_then(small_fix_key),
        Stored::Organization(_) => None,
    };
    let namesake = |a: usize, s: usize| matches!((orcid(&answers[a]), stored_orcid(&stored[s])), (Some(x), Some(y)) if x != y);
    pair_by(
        answers,
        stored,
        &mut paired,
        &mut taken,
        person(answer_names),
        stored_person(stored_names),
        namesake,
    );

    paired
        .into_iter()
        .zip(answers)
        .map(|(row, answer)| row.map(|i| ids(answer, &stored[i])))
        .collect()
}

/// One pass: an unpaired answer and an unpaired stored row pair when each is the other's only
/// candidate among the unpaired, by `answer_keys` and `stored_keys` sharing a value, unless
/// `never` rules the pair out.
fn pair_by(
    answers: &[Author],
    stored: &[Stored],
    paired: &mut [Option<usize>],
    taken: &mut [bool],
    answer_keys: impl Fn(&Author) -> Vec<String>,
    stored_keys: impl Fn(&Stored) -> Vec<String>,
    never: impl Fn(usize, usize) -> bool,
) {
    let answer_keys: Vec<Vec<String>> = answers.iter().map(answer_keys).collect();
    let stored_keys: Vec<Vec<String>> = stored.iter().map(stored_keys).collect();
    let shares = |a: usize, s: usize| {
        !never(a, s) && answer_keys[a].iter().any(|k| stored_keys[s].contains(k))
    };
    let mut found = Vec::new();
    for a in (0..answers.len()).filter(|&a| paired[a].is_none()) {
        let candidates: Vec<usize> = (0..stored.len())
            .filter(|&s| !taken[s] && shares(a, s))
            .collect();
        let [s] = candidates[..] else { continue };
        let rivals = (0..answers.len())
            .filter(|&other| paired[other].is_none() && shares(other, s))
            .count();
        if rivals == 1 {
            found.push((a, s));
        }
    }
    for (a, s) in found {
        paired[a] = Some(s);
        taken[s] = true;
    }
}

fn ids(answer: &Author, row: &Stored) -> RowIds {
    match (answer, row) {
        (Author::Person(p), Stored::Person(s)) => RowIds {
            author_key: s.author_key.clone(),
            review_row_id: s.review_row_id.clone(),
            lineage_id: s.lineage_id.clone(),
            carried: s.carried && !changed(p, s),
        },
        (_, Stored::Organization(s)) => RowIds {
            author_key: s.author_key.clone(),
            review_row_id: s.review_row_id.clone(),
            lineage_id: None,
            carried: s.carried,
        },
        (Author::Organization { .. }, Stored::Person(_)) => {
            unreachable!("an organization pairs only with an organization row")
        }
    }
}

/// Whether the researcher changed the row, by the values Hub compares to a confirmation: the
/// printed name, email, ORCID, affiliation names in order and the name parts, up to a small
/// fix. Hub decides confirmation at the save; `carried: false` only keeps a changed row from
/// being sent as the confirmed one.
fn changed(answer: &Person, row: &wire::PersonV1) -> bool {
    let answer_affiliations: Vec<_> = answer
        .affiliations
        .iter()
        .map(|a| small_fix_key(&a.name))
        .collect();
    let row_affiliations: Vec<_> = row
        .affiliations
        .iter()
        .map(|a| small_fix_key(&a.name))
        .collect();
    let row_parts = if row.no_given_name {
        None
    } else {
        Some((
            small_fix_key(&row.given_names),
            row.family_name.as_deref().and_then(small_fix_key),
        ))
    };
    let answer_parts = (
        small_fix_key(&answer.given_names),
        answer.family_name.as_deref().and_then(small_fix_key),
    );
    // Hub keeps an empty printed name empty unless the save sends one.
    let printed_kept = row.no_printed_name && answer.appears_as.is_none();
    let printed_changed = !printed_kept
        && small_fix_key(&answer_printed(answer))
            != stored_printed(row).as_deref().and_then(small_fix_key);
    printed_changed
        || answer
            .email
            .as_ref()
            .and_then(|e| small_fix_key(e.as_str()))
            != row.email.as_deref().and_then(small_fix_key)
        || answer
            .orcid
            .as_ref()
            .and_then(|o| small_fix_key(o.as_str()))
            != row.orcid.as_deref().and_then(small_fix_key)
        || answer_affiliations != row_affiliations
        || row_parts.is_some_and(|parts| parts != answer_parts)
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

/// The printed name and the full name, either of which can match the other side's.
fn answer_names(p: &Person) -> Vec<String> {
    [
        Some(answer_printed(p)),
        Some(full_name(&p.given_names, p.family_name.as_deref())),
    ]
    .into_iter()
    .flatten()
    .filter_map(|n| small_fix_key(&n))
    .collect()
}

fn stored_names(p: &wire::PersonV1) -> Vec<String> {
    [stored_printed(p), stored_full(p)]
        .into_iter()
        .flatten()
        .filter_map(|n| small_fix_key(&n))
        .collect()
}

/// Hub's `small_fix_key`: capitals, accents and spacing don't count. A letter an accent can't
/// be taken off, such as ø, stays itself.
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

/// After a save on a new version: who Hub will ask to confirm again, and who is new.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthorNote {
    Unconfirmed(String),
    New(String),
}

/// Whether the rows carry keys, which only a new version's do.
pub(super) fn keyed(stored: &[Stored]) -> bool {
    stored.iter().any(|row| match row {
        Stored::Person(p) => p.author_key.is_some(),
        Stored::Organization(o) => o.author_key.is_some(),
    })
}

pub(super) fn notes(stored: &[Stored]) -> Vec<AuthorNote> {
    if !keyed(stored) {
        return Vec::new();
    }
    stored
        .iter()
        .filter_map(|row| match row {
            Stored::Person(p) if p.me => None,
            Stored::Person(p) => {
                let name = stored_printed(p).or_else(|| stored_full(p))?;
                match (&p.author_key, p.carried) {
                    (None, _) => Some(AuthorNote::New(name)),
                    (Some(_), false) => Some(AuthorNote::Unconfirmed(name)),
                    (Some(_), true) => None,
                }
            }
            Stored::Organization(_) => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::answers::{Affiliation, OrgId};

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
    fn notes_name_the_unconfirmed_and_the_new_on_a_new_version_only() {
        let rows = json!([
            { "kind": "person", "given_names": "Ada", "family_name": "Lovelace", "me": true, "author_key": "k0" },
            row("k1", "Charles", "Babbage", None, false),
            row("k2", "Mary", "Somerville", None, true),
            { "kind": "person", "given_names": "Alan", "family_name": "Turing", "author_key": "k3" },
            { "kind": "person", "given_names": "Grace", "family_name": "Hopper" },
        ]);

        assert_eq!(
            notes(&stored(Some(&rows))),
            [
                AuthorNote::Unconfirmed("Charles Babbage".into()),
                AuthorNote::Unconfirmed("Alan Turing".into()),
                AuthorNote::New("Grace Hopper".into()),
            ]
        );

        let first_submission =
            json!([{ "kind": "person", "given_names": "Grace", "family_name": "Hopper" }]);
        assert!(notes(&stored(Some(&first_submission))).is_empty());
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
