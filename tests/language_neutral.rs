use serde_json::{Value, json};
use smithplates_codegen_core::{external::Interpreter, settings::Language};
use smithplates_sql_core::{
    Backend, Generation, Output, deck::Source, namespace, planner::Inspection, settings,
};
use std::{collections::BTreeMap, fs, path::Path};

fn model() -> Value {
    json!({"smithy":"2.0","shapes":{
        "example#Item": {
            "type": "structure",
            "traits": {"smithplates.codegen.sql#sqlTable": {"name": "items"}},
            "members": {
                "id": {
                    "target": "smithy.api#String",
                    "traits": {"smithplates.codegen.sql#sqlPrimaryKey": {}}
                }
            }
        },
        "example#Read": {"type": "operation"},
        "example#First": {
            "type": "service",
            "version": "1",
            "operations": [{"target": "example#Read"}],
            "traits": {"smithplates.codegen.sql#sqlService": {}}
        },
        "example#Second": {
            "type": "service",
            "version": "1",
            "operations": [{"target": "example#Read"}],
            "traits": {"smithplates.codegen.sql#sqlService": {}}
        }
    }})
}

fn outputs() -> Value {
    json!([{"sourceOutputDir": "src", "testOutputDir": "tests"}])
}

fn bundled_config(language: &str) -> Value {
    json!({(language): {"sql": {"outputs": outputs()}}})
}

fn external_config(language: &str) -> Value {
    json!({(language): {
        "enableExternalTemplates": true,
        "sql": {
            "templateDirectory": "deck",
            "outputs": outputs()
        }
    }})
}

fn external_config_with_sources(language: &str) -> Value {
    let mut config = external_config(language);
    config[language]["templateSourcesDirectory"] = "pages".into();
    config
}

fn write_deck(root: &Path) {
    let deck = root.join("deck");
    fs::create_dir(&deck).unwrap();
    fs::write(
        deck.join("base_config.json"),
        json!({
            "commentPrefix": "#",
            "namingStrategy": {
                "fileNames": {"style": "pascal_case", "suffix": ".txt"},
                "packageSeparator": ".",
                "classNames": {"style": "pascal_case"},
                "packageNames": {"style": "unchanged"},
                "valueNames": {"style": "snake_case"},
                "constantNames": {"style": "screaming_snake_case"},
                "functionNames": {"style": "snake_case"}
            },
            "typeSyntax": {
                "primitives": {
                    "boolean": "Boolean",
                    "integer": "Integer",
                    "long": "Long",
                    "bigInteger": "BigInteger",
                    "float": "Float",
                    "double": "Double",
                    "bigDecimal": "BigDecimal",
                    "string": "String",
                    "bytes": "Bytes",
                    "document": "Document"
                },
                "timestamp": {
                    "dateTime": "Instant",
                    "epochSeconds": "EpochSeconds"
                },
                "optional": "{inner}",
                "list": "List<{element}>",
                "map": "Map<{key}, {value}>",
                "modelRef": "{name}"
            }
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        deck.join("outputs.json"),
        json!({"shared": [{
            "id": "report",
            "artifactKind": "src",
            "template": "report.txt",
            "binding": {"type": "service"},
            "outputPath": "{{serviceFileName}}"
        }]})
        .to_string(),
    )
    .unwrap();
    fs::write(
        deck.join("report.txt"),
        "{{ language }}:{{ role }} {{ service.id }}",
    )
    .unwrap();
}

fn render_deck(output: Output<'_>, result: &mut Generation) -> Result<(), String> {
    let plan = output.plan;
    let mut paths = BTreeMap::new();
    let mut jobs = Vec::new();
    for artifact in output.artifacts {
        plan.jobs(artifact, &mut paths, &mut jobs)?;
    }
    let mut programs = Interpreter::default();
    for (path, artifact, group) in jobs {
        let package = plan.package(namespace(&group.service.id));
        let view = plan.job_view(artifact, &group, &package);
        let data = match &artifact.source {
            Source::Copy(bytes) => bytes.clone(),
            Source::Template(dir) => programs.render(&view, dir)?.into_bytes(),
            Source::Bundled => format!("{}:{}", plan.language, group.service.id).into_bytes(),
        };
        result.insert(&path, data)?;
    }
    Ok(())
}

#[derive(Default)]
struct CustomBackend;

impl Backend for CustomBackend {
    const LANGUAGE: &'static str = "custom";

    fn asset(_key: &str) -> Option<&'static [u8]> {
        None
    }

    fn bundled_template(feature: &str) -> bool {
        feature == "db"
    }

    fn default_root_namespace(_sql: &Value) -> Option<&'static str> {
        Some("generated")
    }

    fn render(
        &mut self,
        output: Output<'_>,
        result: &mut Generation,
        _inspect: &mut Inspection<'_>,
    ) -> Result<(), String> {
        render_deck(output, result)
    }
}

#[derive(Default)]
struct UnbundledBackend;

impl Backend for UnbundledBackend {
    const LANGUAGE: &'static str = "custom";

    fn asset(_key: &str) -> Option<&'static [u8]> {
        None
    }

    fn render(
        &mut self,
        output: Output<'_>,
        result: &mut Generation,
        _inspect: &mut Inspection<'_>,
    ) -> Result<(), String> {
        render_deck(output, result)
    }
}

macro_rules! external_backend {
    ($name:ident, $language:literal) => {
        #[derive(Default)]
        struct $name;

        impl Backend for $name {
            const LANGUAGE: &'static str = $language;

            fn asset(_key: &str) -> Option<&'static [u8]> {
                None
            }

            fn render(
                &mut self,
                output: Output<'_>,
                result: &mut Generation,
                _inspect: &mut Inspection<'_>,
            ) -> Result<(), String> {
                render_deck(output, result)
            }
        }
    };
}

external_backend!(RustBackend, "rust");
external_backend!(TypeScriptBackend, "typescript");

#[derive(Default)]
struct HookedBackend;

impl Backend for HookedBackend {
    const LANGUAGE: &'static str = "typescript";

    fn asset(_key: &str) -> Option<&'static [u8]> {
        None
    }

    fn language_key(language: &mut Language<'_>, path: &str, key: &str, value: &mut Value) -> bool {
        if key != "templateSourcesDirectory" {
            return false;
        }
        if !language.external() {
            language.errors.push(format!(
                "{path}.{key} requires `enableExternalTemplates` to be true"
            ));
        }
        if value.as_str().is_none_or(|s| s.trim().is_empty()) {
            language
                .errors
                .push(format!("{path}.{key} requires a nonempty path"));
        }
        true
    }

    fn render(
        &mut self,
        output: Output<'_>,
        result: &mut Generation,
        _inspect: &mut Inspection<'_>,
    ) -> Result<(), String> {
        render_deck(output, result)
    }
}

const BUNDLED_DECK: &[u8] = br#"{"shared":[{
    "id":"report",
    "artifactKind":"src",
    "template":"report.ssp",
    "binding":{"type":"service"},
    "outputPath":"{{serviceFileName}}"
}]}"#;

#[derive(Default)]
struct BundledBackend;

impl Backend for BundledBackend {
    const LANGUAGE: &'static str = "rust";

    fn asset(key: &str) -> Option<&'static [u8]> {
        (key == "rust/src/db/outputs.json").then_some(BUNDLED_DECK)
    }

    fn bundled_template(feature: &str) -> bool {
        feature == "db"
    }

    fn uses_bundled_strategy(_settings: &Value) -> bool {
        true
    }

    fn render(
        &mut self,
        output: Output<'_>,
        result: &mut Generation,
        _inspect: &mut Inspection<'_>,
    ) -> Result<(), String> {
        render_deck(output, result)
    }
}

#[test]
fn custom_bundled_template_controls_template_availability_without_template_directory() {
    let config = bundled_config("custom");
    let normalized = settings::normalize_for::<CustomBackend>(&config).unwrap();
    assert_eq!(normalized["custom"]["sql"]["rootNamespace"], "generated");

    let error = settings::normalize_for::<UnbundledBackend>(&config).unwrap_err();
    assert!(
        error.contains(
            "requires `templateDirectory` because bundled templates are not available for 'custom'"
        ),
        "{error}"
    );
}

#[test]
fn custom_backend_normalizes_names_plans_multiple_services_and_renders() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_deck(root);

    assert_eq!(CustomBackend::program_name(), "smithplates-sql-custom");
    let normalized = settings::normalize_for::<CustomBackend>(&external_config("custom")).unwrap();
    assert_eq!(normalized["custom"]["sql"]["rootNamespace"], "generated");

    let out = smithplates_sql_core::generate::<CustomBackend>(&model(), &normalized, root).unwrap();
    assert!(out.warnings.is_empty());
    assert_eq!(out.artifacts.len(), 2);
    assert_eq!(
        out.artifacts[Path::new("src/First.txt")],
        b"custom:sql example#First"
    );
    assert_eq!(
        out.artifacts[Path::new("src/Second.txt")],
        b"custom:sql example#Second"
    );
}

#[test]
fn rust_backend_can_plan_and_render_multiple_services() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_deck(root);

    let normalized = settings::normalize_for::<RustBackend>(&external_config("rust")).unwrap();
    assert!(normalized["rust"]["sql"].get("rootNamespace").is_none());

    let out = smithplates_sql_core::generate::<RustBackend>(&model(), &normalized, root).unwrap();
    assert_eq!(out.artifacts.len(), 2);
    assert_eq!(
        out.artifacts[Path::new("src/First.txt")],
        b"rust:sql example#First"
    );
    assert_eq!(
        out.artifacts[Path::new("src/Second.txt")],
        b"rust:sql example#Second"
    );
}

#[test]
fn bundled_provider_uses_bundled_strategy_without_template_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();

    let normalized = settings::normalize_for::<BundledBackend>(&bundled_config("rust")).unwrap();
    assert!(normalized["rust"]["sql"].get("rootNamespace").is_none());

    let out =
        smithplates_sql_core::generate::<BundledBackend>(&model(), &normalized, root).unwrap();
    assert!(out.warnings.is_empty());
    assert_eq!(out.artifacts.len(), 2);
    assert_eq!(
        out.artifacts[Path::new("src/first.rs")],
        b"rust:example#First"
    );
    assert_eq!(
        out.artifacts[Path::new("src/second.rs")],
        b"rust:example#Second"
    );
}

#[test]
fn template_sources_directory_is_provider_owned() {
    for language in ["rust", "typescript"] {
        let (error, expected) = match language {
            "rust" => (
                settings::normalize_for::<RustBackend>(&external_config_with_sources(language))
                    .unwrap_err(),
                "smithplates.rust contains unknown key 'templateSourcesDirectory'; expected `sql`, `http`, `enableExternalTemplates`",
            ),
            _ => (
                settings::normalize_for::<TypeScriptBackend>(&external_config_with_sources(
                    language,
                ))
                .unwrap_err(),
                "smithplates.typescript contains unknown key 'templateSourcesDirectory'; expected `sql`, `http`, `enableExternalTemplates`",
            ),
        };
        assert_eq!(error, expected);
    }

    let normalized =
        settings::normalize_for::<HookedBackend>(&external_config_with_sources("typescript"))
            .unwrap();
    assert_eq!(
        normalized["typescript"]["templateSourcesDirectory"],
        "pages"
    );
    assert!(
        normalized["typescript"]["sql"]
            .get("rootNamespace")
            .is_none()
    );

    let mut invalid = external_config_with_sources("typescript");
    invalid["typescript"]["templateSourcesDirectory"] = json!(" ");
    let error = settings::normalize_for::<HookedBackend>(&invalid).unwrap_err();
    assert!(
        error.contains("smithplates.typescript.templateSourcesDirectory requires a nonempty path"),
        "{error}"
    );
}
