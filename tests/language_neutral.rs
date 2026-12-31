use serde_json::{Value, json};
use smithplates_codegen_core::external::Interpreter;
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

fn config(language: &str) -> Value {
    json!({(language): {
        "enableExternalTemplates": true,
        "sql": {
            "templateDirectory": "deck",
            "outputs": [{"sourceOutputDir": "src", "testOutputDir": "tests"}]
        }
    }})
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
            Source::Bundled => return Err(format!("unexpected bundled artifact {}", artifact.id)),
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
struct RustBackend;

impl Backend for RustBackend {
    const LANGUAGE: &'static str = "rust";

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

#[test]
fn custom_backend_normalizes_names_plans_multiple_services_and_renders() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_deck(root);

    assert_eq!(CustomBackend::program_name(), "smithplates-sql-custom");
    let normalized = settings::normalize_for::<CustomBackend>(&config("custom")).unwrap();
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

    let normalized = settings::normalize_for::<RustBackend>(&config("rust")).unwrap();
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
