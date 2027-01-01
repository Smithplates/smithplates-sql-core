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

This feature core owns the two canonical SQL models in `traits/models` and
the embedded `smithplates-sql-traits` crate. The aggregate and standalone
providers pin this repository and own their imports and distribution metadata.
Stage and verify the internal `smithplates-sql-models` package locally:

```sh
python3 scripts/model_package.py stage /tmp/smithplates-sql-models
python3 scripts/model_package.py verify /tmp/smithplates-sql-models
python3 scripts/test_model_package.py
```

On revisions with the `release` subcommand,
`python3 scripts/model_package.py release OUTPUT_DIR` prepares a separate
registry upload directory containing only `rusty-smithy.json` and the two
IDLs. It publishes nothing. For rollback, restore compatible consumer pins
and regenerate the package from the pinned core. See
[the model package guide](docs/model-package.md).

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
location checks, forward-migration identity and no-op CLI detection.
`Schema::render`, `Schema::extract_with_capabilities` and `deck::compose`
require explicit `Capabilities::for_backend::<B>()` provider policy. Pin
compatible revisions of the core and providers together.
Hosts sharing classpath decks can add `Capabilities::with_shared_override`
to check overrides after the backend check, and `with_service_check` to
validate the selected service count before loading a deck.

### Settings policies

- `settings::normalize_for::<B>` uses one backend. Its optional
  `Backend::standalone_diagnostics()` supplies another language's
  `settings::Validation` for checking a shared input. Invalid nested fields
  and location conflicts are reported before a language mismatch.
  Only `B` can render output.
- `settings::normalize_with_policy` combines backends registered with
  `Policy::with_backend::<B>()`. Each contributes its own fields and
  diagnostics. Standalone hooks are ignored. Generic `settings::normalize`
  rejects bundled languages that require provider policy.
- `Policy::with_shared_language("example", "generated")` lets a host recognize
  a shared model deck without a SQL renderer. An exact backend ID always wins,
  including for `Backend::language_key`. Otherwise the shared ID matches
  ignoring ASCII case. The SQL block requires `templateDirectory` and defaults
  `rootNamespace` to `generated`. Only the exact shared spelling accepts
  `templateSourcesDirectory`; it requires `enableExternalTemplates: true`
  and a nonempty path. `Backend::standalone_shared_languages()` supplies
  these pairs when normalizing for a single backend.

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
