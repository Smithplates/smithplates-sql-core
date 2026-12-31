//! Projected JSON CLI for a SQL or persistence provider.
use crate::Backend;
use std::process::ExitCode;

pub fn run<B: Backend>(version: &'static str) -> ExitCode {
    let name = B::program_name();
    smithplates_codegen_core::cli::run_with(
        &name,
        version,
        None,
        |model, settings, root| {
            let result = crate::generate::<B>(&model, settings, root).map_err(|e| e.to_string())?;
            let no_op = result.artifacts.is_empty()
                && result.warnings.is_empty()
                && B::migration_diff_requested(&settings[B::LANGUAGE]);
            Ok((!no_op).then_some(result))
        },
        |model, settings, root, path| {
            crate::inspect::<B>(&model, settings, root, path).map_err(|e| e.to_string())
        },
    )
}
