//! Validate and plan all tables and queries before applying service filters.
use crate::{Generation, Lookup, Strategy, ddl, deck, model, settings, sql_ir};
use serde_json::Value;
use smithplates_codegen_core::external::Protection;
pub use smithplates_codegen_core::planner::{Inspection, Plan};
use smithplates_codegen_core::planner::{aliases, skip_empty};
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
            if section.get("migrationDiff").is_some() {
                stage(ddl.incremental_with(model, section, root, normalize)?)?;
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
    pub fn render(
        &self,
        target: &Target<'_>,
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
            let allow_without_service = language == "java"
                && settings::java_entities(settings)
                && model::selector(entry, "services").is_empty();
            let path = format!("{language}.sql.outputs[{index}]");
            if !allow_without_service
                && skip_empty(&services, entry, &self.available, model::SQL, &path, result)
            {
                continue;
            }
            if language == "rust" && services.len() > 1 {
                return Err(
                    "bundled Rust client requires exactly one selected service per output".into(),
                );
            }
            let models = model::reachable(model, &services)?;
            let aliases = aliases(model, &services, &models)?;
            let artifacts = deck::compose(target, entry)?;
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
