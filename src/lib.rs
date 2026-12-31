//! SQL generation from projected Smithy models. All writes belong to the caller.
use serde_json::Value;
use std::{borrow::Cow, path::Path};

pub mod cli;
pub mod ddl;
pub mod deck;
pub mod model;
pub mod planner;
pub mod settings;
pub mod sql_ir;
#[cfg(test)]
mod test_support;
pub use planner::{Backend, Capabilities, Output};
pub use smithplates_codegen_core::{
    Diagnostic, Generation, Lookup, Strategy, View, name, namespace, neutral,
};
pub use smithplates_sql_traits as traits;

/// Run a single SQL language provider with its existing language-keyed settings.
pub fn generate<B: Backend>(
    projection: &Value,
    config: &Value,
    root: &Path,
) -> Result<Generation, Diagnostic> {
    run::<B>(projection, config, root, None)
}

/// Return the template contexts at an output path without rendering it.
pub fn inspect<B: Backend>(
    projection: &Value,
    config: &Value,
    root: &Path,
    path: &str,
) -> Result<Value, Diagnostic> {
    let mut contexts = vec![];
    run::<B>(projection, config, root, Some((path, &mut contexts)))?;
    if contexts.is_empty() {
        return Err(Diagnostic {
            stage: "inspection",
            message: format!("no template planned for {path:?}"),
        });
    }
    Ok(Value::Array(contexts))
}

fn run<B: Backend>(
    projection: &Value,
    config: &Value,
    root: &Path,
    mut inspect: planner::Inspection<'_>,
) -> Result<Generation, Diagnostic> {
    let config = settings::normalize_for::<B>(config).map_err(|message| Diagnostic {
        stage: "settings",
        message,
    })?;
    let language = B::LANGUAGE;
    let settings = &config[language];
    if config.as_object().is_none_or(|m| m.len() != 1) || !settings["sql"].is_object() {
        return Err(Diagnostic {
            stage: "settings",
            message: format!("expected only {language}.sql settings"),
        });
    }
    let model = model::prepare(Cow::Borrowed(projection)).map_err(|message| Diagnostic {
        stage: "model",
        message,
    })?;
    let mut result = Generation::default();
    let generate = || {
        let strategy = Strategy::configured(
            language,
            matches!(language, "typescript" | "rust") || B::uses_bundled_strategy(settings),
            settings["enableExternalTemplates"] == true,
            &[&settings["sql"]],
            root,
        )?;
        let capabilities = planner::Capabilities::for_backend::<B>();
        let schema = planner::Schema::extract_with_capabilities(
            &model,
            &settings["sql"],
            root,
            &mut result,
            capabilities,
        )?;
        let target = planner::Target {
            language,
            settings,
            root,
            strategy: &strategy,
            asset: B::asset,
            include: |_, _| true,
            protection: None,
        };
        let mut backend = B::default();
        schema.render(
            &target,
            capabilities,
            &mut result,
            &mut inspect,
            |output, result, inspect| backend.render(output, result, inspect),
        )?;
        backend.finish(&result)?;
        Ok(result)
    };
    generate().map_err(|message| Diagnostic {
        stage: "generation",
        message,
    })
}
