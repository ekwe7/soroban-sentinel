//! JSON Schema generator and manifest linter for sentinel.

use crate::config::ManifestConfig;
use schemars::schema_for;
use serde_json::to_string_pretty;

/// Generates a JSON Schema object from the manifest configuration.
pub fn generate_schema() -> Result<String, String> {
    let schema = schema_for!(ManifestConfig);
    let json = to_string_pretty(&schema)
        .map_err(|e| format!("Failed to serialize schema to JSON: {}", e))?;
    Ok(json)
}

/// Emit exactly one JSON object even when parsing fails.
pub fn lint_manifest(manifest_path: &str, output: &str) -> i32 {
    let path = std::path::Path::new(manifest_path);
    let format = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_ascii_lowercase();
    let mut count = 0;
    let result = crate::config::lint_file(path, &format, &mut count);
    let valid = result.is_ok();
    if output == "json" {
        println!(
            "{}",
            serde_json::json!({
                "valid": valid, "format": format, "contract_count": count,
                "errors": result.err().into_iter().collect::<Vec<_>>()
            })
        );
    } else if let Err(error) = result {
        eprintln!("Error: {manifest_path}: {error}");
    } else {
        println!("Manifest '{manifest_path}' validated successfully: {count} contracts");
    }
    if valid {
        super::EXIT_OK
    } else {
        super::EXIT_INVALID_ARGS
    }
}

/// Entry point for the `sentinel schema --manifest <PATH>` command.
///
/// Generates and exports JSON Schema for the manifest configuration,
/// suitable for IDE autocompletion (VS Code / IntelliJ).
pub fn schema_command(manifest_path: &str) -> i32 {
    let _path = std::path::Path::new(manifest_path);

    // Try to generate schema
    let schema_json = match generate_schema() {
        Ok(s) => s,
        Err(err) => {
            eprintln!("Error generating schema: {}", err);
            return 10;
        }
    };

    // Print schema to stdout
    println!("{}", schema_json);

    0
}
