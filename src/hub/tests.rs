use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::wire;

const CONTRACT: &str = include_str!("../../contract/cli_v1.openapi.json");
const VENDORED_FROM: &str = include_str!("../../contract/VENDORED_FROM");

pub(super) fn contract() -> Value {
    serde_json::from_str(CONTRACT).expect("the contract is JSON")
}

pub(super) fn example(name: &str) -> Value {
    contract()["components"]["schemas"][name]["examples"][0].clone()
}

type Parse = fn(Value) -> serde_json::Result<()>;

macro_rules! parsers {
    ($($ty:ident),* $(,)?) => {
        vec![$((stringify!($ty), (|v| serde_json::from_value::<wire::$ty>(v).map(drop)) as Parse)),*]
    };
}

/// Keyed by lowercase name, because typify writes `WhoAmIV1` as `WhoAmIv1`.
fn parsers() -> BTreeMap<String, Parse> {
    parsers![
        AffiliationV1,
        AiContributorsV1,
        AllowedAnswerV1,
        AncillaryItemsV1,
        AncillaryItemV1,
        AnswersV1,
        AuthorAttestationV1,
        CheckV1,
        ComponentV1,
        CreatedV1,
        CreateSubmissionV1,
        CreditRoleV1,
        DomainV1,
        DraftAuthorV1,
        DraftRequestV1,
        DraftV1,
        EditReviewResponseV1,
        ErrorBodyV1,
        ErrorV1,
        FailureV1,
        FieldErrorV1,
        FieldRefV1,
        FieldsV1,
        FieldsWithoutPrimaryV1,
        FileV1,
        FinalizeV1,
        IntegrityAnsweredV1,
        IntegrityAnswerV1,
        IntegrityMatchV1,
        LicenseV1,
        MachineContributorV1,
        MachineTemplateV1,
        ManifestEntryV1,
        MarkReviewResponsesV1,
        MatchedSubmissionV1,
        MatchedWorkV1,
        MetadataPatchV1,
        MetadataReadV1,
        MetadataV1,
        NewReviewResponseV1,
        NoAiV1,
        NoAncillaryV1,
        OrganizationAttestationV1,
        OrganizationAuthorV1,
        OrganizationV1,
        PermissionsV1,
        PersonV1,
        ReferenceV1,
        RelatedV1,
        ReviewChoiceSavedV1,
        ReviewChoiceV1,
        ReviewEvidenceV1,
        ReviewFileErrorV1,
        ReviewFileResultV1,
        ReviewFilesResultV1,
        ReviewFilesV1,
        ReviewFileV1,
        ReviewFindingV1,
        ReviewItemV1,
        ReviewOpinionV1,
        ReviewPreparationV1,
        ReviewRefereeV1,
        ReviewRequestV1,
        ReviewResponsesDoneResultV1,
        ReviewResponsesDoneV1,
        ReviewResponseV1,
        ReviewSnapshotV1,
        ReviewSuggestedEditV1,
        ReviewTargetV1,
        ReviewUploadCollectionV1,
        ReviewUploadRemovedV1,
        ReviewUploadsV1,
        ReviewUploadV1,
        SubmissionStatusV1,
        TexHeadV1,
        TopicV1,
        UploadedReviewV1,
        UploadV1,
        UserV1,
        ValencyReviewOfferV1,
        ValencyReviewRequestedV1,
        WhoAmIv1,
        WorkV1,
        WorkVersionV1,
        WorkVersionsV1,
    ]
    .into_iter()
    .map(|(name, parse)| (name.to_lowercase(), parse))
    .collect()
}

fn with_examples(doc: &Value) -> BTreeMap<String, Value> {
    doc["components"]["schemas"]
        .as_object()
        .expect("components.schemas")
        .iter()
        .filter_map(|(name, schema)| Some((name.clone(), schema["examples"].get(0)?.clone())))
        .collect()
}

#[test]
fn the_contract_matches_its_pin() {
    let mut lines = VENDORED_FROM.lines();
    let header: Vec<&str> = lines.next().expect("a header line").split(' ').collect();
    assert_eq!(header.len(), 3, "{header:?}");
    assert_eq!((header[0], header[2]), ("valency-hub", "api/contracts/"));
    assert_eq!(header[1].len(), 40, "a full commit sha: {}", header[1]);

    let pins: Vec<(&str, &str)> = lines
        .map(|l| l.split_once("  ").expect("sha256sum"))
        .collect();
    let digest: String = Sha256::digest(CONTRACT.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(pins, [(digest.as_str(), "cli_v1.openapi.json")]);
}

#[test]
fn every_example_in_the_contract_parses() {
    let doc = contract();
    let parsers = parsers();
    let examples = with_examples(&doc);

    let named: BTreeSet<String> = examples.keys().map(|n| n.to_lowercase()).collect();
    let parsed: BTreeSet<String> = parsers.keys().cloned().collect();
    assert_eq!(
        named, parsed,
        "parsers! must list each component with an example"
    );
    for (name, example) in examples {
        let parse = parsers[&name.to_lowercase()];
        if let Err(err) = parse(example.clone()) {
            panic!("{name}'s example doesn't parse: {err}\n{example:#}");
        }
    }
}

#[test]
fn a_value_hub_adds_to_a_response_enum_still_parses() {
    let doc = contract();
    let schemas = &doc["components"]["schemas"];
    let parsers = parsers();
    let reachable = reachable_from_responses(&doc);

    let mut open = BTreeSet::new();
    for name in &reachable {
        collect_enums(&schemas[name], &mut open);
    }
    assert!(!open.is_empty(), "no response carries an enum");

    let mut varied = BTreeSet::new();
    for (name, example) in with_examples(&doc).into_iter().chain(failed_request()) {
        if !reachable.contains(&name) {
            continue;
        }
        let mut sites = Vec::new();
        enum_sites(&doc, &schemas[&name], &example, String::new(), &mut sites);
        for (pointer, values) in sites {
            let mut changed = example.clone();
            *changed.pointer_mut(&pointer).expect("the site exists") = "not_a_value".into();
            if let Err(err) = parsers[&name.to_lowercase()](changed) {
                panic!("{name}{pointer} = \"not_a_value\" doesn't parse: {err}");
            }
            varied.insert(values);
        }
    }
    assert_eq!(
        varied, open,
        "every open enum needs an example that carries it"
    );
}

fn failed_request() -> Option<(String, Value)> {
    let mut request = example("ReviewRequestV1");
    request["status"] = "failed".into();
    request["failure_kind"] = "budget".into();
    Some(("ReviewRequestV1".into(), request))
}

fn reachable_from_responses(doc: &Value) -> BTreeSet<String> {
    let mut pending = Vec::new();
    for operation in doc["paths"].as_object().expect("paths").values() {
        for op in operation.as_object().expect("operations").values() {
            refs(&op["responses"], &mut pending);
        }
    }
    let mut reachable = BTreeSet::new();
    while let Some(name) = pending.pop() {
        if reachable.insert(name.clone()) {
            refs(&doc["components"]["schemas"][&name], &mut pending);
        }
    }
    reachable
}

fn refs(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            if let Some(name) = map
                .get("$ref")
                .and_then(Value::as_str)
                .and_then(|r| r.strip_prefix("#/components/schemas/"))
            {
                out.push(name.to_owned());
            }
            map.values().for_each(|v| refs(v, out));
        }
        Value::Array(items) => items.iter().for_each(|v| refs(v, out)),
        _ => {}
    }
}

/// A one-value enum is a union's tag, and stays closed.
fn open_enum(schema: &Value) -> Option<Vec<String>> {
    match schema.get("enum") {
        Some(Value::Array(values)) if values.len() > 1 => {
            Some(values.iter().map(Value::to_string).collect())
        }
        _ => None,
    }
}

fn collect_enums(schema: &Value, out: &mut BTreeSet<Vec<String>>) {
    match schema {
        Value::Object(map) => {
            if let Some(values) = open_enum(schema) {
                out.insert(values);
            }
            for (key, value) in map {
                if !matches!(key.as_str(), "enum" | "examples" | "default") {
                    collect_enums(value, out);
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|v| collect_enums(v, out)),
        _ => {}
    }
}

fn enum_sites(
    doc: &Value,
    schema: &Value,
    value: &Value,
    pointer: String,
    out: &mut Vec<(String, Vec<String>)>,
) {
    if let Some(name) = schema["$ref"]
        .as_str()
        .and_then(|r| r.strip_prefix("#/components/schemas/"))
    {
        return enum_sites(
            doc,
            &doc["components"]["schemas"][name],
            value,
            pointer,
            out,
        );
    }
    if let Some(values) = open_enum(schema) {
        out.push((pointer, values));
        return;
    }
    if let Some(Value::Array(branches)) = schema.get("anyOf").or_else(|| schema.get("oneOf")) {
        if value.is_null() {
            return;
        }
        let branch = match schema["discriminator"]["propertyName"].as_str() {
            Some(tag) => {
                let target = &schema["discriminator"]["mapping"][value[tag].as_str().unwrap_or("")];
                branches.iter().find(|b| b["$ref"] == *target)
            }
            None => branches.iter().find(|b| b["type"] != "null"),
        };
        if let Some(branch) = branch {
            enum_sites(doc, branch, value, pointer, out);
        }
        return;
    }
    match value {
        Value::Object(fields) => {
            for (key, field) in fields {
                let field_schema = &schema["properties"][key];
                if !field_schema.is_null() {
                    enum_sites(doc, field_schema, field, format!("{pointer}/{key}"), out);
                }
            }
        }
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                enum_sites(doc, &schema["items"], item, format!("{pointer}/{i}"), out);
            }
        }
        _ => {}
    }
}
