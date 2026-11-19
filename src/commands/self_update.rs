use serde_json::json;

use crate::cli::CliError;
use crate::output::{errln, outln};
use crate::update::{Outcome, Updater};

pub async fn self_update(json: bool) -> Result<(), CliError> {
    let updater = Updater::for_this_exe()?;
    let outcome = updater.update().await?;
    let current = &updater.current;
    let (latest, updated) = match &outcome {
        Outcome::Updated(version) => {
            errln!("Updated valency {current} → {version}.");
            (version, true)
        }
        Outcome::Latest(version) => {
            errln!("valency {current} is up to date; the latest release is {version}.");
            (version, false)
        }
    };
    if json {
        outln!(
            "{}",
            json!({
                "current": current.to_string(),
                "latest": latest.to_string(),
                "updated": updated,
            })
        );
    }
    Ok(())
}
