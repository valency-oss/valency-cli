use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use serde_json::json;

use crate::answers::{Affiliation, Author, Orcid, Person};
use crate::archive::{self, Limits};
use crate::authors_book::{AuthorsBook, BookEntry, person_key};
use crate::cli::CliError;
use crate::hub::{AuthorDraft, DraftAuthor, HubApi, Organization, TexHead, User};
use crate::paper::{self, Choice, Reading, Survey};

const HUB_MAX_TEX_HEADS: usize = 16;
const HUB_TEX_HEAD_BYTES: u64 = paper::HEAD_BYTES;

#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    pub source: Source,
    pub authors: Vec<Author>,
    pub submitter: Placement,
    pub book: Vec<BookEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    MainFile(String),
    Saved,
    TexWithoutRoot,
    NoTex,
    /// The paper is this PDF: the researcher chose it, or Hub reads the folder as it.
    Pdf(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    Matched,
    Added,
}

impl Placement {
    fn as_str(self) -> &'static str {
        match self {
            Placement::Matched => "matched",
            Placement::Added => "added",
        }
    }
}

pub fn book_or_warn(
    book: io::Result<AuthorsBook>,
    say: impl FnOnce(String),
) -> Option<AuthorsBook> {
    book.inspect_err(|err| {
        say(format!(
            "Couldn't read your author book (authors_book_failed): {err}. \
             Going on without it, and leaving it as it is."
        ));
    })
    .ok()
}

pub async fn draft(
    hub: &impl HubApi,
    root: &Path,
    user: &User,
    book: &[BookEntry],
    paper: Option<&Choice>,
) -> Result<Draft, CliError> {
    let path = root.join("valency.toml");
    if path.exists() {
        let authors = crate::valency_toml::read_authors(&path).map_err(CliError::ValencyToml)?;
        if !authors.is_empty() {
            return Ok(saved(authors, user, book));
        }
    }
    extract(hub, root, user, book, paper).await
}

pub async fn extract(
    hub: &impl HubApi,
    root: &Path,
    user: &User,
    book: &[BookEntry],
    paper: Option<&Choice>,
) -> Result<Draft, CliError> {
    let tex = match paper {
        Some(Choice::Pdf(pdf)) => {
            let mut draft = merge(None, user, book);
            draft.source = Source::Pdf(pdf.clone());
            return Ok(draft);
        }
        Some(Choice::Tex(main)) => tex_heads(root, Some(main))?,
        None => tex_heads(root, None)?,
    };
    if tex.is_empty() {
        let mut draft = merge(None, user, book);
        if let Reading::Pdf(pdf) = Survey::of(root, &archive::list(root, Limits::HUB)?)?.reading() {
            draft.source = Source::Pdf(pdf);
        }
        return Ok(draft);
    }
    Ok(merge(Some(hub.draft_authors(&tex).await?), user, book))
}

fn saved(mut authors: Vec<Author>, user: &User, book: &[BookEntry]) -> Draft {
    let people = authors
        .iter()
        .enumerate()
        .filter_map(|(i, a)| {
            if let Author::Person(p) = a {
                Some((i, p.clone()))
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    // An imported byline may use a publication name and omit the submitter's email.
    // Its explicit marker is stronger evidence than matching the account's display name.
    let marked = people
        .iter()
        .filter(|(_, person)| person.submitter)
        .map(|(i, _)| *i)
        .collect::<Vec<_>>();
    let matched = if marked.len() == 1 {
        Some(marked[0])
    } else {
        find_user(
            &people.iter().map(|(_, p)| p.clone()).collect::<Vec<_>>(),
            user,
        )
        .map(|i| people[i].0)
    };
    for (i, author) in authors.iter_mut().enumerate() {
        if let Author::Person(person) = author {
            person.submitter = Some(i) == matched;
            if person.submitter {
                mark_submitter(person, user);
            }
        }
    }
    let organization = authors.iter().any(|a|matches!(a,Author::Organization{organization} if user.organizations.iter().any(|o|o.id==organization.0 && o.can_publish)));
    let submitter = if matched.is_some() || organization {
        Placement::Matched
    } else {
        authors.insert(0, Author::Person(person_from_account(user)));
        Placement::Added
    };
    Draft {
        source: Source::Saved,
        authors,
        submitter,
        book: book.to_vec(),
    }
}

/// Hub reads at most 16 heads, so files that start a document go first: a thesis with many
/// chapter files still sends the one that holds the byline. `only` sends just the main file the
/// researcher chose, so Hub reads its byline and no other.
fn tex_heads(root: &Path, only: Option<&str>) -> Result<Vec<TexHead>, CliError> {
    let listing = match only {
        Some(_) => crate::paper::list_uncapped(root)?,
        None => archive::list(root, Limits::HUB)?,
    };
    let mut tex = listing
        .files()
        .filter(|(name, rel)| {
            rel.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("tex"))
                && only.is_none_or(|only| only == *name)
        })
        .map(|(name, rel)| {
            let mut bytes = Vec::new();
            File::open(root.join(rel))
                .and_then(|file| file.take(HUB_TEX_HEAD_BYTES).read_to_end(&mut bytes))
                .map_err(|source| archive::PackError::Read {
                    path: rel.to_path_buf(),
                    source,
                })?;
            let head = TexHead {
                path: name.to_owned(),
                head: bytes.utf8_chunks().map(|chunk| chunk.valid()).collect(),
            };
            Ok((rel.components().count(), head))
        })
        .collect::<Result<Vec<_>, CliError>>()?;
    tex.sort_by(|(a_depth, a), (b_depth, b)| {
        let starts = |t: &TexHead| !t.head.contains("\\documentclass");
        (starts(a), a_depth, &a.path).cmp(&(starts(b), b_depth, &b.path))
    });
    tex.truncate(HUB_MAX_TEX_HEADS);
    Ok(tex.into_iter().map(|(_, head)| head).collect())
}

pub fn merge(from_hub: Option<AuthorDraft>, user: &User, book: &[BookEntry]) -> Draft {
    let (source, mut people): (_, Vec<Person>) = match from_hub {
        None => (Source::NoTex, Vec::new()),
        Some(AuthorDraft {
            main_file: None, ..
        }) => (Source::TexWithoutRoot, Vec::new()),
        Some(AuthorDraft {
            main_file: Some(main),
            authors,
        }) => (
            Source::MainFile(main),
            authors.into_iter().map(person_from_paper).collect(),
        ),
    };

    let mut used = vec![false; book.len()];
    fill_all_from_book(&mut people, book, &mut used, true);
    let submitter = match find_user(&people, user) {
        Some(i) => {
            mark_submitter(&mut people[i], user);
            Placement::Matched
        }
        None => {
            let mut me = [person_from_account(user)];
            fill_all_from_book(&mut me, book, &mut used, false);
            let [me] = me;
            people.insert(0, me);
            Placement::Added
        }
    };

    Draft {
        source,
        authors: people.into_iter().map(Author::Person).collect(),
        submitter,
        book: book
            .iter()
            .zip(used)
            .filter(|(_, used)| !used)
            .map(|(entry, _)| entry.clone())
            .collect(),
    }
}

pub fn mark_submitter(person: &mut Person, user: &User) {
    person.submitter = true;
    person.email = user.email.parse().ok();
    if person.orcid.is_none() {
        person.orcid = user.orcid.as_deref().and_then(|o| o.parse().ok());
    }
}

const NAME_PARTICLES: [&str; 22] = [
    "van", "von", "der", "den", "de", "del", "della", "di", "da", "das", "dos", "du", "la", "le",
    "el", "lo", "bin", "ibn", "al", "ter", "ten", "op",
];

pub fn split_name(printed: &str) -> (String, Option<String>) {
    let words: Vec<&str> = printed.split_whitespace().collect();
    if words.len() <= 1 {
        return (words.concat(), None);
    }
    let family_start = (1..words.len())
        .find(|&i| {
            let word = words[i];
            NAME_PARTICLES.contains(&word.to_lowercase().as_str())
                || word.chars().next().is_some_and(|c| !c.is_uppercase())
        })
        .unwrap_or(words.len() - 1);
    (
        words[..family_start].join(" "),
        Some(words[family_start..].join(" ")),
    )
}

fn person_from_paper(author: DraftAuthor) -> Person {
    let (given_names, family_name) = split_name(&author.name);
    Person {
        given_names,
        family_name,
        appears_as: None,
        email: author.email.and_then(|e| e.parse().ok()),
        orcid: author.orcid.and_then(|o| o.parse().ok()),
        submitter: false,
        affiliations: author
            .affiliations
            .into_iter()
            .map(|name| Affiliation {
                name,
                country: None,
            })
            .collect(),
    }
}

pub fn person_from_account(user: &User) -> Person {
    let (given_names, family_name) = match (&user.given_name, &user.name) {
        (Some(given), _) if !given.trim().is_empty() => (
            given.clone(),
            user.family_name.clone().filter(|f| !f.trim().is_empty()),
        ),
        (_, Some(name)) => split_name(name),
        _ => (String::new(), None),
    };
    Person {
        given_names,
        family_name,
        appears_as: None,
        email: user.email.parse().ok(),
        orcid: user.orcid.as_deref().and_then(|o| o.parse().ok()),
        submitter: true,
        affiliations: Vec::new(),
    }
}

fn account_name_keys(user: &User) -> Vec<String> {
    let mut keys = Vec::new();
    if let Some(given) = &user.given_name {
        keys.push(person_key(given, user.family_name.as_deref()));
    }
    if let Some(name) = &user.name {
        keys.push(person_key(name, None));
    }
    keys.retain(|k| !k.is_empty());
    keys
}

fn find_user(people: &[Person], user: &User) -> Option<usize> {
    let ours: Option<Orcid> = user.orcid.as_deref().and_then(|o| o.parse().ok());
    let names = account_name_keys(user);
    let by_email = |p: &Person| {
        p.email
            .as_ref()
            .is_some_and(|e| e.as_str().eq_ignore_ascii_case(&user.email))
    };
    let by_orcid = |p: &Person| ours.is_some() && p.orcid == ours;
    let orcid_conflicts = |p: &Person| ours.is_some() && p.orcid.is_some() && p.orcid != ours;
    let by_name = |p: &Person| {
        !orcid_conflicts(p) && names.contains(&person_key(&p.given_names, p.family_name.as_deref()))
    };
    people
        .iter()
        .position(by_email)
        .or_else(|| people.iter().position(by_orcid))
        .or_else(|| people.iter().position(by_name))
}

/// Name matches go first across the whole byline, so a row that shares only a contact email
/// can't take an entry meant for a row with the same name. An entry fills one row.
fn fill_all_from_book(
    people: &mut [Person],
    book: &[BookEntry],
    used: &mut [bool],
    printed_on_paper: bool,
) {
    let mut filled = vec![false; people.len()];
    for rule in [book_match_by_name, book_match_by_email] {
        for (person, filled) in people.iter_mut().zip(&mut filled) {
            if *filled {
                continue;
            }
            if let Some(i) = rule(person, book, used) {
                fill_from_book(person, &book[i], printed_on_paper);
                used[i] = true;
                *filled = true;
            }
        }
    }
}

fn same_email(person: &Person, entry: &BookEntry) -> bool {
    match (&person.email, &entry.email) {
        (Some(a), Some(b)) => a.as_str().eq_ignore_ascii_case(b.as_str()),
        _ => false,
    }
}

/// The one unused entry with the person's name or printed name, unless both emails are known
/// and differ.
fn book_match_by_name(person: &Person, book: &[BookEntry], used: &[bool]) -> Option<usize> {
    let key = person_key(&person.given_names, person.family_name.as_deref());
    let mut named = book.iter().enumerate().filter(|&(i, e)| {
        !used[i]
            && (person_key(&e.given_names, e.family_name.as_deref()) == key
                || e.appears_as.as_deref().map(|a| person_key(a, None)) == Some(key.clone()))
    });
    match (named.next(), named.next()) {
        (Some((i, entry)), None)
            if person.email.is_none() || entry.email.is_none() || same_email(person, entry) =>
        {
            Some(i)
        }
        _ => None,
    }
}

fn book_match_by_email(person: &Person, book: &[BookEntry], used: &[bool]) -> Option<usize> {
    book.iter()
        .enumerate()
        .position(|(i, e)| !used[i] && same_email(person, e))
}

fn fill_from_book(person: &mut Person, entry: &BookEntry, printed_on_paper: bool) {
    let printed = person_key(&person.given_names, person.family_name.as_deref());
    if printed_on_paper
        && !printed.is_empty()
        && person.appears_as.is_none()
        && printed != person_key(&entry.given_names, entry.family_name.as_deref())
    {
        person.appears_as = Some(person_name(person));
    }
    person.given_names = entry.given_names.clone();
    person.family_name = entry.family_name.clone();
    if person.email.is_none() {
        person.email = entry.email.clone();
    }
    if person.orcid.is_none() {
        person.orcid = entry.orcid.clone();
    }
    if person.affiliations.is_empty() {
        person.affiliations = entry.affiliations.clone();
    }
}

pub fn found_line(draft: &Draft) -> String {
    let others = draft
        .authors
        .len()
        .saturating_sub(usize::from(draft.submitter == Placement::Added));
    match &draft.source {
        Source::Saved => format!(
            "Loaded {} {} from valency.toml.",
            draft.authors.len(),
            if draft.authors.len() == 1 {
                "author"
            } else {
                "authors"
            }
        ),
        Source::MainFile(main) => format!(
            "Found {others} {} in {main}.",
            if others == 1 { "author" } else { "authors" }
        ),
        Source::TexWithoutRoot => "None of the .tex files is a LaTeX root, so the author list \
                           starts with you."
            .to_owned(),
        Source::NoTex => "No .tex files here, so the author list starts with you.".to_owned(),
        Source::Pdf(pdf) => format!(
            "{} Authors can't be drafted from a PDF, so the author list starts with you; add \
             your co-authors here, or on Hub before you publish.",
            Reading::Pdf(pdf.clone()).line()
        ),
    }
}

pub fn person_name(person: &Person) -> String {
    let name = format!(
        "{} {}",
        person.given_names,
        person.family_name.as_deref().unwrap_or("")
    );
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        "(no name)".to_owned()
    } else {
        name
    }
}

pub fn summary(author: &Author, organizations: &[Organization]) -> String {
    match author {
        Author::Organization { organization } => {
            let name = organizations
                .iter()
                .find(|o| o.id == organization.0)
                .map_or(organization.0.as_str(), |o| o.name.as_str());
            format!("{name} (organization)")
        }
        Author::Person(person) => {
            let mut line = person_name(person);
            if person.submitter {
                line += " (you)";
            }
            match &person.email {
                Some(email) => line += &format!(", {email}"),
                None => line += ", no email",
            }
            if let Some(orcid) = &person.orcid {
                line += &format!(", ORCID {orcid}");
            }
            let affiliations: Vec<_> = person.affiliations.iter().map(|a| &*a.name).collect();
            if !affiliations.is_empty() {
                line += &format!(", {}", affiliations.join("; "));
            }
            line
        }
    }
}

pub fn listing(draft: &Draft, organizations: &[Organization]) -> String {
    let mut out = format!("{}\n", found_line(draft));
    for (i, author) in draft.authors.iter().enumerate() {
        out += &format!("  {}. {}\n", i + 1, summary(author, organizations));
    }
    if draft.submitter == Placement::Added && draft.authors.len() > 1 {
        out += "Your account matched nobody on the paper, so you are added first.\n";
    }
    if !draft.book.is_empty() {
        out += "Also in your author book:\n";
        for entry in &draft.book {
            let person = entry.person();
            out += &format!("  {}\n", summary(&Author::Person(person), organizations));
        }
    }
    out
}

pub fn draft_json(draft: &Draft) -> serde_json::Value {
    let main_file = match &draft.source {
        Source::MainFile(main) => Some(main.as_str()),
        Source::TexWithoutRoot | Source::NoTex | Source::Saved | Source::Pdf(_) => None,
    };
    json!({
        "main_file": main_file,
        "submitter": draft.submitter.as_str(),
        "authors": draft.authors,
        "book": draft.book,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::hub::AuthorDraft;
    use crate::hub::fake::{Call, FakeHub};

    fn ada() -> User {
        crate::hub::fake::whoami(true).user
    }

    fn from_paper(name: &str, email: Option<&str>) -> DraftAuthor {
        DraftAuthor {
            name: name.into(),
            email: email.map(Into::into),
            orcid: None,
            affiliations: vec![],
        }
    }

    fn paper(authors: Vec<DraftAuthor>) -> Option<AuthorDraft> {
        Some(AuthorDraft {
            main_file: Some("main.tex".into()),
            authors,
        })
    }

    fn entry(given: &str, family: &str, email: Option<&str>) -> BookEntry {
        BookEntry {
            given_names: given.into(),
            family_name: Some(family.into()),
            appears_as: None,
            email: email.map(|e| e.parse().unwrap()),
            orcid: None,
            affiliations: vec![Affiliation {
                name: format!("{family} Institute"),
                country: None,
            }],
        }
    }

    fn rows(draft: &Draft) -> Vec<String> {
        draft.authors.iter().map(|a| summary(a, &[])).collect()
    }

    #[test]
    fn the_submitter_keeps_their_place_on_the_paper() {
        let draft = merge(
            paper(vec![
                from_paper("Charles Babbage", Some("cb@example.org")),
                from_paper("Ada Lovelace", None),
            ]),
            &ada(),
            &[],
        );

        assert_eq!(draft.submitter, Placement::Matched);
        assert_eq!(
            rows(&draft),
            [
                "Charles Babbage, cb@example.org",
                "Ada Lovelace (you), ada@example.edu, ORCID 0000-0002-1825-0097",
            ]
        );
        assert_eq!(found_line(&draft), "Found 2 authors in main.tex.");
    }

    #[test]
    fn the_submitter_matches_by_email_or_orcid_when_the_paper_prints_another_name() {
        let by_email = merge(
            paper(vec![from_paper("A. A. Lovelace", Some("ADA@example.edu"))]),
            &ada(),
            &[],
        );
        assert_eq!(
            rows(&by_email),
            ["A. A. Lovelace (you), ada@example.edu, ORCID 0000-0002-1825-0097"]
        );

        let mut by_orcid = from_paper("Augusta King", None);
        by_orcid.orcid = Some("https://orcid.org/0000-0002-1825-0097".into());
        let draft = merge(paper(vec![by_orcid]), &ada(), &[]);
        assert_eq!(draft.submitter, Placement::Matched);
        assert_eq!(draft.authors.len(), 1);
    }

    #[test]
    fn a_submitter_the_paper_doesnt_list_goes_first() {
        let draft = merge(
            paper(vec![from_paper("Charles Babbage", Some("cb@example.org"))]),
            &ada(),
            &[],
        );

        assert_eq!(draft.submitter, Placement::Added);
        assert_eq!(
            rows(&draft),
            [
                "Ada Lovelace (you), ada@example.edu, ORCID 0000-0002-1825-0097",
                "Charles Babbage, cb@example.org",
            ]
        );
        assert_eq!(found_line(&draft), "Found 1 author in main.tex.");
    }

    #[test]
    fn a_namesake_earlier_on_the_byline_doesnt_take_the_submitters_place() {
        let draft = merge(
            paper(vec![
                from_paper("Ada Lovelace", Some("other-ada@example.org")),
                from_paper("A. King", Some("ada@example.edu")),
            ]),
            &ada(),
            &[],
        );

        assert_eq!(
            rows(&draft),
            [
                "Ada Lovelace, other-ada@example.org",
                "A. King (you), ada@example.edu, ORCID 0000-0002-1825-0097",
            ]
        );
    }

    #[test]
    fn an_email_the_book_holds_for_a_printed_name_identifies_the_submitter() {
        let mut me = entry("A.", "Lovelace", Some("ada@example.edu"));
        me.affiliations.clear();

        let draft = merge(paper(vec![from_paper("A. Lovelace", None)]), &ada(), &[me]);

        assert_eq!(draft.submitter, Placement::Matched);
        assert_eq!(
            rows(&draft),
            ["A. Lovelace (you), ada@example.edu, ORCID 0000-0002-1825-0097"]
        );
    }

    #[test]
    fn a_shared_email_doesnt_give_one_row_anothers_name() {
        let book = [entry("Alice", "Smith", Some("lab@example.edu"))];

        let draft = merge(
            paper(vec![
                from_paper("Bob Jones", Some("lab@example.edu")),
                from_paper("Alice Smith", Some("lab@example.edu")),
            ]),
            &ada(),
            &book,
        );

        assert_eq!(
            rows(&draft)[1..],
            [
                "Bob Jones, lab@example.edu",
                "Alice Smith, lab@example.edu, Smith Institute",
            ]
        );
    }

    #[test]
    fn a_namesake_with_another_orcid_isnt_the_submitter() {
        let mut namesake = from_paper("Ada Lovelace", Some("other-ada@example.org"));
        namesake.orcid = Some("0000-0002-9079-593X".into());

        let draft = merge(paper(vec![namesake]), &ada(), &[]);

        assert_eq!(draft.submitter, Placement::Added);
        assert_eq!(
            rows(&draft)[1],
            "Ada Lovelace, other-ada@example.org, ORCID 0000-0002-9079-593X"
        );
    }

    #[tokio::test]
    async fn files_that_start_a_document_are_sent_first() {
        let dir = tempfile::tempdir().unwrap();
        for n in 0..20 {
            fs::write(
                dir.path().join(format!("a-chapter-{n:02}.tex")),
                "\\section{x}",
            )
            .unwrap();
        }
        fs::write(dir.path().join("main.tex"), "\\documentclass{article}").unwrap();
        let hub = FakeHub::default().draft_authors_replies([Ok(AuthorDraft {
            main_file: Some("main.tex".into()),
            authors: vec![],
        })]);

        draft(&hub, dir.path(), &ada(), &[], None).await.unwrap();

        let [Call::DraftAuthors(tex)] = &hub.calls()[..] else {
            panic!("{:?}", hub.calls());
        };
        assert_eq!(tex.len(), 16);
        assert_eq!(tex[0].path, "main.tex");
    }

    #[test]
    fn one_book_entry_fills_one_row() {
        let book = [entry("Alice", "Smith", Some("lab@example.edu"))];

        let draft = merge(
            paper(vec![
                from_paper("Alice Smith", Some("lab@example.edu")),
                from_paper("Bob Jones", Some("lab@example.edu")),
            ]),
            &ada(),
            &book,
        );

        assert_eq!(
            rows(&draft)[1..],
            [
                "Alice Smith, lab@example.edu, Smith Institute",
                "Bob Jones, lab@example.edu",
            ]
        );
    }

    #[test]
    fn the_added_submitter_never_takes_a_printed_name() {
        let mut nameless = ada();
        nameless.name = None;
        nameless.given_name = None;
        nameless.family_name = None;
        let me = entry("Ada", "Lovelace", Some("ada@example.edu"));

        let draft = merge(None, &nameless, &[me]);

        let Author::Person(person) = &draft.authors[0] else {
            panic!();
        };
        assert_eq!(person_name(person), "Ada Lovelace");
        assert_eq!(person.appears_as, None);
    }

    #[test]
    fn a_name_printed_as_the_book_has_seen_it_takes_the_books_name() {
        let mut charles = entry("Charles", "Babbage", Some("cb@example.org"));
        charles.appears_as = Some("C. Babbage".into());

        let draft = merge(
            paper(vec![from_paper("C. Babbage", None)]),
            &ada(),
            &[charles],
        );

        let Author::Person(person) = &draft.authors[1] else {
            panic!();
        };
        assert_eq!(
            (person_name(person), person.appears_as.as_deref()),
            ("Charles Babbage".to_owned(), Some("C. Babbage"))
        );
        assert_eq!(
            person.email.as_ref().map(|e| e.as_str()),
            Some("cb@example.org")
        );
        assert!(draft.book.is_empty());
    }

    #[test]
    fn the_listing_says_when_the_submitter_was_added_and_what_the_book_holds() {
        let book = [entry("Mary", "Somerville", Some("mary@example.org"))];
        let draft = merge(
            paper(vec![from_paper("Charles Babbage", None)]),
            &ada(),
            &book,
        );

        assert_eq!(
            listing(&draft, &[]),
            "Found 1 author in main.tex.\n\
             \x20 1. Ada Lovelace (you), ada@example.edu, ORCID 0000-0002-1825-0097\n\
             \x20 2. Charles Babbage, no email\n\
             Your account matched nobody on the paper, so you are added first.\n\
             Also in your author book:\n\
             \x20 Mary Somerville, mary@example.org, Somerville Institute\n"
        );
    }

    #[test]
    fn the_book_fills_what_the_paper_left_out_and_offers_the_rest() {
        let mut with_affiliation = from_paper("Charles Babbage", None);
        with_affiliation.affiliations = vec!["Cambridge".into()];
        let book = [
            entry("Charles", "Babbage", Some("cb@example.org")),
            entry("Mary", "Somerville", Some("mary@example.org")),
            entry("Ada", "Lovelace", Some("ada@example.edu")),
        ];

        let draft = merge(paper(vec![with_affiliation]), &ada(), &book);

        assert_eq!(
            rows(&draft),
            [
                "Ada Lovelace (you), ada@example.edu, ORCID 0000-0002-1825-0097, Lovelace Institute",
                "Charles Babbage, cb@example.org, Cambridge",
            ]
        );
        assert_eq!(draft.book, [book[1].clone()]);
    }

    #[test]
    fn the_book_keeps_two_people_with_one_name_apart() {
        let book = [
            entry("Wei", "Zhang", Some("wz1@example.org")),
            entry("Wei", "Zhang", Some("wz2@example.org")),
        ];
        let draft = merge(paper(vec![from_paper("Wei Zhang", None)]), &ada(), &book);
        assert_eq!(rows(&draft)[1], "Wei Zhang, no email");

        let other_email = merge(
            paper(vec![from_paper("Wei Zhang", Some("wz3@example.org"))]),
            &ada(),
            &book[..1],
        );
        assert_eq!(rows(&other_email)[1], "Wei Zhang, wz3@example.org");
        assert_eq!(other_email.book.len(), 1);
    }

    #[test]
    fn the_book_supplies_a_confirmed_name_split() {
        let mut book = entry("Ludwig van", "Beethoven", None);
        book.affiliations.clear();
        let draft = merge(
            paper(vec![from_paper("Ludwig van Beethoven", None)]),
            &ada(),
            &[book],
        );
        let Author::Person(person) = &draft.authors[1] else {
            panic!();
        };
        assert_eq!(
            (person.given_names.as_str(), person.family_name.as_deref()),
            ("Ludwig van", Some("Beethoven"))
        );
    }

    #[test]
    fn a_pdf_folder_starts_from_the_submitter_and_the_book() {
        let book = [entry("Charles", "Babbage", Some("cb@example.org"))];
        let draft = merge(None, &ada(), &book);

        assert_eq!(draft.source, Source::NoTex);
        assert_eq!(draft.submitter, Placement::Added);
        assert_eq!(
            rows(&draft),
            ["Ada Lovelace (you), ada@example.edu, ORCID 0000-0002-1825-0097"]
        );
        assert_eq!(draft.book, book);
        assert_eq!(
            found_line(&draft),
            "No .tex files here, so the author list starts with you."
        );
    }

    #[test]
    fn names_split_as_hubs_web_form_splits_them() {
        let split = |name| split_name(name);
        assert_eq!(
            split("Ada Lovelace"),
            ("Ada".into(), Some("Lovelace".into()))
        );
        assert_eq!(
            split("Ludwig van Beethoven"),
            ("Ludwig".into(), Some("van Beethoven".into()))
        );
        assert_eq!(
            split("Ada  Augusta King"),
            ("Ada Augusta".into(), Some("King".into()))
        );
        assert_eq!(split("Plato"), ("Plato".into(), None));
        assert_eq!(split("  "), (String::new(), None));
    }

    #[tokio::test]
    async fn the_draft_sends_each_tex_head_and_skips_hub_without_one() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("sections")).unwrap();
        fs::write(dir.path().join("sections/intro.tex"), "\\section{Intro}").unwrap();
        let mut main = b"\\documentclass{article}\n\\author{Ada}".to_vec();
        main.extend(std::iter::repeat_n(
            b'%',
            HUB_TEX_HEAD_BYTES as usize - main.len() - 1,
        ));
        main.extend("é and more".as_bytes());
        fs::write(dir.path().join("main.tex"), &main).unwrap();
        fs::write(dir.path().join("paper.pdf"), "%PDF").unwrap();
        let hub = FakeHub::default().draft_authors_replies([Ok(AuthorDraft {
            main_file: Some("main.tex".into()),
            authors: vec![],
        })]);

        draft(&hub, dir.path(), &ada(), &[], None).await.unwrap();

        let [Call::DraftAuthors(tex)] = &hub.calls()[..] else {
            panic!("{:?}", hub.calls());
        };
        let paths: Vec<_> = tex.iter().map(|t| t.path.as_str()).collect();
        assert_eq!(paths, ["main.tex", "sections/intro.tex"]);
        assert_eq!(tex[0].head.len(), HUB_TEX_HEAD_BYTES as usize - 1);
        assert!(tex[0].head.ends_with('%'));

        let pdf_only = tempfile::tempdir().unwrap();
        fs::write(pdf_only.path().join("paper.pdf"), "%PDF").unwrap();
        let hub = FakeHub::default();
        let pdf_draft = draft(&hub, pdf_only.path(), &ada(), &[], None)
            .await
            .unwrap();
        assert_eq!(pdf_draft.source, Source::Pdf("paper.pdf".into()));
        assert_eq!(
            found_line(&pdf_draft),
            "Hub will read this as a PDF (paper.pdf). Authors can't be drafted from a PDF, so the \
             author list starts with you; add your co-authors here, or on Hub before you publish."
        );
        assert!(hub.calls().is_empty());

        let empty = tempfile::tempdir().unwrap();
        let empty_draft = draft(&hub, empty.path(), &ada(), &[], None).await.unwrap();
        assert_eq!(empty_draft.source, Source::NoTex);
    }

    #[test]
    fn the_json_draft_takes_valency_tomls_author_keys() {
        let draft = merge(
            paper(vec![from_paper("Charles Babbage", None)]),
            &ada(),
            &[],
        );
        assert_eq!(
            draft_json(&draft),
            json!({
                "main_file": "main.tex",
                "submitter": "added",
                "authors": [
                    { "given_names": "Ada", "family_name": "Lovelace", "email": "ada@example.edu",
                      "orcid": "0000-0002-1825-0097", "me": true },
                    { "given_names": "Charles", "family_name": "Babbage" },
                ],
                "book": [],
            })
        );
    }
    #[tokio::test]
    async fn saved_authors_are_used_without_extracting_the_paper_again() {
        let root = tempfile::tempdir().unwrap();
        let user = ada();
        crate::valency_toml::set_authors(
            &root.path().join("valency.toml"),
            &[Author::Person(person_from_account(&user))],
        )
        .unwrap();
        fs::write(root.path().join("main.tex"), "\\author{Someone Else}").unwrap();
        let hub = FakeHub::default();
        let draft = draft(&hub, root.path(), &user, &[], None).await.unwrap();
        assert_eq!(draft.source, Source::Saved);
        assert_eq!(draft.authors.len(), 1);
        assert!(hub.calls().is_empty());
    }
    #[test]
    fn an_explicit_saved_submitter_keeps_their_publication_name_without_duplication() {
        let user = ada();
        let mut person = person_from_account(&user);
        person.given_names = "Publication Name".into();
        person.family_name = None;
        person.email = None;
        person.orcid = None;
        let draft = saved(vec![Author::Person(person)], &user, &[]);
        assert_eq!(draft.submitter, Placement::Matched);
        assert_eq!(draft.authors.len(), 1);
        let Author::Person(person) = &draft.authors[0] else {
            panic!("person expected")
        };
        assert_eq!(person.given_names, "Publication Name");
        assert_eq!(person.email.as_ref().unwrap().as_str(), user.email);
        assert!(person.submitter);
    }

    #[test]
    fn one_named_main_file_is_read_whatever_else_the_folder_holds() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("main.tex"),
            "\\documentclass{article}\\begin{document}",
        )
        .unwrap();
        fs::File::create(dir.path().join("data.bin"))
            .unwrap()
            .set_len(Limits::HUB.file_bytes + 1)
            .unwrap();

        let heads = tex_heads(dir.path(), Some("main.tex")).unwrap();

        assert_eq!(heads.len(), 1);
        assert_eq!(heads[0].path, "main.tex");
    }
}
