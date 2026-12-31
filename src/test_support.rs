use crate::{Generation, Output};
use serde_json::Value;
use smithplates_codegen_core::planner::Inspection;
use smithplates_codegen_core::settings::{Field, Language};

fn exact_error(path: &str, key: &str, name: &str) -> String {
    format!("{path}.{key}: use `{name}` with a non-null object")
}

const FIELDS: &[(&str, Field)] = &[
    ("migrationDiff", Field::BLOCK.exact(exact_error)),
    ("migrationEngine", Field::BLOCK.exact(exact_error)),
];

#[derive(Default)]
pub(crate) struct TestBackend;

impl crate::Backend for TestBackend {
    const LANGUAGE: &'static str = "test";

    fn asset(_key: &str) -> Option<&'static [u8]> {
        None
    }

    fn render(
        &mut self,
        _output: Output<'_>,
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

    fn sql_fields() -> &'static [(&'static str, Field)] {
        FIELDS
    }

    fn validate_sql(_language: &mut Language<'_>, _path: &str, _sql: &mut Value, _bundled: bool) {}

    fn validate_sql_post(language: &mut Language<'_>, path: &str, sql: &mut Value) {
        if sql.get("migrationDiff").is_some()
            && let Err(error) = crate::ddl::diff::Config::parse(sql)
        {
            language
                .errors
                .push(format!("{path}.migrationDiff: {error}"));
        }
    }

    fn deferred_sql_fields() -> &'static [&'static str] {
        &["migrationDiff"]
    }

    fn migration_output_directory(sql: &Value) -> Option<String> {
        sql["migrationDiff"]["outputDirectory"]
            .as_str()
            .map(str::to_owned)
    }

    fn migration_diff_label() -> &'static str {
        "test.sql.migrationDiff"
    }

    fn migration_diff_present(sql: &Value) -> bool {
        sql.get("migrationDiff").is_some()
    }

    fn migration_diff_requested(settings: &Value) -> bool {
        settings.as_object().is_some_and(|fields| {
            fields.iter().any(|(key, value)| {
                key.eq_ignore_ascii_case("sql") && value["migrationDiff"].is_object()
            })
        })
    }
}
