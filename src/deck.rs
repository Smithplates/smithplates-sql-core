//! Select dialects, migration runners and telemetry decks for one SQL output.
use crate::{planner::Target, settings};
use serde_json::Value;
pub use smithplates_codegen_core::deck::*;

/// A generic template cannot replace the table context of a bundled entity job.
pub fn check_override(artifact: &Artifact, original: &Artifact) -> Result<(), String> {
    if artifact.id != original.id
        && original.id == "java.sql.entity"
        && matches!(original.source, Source::Bundled)
    {
        return Err(format!(
            "{}: overriding java.sql.entity is unsupported; entity jobs require a table context",
            artifact.id
        ));
    }
    Ok(())
}

pub fn compose(context: &Target<'_>, entry: &Value) -> Result<Vec<Artifact>, String> {
    let Target {
        language,
        settings,
        root,
        asset,
        ..
    } = *context;
    let role = "sql";
    let target = &settings[role];
    let external = settings["enableExternalTemplates"] == true;
    let default = format!("classpath:{language}/src/db");
    let dir = Directory::locate(
        target["templateDirectory"].as_str().unwrap_or(&default),
        root,
        external,
        asset,
    )?;
    let deck = dir.load()?;
    let keys = ["sqlite", "postgres"]
        .into_iter()
        .filter(|k| target[*k]["enable"] == true)
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let mut outputs = deck.expand(&dir, role, &keys, true)?;
    if target["migrationEngine"]["enabled"] == true {
        let engine = Directory::Builtin(format!("{language}/src/db/migrations"), asset);
        outputs.extend(engine.load()?.expand(&engine, role, &keys, true)?);
    }
    if let Some(path) = target["additionalTemplatesDirectory"].as_str() {
        let extra = Directory::locate(path, root, external, asset)?;
        outputs.extend(extra.load()?.expand(&extra, role, &keys, false)?);
    }
    if settings::instrumented(settings, role) {
        let telemetry = Directory::Builtin("python/src/telemetry".into(), asset);
        let signals = ["sql".into()];
        outputs.extend(telemetry.load()?.expand(&telemetry, role, &signals, true)?);
    }
    resolve(outputs, entry, |artifact, original| {
        check_override(artifact, original)?;
        Ok((context.include)(settings, original))
    })
}
