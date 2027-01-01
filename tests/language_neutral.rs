use serde_json::{Value, json};
use smithplates_codegen_core::{
    external::Interpreter,
    settings::{Field, Language},
    strategy::LANGUAGES,
};
use smithplates_sql_core::{
    Backend, Generation, Output,
    deck::Source,
    namespace,
    planner::Inspection,
    settings::{self, Policy, Validation},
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

    fn standalone_diagnostics() -> Option<Validation> {
        Some(Validation {
            sql_fields: &[
                ("late", Field::BLOCK),
                ("early", Field::BLOCK),
                ("peerFlag", Field::FLAG),
            ],
            deferred_sql_fields: &["late"],
            exclusive_language_keys: &["peerOnly"],
            language_expected: Some("`peerOnly` for peer"),
            unknown_language_key: |path, key| {
                (key == "misplaced").then(|| format!("{path}.{key} belongs under peer"))
            },
            rejected_language_keys: &[("peerOnly", "put peerOnly under peer")],
            validate_sql: |language, path, sql, _| {
                if sql["early"]["enabled"].is_string() {
                    language
                        .errors
                        .push(format!("{path}.early.enabled must be a boolean"));
                }
            },
            ..Validation::for_backend::<PeerBackend>()
        })
    }

    fn standalone_shared_languages() -> &'static [(&'static str, &'static str)] {
        &[("shared", "models")]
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
external_backend!(PeerBackend, "peer");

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
fn shared_languages_preserve_the_input_id_and_require_a_sql_deck() {
    let builtin = LANGUAGES[0];
    let policy = Policy::new()
        .with_shared_language(builtin, "generated")
        .with_shared_language("extra", "models");
    for (id, default) in [(builtin, "generated"), ("ExTrA", "models")] {
        let mut config = bundled_config(id);
        assert_eq!(
            settings::normalize_with_policy(&config, policy.clone()).unwrap_err(),
            format!(
                "smithplates.{id}.sql: missing codegen output deck: classpath:{id}/src/db/outputs.json; specify `templateDirectory`"
            )
        );
        config[id]["sql"]["templateDirectory"] = "classpath:replacement".into();
        let normalized = settings::normalize_with_policy(&config, policy.clone()).unwrap();
        assert_eq!(normalized[id]["sql"]["rootNamespace"], default);

        config[id]["sql"]["rootNamespace"] = "mine".into();
        assert_eq!(
            settings::normalize_with_policy(&config, policy.clone()).unwrap(),
            config
        );
    }
    let unregistered = external_config("other");
    assert_eq!(
        settings::normalize_with_policy(&unregistered, policy).unwrap(),
        unregistered
    );
}

#[test]
fn exact_backend_wins_in_either_registration_order_even_without_its_own_defaults() {
    for policy in [
        Policy::new()
            .with_shared_language("custom", "shared")
            .with_backend::<CustomBackend>(),
        Policy::new()
            .with_backend::<CustomBackend>()
            .with_shared_language("custom", "shared"),
    ] {
        let mut config = bundled_config("custom");
        config["CuStOm"] = external_config("CuStOm")["CuStOm"].clone();
        let normalized = settings::normalize_with_policy(&config, policy).unwrap();
        assert_eq!(normalized["custom"]["sql"]["rootNamespace"], "generated");
        assert_eq!(normalized["CuStOm"]["sql"]["rootNamespace"], "shared");
    }

    let policy = Policy::new()
        .with_shared_language("custom", "shared")
        .with_backend::<UnbundledBackend>();
    for config in [bundled_config("custom"), external_config("custom")] {
        assert_eq!(
            settings::normalize_with_policy(&config, policy.clone()),
            settings::normalize_for::<UnbundledBackend>(&config)
        );
    }
}

#[test]
fn only_an_exact_shared_id_without_a_backend_gets_template_source_checks() {
    let policy = Policy::new().with_shared_language("custom", "shared");
    let mut config = external_config_with_sources("custom");
    let normalized = settings::normalize_with_policy(&config, policy.clone()).unwrap();
    assert_eq!(normalized["custom"]["templateSourcesDirectory"], "pages");
    assert_eq!(normalized["custom"]["sql"]["rootNamespace"], "shared");

    for (id, policy) in [
        ("Custom", policy.clone()),
        ("custom", policy.clone().with_backend::<CustomBackend>()),
    ] {
        let error =
            settings::normalize_with_policy(&external_config_with_sources(id), policy).unwrap_err();
        assert_eq!(
            error,
            format!(
                "smithplates.{id} contains unknown key 'templateSourcesDirectory'; expected `sql`, `http`, `enableExternalTemplates`"
            )
        );
    }

    config["custom"]["enableExternalTemplates"] = false.into();
    config["custom"]["sql"]["templateDirectory"] = "classpath:replacement".into();
    for invalid in [json!("  "), json!(false)] {
        config["custom"]["templateSourcesDirectory"] = invalid;
        assert_eq!(
            settings::normalize_with_policy(&config, policy.clone()).unwrap_err(),
            "smithplates.custom.templateSourcesDirectory requires `enableExternalTemplates` to be true\n\
             smithplates.custom.templateSourcesDirectory requires a nonempty path"
        );
    }
}

#[test]
fn standalone_reservations_preserve_language_field_and_dialect_diagnostic_order() {
    let config = json!({
        "custom": {
            "peerOnly": {},
            "unexpected": true,
            "misplaced": true,
            "sql": {
                "late": {}, "early": {}, "peerFlag": 42,
                "sqlite": {"enable": true}, "outputs": []
            }
        },
        "peerOnly": {}
    });
    assert_eq!(
        settings::normalize_for::<CustomBackend>(&config).unwrap_err(),
        [
            "smithplates.custom contains unknown key 'unexpected'; expected `sql`, `http`, `enableExternalTemplates`, `peerOnly` for peer",
            "smithplates.custom.misplaced belongs under peer",
            "smithplates.custom.peerOnly is supported only for peer",
            "smithplates.custom.sql.peerFlag must be a boolean",
            "smithplates.custom.sql.early is supported only for peer",
            "smithplates.custom.sql.sqlite requires `migrationLocation` when `enable` is true",
            "smithplates.custom.sql.late is supported only for peer",
            "smithplates.custom.sql requires at least one entry in `outputs`",
            "put peerOnly under peer",
        ].join("\n")
    );
}

#[test]
fn standalone_diagnostics_validate_nested_fields_without_installing_a_renderer() {
    let mut peer = external_config("peer");
    peer["peer"]["sql"]["early"] = json!({"enabled":"yes"});
    let err = smithplates_sql_core::generate::<CustomBackend>(&model(), &peer, Path::new("."))
        .unwrap_err();
    assert_eq!(err.stage, "settings");
    assert_eq!(
        err.message,
        "smithplates.peer.sql.early.enabled must be a boolean"
    );
    peer["peer"]["sql"]["early"]["enabled"] = true.into();
    let err = smithplates_sql_core::generate::<CustomBackend>(&model(), &peer, Path::new("."))
        .unwrap_err();
    assert_eq!(err.message, "expected only custom.sql settings");
}

#[test]
fn standalone_diagnostics_do_not_leak_into_composed_policies() {
    for config in [bundled_config("peer"), external_config("peer")] {
        assert_eq!(
            settings::normalize_for::<CustomBackend>(&config),
            settings::normalize(&config)
        );
    }
    let mut config = bundled_config("custom");
    config["custom"]["peerOnly"] = true.into();
    config["custom"]["sql"]["early"] = json!({});
    let policy = Policy::new().with_backend::<CustomBackend>();
    for policy in [policy.clone(), policy.with_backend::<PeerBackend>()] {
        let error = settings::normalize_with_policy(&config, policy).unwrap_err();
        assert!(error.contains("unknown key 'peerOnly'"), "{error}");
        assert!(error.contains("unknown key(s) 'early'"), "{error}");
        assert!(!error.contains("for peer"), "{error}");
    }
}

#[test]
fn standalone_requests_report_foreign_builtin_only_after_settings_checks() {
    let check = |config: &Value, expected: &str| {
        let root = Path::new(".");
        for error in [
            smithplates_sql_core::generate::<CustomBackend>(&model(), config, root).unwrap_err(),
            smithplates_sql_core::inspect::<CustomBackend>(&model(), config, root, "out")
                .unwrap_err(),
        ] {
            assert_eq!(error.stage, "settings");
            assert_eq!(error.message, expected);
        }
    };
    for &id in LANGUAGES {
        let mut config = bundled_config(id);
        check(&config, "expected only custom.sql settings");
        config[id]["sql"]["templateDirectory"] = "classpath:replacement".into();
        check(&config, "expected only custom.sql settings");
        config[id]["sql"]["outputs"] = json!([]);
        check(
            &config,
            &format!("smithplates.{id}.sql requires at least one entry in `outputs`"),
        );
    }
    let mut shared = bundled_config("Shared");
    let missing = "smithplates.Shared.sql: missing codegen output deck: classpath:Shared/src/db/outputs.json; specify `templateDirectory`";
    check(&shared, missing);
    shared["Shared"]["sql"]["outputs"] = json!([]);
    check(
        &shared,
        &format!("{missing}\nsmithplates.Shared.sql requires at least one entry in `outputs`"),
    );
    let composed = Policy::new().with_backend::<CustomBackend>();
    assert!(
        settings::normalize_with_policy(&bundled_config("Shared"), composed)
            .unwrap_err()
            .contains("bundled templates are not available")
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
fn host_checks_run_on_selected_services_and_shared_decks() {
    use smithplates_sql_core::{
        Capabilities, Strategy,
        planner::{Schema, Target},
    };

    let tmp = tempfile::tempdir().unwrap();
    let input = smithplates_sql_core::model::normalize(&model()).unwrap();
    let mut config = bundled_config("rust");
    let mut result = Generation::default();
    let schema = Schema::extract(&input, &config["rust"]["sql"], tmp.path(), &mut result).unwrap();
    let strategy = Strategy::new("rust").unwrap();
    let checks = Capabilities::for_backend::<BundledBackend>()
        .with_service_check(|count| {
            if count > 1 {
                Err("multiple services".into())
            } else {
                Ok(())
            }
        })
        .with_shared_override(|_, original| Err(format!("protected {}", original.id)));
    let run = |settings: &Value| {
        let target = Target {
            language: "rust",
            settings,
            root: tmp.path(),
            strategy: &strategy,
            asset: BundledBackend::asset,
            include: |_, _| true,
            protection: None,
        };
        schema
            .render(
                &target,
                checks,
                &mut Generation::default(),
                &mut None,
                |_, _, _| panic!("host checks must run before rendering"),
            )
            .unwrap_err()
    };
    assert_eq!(run(&config["rust"]), "multiple services");
    config["rust"]["sql"]["outputs"][0]["services"] = json!(["example#First"]);
    assert_eq!(run(&config["rust"]), "protected report");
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
