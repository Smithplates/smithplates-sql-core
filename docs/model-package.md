# Model-only package

`smithplates-sql-core` owns the canonical SQL Smithy trait models in
`traits/models/` and the embedded `smithplates-sql-traits` crate. Packaging
is local. It creates no tags, publishes no releases and submits nothing to a
registry.

## Ownership and dependency order

1. `smithplates-codegen-core` provides shared generator APIs and contains no
   HTTP or SQL `.smithy` files.
2. `smithplates-sql-core` and `smithplates-sql-traits` own the SQL model bytes,
   `MODELS` order, `VERSION` and supplemental trait validation.
3. This feature core stages `smithplates-sql-models` from those same files.
   The HTTP feature core owns its corresponding models and package.
4. The aggregate and standalone providers pin the feature cores. Each consumer
   owns its model imports, prerequisite declarations and distribution metadata.
   Regenerate any distributed copies from the pinned sources.

Keep the workspace, trait crate and package version aligned. Pin a full
revision of this repository in every consumer, and consume HTTP and SQL model
packages of the same version together.

The aggregate can register a shared model language with
`settings::Policy::with_shared_language(id, default_root_namespace)`. This
affects [settings normalization](../README.md#settings-policies) only. The
model package supplies no SQL renderer or template deck.

## Internal package contents and schema

The flat package directory contains exactly the canonical models, inventory and
manifest:

- `smithplates.codegen.sql.service.smithy`
- `smithplates.codegen.sql.smithy`
- `smithplates-model-assets.json`: schemaVersion 1, feature `sql`, version and
  an `assets` map of each canonical filename to `size` and `sha256`.
- `smithplates-model-manifest.json`: schemaVersion 1, name
  `smithplates-sql-models`, feature `sql`, version and ordered `models`
  entries with `asset`, `size` and `sha256`.

Both JSON files require unique object keys, canonical formatting and safe flat
`.smithy` filenames. The manifest and inventory must agree with each other and
with the asset bytes. `--archive` writes a deterministic
`smithplates-sql-models-VERSION.tar.gz` beside the directory with sorted
members, mode `0644`, owner `0:0`, empty user/group names and timestamp `0`.
Staged files use mode `0644` and timestamp `0`.

## Stage and verify

Python 3.11+ standard library only:

```sh
python3 scripts/model_package.py stage /tmp/smithplates-sql-models --archive
python3 scripts/model_package.py verify /tmp/smithplates-sql-models
python3 scripts/test_model_package.py
```

Omit `--archive` to stage just the directory. Staging requires an empty
directory. Verification rejects missing, extra, renamed, symlinked, unsafe
or tampered assets, duplicate JSON keys, wrong versions and manifest/inventory
schema changes. It also compares the staged bytes with `traits/models/`;
direct archive creation performs the same canonical-byte check and rejects
non-regular existing destinations.

The self-contained model validator is a best-effort structural precheck only:
it checks the comment-stripped Smithy `2.0` version header, the expected
namespace, `use` imports against the package shapes and Smithy prelude,
balanced delimiters, unique top-level shape declarations, applied trait
resolution and required canonical shapes. It is not full Smithy validation and
does not replace the Smithy CLI. Package trust relies primarily on canonical
byte equality with `traits/models`, enforced by both verification and archive
staging. The Rust trait crate tests (`cargo test --workspace`) cover
`MODELS` order, embedded bytes, `VERSION` alignment and supplemental trait
validation. The aggregate fixture projects a fixture model through the pinned
Smithy CLI with staged feature-core package directories as imports.

## Prepare a model-only registry upload

Use a revision that lists `release` in `python3 scripts/model_package.py --help`.
Choose an empty output directory separate from the internal staging directory:

```sh
python3 scripts/model_package.py release OUTPUT_DIR
```

The local upload directory contains exactly three files:

- `rusty-smithy.json`: registry v1 manifest with the workspace version and
  the SHA-256 digest of each model
- `smithplates.codegen.sql.service.smithy`
- `smithplates.codegen.sql.smithy`

Keep the internal inventory, manifest and archive out of the upload directory.
The command prepares files only; it does not upload or publish them.

## Version alignment and rollback

`Cargo.toml`, `traits/Cargo.toml`, `smithplates_sql_traits::VERSION`, the
inventory and the manifest all use the workspace version. A consumer must not
mix package versions or manifests.

To roll back, restore the previous compatible feature-core pins, lockfiles
and prerequisite versions in each affected consumer. Discard local staging
and upload directories and archives. Stage and verify from the restored
revisions, then regenerate consumer assets and rerun their import checks.
