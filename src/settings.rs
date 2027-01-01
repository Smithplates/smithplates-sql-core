//! SQL settings validation and composition.
use crate::Backend;
use serde_json::{Map, Value, json};
use smithplates_codegen_core::settings::{
    self, ContextRules, Feature, Field, Language, LanguageRules,
};
use std::{any::Any, path::Path};

/// Settings metadata used for diagnostics without registering a renderer.
#[derive(Clone, Copy)]
pub struct ReservedKeys {
    /// Language ID used in ownership diagnostics.
    pub owner: &'static str,
    /// SQL field names and their generic field checks.
    pub sql_fields: &'static [(&'static str, Field)],
    /// SQL fields whose ownership is checked after dialect validation.
    pub deferred_sql_fields: &'static [&'static str],
    /// Language-level keys exclusive to the owner.
    pub exclusive_language_keys: &'static [&'static str],
    /// Extra expected keys for unknown-key diagnostics.
    pub language_expected: Option<&'static str>,
    /// Custom diagnostic for an unknown key, if applicable.
    pub unknown_language_key: fn(&str, &str) -> Option<String>,
    /// Reserved top-level language IDs and their diagnostics.
    pub rejected_language_keys: &'static [(&'static str, &'static str)],
}

#[derive(Clone, Copy)]
struct PolicyEntry {
    keys: ReservedKeys,
    bundled_template: fn(&str) -> bool,
    default_root_namespace: fn(&Value) -> Option<&'static str>,
    validate_sql: fn(&mut Language<'_>, &str, &mut Value, bool),
    validate_sql_post: fn(&mut Language<'_>, &str, &mut Value),
    language_key: fn(&mut Language<'_>, &str, &str, &mut Value) -> bool,
    validate_language: fn(&mut Language<'_>, &str, &mut Value),
    migration_output_directory: fn(&Value) -> Option<String>,
}

#[derive(Clone, Copy)]
struct Standalone {
    reserved_keys: Option<ReservedKeys>,
    foreign_builtin: bool,
}

/// Settings for SQL backends and languages with only a shared model deck.
#[derive(Clone, Default)]
pub struct Policy {
    entries: Vec<PolicyEntry>,
    shared_languages: Vec<(&'static str, &'static str)>,
    standalone: Option<Standalone>,
}

impl Policy {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_backend<B: Backend>(mut self) -> Self {
        self.entries.push(PolicyEntry {
            keys: ReservedKeys {
                owner: B::LANGUAGE,
                sql_fields: B::sql_fields(),
                deferred_sql_fields: B::deferred_sql_fields(),
                exclusive_language_keys: B::exclusive_language_keys(),
                language_expected: B::language_expected(),
                unknown_language_key: B::unknown_language_key,
                rejected_language_keys: B::rejected_language_keys(),
            },
            bundled_template: B::bundled_template,
            default_root_namespace: B::default_root_namespace,
            validate_sql: B::validate_sql,
            validate_sql_post: B::validate_sql_post,
            language_key: B::language_key,
            validate_language: B::validate_language,
            migration_output_directory: B::migration_output_directory,
        });
        self
    }

    /// Recognize a shared model language without supplying a bundled SQL deck.
    /// Exact backend IDs take precedence. Otherwise the language name matches
    /// ignoring ASCII case, and `templateDirectory` is required. Only the
    /// registered spelling accepts `templateSourcesDirectory`.
    pub fn with_shared_language(
        mut self,
        language: &'static str,
        default_root_namespace: &'static str,
    ) -> Self {
        self.shared_languages
            .push((language, default_root_namespace));
        self
    }

    fn for_language(&self, language: &str) -> Option<PolicyEntry> {
        self.entries
            .iter()
            .find(|entry| entry.keys.owner == language)
            .copied()
    }

    fn reserved_keys(&self) -> impl Iterator<Item = &ReservedKeys> {
        self.entries.iter().map(|entry| &entry.keys).chain(
            self.standalone
                .as_ref()
                .and_then(|s| s.reserved_keys.as_ref()),
        )
    }

    fn shared_namespace(&self, language: &str) -> Option<&'static str> {
        self.shared_languages
            .iter()
            .find_map(|&(id, namespace)| id.eq_ignore_ascii_case(language).then_some(namespace))
    }

    fn expected(&self) -> Option<String> {
        let expected: Vec<_> = self
            .reserved_keys()
            .filter_map(|keys| keys.language_expected)
            .collect();
        (!expected.is_empty()).then(|| expected.join(", "))
    }

    fn unknown(&self, path: &str, key: &str) -> Option<String> {
        self.reserved_keys()
            .find_map(|keys| (keys.unknown_language_key)(path, key))
    }

    fn rejected(&self, id: &str) -> Option<String> {
        self.reserved_keys().find_map(|keys| {
            keys.rejected_language_keys
                .iter()
                .find(|(key, _)| *key == id)
                .map(|(_, message)| (*message).to_owned())
        })
    }
}

fn context_expected(context: &mut dyn Any) -> Option<String> {
    context.downcast_mut::<Policy>()?.expected()
}

fn context_unknown(context: &mut dyn Any, path: &str, key: &str) -> Option<String> {
    context.downcast_mut::<Policy>()?.unknown(path, key)
}

fn context_rejected(context: &mut dyn Any, id: &str) -> Option<String> {
    context.downcast_mut::<Policy>()?.rejected(id)
}

const DIALECTS: [&str; 2] = ["sqlite", "postgres"];

pub const SQL: Feature = Feature {
    key: "sql",
    missing: "a SQL generator",
    normalize: Some(sql),
    check_locations: Some(check_locations),
    check_locations_with_context: Some(check_locations_with_context),
};

const UNAVAILABLE_HTTP: Feature = Feature {
    key: "http",
    missing: "an HTTP generator",
    normalize: None,
    check_locations: None,
    check_locations_with_context: None,
};

const FEATURES: &[Feature] = &[SQL, UNAVAILABLE_HTTP];

fn no_unknown(_: &str, _: &str) -> Option<String> {
    None
}

pub const RULES: LanguageRules = LanguageRules {
    key: language_key,
    finish: language_finish,
    unknown: no_unknown,
    expected: "",
    rejected: &[],
    context: Some(ContextRules {
        expected: context_expected,
        unknown: context_unknown,
        rejected: context_rejected,
    }),
};

/// Normalize settings with generic rules only. Bundled languages that need
/// provider hooks for bundled or classpath templates are rejected; use
/// [`normalize_for`] or [`normalize_with_policy`] instead.
pub fn normalize(settings: &Value) -> Result<Value, String> {
    normalize_with_policy(settings, Policy::new())
}

/// Normalize settings for `B`, including its [`Backend::standalone_reserved_keys`].
pub fn normalize_for<B: Backend>(settings: &Value) -> Result<Value, String> {
    let mut policy = Policy::new().with_backend::<B>();
    policy
        .shared_languages
        .extend_from_slice(B::standalone_shared_languages());
    policy.standalone = Some(Standalone {
        reserved_keys: B::standalone_reserved_keys(),
        foreign_builtin: false,
    });
    let normalized = settings::normalize_with_context(settings, FEATURES, &RULES, &mut policy)?;
    if policy.standalone.is_some_and(|s| s.foreign_builtin) {
        return Err(expected_only(B::LANGUAGE));
    }
    Ok(normalized)
}

pub(crate) fn expected_only(language: &str) -> String {
    format!("expected only {language}.sql settings")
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
    if entry.is_none()
        && key == "templateSourcesDirectory"
        && language
            .context::<Policy>()
            .is_some_and(|policy| policy.shared_languages.iter().any(|&(name, _)| name == id))
    {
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
        return true;
    }
    language.context::<Policy>().is_some_and(|policy| {
        policy
            .reserved_keys()
            .any(|keys| keys.owner != id && keys.exclusive_language_keys.contains(&key))
    })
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
                .reserved_keys()
                .filter(|keys| keys.owner != id)
                .flat_map(|keys| {
                    keys.exclusive_language_keys
                        .iter()
                        .map(move |key| (*key, keys.owner))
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

fn check_locations_with_context(
    context: &mut dyn Any,
    languages: &Map<String, Value>,
    errors: &mut Vec<String>,
) {
    let empty = Policy::new();
    let policy = context
        .downcast_mut::<Policy>()
        .map(|policy| &*policy)
        .unwrap_or(&empty);
    check_locations_with_policy(policy, languages, errors);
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

fn templates(
    language: &mut Language<'_>,
    path: &str,
    target: &Value,
    feature: &str,
    backend: Option<PolicyEntry>,
    shared: bool,
) -> bool {
    language.template_roots(path, target);
    let default = format!("classpath:{}/src/{feature}", language.id);
    let root = target["templateDirectory"].as_str();
    if shared {
        if root.is_none() {
            language.errors.push(format!(
                "{path}: missing codegen output deck: {default}/outputs.json; specify `templateDirectory`"
            ));
        }
        return false;
    }
    let provider_policy_required = backend.is_none()
        && smithplates_codegen_core::strategy::LANGUAGES.contains(&language.id)
        && root.is_none_or(|root| root.starts_with("classpath:"));
    if provider_policy_required {
        if let Some(standalone) = language
            .context::<Policy>()
            .and_then(|policy| policy.standalone.as_mut())
        {
            // Report a language mismatch only if the settings are otherwise valid.
            standalone.foreign_builtin = true;
        } else {
            language.errors.push(format!(
                "{path} requires provider settings policy for bundled or classpath templates; use settings::normalize_for::<B> or settings::normalize_with_policy"
            ));
        }
        return false;
    }
    let available = backend.is_some_and(|entry| (entry.bundled_template)(feature));
    if let Some(root) = root {
        // Replacement decks supply their own defaults and variants.
        return available && root.trim_end_matches('/') == default;
    }
    if !available {
        language.errors.push(format!(
            "{path} requires `templateDirectory` because bundled templates are not available for '{}'; supported bundled languages: {}",
            language.id,
            smithplates_codegen_core::strategy::LANGUAGES.join(", ")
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
            let Some(config) = languages.get(entry.keys.owner) else {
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
                        entry.keys.owner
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

fn check_sql_owners(
    language: &mut Language<'_>,
    path: &str,
    sql: &Value,
    reservations: &[ReservedKeys],
    deferred: bool,
) {
    for keys in reservations {
        if keys.owner == language.id {
            continue;
        }
        for &(name, _) in keys.sql_fields {
            if keys.deferred_sql_fields.contains(&name) == deferred && sql.get(name).is_some() {
                language.errors.push(format!(
                    "{path}.{name} is supported only for {}",
                    keys.owner
                ));
            }
        }
    }
}

fn sql(language: &mut Language<'_>, path: &str, sql: &mut Value) {
    let id = language.id;
    let mut empty = Policy::new();
    let policy = language.context::<Policy>().unwrap_or(&mut empty);
    let reservations: Vec<_> = policy.reserved_keys().copied().collect();
    let backend = policy.for_language(id);
    let shared_namespace = match backend {
        Some(_) => None,
        None => policy.shared_namespace(id),
    };
    let mut schema = vec![
        ("sqlite", Field::BLOCK),
        ("postgres", Field::BLOCK),
        ("templateDirectory", Field::TEXT),
        ("additionalTemplatesDirectory", Field::TEXT),
        ("rootNamespace", Field::TEXT),
        ("packageName", Field::TEXT),
        ("outputs", Field::ARRAY),
    ];
    for keys in &reservations {
        for &(name, field) in keys.sql_fields {
            if !schema.iter().any(|(key, _)| *key == name) {
                schema.push((name, field));
            }
        }
    }
    language.fields(path, sql, &schema);
    let bundled = templates(
        language,
        path,
        sql,
        "db",
        backend,
        shared_namespace.is_some(),
    );
    let default_root_namespace = if sql["rootNamespace"].is_null() {
        backend
            .and_then(|entry| (entry.default_root_namespace)(sql))
            .or(shared_namespace)
    } else {
        None
    };
    if let Some(default) = default_root_namespace {
        sql["rootNamespace"] = default.into();
    }
    if let Some(entry) = backend {
        (entry.validate_sql)(language, path, sql, bundled);
    }
    check_sql_owners(language, path, sql, &reservations, false);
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
    if let Some(entry) = backend {
        (entry.validate_sql_post)(language, path, sql);
    }
    check_sql_owners(language, path, sql, &reservations, true);
    language.outputs(path, sql, &[], |_, _, _| {});
    // Both validation hooks see the default. Serialize it after their fields,
    // leaving explicit or provider-modified namespaces in place.
    if let Some(default) = default_root_namespace
        && sql["rootNamespace"] == default
        && let Some(fields) = sql.as_object_mut()
        && let Some(namespace) = fields.shift_remove("rootNamespace")
    {
        fields.insert("rootNamespace".into(), namespace);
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

        fn default_root_namespace(sql: &Value) -> Option<&'static str> {
            sql["packageName"].is_null().then_some("generated")
        }

        fn validate_sql(_: &mut Language<'_>, _: &str, sql: &mut Value, _: bool) {
            assert!(sql["rootNamespace"].is_string());
            sql["packageName"] = "example".into();
        }

        fn validate_sql_post(_: &mut Language<'_>, _: &str, sql: &mut Value) {
            assert!(sql["rootNamespace"].is_string());
            sql["openTelemetry"] = json!({"enabled": false});
        }
    }

    #[test]
    fn default_namespace_follows_provider_fields_while_explicit_namespace_stays_in_place() {
        let outputs = json!([{"sourceOutputDir": "src", "testOutputDir": "tests"}]);
        for input in [
            json!({"outputs": outputs}),
            json!({"rootNamespace": "mine", "outputs": outputs}),
        ] {
            let normalized =
                normalize_for::<CustomBackend>(&json!({"custom": {"sql": input}})).unwrap();
            let mut expected = input;
            expected["packageName"] = "example".into();
            expected["openTelemetry"] = json!({"enabled": false});
            if expected["rootNamespace"].is_null() {
                expected["rootNamespace"] = "generated".into();
            }
            assert_eq!(
                normalized["custom"]["sql"].to_string(),
                expected.to_string()
            );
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
        for &language in smithplates_codegen_core::strategy::LANGUAGES {
            let config = json!({(language): {
                "sql": {"outputs": [{"sourceOutputDir":"src","testOutputDir":"tests"}]}
            }});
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
}
