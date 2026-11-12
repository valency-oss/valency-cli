use std::path::Path;

use crate::archive::{self, Packed};
use crate::cli::CliError;

pub fn check(root: &Path, json: bool) -> Result<(), CliError> {
    let packed = archive::pack(root)?;
    eprint!("{}", files(&packed));
    if json {
        println!("{}", files_json(&packed));
    }
    Ok(())
}

fn files(packed: &Packed) -> String {
    let count = packed.manifest.len();
    let total = packed.manifest.iter().map(|entry| entry.size).sum();
    let mut out = format!(
        "Included {count} {} ({})\n",
        if count == 1 { "file" } else { "files" },
        decimal_size(total)
    );
    for entry in &packed.manifest {
        out += &format!("  {}\n", entry.path);
    }
    if !packed.skipped.is_empty() {
        let skipped: Vec<String> = packed
            .skipped
            .iter()
            .map(|s| format!("{} ({})", s.path, s.reason.as_str()))
            .collect();
        out += &format!("Skipped {}\n", skipped.join(", "));
    }
    out += &format!(
        "sha256:{} ({} archive)\n",
        packed.sha256,
        decimal_size(packed.bytes.len() as u64)
    );
    out
}

fn files_json(packed: &Packed) -> serde_json::Value {
    let files: Vec<_> = packed
        .manifest
        .iter()
        .map(|e| serde_json::json!({ "path": e.path, "size": e.size, "sha256": e.sha256.to_string() }))
        .collect();
    let skipped: Vec<_> = packed
        .skipped
        .iter()
        .map(|s| serde_json::json!({ "path": s.path, "reason": s.reason.as_str() }))
        .collect();
    serde_json::json!({ "archive": {
        "sha256": packed.sha256.to_string(),
        "size": packed.bytes.len(),
        "files": files,
        "skipped": skipped,
    }})
}

fn decimal_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1000.0;
    let mut unit = 0;
    while value >= 999.95 && unit + 1 < UNITS.len() {
        value /= 1000.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::decimal_size;

    #[test]
    fn sizes() {
        assert_eq!(decimal_size(0), "0 B");
        assert_eq!(decimal_size(999), "999 B");
        assert_eq!(decimal_size(1000), "1.0 KB");
        assert_eq!(decimal_size(1_234_567), "1.2 MB");
        assert_eq!(decimal_size(999_960), "1.0 MB");
    }
}
