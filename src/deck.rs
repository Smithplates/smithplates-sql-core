//! Select dialects, migration runners and telemetry decks for one SQL output.
use crate::planner::{Capabilities, Target};
use serde_json::Value;
pub use smithplates_codegen_core::deck::*;

/// Compose one output deck using explicit provider capabilities.
pub fn compose(
    context: &Target<'_>,
    entry: &Value,
    capabilities: Capabilities,
) -> Result<Vec<Artifact>, String> {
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
    if let Some(prefix) = capabilities.migration_engine_deck(target) {
        let engine = Directory::Builtin(prefix.to_owned(), asset);
        outputs.extend(engine.load()?.expand(&engine, role, &keys, true)?);
    }
    if let Some(path) = target["additionalTemplatesDirectory"].as_str() {
        let extra = Directory::locate(path, root, external, asset)?;
        outputs.extend(extra.load()?.expand(&extra, role, &keys, false)?);
    }
    if let Some(prefix) = capabilities.telemetry_deck(settings, role) {
        let telemetry = Directory::Builtin(prefix.to_owned(), asset);
        let signals = ["sql".into()];
        outputs.extend(telemetry.load()?.expand(&telemetry, role, &signals, true)?);
    }
    resolve(outputs, entry, |artifact, original| {
        capabilities.check_override(artifact, original)?;
        Ok((context.include)(settings, original))
    })
}
