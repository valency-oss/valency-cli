use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use schemars::schema::Schema;
use serde_json::{Map, Value};
use typify::{TypeSpace, TypeSpaceSettings};

#[derive(Parser)]
struct Xtask {
    #[command(subcommand)]
    command: Task,
}

#[derive(Subcommand)]
enum Task {
    /// Generate Rust wire types from an OpenAPI document with typify
    GenWire {
        /// Print the types for --root and what they reference, from this OpenAPI document
        #[arg(long, value_name = "OPENAPI_JSON")]
        spike: PathBuf,

        /// A component schema to generate, with everything it references (repeatable)
        #[arg(
            long = "root",
            value_name = "SCHEMA",
            default_values = ["SubmissionMetadata-Input", "SubmissionAuthor-Input", "FinalizeSubmissionRequest"],
        )]
        roots: Vec<String>,
    },
}

fn main() -> Result<()> {
    match Xtask::parse().command {
        Task::GenWire { spike, roots } => {
            let doc: Value = serde_json::from_slice(
                &fs::read(&spike).with_context(|| format!("reading {}", spike.display()))?,
            )?;
            print!("{}", gen_wire(&doc, &roots)?);
            Ok(())
        }
    }
}

fn gen_wire(doc: &Value, roots: &[String]) -> Result<String> {
    let schemas = doc
        .pointer("/components/schemas")
        .and_then(Value::as_object)
        .context("no components.schemas in the document")?;

    let mut picked = BTreeMap::new();
    let mut pending = roots.to_vec();
    while let Some(name) = pending.pop() {
        if picked.contains_key(&name) {
            continue;
        }
        let Some(schema) = schemas.get(&name) else {
            bail!("no component schema named {name}");
        };
        collect_refs(schema, &mut pending);
        let mut schema = schema.clone();
        if let Value::Object(map) = &mut schema {
            normalize_object(map);
        }
        picked.insert(name, schema);
    }

    let mut space = TypeSpace::new(TypeSpaceSettings::default().with_struct_builder(false));
    space.add_ref_types(
        picked
            .into_iter()
            .map(|(name, schema)| Ok((name, serde_json::from_value::<Schema>(schema)?)))
            .collect::<Result<Vec<_>>>()?,
    )?;
    Ok(prettyplease::unparse(&syn::parse2(space.to_stream())?))
}

/// Rewrites the two FastAPI idioms typify 0.8 gets wrong.
///
/// Pydantic titles each field after its name, and typify names an inline type by its title, so
/// two different `role` enums merge into one `Role` that keeps one set of values, and generation
/// fails if the other's default is not among them. Below a component the title goes, and typify
/// names the type after its parent and field (`AncillaryItemInputRole`).
///
/// typify drops `const` when the schema also has `type`, so `Literal["pending"]` becomes any
/// string. A one-value `enum` keeps it, and makes a discriminated union check its tag.
fn normalize(schema: &mut Value) {
    match schema {
        Value::Object(map) => {
            map.remove("title");
            normalize_object(map);
        }
        Value::Array(items) => items.iter_mut().for_each(normalize),
        _ => {}
    }
}

fn normalize_object(schema: &mut Map<String, Value>) {
    if let Some(value) = schema.remove("const") {
        schema.insert("enum".to_owned(), Value::Array(vec![value]));
    }
    for (key, value) in schema.iter_mut() {
        match key.as_str() {
            "properties" | "$defs" => {
                if let Value::Object(fields) = value {
                    fields.values_mut().for_each(normalize);
                }
            }
            "default" | "enum" | "example" | "examples" => {}
            _ => normalize(value),
        }
    }
}

fn collect_refs(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(r)) = map.get("$ref")
                && let Some(name) = r.strip_prefix("#/components/schemas/")
            {
                out.push(name.to_owned());
            }
            map.values().for_each(|v| collect_refs(v, out));
        }
        Value::Array(items) => items.iter().for_each(|v| collect_refs(v, out)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn rewrites_fastapi_idioms() {
        let role = |values: &[&str]| json!({ "type": "string", "enum": values, "title": "Role" });
        let doc = json!({ "components": { "schemas": {
            "Member": { "type": "object", "title": "Member", "required": ["role"],
                "properties": { "role": role(&["VIEWER", "EDITOR"]) } },
            "Tag": { "type": "string", "const": "pending", "title": "Tag" },
            "Item": { "type": "object", "title": "Item", "required": ["role"], "properties": {
                "role": role(&["code", "data"]),
                "state": { "type": "string", "const": "pending", "title": "State", "default": "pending" },
                "title": { "type": "string", "title": "Title" },
                "member": { "$ref": "#/components/schemas/Member" },
                "tag": { "$ref": "#/components/schemas/Tag" },
            } },
        } } });

        let out = gen_wire(&doc, &["Item".to_owned()]).unwrap();

        assert!(out.contains("pub struct Member"), "{out}");
        assert!(out.contains("pub enum MemberRole"), "{out}");
        assert!(out.contains("pub enum ItemRole"), "{out}");
        assert!(out.contains("pub state: ItemState"), "{out}");
        assert!(out.contains("pub enum Tag"), "{out}");
        assert!(
            out.contains("pub title: ::std::option::Option<::std::string::String>"),
            "{out}"
        );
    }
}
