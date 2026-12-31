//! Compare the physical SQL projections, including effective traits on target shapes.
mod changes;

use super::{Dialect, Schema};
use crate::{Capabilities, deck, model};
use changes::Changes;
use serde::Deserialize;
use serde_json::Value;
pub use smithplates_sql_traits::MANUAL;
use std::{collections::BTreeSet, fs, path::Path};

const DIALECTS: [(&str, Dialect); 2] =
    [("sqlite", Dialect::Sqlite), ("postgres", Dialect::Postgres)];

/// Validated `migrationDiff` settings for a single forward revision.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Config {
    baseline: String,
    #[serde(default)]
    baseline_storage: super::schema::Revision,
    version: i32,
    output_directory: String,
}

impl Config {
    /// Validate the `migrationDiff` block and enabled dialects without reading the baseline.
    pub fn parse(sql: &Value) -> Result<Self, String> {
        let config = Self::deserialize(&sql["migrationDiff"]).map_err(|e| e.to_string())?;
        if config.version < 2 {
            return Err("version must be an Integer >= 2".into());
        }
        for (field, path) in [
            ("baseline", &config.baseline),
            ("outputDirectory", &config.output_directory),
        ] {
            if path.trim().is_empty() {
                return Err(format!("{field} must be a nonblank relative path"));
            }
            deck::relative(path).map_err(|e| format!("{field}: {e}"))?;
        }
        if config.output_directory.ends_with(".sql") {
            return Err("outputDirectory must be a directory".into());
        }
        if !DIALECTS.iter().any(|(key, _)| sql[*key]["enable"] == true) {
            return Err("enable sqlite or postgres to generate migrations".into());
        }
        Ok(config)
    }

    fn load(
        &self,
        root: &Path,
        normalize: fn(&Value) -> Result<Value, String>,
    ) -> Result<Value, String> {
        let root = root.canonicalize().map_err(|e| e.to_string())?;
        let path = root
            .join(&self.baseline)
            .canonicalize()
            .map_err(|e| e.to_string())?;
        if !path.starts_with(root) || !path.is_file() {
            return Err("expected a regular file under the project root".into());
        }
        let bytes = fs::read(path).map_err(|e| e.to_string())?;
        normalize(&serde_json::from_slice(&bytes).map_err(|e| e.to_string())?)
    }
}

// A single script owns the entire revision so SQL for renames, backfills and
// dependent tables cannot interleave with inferred statements.
fn recipe(model: &Value, version: i32) -> Result<Option<&Value>, String> {
    let mut found = None;
    let shapes = model["shapes"].as_object().ok_or("missing shapes")?;
    for (id, shape) in shapes {
        let Some(node) = shape["traits"].get(MANUAL) else {
            continue;
        };
        // A direct caller of Schema::incremental can supply an unchecked node.
        model::validate(id, shape, MANUAL, node).map_err(|e| format!("{id}: {e}"))?;
        if node["version"] == version && found.replace(node).is_some() {
            return Err(format!(
                "{id}: duplicate @sqlManualMigration for version {version}"
            ));
        }
    }
    Ok(found)
}

impl Schema<'_> {
    /// Compare the normalized `model` used for this schema with the configured
    /// baseline under `root`. Pass the full `sql` block, including `migrationDiff`.
    /// No scripts are returned if any enabled dialect fails validation.
    pub fn incremental(
        &self,
        model: &Value,
        sql: &Value,
        root: &Path,
    ) -> Result<Vec<(String, String)>, String> {
        self.incremental_with(model, sql, root, model::normalize)
    }

    /// Compare using provider capabilities for baseline error identity.
    pub fn incremental_with_capabilities(
        &self,
        model: &Value,
        sql: &Value,
        root: &Path,
        capabilities: Capabilities,
    ) -> Result<Vec<(String, String)>, String> {
        self.incremental_with_capabilities_normalize(
            model,
            sql,
            root,
            model::normalize,
            capabilities,
        )
    }

    pub(crate) fn incremental_with(
        &self,
        model: &Value,
        sql: &Value,
        root: &Path,
        normalize: fn(&Value) -> Result<Value, String>,
    ) -> Result<Vec<(String, String)>, String> {
        self.incremental_with_capabilities_normalize(
            model,
            sql,
            root,
            normalize,
            Capabilities::default(),
        )
    }

    pub(crate) fn incremental_with_capabilities_normalize(
        &self,
        model: &Value,
        sql: &Value,
        root: &Path,
        normalize: fn(&Value) -> Result<Value, String>,
        capabilities: Capabilities,
    ) -> Result<Vec<(String, String)>, String> {
        let config = Config::parse(sql)?;
        let label = capabilities.migration_diff_label();
        let baseline_error = |e| format!("{label} baseline {:?}: {e}", config.baseline);
        let baseline = config.load(root, normalize).map_err(baseline_error)?;
        let old =
            Schema::extract_for(&baseline, config.baseline_storage).map_err(baseline_error)?;
        let changes = Changes::compare(
            &old.tables,
            &self.tables,
            (&baseline, &old.sources),
            (model, &self.sources),
            sql["postgres"]["enable"] == true,
        )?;
        let version = config.version;
        let manual = recipe(model, version)?;
        if let Some(node) = manual {
            if recipe(&baseline, version)?.is_some() {
                return Err(format!(
                    "@sqlManualMigration version {version} already exists in the baseline; choose a new version"
                ));
            }
            // recipe validated the action and all table IDs.
            let declared: BTreeSet<_> = node["tables"]
                .as_array()
                .unwrap()
                .iter()
                .map(|id| id.as_str().unwrap())
                .collect();
            if declared != changes.tables {
                return Err(format!(
                    "@sqlManualMigration version {version}: tables must match all changed table IDs {:?}; got {declared:?}",
                    changes.tables
                ));
            }
        }
        let mut files = Vec::new();
        let mut errors = Vec::new();
        for (key, dialect) in DIALECTS {
            if sql[key]["enable"] != true || changes.tables.is_empty() {
                continue;
            }
            let script = if let Some(action) = manual.and_then(|m| m.get(key)) {
                let Some(up) = action["up"].as_str() else {
                    // A performed migration is documentation only.
                    continue;
                };
                up.to_owned()
            } else if changes.unsafe_changes.is_empty() {
                changes.render(dialect, &old.tables, &self.tables)
            } else {
                errors.push(format!(
                    "{key}: {}. Add @sqlManualMigration on a structure with version {version}, tables {:?} and {key}: {{up: \"...\"}} or {key}: {{performed: \"...\"}}",
                    changes.unsafe_changes.join("; "), changes.tables
                ));
                continue;
            };
            files.push((
                format!(
                    "{}/{key}/v{version:010}_model_diff.sql",
                    config.output_directory
                ),
                script,
            ));
        }
        if errors.is_empty() {
            Ok(files)
        } else {
            Err(errors.join("\n"))
        }
    }
}
