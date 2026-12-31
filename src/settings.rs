//! SQL settings validation and composition.
use crate::Backend;
use serde_json::{Value, json};
use smithplates_codegen_core::settings::{self, Feature, Field, Language, LanguageRules};
use std::path::Path;

#[derive(Clone, Copy)]
struct PolicyEntry {
    language: &'static str,
    bundled_template: fn(&str) -> bool,
    default_root_namespace: fn(&Value) -> Option<&'static str>,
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

const FEATURES: &[Feature] = &[SQL, UNAVAILABLE_HTTP];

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
    settings::normalize_with(settings, FEATURES, &RULES)
}

/// Normalize settings with provider capabilities from `B`.
pub fn normalize_for<B: Backend>(settings: &Value) -> Result<Value, String> {
    normalize_with_policy(settings, Policy::new().with_backend::<B>())
}

/// Normalize settings with a combined provider policy.
pub fn normalize_with_policy(settings: &Value, policy: Policy) -> Result<Value, String> {
    let mut policy = policy;
    settings::normalize_with_context(settings, FEATURES, &RULES, &mut policy)
}

/// `settings` is one language block. Missing targets never need helpers.
pub fn instrumented(settings: &Value, role: &str) -> bool {
    let target = match role {
        "sql" => &settings["sql"],
        _ => return false,
    };
    target.is_object() && Telemetry::defaults(settings).overridden(target).active()
}

fn language_key(language: &mut Language<'_>, path: &str, key: &str, value: &mut Value) -> bool {
    match key {
        "templateSourcesDirectory" => {
            if !matches!(language.id, "python" | "typescript" | "rust") {
                return false;
            }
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
        "openTelemetry" => true,
        _ => false,
    }
}

fn language_finish(language: &mut Language<'_>, path: &str, config: &mut Value) {
    telemetry(language, path, config, false);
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

fn telemetry(language: &mut Language<'_>, path: &str, value: &mut Value, target: bool) {
    if let Some(flags) = value.get("openTelemetry") {
        let path = format!("{path}.openTelemetry");
        if language.id != "python" {
            language
                .errors
                .push(format!("{path} is supported only for python"));
        } else if let Some(fields) = flags.as_object() {
            for (key, field) in fields {
                if !matches!(key.as_str(), "enabled" | "traces" | "metrics") {
                    language.errors.push(format!(
                        "{path}.{key} is unknown; expected enabled, traces or metrics"
                    ));
                } else if !field.is_boolean() {
                    language
                        .errors
                        .push(format!("{path}.{key} must be a boolean"));
                }
            }
        } else {
            language.errors.push(format!("{path} must be an object"));
        }
    }
    if target && language.id == "python" {
        value["openTelemetry"] = Telemetry::defaults(language.source)
            .overridden(value)
            .effective();
    }
}

fn exact_error(path: &str, key: &str, name: &str) -> String {
    format!("{path}.{key}: use `{name}` with a non-null object")
}

fn legacy_bundled(id: &str) -> bool {
    matches!(
        id.to_ascii_lowercase().as_str(),
        "python" | "typescript" | "rust"
    )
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
    let available =
        language.id == "python" || policy.is_some_and(|policy| (policy.bundled_template)(feature));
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
            ("sqlite", Field::BLOCK),
            ("postgres", Field::BLOCK),
            ("migrationDiff", Field::BLOCK.exact(exact_error)),
            ("migrationEngine", Field::BLOCK.exact(exact_error)),
            ("templateDirectory", Field::TEXT),
            ("additionalTemplatesDirectory", Field::TEXT),
            ("rootNamespace", Field::TEXT),
            ("packageName", Field::TEXT),
            ("outputs", Field::ARRAY),
            ("openTelemetry", Field::PROVIDER),
        ],
    );
    let id = language.id;
    let policy = language
        .context::<Policy>()
        .and_then(|policy| policy.for_language(id));
    let bundled = templates(language, path, sql, "db", policy);
    if sql["rootNamespace"].is_null()
        && let Some(default) = policy.and_then(|policy| (policy.default_root_namespace)(sql))
    {
        sql["rootNamespace"] = default.into();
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
    telemetry(language, path, sql, true);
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
    if matches!(
        language.id.to_ascii_lowercase().as_str(),
        "python" | "typescript" | "rust"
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
        let config = json!({
            "custom": {"sql": {"outputs": [{"sourceOutputDir":"src","testOutputDir":"tests"}]}},
            "python": {"sql": {"outputs": [{"sourceOutputDir":"src","testOutputDir":"tests"}]}}
        });
        let normalized = normalize_for::<CustomBackend>(&config).unwrap();
        assert_eq!(normalized["custom"]["sql"]["rootNamespace"], "generated");
        assert_eq!(normalized["python"]["sql"]["rootNamespace"], "generated");
        let combined =
            normalize_with_policy(&config, Policy::new().with_backend::<CustomBackend>()).unwrap();
        assert_eq!(combined, normalized);
        let expected = format!(
            "supported bundled languages: {}",
            smithplates_codegen_core::strategy::LANGUAGES.join(", ")
        );
        assert!(normalize(&config).unwrap_err().contains(&expected));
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
