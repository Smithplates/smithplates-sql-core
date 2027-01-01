//! Validate and plan all tables and queries before applying service filters.
use crate::{Generation, Lookup, Strategy, ddl, deck, model, sql_ir};
use serde_json::Value;
use smithplates_codegen_core::external::Protection;
pub use smithplates_codegen_core::planner::{Inspection, Plan};
use smithplates_codegen_core::planner::{aliases, skip_empty};
use smithplates_codegen_core::settings::{Field, Language};
use std::path::Path;

/// Language-specific output. One instance spans all entries in a generation.
pub trait Backend: Default {
    const LANGUAGE: &'static str;
    fn asset(key: &str) -> Option<&'static [u8]>;
    fn render(
        &mut self,
        output: Output<'_>,
        result: &mut Generation,
        inspect: &mut Inspection<'_>,
    ) -> Result<(), String>;
    /// Run checks that depend on the complete tree, including other providers.
    fn finish(&self, _result: &Generation) -> Result<(), String> {
        Ok(())
    }

    /// Executable name reported by the projected JSON CLI.
    fn program_name() -> String {
        format!("smithplates-sql-{}", Self::LANGUAGE)
    }

    /// Whether this provider ships the bundled template deck for a SQL feature.
    fn bundled_template(_feature: &str) -> bool {
        false
    }

    /// Default `rootNamespace` for a SQL target, if any.
    fn default_root_namespace(_sql: &Value) -> Option<&'static str> {
        None
    }

    /// Shared model languages and namespace defaults recognized by the
    /// standalone settings reader. Hosts register their own shared languages.
    fn standalone_shared_languages() -> &'static [(&'static str, &'static str)] {
        &[]
    }

    /// Whether an output entry without matching services may still render.
    fn allows_service_less_output(_settings: &Value) -> bool {
        false
    }

    /// Whether to load strategy settings from bundled configuration instead of
    /// a replacement template deck's `base_config.json`.
    fn uses_bundled_strategy(_settings: &Value) -> bool {
        false
    }

    /// Reject unsupported overrides of bundled output artifacts.
    fn check_override(
        _artifact: &deck::Artifact,
        _original: &deck::Artifact,
    ) -> Result<(), String> {
        Ok(())
    }

    /// Provider-owned fields accepted in a SQL settings block.
    fn sql_fields() -> &'static [(&'static str, Field)] {
        &[]
    }

    /// Validate provider-specific SQL settings after generic field checks.
    fn validate_sql(_language: &mut Language<'_>, _path: &str, _sql: &mut Value, _bundled: bool) {}

    /// Validate provider-specific SQL settings after dialect checks.
    fn validate_sql_post(_language: &mut Language<'_>, _path: &str, _sql: &mut Value) {}

    /// Provider SQL fields validated after dialect checks.
    fn deferred_sql_fields() -> &'static [&'static str] {
        &[]
    }

    /// Handle a provider-owned language-level settings key.
    fn language_key(
        _language: &mut Language<'_>,
        _path: &str,
        _key: &str,
        _value: &mut Value,
    ) -> bool {
        false
    }

    /// Validate provider-owned language-level settings after key traversal.
    fn validate_language(_language: &mut Language<'_>, _path: &str, _config: &mut Value) {}

    /// Language-level keys supported only by this provider.
    fn exclusive_language_keys() -> &'static [&'static str] {
        &[]
    }

    /// Provider-specific expected keys appended to unknown-key diagnostics.
    fn language_expected() -> Option<&'static str> {
        None
    }

    /// Provider-specific diagnostic for a reserved unknown key.
    fn unknown_language_key(_path: &str, _key: &str) -> Option<String> {
        None
    }

    /// Reserved top-level language IDs and their diagnostics.
    fn rejected_language_keys() -> &'static [(&'static str, &'static str)] {
        &[]
    }

    /// Validate another language before rejecting a standalone request.
    /// This never selects a renderer. Combined hosts register their own policies.
    fn standalone_diagnostics() -> Option<crate::settings::Validation> {
        None
    }

    /// Provider migration output directory that must not overlap snapshots.
    fn migration_output_directory(_sql: &Value) -> Option<String> {
        None
    }

    /// Diagnostic prefix for forward migration baseline failures.
    fn migration_diff_label() -> &'static str {
        "sql.migrationDiff"
    }

    /// Whether a SQL block requests forward migration diff generation.
    fn migration_diff_present(sql: &Value) -> bool {
        default_migration_diff_present(sql)
    }

    /// Whether raw language settings request migration diff for CLI no-op detection.
    fn migration_diff_requested(_settings: &Value) -> bool {
        false
    }

    /// Builtin deck directory for ordered migration runners, when enabled.
    fn migration_engine_deck(_sql: &Value) -> Option<&'static str> {
        None
    }

    /// Builtin deck directory for telemetry helpers, when active.
    fn telemetry_deck(_settings: &Value, _role: &str) -> Option<&'static str> {
        None
    }
}

fn no_allows_service_less_output(_: &Value) -> bool {
    false
}

fn no_check_override(_: &deck::Artifact, _: &deck::Artifact) -> Result<(), String> {
    Ok(())
}

fn no_deck(_: &Value) -> Option<&'static str> {
    None
}

fn no_telemetry(_: &Value, _: &str) -> Option<&'static str> {
    None
}

fn default_migration_diff_present(sql: &Value) -> bool {
    sql.get("migrationDiff").is_some()
}

fn default_migration_diff_label() -> &'static str {
    "sql.migrationDiff"
}

/// Provider policy required when planning outputs and composing decks.
#[derive(Clone, Copy)]
pub struct Capabilities {
    allows_service_less_output: fn(&Value) -> bool,
    check_override: fn(&deck::Artifact, &deck::Artifact) -> Result<(), String>,
    shared_override: fn(&deck::Artifact, &deck::Artifact) -> Result<(), String>,
    check_service_count: fn(usize) -> Result<(), String>,
    migration_engine_deck: fn(&Value) -> Option<&'static str>,
    telemetry_deck: fn(&Value, &str) -> Option<&'static str>,
    migration_diff_present: fn(&Value) -> bool,
    migration_diff_label: fn() -> &'static str,
}

impl Default for Capabilities {
    fn default() -> Self {
        Self {
            allows_service_less_output: no_allows_service_less_output,
            check_override: no_check_override,
            shared_override: no_check_override,
            check_service_count: |_| Ok(()),
            migration_engine_deck: no_deck,
            telemetry_deck: no_telemetry,
            migration_diff_present: default_migration_diff_present,
            migration_diff_label: default_migration_diff_label,
        }
    }
}

impl Capabilities {
    /// Collect the required policy hooks from `B`.
    pub fn for_backend<B: Backend>() -> Self {
        Self {
            allows_service_less_output: B::allows_service_less_output,
            check_override: B::check_override,
            shared_override: no_check_override,
            check_service_count: |_| Ok(()),
            migration_engine_deck: B::migration_engine_deck,
            telemetry_deck: B::telemetry_deck,
            migration_diff_present: B::migration_diff_present,
            migration_diff_label: B::migration_diff_label,
        }
    }

    /// Install a host guard for classpath decks shared across backends.
    /// The selected backend's own override check always runs first.
    pub fn with_shared_override(
        mut self,
        check: fn(&deck::Artifact, &deck::Artifact) -> Result<(), String>,
    ) -> Self {
        self.shared_override = check;
        self
    }

    /// Check each output's service count after filtering and before loading decks.
    /// By default a target accepts any number of matching services.
    pub fn with_service_check(mut self, check: fn(usize) -> Result<(), String>) -> Self {
        self.check_service_count = check;
        self
    }

    /// Whether an output entry without matching services may still render.
    pub fn allows_service_less_output(&self, settings: &Value) -> bool {
        (self.allows_service_less_output)(settings)
    }

    /// Reject unsupported overrides of bundled output artifacts.
    pub fn check_override(
        &self,
        artifact: &deck::Artifact,
        original: &deck::Artifact,
    ) -> Result<(), String> {
        (self.check_override)(artifact, original)?;
        (self.shared_override)(artifact, original)
    }

    /// Builtin deck directory for ordered migration runners, when enabled.
    pub fn migration_engine_deck(&self, sql: &Value) -> Option<&'static str> {
        (self.migration_engine_deck)(sql)
    }

    /// Builtin deck directory for telemetry helpers, when active.
    pub fn telemetry_deck(&self, settings: &Value, role: &str) -> Option<&'static str> {
        (self.telemetry_deck)(settings, role)
    }

    /// Whether a SQL block requests forward migration diff generation.
    pub fn migration_diff_present(&self, sql: &Value) -> bool {
        (self.migration_diff_present)(sql)
    }

    /// Diagnostic prefix for forward migration baseline failures.
    pub fn migration_diff_label(&self) -> &'static str {
        (self.migration_diff_label)()
    }
}

/// One active SQL output with its complete physical schema and service queries.
pub struct Output<'a> {
    pub plan: Plan<'a>,
    pub artifacts: &'a [deck::Artifact],
    pub ddl: &'a ddl::Schema<'a>,
    pub schema: &'a sql_ir::Schema,
    pub protection: Option<Protection>,
}

/// Language configuration and shared resources for one projection.
pub struct Target<'a> {
    pub language: &'a str,
    pub settings: &'a Value,
    pub root: &'a Path,
    pub strategy: &'a Strategy,
    pub asset: Lookup,
    /// Additional selection rules for classpath decks supplied by the host.
    pub include: fn(&Value, &deck::Artifact) -> bool,
    pub protection: Option<Protection>,
}

pub struct Schema<'a> {
    model: &'a Value,
    available: Vec<model::Service>,
    ddl: ddl::Schema<'a>,
    queries: sql_ir::Schema,
}

impl<'a> Schema<'a> {
    /// Add snapshot and forward migrations after checking all dialects.
    pub fn extract(
        model: &'a Value,
        section: &Value,
        root: &Path,
        result: &mut Generation,
    ) -> Result<Self, String> {
        Self::extract_with(model, section, root, result, model::normalize)
    }

    /// Use the host's projection checks for both sides of a forward migration.
    pub fn extract_with(
        model: &'a Value,
        section: &Value,
        root: &Path,
        result: &mut Generation,
        normalize: fn(&Value) -> Result<Value, String>,
    ) -> Result<Self, String> {
        Self::extract_with_normalize_and_capabilities(
            model,
            section,
            root,
            result,
            normalize,
            Capabilities::default(),
        )
    }

    /// Use provider capabilities for migration policy and default projection checks.
    pub fn extract_with_capabilities(
        model: &'a Value,
        section: &Value,
        root: &Path,
        result: &mut Generation,
        capabilities: Capabilities,
    ) -> Result<Self, String> {
        Self::extract_with_normalize_and_capabilities(
            model,
            section,
            root,
            result,
            model::normalize,
            capabilities,
        )
    }

    /// Use provider capabilities and custom projection checks for forward migrations.
    pub fn extract_with_normalize_and_capabilities(
        model: &'a Value,
        section: &Value,
        root: &Path,
        result: &mut Generation,
        normalize: fn(&Value) -> Result<Value, String>,
        capabilities: Capabilities,
    ) -> Result<Self, String> {
        let available = model::services(model, model::SQL)?;
        let (queries, ddl) = sql_ir::extract_with_ddl(model, &available)?;
        // Check snapshot paths first. Roll back only files added by this plan;
        // another language may already have supplied an identical snapshot.
        let mut added = Vec::new();
        let mut stage = |files: Vec<(String, String)>| -> Result<(), String> {
            for (path, contents) in files {
                let new = !result.artifacts.contains_key(Path::new(&path));
                result.insert(&path, contents.into_bytes())?;
                if new {
                    added.push(path);
                }
            }
            Ok(())
        };
        let planned = stage(ddl.migrations(section)?).and_then(|()| {
            if capabilities.migration_diff_present(section) {
                stage(ddl.incremental_with_capabilities_normalize(
                    model,
                    section,
                    root,
                    normalize,
                    capabilities,
                )?)?;
            }
            Ok(())
        });
        if let Err(error) = planned {
            for path in added {
                result.artifacts.remove(Path::new(&path));
            }
            return Err(error);
        }
        Ok(Self {
            model,
            available,
            ddl,
            queries,
        })
    }

    /// Services filter repository jobs. Entity output always sees every table.
    /// Callers must supply provider policy through [`Capabilities::for_backend`].
    pub fn render(
        &self,
        target: &Target<'_>,
        capabilities: Capabilities,
        result: &mut Generation,
        inspect: &mut Inspection<'_>,
        mut render: impl FnMut(Output<'_>, &mut Generation, &mut Inspection<'_>) -> Result<(), String>,
    ) -> Result<(), String> {
        let Target {
            language,
            settings,
            strategy,
            root,
            protection,
            ..
        } = *target;
        let section = &settings["sql"];
        let model = self.model;
        for (index, entry) in section["outputs"]
            .as_array()
            .ok_or("missing outputs")?
            .iter()
            .enumerate()
        {
            let services = model::select(model, &self.available, entry);
            let allow_without_service = capabilities.allows_service_less_output(settings)
                && model::selector(entry, "services").is_empty();
            let path = format!("{language}.sql.outputs[{index}]");
            if !allow_without_service
                && skip_empty(&services, entry, &self.available, model::SQL, &path, result)
            {
                continue;
            }
            (capabilities.check_service_count)(services.len())?;
            let models = model::reachable(model, &services)?;
            let aliases = aliases(model, &services, &models)?;
            let artifacts = deck::compose(target, entry, capabilities)?;
            if services.is_empty() && !allow_without_service {
                continue;
            }
            let plan = Plan {
                model,
                settings,
                language,
                entry,
                services: &services,
                models: &models,
                aliases: &aliases,
                root,
                strategy,
                section,
                target: section,
            };
            let output = Output {
                plan,
                artifacts: &artifacts,
                ddl: &self.ddl,
                schema: &self.queries,
                protection,
            };
            render(output, result, inspect).map_err(|e| format!("{path} sql: {e}"))?;
        }
        Ok(())
    }
}
