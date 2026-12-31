//! SQL settings validation and composition.
use crate::Backend;
use serde_json::{Map, Value, json};
use smithplates_codegen_core::settings::{self, Feature, Field, Language, LanguageRules};
use std::path::Path;

#[derive(Clone, Copy)]
struct PolicyEntry {
    language: &'static str,
    bundled_template: fn(&str) -> bool,
    default_root_namespace: fn(&Value) -> Option<&'static str>,
    sql_fields: fn() -> &'static [(&'static str, Field)],
    validate_sql: fn(&mut Language<'_>, &str, &mut Value, bool),
    language_key: fn(&mut Language<'_>, &str, &str, &mut Value) -> bool,
    validate_language: fn(&mut Language<'_>, &str, &mut Value),
    exclusive_language_keys: fn() -> &'static [&'static str],
    migration_output_directory: fn(&Value) -> Option<String>,
}

/// Provider-specific settings policy for one or more SQL backends.
#[derive(Clone, Default)]
pub struct Policy {
    entries: Vec<PolicyEntry>,
}

impl Policy {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_backend<B: Backend>(mut self) -> Self {
        self.entries.push(PolicyEntry {
            language: B::LANGUAGE,
            bundled_template: B::bundled_template,
            default_root_namespace: B::default_root_namespace,
            sql_fields: B::sql_fields,
            validate_sql: B::validate_sql,
            language_key: B::language_key,
            validate_language: B::validate_language,
            exclusive_language_keys: B::exclusive_language_keys,
            migration_output_directory: B::migration_output_directory,
        });
        self
    }

    fn for_language(&self, language: &str) -> Option<PolicyEntry> {
        self.entries
            .iter()
            .find(|entry| entry.language == language)
            .copied()
    }
}

const DIALECTS: [&str; 2] = ["sqlite", "postgres"];

pub const SQL: Feature = Feature {
    key: "sql",
    missing: "a SQL generator",
    normalize: Some(sql),
    check_locations: Some(check_locations),
};

const UNAVAILABLE_HTTP: Feature = Feature {
    key: "http",
    missing: "an HTTP generator",
    normalize: None,
    check_locations: None,
};

const NORMALIZE_FEATURES: &[Feature] = &[
    Feature {
        key: "sql",
        missing: "a SQL generator",
        normalize: Some(sql),
        check_locations: None,
    },
    UNAVAILABLE_HTTP,
];

pub const RULES: LanguageRules = LanguageRules {
    key: language_key,
    finish: language_finish,
    unknown: language_unknown,
    expected: "`templateSourcesDirectory` for bundled languages, or Python-only `openTelemetry`",
    rejected: &[(
        "openTelemetry",
        "smithplates.openTelemetry must be under smithplates.python",
    )],
};

/// Normalize settings with generic rules only. Bundled languages that need
/// provider hooks for bundled or classpath templates are rejected; use
/// [`normalize_for`] or [`normalize_with_policy`] instead.
pub fn normalize(settings: &Value) -> Result<Value, String> {
    normalize_with_policy(settings, Policy::new())
}

/// Normalize settings with provider capabilities from `B`.
pub fn normalize_for<B: Backend>(settings: &Value) -> Result<Value, String> {
    normalize_with_policy(settings, Policy::new().with_backend::<B>())
}

/// Normalize settings with a combined provider policy.
pub fn normalize_with_policy(settings: &Value, policy: Policy) -> Result<Value, String> {
    let mut policy = policy;
    match settings::normalize_with_context(settings, NORMALIZE_FEATURES, &RULES, &mut policy) {
        Ok(normalized) => {
            let mut errors = Vec::new();
            if let Some(languages) = normalized.as_object() {
                check_locations_with_policy(&policy, languages, &mut errors);
            }
            if errors.is_empty() {
                Ok(normalized)
            } else {
                Err(errors.join("\n"))
            }
        }
        Err(error) => {
            let mut errors = Vec::new();
            if let Some(languages) = settings.as_object() {
                check_locations_with_policy(&policy, languages, &mut errors);
            }
            if errors.is_empty() {
                Err(error)
            } else {
                Err(format!("{error}\n{}", errors.join("\n")))
            }
        }
    }
}

/// `settings` is one language block. Missing targets never need helpers.
pub fn instrumented(settings: &Value, role: &str) -> bool {
    let target = match role {
        "sql" => &settings["sql"],
        _ => return false,
    };
    target.is_object() && Telemetry::defaults(settings).overridden(target).active()
}

/// Apply inherited telemetry flags to one normalized SQL target block.
pub fn telemetry_effective(settings: &Value, target: &Value) -> Value {
    Telemetry::defaults(settings).overridden(target).effective()
}

fn language_key(language: &mut Language<'_>, path: &str, key: &str, value: &mut Value) -> bool {
    let id = language.id;
    let entry = language
        .context::<Policy>()
        .and_then(|policy| policy.for_language(id));
    if let Some(entry) = entry
        && (entry.language_key)(language, path, key, value)
    {
        return true;
    }
    if key == "templateSourcesDirectory" && matches!(id, "typescript" | "rust") {
        return template_sources(language, path, key, value);
    }
    language.context::<Policy>().is_some_and(|policy| {
        policy
            .entries
            .iter()
            .any(|entry| entry.language != id && (entry.exclusive_language_keys)().contains(&key))
    })
}

fn template_sources(language: &mut Language<'_>, path: &str, key: &str, value: &Value) -> bool {
    if !language.external() {
        language.errors.push(format!(
            "{path}.{key} requires `enableExternalTemplates` to be true"
        ));
    }
    if value.as_str().is_none_or(|s| s.trim().is_empty()) {
        language
            .errors
            .push(format!("{path}.{key} requires a nonempty path"));
    }
    true
}

fn language_finish(language: &mut Language<'_>, path: &str, config: &mut Value) {
    let id = language.id;
    let entry = language
        .context::<Policy>()
        .and_then(|policy| policy.for_language(id));
    if let Some(entry) = entry {
        (entry.validate_language)(language, path, config);
    }
    let exclusive: Vec<(&'static str, &'static str)> = language
        .context::<Policy>()
        .map(|policy| {
            policy
                .entries
                .iter()
                .filter(|entry| entry.language != id)
                .flat_map(|entry| {
                    (entry.exclusive_language_keys)()
                        .iter()
                        .map(move |key| (*key, entry.language))
                })
                .collect()
        })
        .unwrap_or_default();
    for (key, owner) in exclusive {
        if config.get(key).is_some() {
            language
                .errors
                .push(format!("{path}.{key} is supported only for {owner}"));
        }
    }
}

fn language_unknown(path: &str, key: &str) -> Option<String> {
    (key == "openTelemetry").then(|| {
        format!(
            "{path}.openTelemetry is unsupported; use python, python.http.server, python.http.client or python.sql"
        )
    })
}

#[derive(Clone, Copy)]
struct Telemetry {
    enabled: bool,
    traces: bool,
    metrics: bool,
}

impl Telemetry {
    fn defaults(settings: &Value) -> Self {
        Self {
            enabled: false,
            traces: true,
            metrics: true,
        }
        .overridden(settings)
    }

    fn overridden(self, target: &Value) -> Self {
        let flags = &target["openTelemetry"];
        Self {
            enabled: flags["enabled"].as_bool().unwrap_or(self.enabled),
            traces: flags["traces"].as_bool().unwrap_or(self.traces),
            metrics: flags["metrics"].as_bool().unwrap_or(self.metrics),
        }
    }

    fn active(self) -> bool {
        self.enabled && (self.traces || self.metrics)
    }

    // Apply the switch only after each signal has inherited its own default.
    fn effective(self) -> Value {
        json!({
            "enabled": self.active(),
            "traces": self.enabled && self.traces,
            "metrics": self.enabled && self.metrics,
        })
    }
}

fn legacy_bundled(id: &str) -> bool {
    matches!(id.to_ascii_lowercase().as_str(), "typescript" | "rust")
}

fn templates(
    language: &mut Language<'_>,
    path: &str,
    target: &Value,
    feature: &str,
    policy: Option<PolicyEntry>,
) -> bool {
    language.template_roots(path, target);
    let default = format!("classpath:{}/src/{feature}", language.id);
    let provider_policy_required = policy.is_none()
        && smithplates_codegen_core::strategy::LANGUAGES.contains(&language.id)
        && !legacy_bundled(language.id)
        && target["templateDirectory"]
            .as_str()
            .is_none_or(|root| root.starts_with("classpath:"));
    if provider_policy_required {
        language.errors.push(format!(
            "{path} requires provider settings policy for bundled or classpath templates; use settings::normalize_for::<B> or settings::normalize_with_policy"
        ));
        return false;
    }
    let available = policy.is_some_and(|policy| (policy.bundled_template)(feature));
    if let Some(root) = target["templateDirectory"].as_str() {
        // Replacement decks supply their own defaults and variants.
        return available && root.trim_end_matches('/') == default;
    }
    let bundled = legacy_bundled(language.id) || available;
    if !bundled {
        language.errors.push(format!(
            "{path} requires `templateDirectory` because bundled templates are not available for '{}'; supported bundled languages: {}",
            language.id,
            smithplates_codegen_core::strategy::LANGUAGES.join(", ")
        ));
    } else if !available {
        language.errors.push(format!(
            "{path}: missing codegen output deck: {default}/outputs.json; specify `templateDirectory`"
        ));
    }
    available
}

fn check_locations(languages: &Map<String, Value>, errors: &mut Vec<String>) {
    check_locations_with_policy(&Policy::new(), languages, errors);
}

fn check_locations_with_policy(
    policy: &Policy,
    languages: &Map<String, Value>,
    errors: &mut Vec<String>,
) {
    for dialect in DIALECTS {
        let locations: Vec<_> = languages
            .iter()
            .filter_map(|(id, config)| {
                let db = &config["sql"][dialect];
                let path = db["migrationLocation"].as_str()?;
                (db["enable"] == true).then_some((id, path))
            })
            .collect();
        for entry in &policy.entries {
            let Some(config) = languages.get(entry.language) else {
                continue;
            };
            let Some(upgrades) = (entry.migration_output_directory)(&config["sql"]) else {
                continue;
            };
            let upgrades = Path::new(&upgrades);
            for (language, dir) in &locations {
                let snapshot = Path::new(dir.trim_end_matches('\\'));
                if upgrades.starts_with(snapshot) || snapshot.starts_with(upgrades) {
                    errors.push(format!(
                        "smithplates.{}.sql.migrationDiff.outputDirectory must be separate from {language}.sql.{dialect}.migrationLocation",
                        entry.language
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
    let entries = language
        .context::<Policy>()
        .map(|policy| policy.entries.clone())
        .unwrap_or_default();
    let mut schema = vec![
        ("sqlite", Field::BLOCK),
        ("postgres", Field::BLOCK),
        ("templateDirectory", Field::TEXT),
        ("additionalTemplatesDirectory", Field::TEXT),
        ("rootNamespace", Field::TEXT),
        ("packageName", Field::TEXT),
        ("outputs", Field::ARRAY),
    ];
    for entry in &entries {
        for &(name, field) in (entry.sql_fields)() {
            if !schema.iter().any(|(key, _)| *key == name) {
                schema.push((name, field));
            }
        }
    }
    language.fields(path, sql, &schema);
    let policy = entries
        .iter()
        .find(|entry| entry.language == language.id)
        .copied();
    let bundled = templates(language, path, sql, "db", policy);
    if sql["rootNamespace"].is_null()
        && let Some(default) = policy.and_then(|policy| (policy.default_root_namespace)(sql))
    {
        sql["rootNamespace"] = default.into();
    }
    if let Some(entry) = policy {
        (entry.validate_sql)(language, path, sql, bundled);
    }
    for entry in &entries {
        if entry.language == language.id {
            continue;
        }
        for &(name, _) in (entry.sql_fields)() {
            if sql.get(name).is_some() {
                language.errors.push(format!(
                    "{path}.{name} is supported only for {}",
                    entry.language
                ));
            }
        }
    }
    for key in DIALECTS {
        let Some(dialect) = sql.get_mut(key) else {
            continue;
        };
        let path = format!("{path}.{key}");
        language.fields(
            &path,
            dialect,
            &[("enable", Field::FLAG), ("migrationLocation", Field::TEXT)],
        );
        if dialect["enable"] != true {
            dialect["enable"] = false.into();
            continue;
        }
        match dialect["migrationLocation"].as_str() {
            None => language.errors.push(format!(
                "{path} requires `migrationLocation` when `enable` is true"
            )),
            Some(dir) if dir.ends_with(".sql") => language.errors.push(format!(
                "{path}.migrationLocation must be a directory path for versioned migrations, not a .sql file: {dir}"
            )),
            _ => (),
        }
    }
    language.outputs(path, sql, &[], |_, _, _| {});
    if matches!(
        language.id.to_ascii_lowercase().as_str(),
        "typescript" | "rust"
    ) && sql["rootNamespace"].is_null()
    {
        sql["rootNamespace"] = "generated".into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Generation, planner::Inspection};
    use serde_json::json;

    #[derive(Default)]
    struct CustomBackend;

    impl Backend for CustomBackend {
        const LANGUAGE: &'static str = "custom";

        fn asset(_key: &str) -> Option<&'static [u8]> {
            None
        }

        fn render(
            &mut self,
            _output: crate::Output<'_>,
            _result: &mut Generation,
            _inspect: &mut Inspection<'_>,
        ) -> Result<(), String> {
            Ok(())
        }

        fn bundled_template(feature: &str) -> bool {
            feature == "db"
        }

        fn default_root_namespace(_sql: &Value) -> Option<&'static str> {
            Some("generated")
        }
    }

    #[test]
    fn backend_settings_hooks_apply_only_to_the_matching_language() {
        use crate::test_support::TestBackend;

        let config = json!({
            "custom": {"sql": {"outputs": [{"sourceOutputDir":"src","testOutputDir":"tests"}]}},
            "test": {"sql": {"outputs": [{"sourceOutputDir":"src","testOutputDir":"tests"}]}},
        });
        let normalized = normalize_with_policy(
            &config,
            Policy::new()
                .with_backend::<CustomBackend>()
                .with_backend::<TestBackend>(),
        )
        .unwrap();
        assert_eq!(normalized["custom"]["sql"]["rootNamespace"], "generated");
        assert_eq!(normalized["test"]["sql"]["rootNamespace"], "generated");
        let single = normalize_for::<CustomBackend>(&json!({"custom": config["custom"]})).unwrap();
        assert_eq!(single["custom"]["sql"]["rootNamespace"], "generated");
        assert!(
            normalize_for::<CustomBackend>(&config)
                .unwrap_err()
                .contains("bundled templates are not available for 'test'")
        );
    }

    #[test]
    fn generic_normalize_requires_provider_policy_for_bundled_languages() {
        let language = smithplates_codegen_core::strategy::LANGUAGES
            .iter()
            .copied()
            .find(|id| !legacy_bundled(id))
            .unwrap();
        let mut languages = serde_json::Map::new();
        languages.insert(
            language.to_owned(),
            json!({"sql": {"outputs": [{"sourceOutputDir":"src","testOutputDir":"tests"}]}}),
        );
        let config = Value::Object(languages);
        for error in [
            normalize(&config).unwrap_err(),
            normalize_with_policy(&config, Policy::new()).unwrap_err(),
        ] {
            assert!(
                error.contains("requires provider settings policy"),
                "{error}"
            );
            assert!(!error.contains("supported bundled languages"), "{error}");
        }
    }
}
