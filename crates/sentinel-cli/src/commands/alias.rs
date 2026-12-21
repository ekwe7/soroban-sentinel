//! `sentinel alias` registry management (add/remove/list/export/import).

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use sentinel_core::domain::alias::AliasRegistry;

use crate::args::{AliasArgs, AliasCommand};
use crate::commands::{EXIT_INVALID_ARGS, EXIT_OK};

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct AliasFile {
    #[serde(default)]
    aliases: BTreeMap<String, String>,
}

fn registry_path(args: &AliasArgs) -> PathBuf {
    if let Some(path) = &args.aliases {
        return path.clone();
    }
    if let Ok(value) = std::env::var("SENTINEL_ALIASES") {
        if !value.is_empty() {
            return PathBuf::from(value);
        }
    }
    PathBuf::from("sentinel-aliases.toml")
}

fn load_registry(path: &PathBuf) -> Result<AliasRegistry, i32> {
    if !path.exists() {
        return Ok(AliasRegistry::new());
    }
    let text = fs::read_to_string(path).map_err(|error| {
        eprintln!("Error: cannot read alias file {}: {error}", path.display());
        EXIT_INVALID_ARGS
    })?;
    let file: AliasFile = toml::from_str(&text).map_err(|error| {
        eprintln!("Error: invalid alias file {}: {error}", path.display());
        EXIT_INVALID_ARGS
    })?;
    AliasRegistry::from_pairs(file.aliases).map_err(|error| {
        eprintln!("Error: invalid alias file {}: {error}", path.display());
        EXIT_INVALID_ARGS
    })
}

fn save_registry(path: &PathBuf, registry: &AliasRegistry) -> Result<(), i32> {
    let mut aliases = BTreeMap::new();
    for (name, target) in registry.iter() {
        aliases.insert(name.to_string(), target.to_string());
    }
    let text = toml::to_string_pretty(&AliasFile { aliases }).map_err(|error| {
        eprintln!("Error: cannot serialize alias file: {error}");
        EXIT_INVALID_ARGS
    })?;
    let tmp = path.with_extension("toml.tmp");
    fs::write(&tmp, text).map_err(|error| {
        eprintln!("Error: cannot write alias file {}: {error}", path.display());
        EXIT_INVALID_ARGS
    })?;
    fs::rename(&tmp, path).map_err(|error| {
        eprintln!("Error: cannot replace alias file {}: {error}", path.display());
        EXIT_INVALID_ARGS
    })?;
    Ok(())
}

fn parse_import_file(path: &PathBuf) -> Result<BTreeMap<String, String>, i32> {
    let text = fs::read_to_string(path).map_err(|error| {
        eprintln!("Error: cannot read import file {}: {error}", path.display());
        EXIT_INVALID_ARGS
    })?;
    let extension = path.extension().and_then(|value| value.to_str()).unwrap_or("");
    if extension.eq_ignore_ascii_case("json") {
        let value: serde_json::Value = serde_json::from_str(&text).map_err(|error| {
            eprintln!("Error: invalid JSON in {}: {error}", path.display());
            EXIT_INVALID_ARGS
        })?;
        let aliases = value
            .get("aliases")
            .cloned()
            .unwrap_or_else(|| value.clone());
        let map: BTreeMap<String, String> = serde_json::from_value(aliases).map_err(|error| {
            eprintln!("Error: invalid alias entries in {}: {error}", path.display());
            EXIT_INVALID_ARGS
        })?;
        return Ok(map);
    }
    // TOML (and anything else): try TOML first.
    let file: AliasFile = toml::from_str(&text).map_err(|error| {
        eprintln!("Error: invalid TOML in {}: {error}", path.display());
        EXIT_INVALID_ARGS
    })?;
    Ok(file.aliases)
}

pub fn run_alias(args: AliasArgs) -> i32 {
    let path = registry_path(&args);
    match args.command {
        AliasCommand::Add { alias, target } => {
            let mut registry = match load_registry(&path) {
                Ok(registry) => registry,
                Err(code) => return code,
            };
            if let Err(error) = registry.insert(&alias, &target) {
                eprintln!("Error: {error}");
                return EXIT_INVALID_ARGS;
            }
            if let Err(code) = save_registry(&path, &registry) {
                return code;
            }
            println!("Added alias `{alias}` -> {}", registry.get(&alias).unwrap());
            EXIT_OK
        }
        AliasCommand::Remove { alias } => {
            let mut registry = match load_registry(&path) {
                Ok(registry) => registry,
                Err(code) => return code,
            };
            match registry.remove(&alias) {
                Ok(target) => {
                    if let Err(code) = save_registry(&path, &registry) {
                        return code;
                    }
                    println!("Removed alias `{alias}` (was {target})");
                    EXIT_OK
                }
                Err(error) => {
                    eprintln!("Error: {error}");
                    EXIT_INVALID_ARGS
                }
            }
        }
        AliasCommand::List { format } => {
            let registry = match load_registry(&path) {
                Ok(registry) => registry,
                Err(code) => return code,
            };
            if format == "json" {
                let mut map = BTreeMap::new();
                for (name, target) in registry.iter() {
                    map.insert(name.to_string(), target.to_string());
                }
                match serde_json::to_string_pretty(&map) {
                    Ok(text) => println!("{text}"),
                    Err(error) => {
                        eprintln!("Error: {error}");
                        return EXIT_INVALID_ARGS;
                    }
                }
            } else {
                for (name, target) in registry.iter() {
                    println!("{name} = {target}");
                }
            }
            EXIT_OK
        }
        AliasCommand::Export { output, format } => {
            let registry = match load_registry(&path) {
                Ok(registry) => registry,
                Err(code) => return code,
            };
            let mut map = BTreeMap::new();
            for (name, target) in registry.iter() {
                map.insert(name.to_string(), target.to_string());
            }
            let text = if format == "toml" {
                toml::to_string_pretty(&AliasFile {
                    aliases: map.clone(),
                })
                .map_err(|error| {
                    eprintln!("Error: {error}");
                    EXIT_INVALID_ARGS
                })
            } else {
                serde_json::to_string_pretty(&map).map_err(|error| {
                    eprintln!("Error: {error}");
                    EXIT_INVALID_ARGS
                })
            };
            let text = match text {
                Ok(text) => text,
                Err(code) => return code,
            };
            if let Some(output) = output {
                if let Err(error) = fs::write(&output, text) {
                    eprintln!("Error: cannot write {}: {error}", output.display());
                    return EXIT_INVALID_ARGS;
                }
            } else {
                println!("{text}");
            }
            EXIT_OK
        }
        AliasCommand::Import { path: source, overwrite } => {
            let imported = match parse_import_file(&source) {
                Ok(map) => map,
                Err(code) => return code,
            };
            let registry = match load_registry(&path) {
                Ok(registry) => registry,
                Err(code) => return code,
            };
            // Validate all imported entries first.
            let mut candidate = if overwrite {
                registry.clone()
            } else {
                AliasRegistry::new()
            };
            // Start from existing when not overwriting? For non-overwrite we still
            // want to keep existing entries; build a merged candidate carefully.
            if !overwrite {
                for (name, target) in registry.iter() {
                    if let Err(error) = candidate.insert(name, target) {
                        eprintln!("Error: {error}");
                        return EXIT_INVALID_ARGS;
                    }
                }
            }
            for (name, target) in &imported {
                if !overwrite && registry.contains(name) {
                    eprintln!("Error: alias `{name}` already exists (use --overwrite)");
                    return EXIT_INVALID_ARGS;
                }
                if let Err(error) = candidate.insert(name, target) {
                    eprintln!("Error: {error}");
                    return EXIT_INVALID_ARGS;
                }
            }
            // If not overwriting and a target conflicts, candidate.insert already
            // rejects duplicate targets; that is the desired behaviour.
            if let Err(code) = save_registry(&path, &candidate) {
                return code;
            }
            println!("Imported {} alias(es)", imported.len());
            EXIT_OK
        }
    }
}
