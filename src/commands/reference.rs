use std::collections::BTreeMap;
use std::fmt::Write;

use crate::cli::CliError;
use crate::hub::{HubApi, Reference};

/// The listing goes to stderr, like every human-readable line. `--json` prints only the object,
/// because the topics alone run to thousands of lines.
pub async fn reference(hub: &impl HubApi, json: bool) -> Result<(), CliError> {
    let reference = hub.reference().await?;
    if json {
        println!(
            "{}",
            serde_json::to_string(&reference).expect("reference serializes")
        );
    } else {
        eprint!("{}", listing(&reference));
    }
    Ok(())
}

fn listing(reference: &Reference) -> String {
    let mut out = String::from("Licenses (license):\n");
    for license in &reference.licenses {
        let _ = writeln!(out, "  {} ({})", license.id, license.full_name);
    }
    out += "Credit roles (credit_roles):\n";
    for role in &reference.credit_roles {
        let _ = writeln!(out, "  {}", role.key);
    }
    out += "Fields (fields.primary, fields.secondary):\n";
    let mut field_labels = BTreeMap::new();
    for domain in &reference.domains {
        let _ = writeln!(out, "  {}", domain.label);
        for field in &domain.fields {
            let _ = writeln!(out, "    {} ({})", field.slug, field.label);
            field_labels.insert(field.slug.as_str(), field.label.as_str());
        }
    }
    out += "Topics (fields.topics), by field:\n";
    let mut by_field: BTreeMap<&str, Vec<_>> = BTreeMap::new();
    for topic in &reference.topics {
        by_field.entry(&topic.field).or_default().push(topic);
    }
    for (field, topics) in by_field {
        let _ = writeln!(
            out,
            "  {}",
            field_labels.get(field).copied().unwrap_or(field)
        );
        for topic in topics {
            let _ = writeln!(out, "    {} ({})", topic.slug, topic.label);
        }
    }
    out += "AI templates (ai.contributors.template_id, then component_ids):\n";
    for template in &reference.machine_templates {
        let _ = writeln!(out, "  {} ({})", template.id, template.display_name);
        for component in &template.components {
            let _ = writeln!(out, "    {} ({})", component.id, component.display_name);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::fake::{self, FakeHub};
    use crate::hub::{HubError, Topic};

    #[test]
    fn lists_each_kind_with_the_key_valency_toml_takes() {
        let mut reference = fake::reference();
        reference.topics.push(Topic {
            slug: "tides".into(),
            label: "Tides".into(),
            field: "oceanography".into(),
        });

        assert_eq!(
            listing(&reference),
            "Licenses (license):\n\
             \x20 CC-BY-4.0 (Creative Commons Attribution 4.0 International)\n\
             Credit roles (credit_roles):\n\
             \x20 Software\n\
             Fields (fields.primary, fields.secondary):\n\
             \x20 Physical Sciences\n\
             \x20   oceanography (Oceanography)\n\
             Topics (fields.topics), by field:\n\
             \x20 Oceanography\n\
             \x20   ocean-mixing (Ocean mixing)\n\
             \x20   tides (Tides)\n\
             AI templates (ai.contributors.template_id, then component_ids):\n\
             \x20 00000000-0000-0000-0000-000000002b7e (Claude)\n\
             \x20   00000000-0000-0000-0000-000000003c8f (Claude Opus)\n"
        );
    }

    #[tokio::test]
    async fn passes_hubs_error_through() {
        let hub =
            FakeHub::default().reference_replies([Err(fake::api_error(401, "cli_token_invalid"))]);

        let err = reference(&hub, false).await.unwrap_err();

        assert!(
            matches!(err, CliError::Hub(HubError::Unauthorized(_))),
            "{err:?}"
        );
    }
}
