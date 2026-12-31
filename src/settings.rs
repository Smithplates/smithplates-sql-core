//! Compose the shared HTTP settings decoder with SQL-specific validation.
use serde_json::Value;
pub use smithplates_codegen_core::settings::instrumented;
use smithplates_codegen_core::settings::{self, Field::*, Language, Sql};
use std::path::Path;

/// Java was previously a custom language. Filesystem replacement decks
/// retain their own base configuration and namespace defaults.
pub fn java_entities(settings: &Value) -> bool {
    settings["sql"].is_object()
        && settings["sql"]["templateDirectory"]
            .as_str()
            .is_none_or(|dir| dir.starts_with("classpath:"))
}

const DIALECTS: [&str; 2] = ["sqlite", "postgres"];

pub fn normalize(settings: &Value) -> Result<Value, String> {
    settings::normalize_with(settings, None, Some(&SQL))
}

pub const SQL: Sql = Sql {
    normalize: sql,
    check_locations,
};

fn check_locations(languages: &serde_json::Map<String, Value>, errors: &mut Vec<String>) {
    let upgrades = languages
        .get("python")
        .and_then(|config| config["sql"]["migrationDiff"]["outputDirectory"].as_str())
        .map(Path::new);
    for dialect in DIALECTS {
        let locations: Vec<_> = languages
            .iter()
            .filter_map(|(id, config)| {
                let db = &config["sql"][dialect];
                let path = db["migrationLocation"].as_str()?;
                (db["enable"] == true).then_some((id, path))
            })
            .collect();
        if let Some(upgrades) = upgrades {
            for (language, dir) in &locations {
                let snapshot = Path::new(dir.trim_end_matches('\\'));
                if upgrades.starts_with(snapshot) || snapshot.starts_with(upgrades) {
                    errors.push(format!(
                        "smithplates.python.sql.migrationDiff.outputDirectory must be separate from {language}.sql.{dialect}.migrationLocation"
                    ));
                }
            }
        }
        if locations.windows(2).any(|pair| pair[0].1 != pair[1].1) {
            let details = locations
                .iter()
                .map(|(id, path)| format!("{id}={path}"))
                .collect::<Vec<_>>()
                .join(", ");
            errors.push(format!(
                "smithplates language SQL blocks configure conflicting {dialect} migrationLocation values: {details}"
            ));
        }
    }
}

fn sql(language: &mut Language<'_>, path: &str, sql: &mut Value) {
    language.fields(
        path,
        sql,
        &[
            ("sqlite", Block),
            ("postgres", Block),
            ("migrationDiff", Block),
            ("migrationEngine", Block),
            ("templateDirectory", Text),
            ("additionalTemplatesDirectory", Text),
            ("rootNamespace", Text),
            ("packageName", Text),
            ("outputs", Array),
            ("openTelemetry", OpenTelemetry),
        ],
    );
    let bundled = language.templates(path, sql, "db");
    if language.id == "java"
        && sql["rootNamespace"].is_null()
        && sql["templateDirectory"]
            .as_str()
            .is_none_or(|dir| dir.starts_with("classpath:"))
    {
        sql["rootNamespace"] = "generated".into();
    }
    if let Some(fields) = sql["migrationEngine"].as_object() {
        let path = format!("{path}.migrationEngine");
        if language.id != "python" {
            language
                .errors
                .push(format!("{path} is supported only for python"));
        } else {
            for (key, value) in fields {
                if key != "enabled" {
                    language
                        .errors
                        .push(format!("{path}.{key} is unknown; expected enabled"));
                } else if !value.is_boolean() {
                    language
                        .errors
                        .push(format!("{path}.enabled must be a boolean"));
                }
            }
            if sql["migrationEngine"]["enabled"] == true {
                if !bundled {
                    language
                        .errors
                        .push(format!("{path} requires the bundled Python SQL deck"));
                }
                if !DIALECTS.iter().any(|key| sql[*key]["enable"] == true) {
                    language
                        .errors
                        .push(format!("{path} requires an enabled SQL dialect"));
                }
            }
        }
    }
    language.telemetry(path, sql, true);
    for key in DIALECTS {
        let Some(dialect) = sql.get_mut(key) else {
            continue;
        };
        let path = format!("{path}.{key}");
        language.fields(
            &path,
            dialect,
            &[("enable", Flag), ("migrationLocation", Text)],
        );
        if dialect["enable"] != true {
            dialect["enable"] = false.into();
            continue;
        }
        match dialect["migrationLocation"].as_str() {
                None => language.errors.push(format!("{path} requires `migrationLocation` when `enable` is true")),
                Some(dir) if dir.ends_with(".sql") => language.errors.push(format!(
                    "{path}.migrationLocation must be a directory path for versioned migrations, not a .sql file: {dir}"
                )),
                _ => (),
            }
    }
    if sql.get("migrationDiff").is_some() {
        if language.id != "python" {
            language
                .errors
                .push(format!("{path}.migrationDiff is supported only for python"));
        } else if let Err(e) = crate::ddl::diff::Config::parse(sql) {
            language.errors.push(format!("{path}.migrationDiff: {e}"));
        }
    }
    language.outputs(path, sql, &[], |_, _, _| {});
}
