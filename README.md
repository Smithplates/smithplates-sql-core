# smithplates-sql-core

Validate a projected Smithy 2.0 model, resolve SQL queries and plan SQLite
and PostgreSQL migrations in Rust. The library returns files in memory.
Language providers supply templates and source rendering. Planning needs
no database connection.

## Smithy imports

Register both `(filename, IDL)` pairs in `smithplates_sql_traits::MODELS`
before assembling the model. The core re-exports them as `traits::MODELS`.

1. [Tables, columns and migrations](traits/models/smithplates.codegen.sql.smithy)
2. [Services and queries](traits/models/smithplates.codegen.sql.service.smithy)

`traits::validate_trait(id, value)` checks projection documents and manual
migration actions after Smithy validation. `model::normalize` applies these
checks to effective shapes and members, expands mixins and supplies omitted
prelude shapes.

## Model package

This repository owns the two canonical SQL trait models in `traits/models` and
the embedded `smithplates-sql-traits` crate. `scripts/model_package.py` stages
the deterministic model-only `smithplates-sql-models` assets, inventory and
manifest without an executable or plugin:

```sh
python3 scripts/model_package.py stage /tmp/smithplates-sql-models
python3 scripts/model_package.py verify /tmp/smithplates-sql-models
python3 scripts/test_model_package.py
```

Package ownership, dependency order, version alignment and rollback are in
[the model package guide](docs/model-package.md). Aggregate mirror and
standalone provider prerequisite cutover remains in #272/#273/#278; this
repository does not publish releases.

## Rust API

Given a projected model as a `serde_json::Value` named `input`, pass all SQL
services before filtering outputs. See the [runnable example](src/sql_ir.rs).

```rust
use smithplates_sql_core::{model, sql_ir};

let projection = model::normalize(&input)?;
let services = model::services(&projection, model::SQL)?;
let (queries, ddl) = sql_ir::extract_with_ddl(&projection, &services)?;
```

- `sql_ir::Schema` indexes tables, services and queries by absolute shape ID.
  Derived queries use the operation ID. `@sqlUpdate` uses the structure ID.
  `Query::bound_members()` yields Smithy member names in binding order,
  including repeats. `Select::column` resolves a physical column and alias
  to its table ID and logical field.
- `ddl::Schema` borrows the projection. `tables()` lists physical names,
  ordered columns, storage, generation, keys and indexes. Foreign keys keep
  their immediate target while UUID storage follows the reference chain.
- `ddl.migrations(sql)` returns `(relative path, SQL)` pairs for initial
  snapshots. It orders tables by dependency, ignores self-references for
  ordering and appends cycles and their dependents in name order. SQLite
  includes foreign keys in `CREATE TABLE`. PostgreSQL creates enum types
  first and adds foreign keys last.

For a complete plan, normalize the language-keyed configuration with
`settings::normalize_for::<B>` (or `settings::normalize_with_policy` for a
combined provider set), then pass one normalized `sql` block and the project
root to `planner::Schema::extract`. It checks every annotated query, even
when no dialect is enabled, and adds scripts to a private `Generation`.
Discard the tree on error. Publish only after all outputs succeed.

Language providers implement `Backend` and call `generate::<B>` or
`inspect::<B>`. Each active `Output` carries both schemas, the output plan
and its artifacts. `Backend` hooks own provider policy: bundled template
availability, default root namespaces, bundled/external strategy selection,
service-less output eligibility, bundled override checks, the CLI program
name, provider-owned settings fields and validation, migration deck selection,
location checks, forward-migration identity and no-op CLI detection. Use
`settings::normalize_for::<B>` for one provider or
`settings::normalize_with_policy` to combine provider policies; generic
`settings::normalize` rejects bundled languages that require provider policy.
`Schema::render`, `Schema::extract_with_capabilities` and `deck::compose`
require explicit `Capabilities::for_backend::<B>()` provider policy. SQL core
does not branch on provider language names: custom providers supply their own
templates, bundled strategy selection, root namespaces, language-level keys
and CLI program name through `Backend` hooks and may select multiple services.
Providers migrating with `LANGUAGE` `rust` or `typescript` must implement
`bundled_template`, `default_root_namespace`, `uses_bundled_strategy` and
`language_key` for `templateSourcesDirectory` to preserve previous behavior.
These Rust interfaces are under development; pin compatible revisions of the
core and providers together.

## Forward migrations

Providers enable forward migrations through their own SQL settings; SQL core
supplies the generic diff algorithm and `migrationDiff` configuration. For
example, `smithplates-sql-python` accepts:

```json
{
  "baseline": "previous.json",
  "baselineStorage": "current",
  "version": 2,
  "outputDirectory": "changes"
}
```

The baseline must be a regular file under the project root. Omit
`baselineStorage` for `legacy` one-hop foreign keys. Choose `current` when
the deployed schema already follows UUID chains. The new projection always
uses current validation.

Enable at least one dialect. Keep snapshot directories separate from the
forward migration directory. Languages sharing a dialect must agree on its
`migrationLocation`. `ddl.incremental(&projection, sql, root)` or
`ddl.incremental_with_capabilities(..., Capabilities::for_backend::<B>())`
returns scripts such as `changes/sqlite/v0000000002_model_diff.sql`. An
unchanged schema produces no forward file.

For changes requiring manual SQL, attach one `@sqlManualMigration` to a
structure. List every changed table ID for that version. Each dialect's
`up` replaces the entire revision; `performed` records work already done
and suppresses that file. A failure in either dialect rejects the plan.

## Development

Use Rust 1.101.0 and run from the repository root:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
python3 scripts/test_model_package.py
```

[MIT license](LICENSE)
