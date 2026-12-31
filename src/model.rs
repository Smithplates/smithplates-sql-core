//! SQL projections use the same model checks for the current and baseline schemas.
use serde_json::Value;
pub use smithplates_codegen_core::model::*;
use std::borrow::Cow;

pub const SQL: &str = "smithplates.codegen.sql#sqlService";

/// Include all projected tables, including those without a service operation.
pub fn reachable(model: &Value, services: &[Service]) -> Result<Vec<String>, String> {
    let tables = model["shapes"]
        .as_object()
        .ok_or("missing shapes")?
        .iter()
        .filter(|(_, shape)| {
            shape["traits"]
                .get("smithplates.codegen.sql#sqlTable")
                .is_some()
        })
        .map(|(id, _)| id.as_str());
    reachable_from(
        model,
        services,
        tables,
        Some("smithplates.codegen.sql#DerivedStruct"),
    )
}

pub fn normalize(input: &Value) -> Result<Value, String> {
    prepare(Cow::Borrowed(input)).map(Cow::into_owned)
}

pub fn prepare(model: Cow<'_, Value>) -> Result<Cow<'_, Value>, String> {
    prepare_with(model, validate)
}

/// Apply SQL constraints to both top-level shapes and effective members.
pub fn validate(id: &str, shape: &Value, key: &str, value: &Value) -> Result<(), String> {
    if key == crate::ddl::diff::MANUAL && (id.contains('$') || shape["type"] != "structure") {
        return Err("@sqlManualMigration requires a structure".into());
    }
    smithplates_sql_traits::validate_trait(key, value)
}
