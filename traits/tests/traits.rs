use serde_json::json;
use smithplates_sql_traits::{MODELS, VERSION, validate_trait};
use std::{collections::BTreeMap, fs, path::Path};

#[test]
fn sql_imports_keep_their_names_order_and_bytes() {
    assert_eq!(
        MODELS.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
        [
            "smithplates.codegen.sql.smithy",
            "smithplates.codegen.sql.service.smithy",
        ]
    );
    let mut expected = BTreeMap::new();
    for entry in fs::read_dir("models").unwrap() {
        let entry = entry.unwrap();
        assert!(entry.file_type().unwrap().is_file());
        let name = entry.file_name().into_string().unwrap();
        let idl = fs::read_to_string(entry.path()).unwrap();
        assert!(expected.insert(name, idl).is_none());
    }
    assert_eq!(MODELS.len(), expected.len());
    for &(name, idl) in MODELS {
        assert_eq!(Path::new(name).extension().unwrap(), "smithy");
        assert_eq!(expected.remove(name).as_deref(), Some(idl), "{name}");
    }
}

#[test]
fn sql_version_aligns_with_workspace() {
    assert_eq!(VERSION, env!("CARGO_PKG_VERSION"));
    let workspace = fs::read_to_string("../Cargo.toml").unwrap();
    assert!(workspace.contains(&format!("version = \"{VERSION}\"")));
    let manifest = fs::read_to_string("Cargo.toml").unwrap();
    assert!(manifest.contains("version.workspace = true"));
}

#[test]
fn only_sql_traits_receive_supplemental_checks() {
    validate_trait("example#sqlManualMigration", &json!({})).unwrap();
    validate_trait("example#sqlDeriveSelect", &json!({"projections":0})).unwrap();
}

#[test]
fn manual_migration_requires_table_ids_and_one_action_per_supplied_dialect() {
    let id = "smithplates.codegen.sql#sqlManualMigration";
    let valid = json!({"version":2,"tables":["app#Foo"],"sqlite":{"up":"DROP TABLE foo;"}});
    validate_trait(id, &valid).unwrap();
    for (key, value) in [
        ("version", json!(1)),
        ("version", json!(2.5)),
        ("tables", json!([])),
        ("tables", json!(["Foo"])),
        ("tables", json!(["app..db#Item"])),
        ("tables", json!(["app#Item.old"])),
        ("tables", json!(["app#1Item"])),
        ("tables", json!(["app#Foo", "app#Foo"])),
        ("sqlite", json!({})),
        ("sqlite", json!({"up":"  "})),
        ("postgres", json!({"performed":false})),
        ("postgres", json!({"up":"SQL","performed":"done"})),
        ("other", json!(null)),
    ] {
        let mut invalid = valid.clone();
        invalid[key] = value;
        assert!(validate_trait(id, &invalid).is_err(), "{invalid}");
    }
}

#[test]
fn projection_document_accepts_star_or_typed_entries() {
    let select = "smithplates.codegen.sql#sqlDeriveSelect";
    let mut node = json!({"from":{"table":"example#Item"}});
    validate_trait(select, &node).unwrap();
    for valid in [
        json!("*"),
        json!([{"alias":"id","source":"id"},{"alias":"n","source":"*","aggregate":"COUNT"}]),
    ] {
        node["projections"] = valid;
        validate_trait(select, &node).unwrap();
    }
    for (invalid, path) in [
        (json!("id"), "projections"),
        (json!(null), "projections"),
        (json!({"alias":"id"}), "projections"),
        (json!([{"source":"id"}]), "projections[0].alias"),
        (json!([{"alias":"id","source":1}]), "projections[0].source"),
        (
            json!([{"alias":"n","source":"*","aggregate":"bad"}]),
            "projections[0].aggregate",
        ),
    ] {
        node["projections"] = invalid;
        let error = validate_trait(select, &node).unwrap_err();
        assert!(error.contains(&format!("{select}.{path}")), "{error}");
    }
}
