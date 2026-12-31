//! Projected JSON CLI for a SQL or persistence provider.
use crate::Backend;
use std::process::ExitCode;

pub fn run<B: Backend>(version: &'static str) -> ExitCode {
    let name = match B::LANGUAGE {
        "java" => "smithplates-jpa-java".to_string(),
        language => format!("smithplates-sql-{language}"),
    };
    smithplates_codegen_core::cli::run_with(
        &name,
        version,
        None,
        |model, settings, root| {
            let result = crate::generate::<B>(&model, settings, root).map_err(|e| e.to_string())?;
            let no_op = result.artifacts.is_empty()
                && result.warnings.is_empty()
                && settings[B::LANGUAGE].as_object().is_some_and(|fields| {
                    fields.iter().any(|(k, v)| {
                        k.eq_ignore_ascii_case("sql") && v["migrationDiff"].is_object()
                    })
                });
            Ok((!no_op).then_some(result))
        },
        |model, settings, root, path| {
            crate::inspect::<B>(&model, settings, root, path).map_err(|e| e.to_string())
        },
    )
}
