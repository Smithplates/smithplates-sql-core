#!/usr/bin/env python3
"""Stage Smithy trait models owned by smithplates-sql-core.

Use stage and verify for internal packages, or release for a local registry v1
upload. Both formats contain only models and metadata.
"""

import argparse
import gzip
import hashlib
import io
import json
import os
import re
import stat
import sys
import tarfile
import tempfile
import tomllib
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path


ROOT = Path(__file__).resolve().parent.parent
FEATURE = "sql"
PACKAGE_NAME = "smithplates-sql-models"
NAMESPACE = "smithplates.codegen.sql"
INVENTORY = "smithplates-model-assets.json"
MANIFEST = "smithplates-model-manifest.json"
SCHEMA_VERSION = 1
MODELS = (
    "smithplates.codegen.sql.service.smithy",
    "smithplates.codegen.sql.smithy",
)
REQUIRED_SHAPES = {
    "smithplates.codegen.sql.service.smithy": {
        "DerivedStruct",
        "SqlAggregateFunction",
        "SqlComparisonOperator",
        "SqlJoinType",
        "SqlSortDirection",
        "sqlDeriveDelete",
        "sqlDeriveInsert",
        "sqlDeriveSelect",
        "sqlDeriveSelectCondition",
        "sqlDeriveSelectConditionList",
        "sqlDeriveSelectFrom",
        "sqlDeriveSelectGroupByList",
        "sqlDeriveSelectOne",
        "sqlDeriveSelectOrderBy",
        "sqlDeriveSelectOrderByList",
        "sqlDeriveSelectProjection",
        "sqlDeriveSelectProjectionList",
        "sqlDeriveUpdate",
        "sqlSelectJoin",
        "sqlSelectJoinList",
        "sqlService",
        "sqlUpdate",
    },
    "smithplates.codegen.sql.smithy": {
        "SqlMigrationAction",
        "SqlMigrationTables",
        "sqlAutoIncrement",
        "sqlAutoUuid",
        "sqlColumn",
        "sqlColumnIndex",
        "sqlCreatedTimestamp",
        "sqlForeignKey",
        "sqlIndex",
        "sqlJson",
        "sqlManualMigration",
        "sqlPrimaryKey",
        "sqlTable",
        "sqlUniqueIndex",
        "sqlUpdatedTimestamp",
        "sqlUuid",
        "sqlVarchar",
    },
}
VERSION_PATTERN = re.compile(r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$")
SHA256_PATTERN = re.compile(r"^[a-f0-9]{64}$")
SAFE_MODEL_PATTERN = re.compile(r"^[A-Za-z0-9][A-Za-z0-9_.+-]*\.smithy$")
SHAPE_KEYWORDS = (
    "structure",
    "string",
    "integer",
    "long",
    "float",
    "double",
    "bigInteger",
    "bigDecimal",
    "boolean",
    "blob",
    "timestamp",
    "list",
    "map",
    "set",
    "enum",
    "union",
    "service",
    "resource",
    "operation",
    "intEnum",
)
PRELUDE_SHAPES = {
    "String",
    "Integer",
    "Long",
    "Float",
    "Double",
    "BigInteger",
    "BigDecimal",
    "Boolean",
    "Blob",
    "Timestamp",
    "Document",
    "Unit",
    "PrimitiveBoolean",
    "PrimitiveByte",
    "PrimitiveShort",
    "PrimitiveInteger",
    "PrimitiveLong",
    "PrimitiveFloat",
    "PrimitiveDouble",
    "trait",
    "documentation",
    "authDefinition",
    "length",
    "pattern",
    "range",
    "required",
    "uniqueItems",
    "http",
    "httpError",
    "httpHeader",
    "httpLabel",
    "httpQuery",
    "httpQueryParams",
    "httpPrefixHeaders",
    "httpPayload",
    "httpResponseCode",
    "tags",
    "readonly",
    "default",
    "jsonName",
    "error",
    "mediaType",
    "streaming",
    "nestedProperties",
    "deprecated",
    "sensitive",
    "timestampFormat",
    "private",
    "internal",
    "mixin",
    "resourceIdentifier",
    "notProperty",
    "property",
    "idRef",
    "since",
    "title",
    "references",
    "paginated",
}
PRELUDE_TRAITS = PRELUDE_SHAPES - {
    "String",
    "Integer",
    "Long",
    "Float",
    "Double",
    "BigInteger",
    "BigDecimal",
    "Boolean",
    "Blob",
    "Timestamp",
    "Document",
    "Unit",
    "PrimitiveBoolean",
    "PrimitiveByte",
    "PrimitiveShort",
    "PrimitiveInteger",
    "PrimitiveLong",
    "PrimitiveFloat",
    "PrimitiveDouble",
}


def read_json(path: Path) -> dict:
    def unique(pairs):
        obj = dict(pairs)
        if len(obj) != len(pairs):
            raise ValueError(f"{path.name}: duplicate JSON key")
        return obj

    if path.is_symlink() or not path.is_file():
        raise ValueError(f"expected a regular file: {path.name}")
    try:
        document = json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=unique)
    except json.JSONDecodeError as error:
        raise ValueError(f"{path.name}: invalid JSON: {error}") from error
    if not isinstance(document, dict):
        raise ValueError(f"{path.name}: expected a JSON object")
    return document


def json_bytes(document: dict) -> bytes:
    return (json.dumps(document, indent=2, sort_keys=True) + "\n").encode("utf-8")


def integrity(data: bytes) -> dict:
    return {"sha256": hashlib.sha256(data).hexdigest(), "size": len(data)}


def validate_version(version: object) -> str:
    if not isinstance(version, str) or not VERSION_PATTERN.fullmatch(version):
        raise ValueError(f"invalid release version: {version!r}")
    return version


def validate_model_name(name: object) -> str:
    if (
        not isinstance(name, str)
        or not SAFE_MODEL_PATTERN.fullmatch(name)
        or Path(name).name != name
        or "/" in name
        or "\\" in name
        or name in (".", "..")
    ):
        raise ValueError(f"unsafe or non-canonical model asset name: {name!r}")
    return name


def repo_version(root: Path = ROOT) -> str:
    manifest = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    workspace = validate_version(manifest.get("workspace", {}).get("package", {}).get("version"))
    core = manifest.get("package", {})
    if core.get("version") != {"workspace": True}:
        raise ValueError("smithplates-sql-core package version must inherit workspace.version")
    traits = tomllib.loads((root / "traits/Cargo.toml").read_text(encoding="utf-8"))
    if traits.get("package", {}).get("version") != {"workspace": True}:
        raise ValueError("smithplates-sql-traits package version must inherit workspace.version")
    return workspace


def load_canonical_models(root: Path = ROOT) -> dict[str, bytes]:
    directory = root / "traits/models"
    if directory.is_symlink() or not directory.is_dir():
        raise ValueError("missing canonical traits/models directory")
    entries = sorted(directory.iterdir(), key=lambda path: path.name)
    names = [entry.name for entry in entries]
    if names != list(MODELS):
        raise ValueError(
            "canonical traits/models must contain exactly: " + ", ".join(MODELS)
        )
    models = {}
    for entry in entries:
        if entry.is_symlink() or not entry.is_file():
            raise ValueError(f"expected a regular model file: {entry.name}")
        models[entry.name] = entry.read_bytes()
    return models


def strip_comments(text: str) -> str:
    """Remove Smithy comments while preserving strings and newlines."""
    out = []
    i = 0
    size = len(text)
    while i < size:
        char = text[i]
        if char == "/" and i + 1 < size and text[i + 1] == "/":
            while i < size and text[i] != "\n":
                i += 1
            continue
        if char == "/" and i + 1 < size and text[i + 1] == "*":
            i += 2
            while i + 1 < size and not (text[i] == "*" and text[i + 1] == "/"):
                if text[i] == "\n":
                    out.append("\n")
                i += 1
            if i + 1 >= size:
                raise ValueError("unterminated block comment")
            i += 2
            continue
        if text.startswith('"""', i):
            out.append('"""')
            i += 3
            while i < size:
                if text.startswith('"""', i):
                    out.append('"""')
                    i += 3
                    break
                out.append(text[i])
                if text[i] == "\\" and i + 1 < size:
                    i += 1
                    out.append(text[i])
                i += 1
            else:
                raise ValueError("unterminated text block")
            continue
        if char == '"':
            out.append('"')
            i += 1
            while i < size and text[i] != '"':
                out.append(text[i])
                if text[i] == "\\" and i + 1 < size:
                    i += 1
                    out.append(text[i])
                i += 1
            if i >= size:
                raise ValueError("unterminated string")
            out.append('"')
            i += 1
            continue
        out.append(char)
        i += 1
    return "".join(out)


def mask_multiline_strings(text: str) -> str:
    """Blank text-block bodies so fake directives cannot look like headers."""
    out = []
    i = 0
    size = len(text)
    while i < size:
        if text.startswith('"""', i):
            out.append('"""')
            i += 3
            while i < size:
                if text.startswith('"""', i):
                    out.append('"""')
                    i += 3
                    break
                out.append("\n" if text[i] == "\n" else " ")
                if text[i] == "\\" and i + 1 < size:
                    i += 1
                    out.append("\n" if text[i] == "\n" else " ")
                i += 1
            else:
                raise ValueError("unterminated text block")
            continue
        out.append(text[i])
        i += 1
    return "".join(out)


def clean_source(text: str) -> str:
    """Remove Smithy comments and string bodies while preserving line structure."""
    out = []
    i = 0
    size = len(text)
    while i < size:
        char = text[i]
        if char == "/" and i + 1 < size and text[i + 1] == "/":
            while i < size and text[i] != "\n":
                i += 1
            continue
        if char == "/" and i + 1 < size and text[i + 1] == "*":
            i += 2
            while i + 1 < size and not (text[i] == "*" and text[i + 1] == "/"):
                if text[i] == "\n":
                    out.append("\n")
                i += 1
            if i + 1 >= size:
                raise ValueError("unterminated block comment")
            i += 2
            continue
        if text.startswith('"""', i):
            i += 3
            while i + 1 < size and not text.startswith('"""', i):
                if text[i] == "\n":
                    out.append("\n")
                i += 1
            if i + 1 >= size:
                raise ValueError("unterminated text block")
            i += 3
            out.append('""')
            continue
        if char == '"':
            i += 1
            while i < size and text[i] != '"':
                if text[i] == "\\":
                    i += 1
                if i < size and text[i] == "\n":
                    out.append("\n")
                i += 1
            if i >= size:
                raise ValueError("unterminated string")
            i += 1
            out.append('""')
            continue
        out.append(char)
        i += 1
    return "".join(out)


def validate_models(models: dict[str, bytes]) -> None:
    """Validate the exact model set, header/import rules and shape declarations."""
    if set(models) != set(MODELS) or len(models) != len(MODELS):
        raise ValueError("expected exactly the canonical model set")
    shape_ids: dict[str, str] = {}
    parsed: dict[str, tuple[str, set[str], set[str], set[str]]] = {}
    for name in MODELS:
        validate_model_name(name)
        raw = models[name]
        if not isinstance(raw, bytes):
            raise ValueError(f"{name}: model content must be bytes")
        try:
            text = raw.decode("utf-8")
        except UnicodeDecodeError as error:
            raise ValueError(f"{name}: model is not UTF-8") from error
        if "\r" in text or "\0" in text:
            raise ValueError(f"{name}: expected LF text without NUL bytes")
        header_text = mask_multiline_strings(strip_comments(text))
        versions = re.findall(r'(?m)^\$version\s*:\s*"([^"]+)"\s*$', header_text)
        if versions != ["2.0"]:
            raise ValueError(f"{name}: expected one Smithy $version: \"2.0\"")
        namespaces = re.findall(r"(?m)^namespace\s+([A-Za-z0-9_.]+)\s*$", header_text)
        if namespaces != [NAMESPACE]:
            raise ValueError(f"{name}: expected one namespace {NAMESPACE}")
        uses: set[str] = set()
        for namespace, shape in re.findall(
            r"(?m)^use\s+([A-Za-z0-9_.]+)#([A-Za-z_][A-Za-z0-9_]*)\s*$", header_text
        ):
            target = f"{namespace}#{shape}"
            if target in uses:
                raise ValueError(f"{name}: duplicate use {target}")
            if namespace == "smithy.api" and shape not in PRELUDE_SHAPES:
                raise ValueError(f"{name}: unknown smithy.api import {target}")
            uses.add(target)
        code = clean_source(header_text)
        stack = []
        pairs = {")": "(", "]": "[", "}": "{"}
        depth_at = [0] * len(code)
        for index, char in enumerate(code):
            if char in "([{":
                depth_at[index] = len(stack)
                stack.append(char)
            elif char in ")]}":
                if not stack or stack.pop() != pairs[char]:
                    raise ValueError(f"{name}: unmatched {char}")
                depth_at[index] = len(stack)
            else:
                depth_at[index] = len(stack)
        if stack:
            raise ValueError(f"{name}: unclosed delimiter")
        shapes = set()
        for match in re.finditer(
            r"\b(" + "|".join(SHAPE_KEYWORDS) + r")\s+([A-Za-z_][A-Za-z0-9_]*)\b",
            code,
        ):
            if depth_at[match.start()] != 0:
                continue
            shape = match.group(2)
            shape_id = f"{NAMESPACE}#{shape}"
            if shape_id in shape_ids:
                raise ValueError(f"duplicate shape {shape_id} in {name} and {shape_ids[shape_id]}")
            shape_ids[shape_id] = name
            shapes.add(shape)
        missing_shapes = REQUIRED_SHAPES[name] - shapes
        if missing_shapes:
            raise ValueError(f"{name}: missing canonical shapes: {', '.join(sorted(missing_shapes))}")
        traits = set()
        for match in re.finditer(
            r"@\s*(?:(?P<ns>[A-Za-z0-9_.]+)#)?(?P<name>[A-Za-z_][A-Za-z0-9_]*)", code
        ):
            namespace = match.group("ns")
            trait = match.group("name")
            if namespace is not None:
                if namespace != NAMESPACE:
                    if namespace == "smithy.api":
                        if trait not in PRELUDE_TRAITS:
                            raise ValueError(f"{name}: unknown trait @{namespace}#{trait}")
                    else:
                        raise ValueError(f"{name}: unresolved trait namespace @{namespace}#{trait}")
                traits.add(trait)
            else:
                traits.add(trait)
        parsed[name] = (NAMESPACE, uses, shapes, traits)
    all_shapes = set()
    all_traits = set()
    for _, uses, shapes, traits in parsed.values():
        all_shapes.update(shapes)
        all_traits.update(traits)
    for name, (_, uses, _, _) in parsed.items():
        for target in uses:
            namespace, shape = target.split("#", 1)
            if namespace == "smithy.api":
                continue
            if namespace != NAMESPACE or shape not in all_shapes:
                raise ValueError(f"{name}: unresolved import {target}")
    for trait in all_traits:
        if trait not in all_shapes and trait not in PRELUDE_TRAITS:
            raise ValueError(f"unresolved applied trait @{trait}")


def validate_inventory(document: object, version: str | None = None) -> dict:
    if not isinstance(document, dict):
        raise ValueError(f"{INVENTORY}: expected a JSON object")
    if set(document) != {"schemaVersion", "feature", "version", "assets"}:
        raise ValueError(f"{INVENTORY}: expected only schemaVersion, feature, version and assets")
    if type(document["schemaVersion"]) is not int or document["schemaVersion"] != SCHEMA_VERSION:
        raise ValueError(f"{INVENTORY}: unsupported schemaVersion")
    if document["feature"] != FEATURE:
        raise ValueError(f"{INVENTORY}: expected feature {FEATURE}")
    released = validate_version(document["version"])
    if version is not None and released != version:
        raise ValueError(f"{INVENTORY}: expected version {version}, got {released}")
    assets = document["assets"]
    if not isinstance(assets, dict) or list(assets) != list(MODELS):
        raise ValueError(f"{INVENTORY}: unexpected or missing assets")
    for name in MODELS:
        validate_model_name(name)
        entry = assets[name]
        if not isinstance(entry, dict) or set(entry) != {"sha256", "size"}:
            raise ValueError(f"{INVENTORY}: invalid asset entry for {name}")
        if (
            type(entry["size"]) is not int
            or entry["size"] < 0
            or not isinstance(entry["sha256"], str)
            or not SHA256_PATTERN.fullmatch(entry["sha256"])
        ):
            raise ValueError(f"{INVENTORY}: invalid size or SHA-256 for {name}")
    return document


def validate_manifest(document: object, version: str | None = None) -> dict:
    if not isinstance(document, dict):
        raise ValueError(f"{MANIFEST}: expected a JSON object")
    if set(document) != {"schemaVersion", "name", "feature", "version", "models"}:
        raise ValueError(f"{MANIFEST}: unexpected or missing manifest fields")
    if type(document["schemaVersion"]) is not int or document["schemaVersion"] != SCHEMA_VERSION:
        raise ValueError(f"{MANIFEST}: unsupported schemaVersion")
    if document["name"] != PACKAGE_NAME:
        raise ValueError(f"{MANIFEST}: expected package name {PACKAGE_NAME}")
    if document["feature"] != FEATURE:
        raise ValueError(f"{MANIFEST}: expected feature {FEATURE}")
    released = validate_version(document["version"])
    if version is not None and released != version:
        raise ValueError(f"{MANIFEST}: expected version {version}, got {released}")
    entries = document["models"]
    if not isinstance(entries, list) or len(entries) != len(MODELS):
        raise ValueError(f"{MANIFEST}: expected exactly the canonical model set")
    seen = []
    for entry in entries:
        if not isinstance(entry, dict) or set(entry) != {"asset", "size", "sha256"}:
            raise ValueError(f"{MANIFEST}: invalid model entry")
        name = validate_model_name(entry["asset"])
        if (
            type(entry["size"]) is not int
            or entry["size"] < 0
            or not isinstance(entry["sha256"], str)
            or not SHA256_PATTERN.fullmatch(entry["sha256"])
        ):
            raise ValueError(f"{MANIFEST}: invalid size or SHA-256 for {name}")
        seen.append(name)
    if seen != list(MODELS):
        raise ValueError(f"{MANIFEST}: models must be exactly {', '.join(MODELS)}")
    return document


def expected_inventory(version: str, models: dict[str, bytes]) -> dict:
    inventory = {
        "schemaVersion": SCHEMA_VERSION,
        "feature": FEATURE,
        "version": version,
        "assets": {name: integrity(models[name]) for name in MODELS},
    }
    return validate_inventory(inventory, version)


def expected_manifest(version: str, models: dict[str, bytes]) -> dict:
    manifest = {
        "schemaVersion": SCHEMA_VERSION,
        "name": PACKAGE_NAME,
        "feature": FEATURE,
        "version": version,
        "models": [
            {"asset": name, **integrity(models[name])}
            for name in MODELS
        ],
    }
    return validate_manifest(manifest, version)


def package_files(models: dict[str, bytes], version: str) -> dict[str, bytes]:
    inventory = expected_inventory(version, models)
    manifest = expected_manifest(version, models)
    files = {name: models[name] for name in MODELS}
    files[INVENTORY] = json_bytes(inventory)
    files[MANIFEST] = json_bytes(manifest)
    return files


def output_mode(directory: Path) -> int | None:
    try:
        mode = directory.lstat().st_mode
    except FileNotFoundError:
        return None
    if not stat.S_ISDIR(mode):
        raise ValueError(f"expected an output directory: {directory}")
    if any(directory.iterdir()):
        raise ValueError(f"package directory is not empty: {directory}")
    return stat.S_IMODE(mode)


@contextmanager
def staged_files(directory: Path, files: dict[str, bytes]) -> Iterator[Path]:
    """Install the whole directory only after the caller verifies its contents."""
    mode = output_mode(directory)
    directory.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=directory.parent, prefix=".models-") as tmp:
        staged = Path(tmp) / "package"
        staged.mkdir()
        for name in sorted(files):
            path = staged / name
            path.write_bytes(files[name])
            path.chmod(0o644)
            os.utime(path, (0, 0))
        yield staged
        if mode is not None:
            staged.chmod(mode)
        os.utime(staged, (0, 0))
        # A directory rename atomically rejects files, symlinks and populated directories.
        try:
            staged.rename(directory)
        except OSError:
            output_mode(directory)  # Report the same destination errors after a race.
            raise


def check_package_files(directory: Path, expected_files: set[str]) -> None:
    if directory.is_symlink() or not directory.is_dir():
        raise ValueError(f"expected a package directory: {directory}")
    entries = sorted(directory.iterdir(), key=lambda path: path.name)
    names = [entry.name for entry in entries]
    if set(names) != expected_files or len(names) != len(expected_files):
        extra = sorted(set(names) - expected_files)
        missing = sorted(expected_files - set(names))
        raise ValueError(
            "unexpected or missing package files"
            + (f"; extra: {', '.join(extra)}" if extra else "")
            + (f"; missing: {', '.join(missing)}" if missing else "")
        )
    for entry in entries:
        if entry.is_symlink() or not entry.is_file():
            raise ValueError(f"expected a regular package file: {entry.name}")


def verify_package(
    directory: Path,
    *,
    version: str | None = None,
    canonical_models: dict[str, bytes] | None = None,
) -> dict:
    check_package_files(directory, {*MODELS, INVENTORY, MANIFEST})
    inventory_path = directory / INVENTORY
    manifest_path = directory / MANIFEST
    inventory = validate_inventory(read_json(inventory_path), version)
    manifest = validate_manifest(read_json(manifest_path), version)
    if inventory_path.read_bytes() != json_bytes(inventory):
        raise ValueError(f"{INVENTORY}: not in canonical JSON form")
    if manifest_path.read_bytes() != json_bytes(manifest):
        raise ValueError(f"{MANIFEST}: not in canonical JSON form")
    models: dict[str, bytes] = {}
    by_name = {entry["asset"]: entry for entry in manifest["models"]}
    for name in MODELS:
        data = (directory / name).read_bytes()
        entry = inventory["assets"][name]
        manifest_entry = by_name[name]
        if integrity(data) != entry or entry != {
            "sha256": manifest_entry["sha256"],
            "size": manifest_entry["size"],
        }:
            raise ValueError(f"wrong SHA-256 or byte size: {name}")
        models[name] = data
    if manifest["version"] != inventory["version"]:
        raise ValueError(f"{MANIFEST}: version differs from {INVENTORY}")
    validate_models(models)
    if canonical_models is not None:
        validate_models(canonical_models)
        if set(canonical_models) != set(MODELS):
            raise ValueError("canonical model set differs")
        for name in MODELS:
            if models[name] != canonical_models[name]:
                raise ValueError(f"{name}: asset differs from canonical traits/models bytes")
    return manifest


def stage(
    directory: Path,
    *,
    version: str | None = None,
    models: dict[str, bytes] | None = None,
    archive: bool = False,
) -> dict:
    version = validate_version(version if version is not None else repo_version())
    source = load_canonical_models() if models is None else models
    if set(source) != set(MODELS) or len(source) != len(MODELS):
        raise ValueError("expected exactly the canonical model set")
    normalized = {}
    for name in MODELS:
        validate_model_name(name)
        raw = source[name]
        if isinstance(raw, str):
            raw = raw.encode("utf-8")
        if not isinstance(raw, bytes):
            raise ValueError(f"{name}: model content must be bytes")
        normalized[name] = raw
    validate_models(normalized)
    with staged_files(directory, package_files(normalized, version)) as staged:
        manifest = verify_package(staged, version=version, canonical_models=normalized)
    if archive:
        archive_package(directory, version=version)
    return manifest


def release(directory: Path) -> dict:
    """Stage the registry v1 manifest and its canonical model assets."""
    models = load_canonical_models()
    validate_models(models)
    manifest = {
        "schemaVersion": 1,
        "name": PACKAGE_NAME,
        "authors": ["Smithplates contributors"],
        "description": f"Smithy {FEATURE.upper()} trait models for Smithplates",
        "version": repo_version(),
        "models": [
            {"asset": name, "sha256": integrity(models[name])["sha256"]}
            for name in MODELS
        ],
    }
    files = {**models, "rusty-smithy.json": json_bytes(manifest)}
    with staged_files(directory, files) as staged:
        check_package_files(staged, set(files))
        for name, data in files.items():
            if (staged / name).read_bytes() != data:
                raise ValueError(f"{name}: staged bytes differ from the expected release")
    return manifest


def archive_package(
    directory: Path,
    *,
    version: str | None = None,
    destination: Path | None = None,
    canonical_models: dict[str, bytes] | None = None,
) -> Path:
    canonical = load_canonical_models() if canonical_models is None else canonical_models
    manifest = verify_package(
        directory, version=version, canonical_models=canonical
    )
    version = manifest["version"]
    base = f"{PACKAGE_NAME}-{version}"
    target = destination or directory.parent / f"{base}.tar.gz"
    try:
        target_mode = target.lstat()
    except FileNotFoundError:
        pass
    else:
        if not stat.S_ISREG(target_mode.st_mode):
            raise ValueError(f"invalid archive destination: {target}")
    target.parent.mkdir(parents=True, exist_ok=True)
    files = {path.name: path.read_bytes() for path in sorted(directory.iterdir(), key=lambda p: p.name)}
    with target.open("wb") as raw, gzip.GzipFile(filename="", fileobj=raw, mode="wb", mtime=0) as gz:
        with tarfile.open(fileobj=gz, mode="w") as tar:
            for path in sorted(files):
                data = files[path]
                entry = tarfile.TarInfo(f"{base}/{path}")
                entry.size = len(data)
                entry.mode = 0o644
                entry.mtime = 0
                entry.uid = 0
                entry.gid = 0
                entry.uname = ""
                entry.gname = ""
                entry.type = tarfile.REGTYPE
                tar.addfile(entry, io.BytesIO(data))
    return target


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    stage_parser = commands.add_parser("stage", help="stage the internal model package")
    stage_parser.add_argument("directory", type=Path)
    stage_parser.add_argument("--version")
    stage_parser.add_argument("--archive", action="store_true")
    verify_parser = commands.add_parser("verify", help="verify a staged internal package")
    verify_parser.add_argument("directory", type=Path)
    verify_parser.add_argument("--version")
    release_parser = commands.add_parser("release", help="stage a registry v1 upload locally")
    release_parser.add_argument("directory", type=Path, metavar="OUTPUT_DIR")
    args = parser.parse_args(argv)
    try:
        if args.command == "stage":
            manifest = stage(args.directory, version=args.version, archive=args.archive)
            if args.archive:
                archive = args.directory.parent / f"{PACKAGE_NAME}-{manifest['version']}.tar.gz"
                print(f"Staged {PACKAGE_NAME} {manifest['version']} and {archive}")
            else:
                print(f"Staged {PACKAGE_NAME} {manifest['version']} in {args.directory}")
        elif args.command == "release":
            manifest = release(args.directory)
            print(f"Staged {PACKAGE_NAME} {manifest['version']} registry upload in {args.directory}")
        else:
            version = args.version or repo_version()
            manifest = verify_package(
                args.directory,
                version=version,
                canonical_models=load_canonical_models(),
            )
            print(
                f"Verified {PACKAGE_NAME} {manifest['version']}: "
                + ", ".join(entry["asset"] for entry in manifest["models"])
            )
    except (OSError, ValueError, tomllib.TOMLDecodeError) as error:
        raise SystemExit(f"Could not process {PACKAGE_NAME}: {error}") from error
    return 0


if __name__ == "__main__":
    sys.exit(main())
