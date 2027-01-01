#!/usr/bin/env python3
"""Exercise model-only package staging, schema checks and verification."""

import copy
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
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import model_package as package  # noqa: E402


VERSION = "1.2.3"
EXPECTED_MODELS = (
    "smithplates.codegen.sql.service.smithy",
    "smithplates.codegen.sql.smithy",
)


class PackageTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.canonical = package.load_canonical_models()
        self.assertEqual(tuple(package.MODELS), EXPECTED_MODELS)

    def staged(self, name="package", *, models=None, version=VERSION):
        directory = self.root / name
        package.stage(directory, version=version, models=models)
        return directory

    def rewrite_metadata(self, directory, models, version=VERSION):
        (directory / package.INVENTORY).write_bytes(
            package.json_bytes(package.expected_inventory(version, models))
        )
        (directory / package.MANIFEST).write_bytes(
            package.json_bytes(package.expected_manifest(version, models))
        )

    def test_stages_exact_canonical_models_sizes_digests_and_version(self):
        directory = self.staged()
        manifest = package.verify_package(
            directory, version=VERSION, canonical_models=self.canonical
        )
        self.assertEqual(manifest["schemaVersion"], 1)
        self.assertEqual(manifest["name"], "smithplates-sql-models")
        self.assertEqual(manifest["feature"], "sql")
        self.assertEqual(manifest["version"], VERSION)
        self.assertEqual(
            [entry["asset"] for entry in manifest["models"]], list(EXPECTED_MODELS)
        )
        inventory = package.read_json(directory / package.INVENTORY)
        self.assertEqual(
            set(inventory), {"schemaVersion", "feature", "version", "assets"}
        )
        self.assertEqual(inventory["schemaVersion"], 1)
        self.assertEqual(inventory["feature"], "sql")
        self.assertEqual(inventory["version"], VERSION)
        self.assertEqual(list(inventory["assets"]), list(EXPECTED_MODELS))
        self.assertEqual(
            sorted(path.name for path in directory.iterdir()),
            sorted([*EXPECTED_MODELS, package.INVENTORY, package.MANIFEST]),
        )
        for entry in manifest["models"]:
            name = entry["asset"]
            data = (directory / name).read_bytes()
            self.assertEqual(data, self.canonical[name])
            self.assertEqual(entry["size"], len(data))
            self.assertEqual(entry["size"], inventory["assets"][name]["size"])
            self.assertEqual(
                entry["sha256"], hashlib.sha256(data).hexdigest()
            )
            self.assertEqual(
                entry["sha256"], inventory["assets"][name]["sha256"]
            )
            if os.name != "nt":
                mode = stat.S_IMODE((directory / name).stat().st_mode)
                self.assertEqual(mode, 0o644)
                self.assertEqual(int((directory / name).stat().st_mtime), 0)
        for name in (package.INVENTORY, package.MANIFEST):
            path = directory / name
            if os.name != "nt":
                self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o644)
                self.assertEqual(int(path.stat().st_mtime), 0)
            self.assertEqual(
                path.read_text(encoding="utf-8"),
                json.dumps(package.read_json(path), indent=2, sort_keys=True) + "\n",
            )

    def test_stage_and_archive_are_deterministic(self):
        reversed_models = {
            name: self.canonical[name] for name in reversed(list(self.canonical))
        }
        first = self.staged("first", models=reversed_models)
        second = self.staged("second")
        for name in (package.INVENTORY, package.MANIFEST, *EXPECTED_MODELS):
            self.assertEqual((first / name).read_bytes(), (second / name).read_bytes())
            if os.name != "nt":
                self.assertEqual(
                    stat.S_IMODE((first / name).stat().st_mode),
                    stat.S_IMODE((second / name).stat().st_mode),
                )
        archive_one = package.archive_package(
            first, version=VERSION, destination=self.root / "one.tar.gz"
        )
        archive_two = package.archive_package(
            second, version=VERSION, destination=self.root / "two.tar.gz"
        )
        data = archive_one.read_bytes()
        self.assertEqual(data, archive_two.read_bytes())
        self.assertEqual(data[:4], b"\x1f\x8b\x08\x00")
        self.assertEqual(int.from_bytes(data[4:8], "little"), 0)
        expected_names = [
            f"smithplates-sql-models-{VERSION}/{name}"
            for name in sorted([*EXPECTED_MODELS, package.INVENTORY, package.MANIFEST])
        ]
        with tarfile.open(archive_one) as archive:
            self.assertEqual(archive.getnames(), expected_names)
            for member in archive.getmembers():
                self.assertTrue(member.isfile())
                self.assertEqual(member.mode, 0o644)
                self.assertEqual(member.mtime, 0)
                self.assertEqual((member.uid, member.gid), (0, 0))
                self.assertEqual((member.uname, member.gname), ("", ""))
                staged_name = member.name.split("/", 1)[1]
                self.assertEqual(
                    archive.extractfile(member).read(),
                    (second / staged_name).read_bytes(),
                )

    def test_release_stages_only_deterministic_registry_assets(self):
        first = self.root / "first"
        second = self.root / "second"
        first.mkdir()
        with redirect_stdout(None):
            self.assertEqual(package.main(["release", str(first)]), 0)
        reversed_models = dict(reversed(self.canonical.items()))
        with patch.object(package, "load_canonical_models", return_value=reversed_models):
            package.release(second)

        manifest = package.read_json(first / "rusty-smithy.json")
        self.assertEqual(
            set(manifest),
            {"schemaVersion", "name", "authors", "description", "version", "models"},
        )
        self.assertEqual(manifest["schemaVersion"], 1)
        self.assertEqual(manifest["name"], package.PACKAGE_NAME)
        self.assertEqual(manifest["authors"], ["Smithplates contributors"])
        self.assertTrue(manifest["description"].strip())
        self.assertEqual(manifest["version"], package.repo_version())
        self.assertEqual(
            manifest["models"],
            [
                {"asset": name, "sha256": hashlib.sha256(self.canonical[name]).hexdigest()}
                for name in EXPECTED_MODELS
            ],
        )
        files = {**self.canonical, "rusty-smithy.json": package.json_bytes(manifest)}
        self.assertEqual(set(self.root.iterdir()), {first, second})
        for directory in (first, second):
            self.assertEqual({p.name for p in directory.iterdir()}, set(files))
            for name, data in files.items():
                path = directory / name
                self.assertTrue(path.is_file() and not path.is_symlink())
                self.assertEqual(path.read_bytes(), data)
                if os.name != "nt":
                    self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o644)
                    self.assertEqual(path.stat().st_mtime, 0)

    def test_release_keeps_internal_packages_separate(self):
        directory = self.staged()
        with self.assertRaisesRegex(ValueError, "not empty"):
            package.release(directory)
        package.verify_package(directory, version=VERSION, canonical_models=self.canonical)
        upload = self.root / "upload"
        for args in (["--version", VERSION], ["--archive"]):
            with self.subTest(args=args), redirect_stderr(io.StringIO()):
                with self.assertRaises(SystemExit) as error:
                    package.main(["release", str(upload), *args])
                self.assertEqual(error.exception.code, 2)
        package.release(upload)
        with self.assertRaisesRegex(ValueError, "unexpected or missing"):
            package.verify_package(upload)

    def test_release_rejects_invalid_models_and_symlink_output(self):
        upload = self.root / "upload"
        invalid = {**self.canonical, EXPECTED_MODELS[0]: b""}
        with patch.object(package, "load_canonical_models", return_value=invalid):
            with self.assertRaisesRegex(ValueError, "Smithy.*version"):
                package.release(upload)
        self.assertFalse(upload.exists())
        target = self.root / "target"
        target.mkdir()
        upload.symlink_to(target, target_is_directory=True)
        with self.assertRaisesRegex(ValueError, "expected an output directory"):
            package.release(upload)
        self.assertEqual(list(target.iterdir()), [])

    def test_staging_preserves_empty_directory_mode_and_resets_mtime(self):
        for build in (package.stage, package.release):
            with self.subTest(build=build.__name__):
                output = self.root / build.__name__
                output.mkdir()
                output.chmod(0o750)
                build(output)
                if os.name != "nt":
                    self.assertEqual(stat.S_IMODE(output.stat().st_mode), 0o750)
                    self.assertEqual(output.stat().st_mtime, 0)

    def test_interrupted_and_corrupt_model_writes_are_never_published(self):
        write = Path.write_bytes

        def partial_write(path, data):
            if path.name != EXPECTED_MODELS[0]:
                return write(path, data)
            count = write(path, data[:1])
            if interrupted:
                raise OSError("interrupted model write")
            return count  # Verification must catch a silent short write.

        for build in (package.stage, package.release):
            for interrupted in (True, False):
                with self.subTest(build=build.__name__, interrupted=interrupted):
                    parent = self.root / f"{build.__name__}-{interrupted}"
                    output = parent / "package"
                    if not interrupted:
                        output.mkdir(parents=True)
                    with patch.object(Path, "write_bytes", partial_write):
                        with self.assertRaises(OSError if interrupted else ValueError):
                            build(output)
                    if interrupted:
                        self.assertEqual(list(parent.iterdir()), [])
                    else:
                        self.assertEqual(list(parent.iterdir()), [output])
                        self.assertEqual(list(output.iterdir()), [])

    def test_staging_rejects_destination_changes_at_rename(self):
        rename = os.rename
        target = self.root / "target"
        target.mkdir()

        def race(source, destination):
            # Install the competing entry after the last check, just before rename.
            if kind == "manifest":
                (output / manifest).write_bytes(b"first writer")
            elif kind == "symlink":
                output.symlink_to(target, target_is_directory=True)
            else:
                output.write_bytes(b"first writer")
            return rename(source, destination)

        for build, manifest in (
            (package.stage, package.MANIFEST),
            (package.release, "rusty-smithy.json"),
        ):
            for kind in ("manifest", "symlink", "file"):
                with self.subTest(build=build.__name__, kind=kind):
                    parent = self.root / f"{build.__name__}-{kind}"
                    output = parent / "package"
                    if kind == "manifest":
                        output.mkdir(parents=True)
                    with patch.object(os, "rename", race), self.assertRaises(ValueError):
                        build(output)
                    self.assertEqual(list(parent.iterdir()), [output])
                    if kind == "manifest":
                        self.assertEqual(list(output.iterdir()), [output / manifest])
                        self.assertEqual((output / manifest).read_bytes(), b"first writer")
                    elif kind == "symlink":
                        self.assertEqual(output.readlink(), target)
                        self.assertEqual(list(target.iterdir()), [])
                    else:
                        self.assertEqual(output.read_bytes(), b"first writer")

    def test_rejects_missing_extra_renamed_and_tampered_assets(self):
        cases = []
        missing = self.staged("missing")
        (missing / EXPECTED_MODELS[0]).unlink()
        cases.append((missing, "unexpected or missing"))

        extra = self.staged("extra")
        (extra / "extra.smithy").write_bytes(b"extra")
        cases.append((extra, "unexpected or missing"))

        junk = self.staged("junk")
        (junk / "README.txt").write_bytes(b"junk")
        cases.append((junk, "unexpected or missing"))

        renamed = self.staged("renamed")
        (renamed / EXPECTED_MODELS[0]).rename(renamed / "renamed.smithy")
        cases.append((renamed, "unexpected or missing"))

        tampered = self.staged("tampered")
        path = tampered / EXPECTED_MODELS[0]
        original = path.read_bytes()
        path.write_bytes(bytes([original[0] ^ 1]) + original[1:])
        cases.append((tampered, "SHA-256 or byte size"))

        symlink = self.staged("symlink")
        link = symlink / EXPECTED_MODELS[0]
        link.unlink()
        outside = self.root / f"{symlink.name}.smithy"
        outside.write_bytes(self.canonical[EXPECTED_MODELS[0]])
        link.symlink_to(outside)
        cases.append((symlink, "regular package file"))

        manifest = self.staged("manifest")
        path = manifest / package.MANIFEST
        document = package.read_json(path)
        document["models"][0]["sha256"] = "0" * 64
        path.write_bytes(package.json_bytes(document))
        cases.append((manifest, "SHA-256 or byte size"))

        for directory, message in cases:
            with self.subTest(directory=directory.name), self.assertRaisesRegex(
                ValueError, message
            ):
                package.verify_package(directory, version=VERSION)

    def test_canonical_bytes_check_rejects_consistent_rehashed_tamper(self):
        directory = self.staged()
        models = {
            name: (directory / name).read_bytes() for name in EXPECTED_MODELS
        }
        # Append whitespace so structural validation still accepts the model.
        models[EXPECTED_MODELS[-1]] += b"\n"
        (directory / EXPECTED_MODELS[-1]).write_bytes(models[EXPECTED_MODELS[-1]])
        self.rewrite_metadata(directory, models)
        package.verify_package(directory, version=VERSION)
        with self.assertRaisesRegex(ValueError, "canonical traits/models"):
            package.verify_package(
                directory, version=VERSION, canonical_models=self.canonical
            )
        archive = self.root / "tampered.tar.gz"
        with self.assertRaisesRegex(ValueError, "canonical traits/models"):
            package.archive_package(
                directory, version=VERSION, destination=archive
            )
        self.assertFalse(archive.exists())

    def test_rejects_fifo_archive_destination(self):
        if not hasattr(os, "mkfifo"):
            self.skipTest("POSIX FIFO not available")
        directory = self.staged()
        destination = self.root / "fifo.tar.gz"
        os.mkfifo(destination)
        with self.assertRaisesRegex(ValueError, "invalid archive destination"):
            package.archive_package(
                directory, version=VERSION, destination=destination
            )

    def test_rejects_duplicate_json_keys_and_unsafe_names(self):
        directory = self.staged()
        manifest = directory / package.MANIFEST
        original = manifest.read_text(encoding="utf-8")
        manifest.write_text('{"schemaVersion":1,' + original[1:], encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "duplicate JSON key"):
            package.verify_package(directory, version=VERSION)
        manifest.write_text(original, encoding="utf-8")

        inventory = directory / package.INVENTORY
        original = inventory.read_text(encoding="utf-8")
        inventory.write_text('{"schemaVersion":1,' + original[1:], encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "duplicate JSON key"):
            package.verify_package(directory, version=VERSION)
        inventory.write_text(original, encoding="utf-8")

        manifest.write_text(
            manifest.read_text(encoding="utf-8").replace(
                '"size":', '"size": 0, "size":', 1
            ),
            encoding="utf-8",
        )
        with self.assertRaisesRegex(ValueError, "duplicate JSON key"):
            package.verify_package(directory, version=VERSION)

        for name in (
            "",
            ".",
            "..",
            "../model.smithy",
            "models/model.smithy",
            "model\\bad.smithy",
            ".hidden.smithy",
            "model.txt",
            "model.smithy/extra",
            "/abs.smithy",
        ):
            with self.subTest(name=name), self.assertRaises(ValueError):
                package.validate_model_name(name)
        self.assertEqual(
            package.validate_model_name(EXPECTED_MODELS[0]), EXPECTED_MODELS[0]
        )

    def test_manifest_and_inventory_schema_validation(self):
        manifest = package.expected_manifest(VERSION, self.canonical)
        package.validate_manifest(manifest, VERSION)
        mutations = [
            lambda d: d.pop("schemaVersion"),
            lambda d: d.update(schemaVersion=True),
            lambda d: d.update(schemaVersion=2),
            lambda d: d.update(name="other-package"),
            lambda d: d.update(feature="http"),
            lambda d: d.update(version="01.2.3"),
            lambda d: d.update(version="1.2"),
            lambda d: d.update(version=123),
            lambda d: d.update(extra=True),
            lambda d: d["models"].pop(),
            lambda d: d["models"].append(copy.deepcopy(d["models"][0])),
            lambda d: d["models"].reverse(),
            lambda d: d["models"][0].update(asset="../model.smithy"),
            lambda d: d["models"][0].update(asset="other.smithy"),
            lambda d: d["models"][0].pop("size"),
            lambda d: d["models"][0].update(size=True),
            lambda d: d["models"][0].update(size=-1),
            lambda d: d["models"][0].update(sha256="A" * 64),
            lambda d: d["models"][0].update(sha256="0" * 63),
            lambda d: d["models"][0].update(extra="x"),
        ]
        for mutate in mutations:
            document = copy.deepcopy(manifest)
            mutate(document)
            with self.subTest(document=document), self.assertRaises(ValueError):
                package.validate_manifest(document, VERSION)
        with self.assertRaisesRegex(ValueError, "expected version"):
            package.validate_manifest(manifest, "1.2.4")

        inventory = package.expected_inventory(VERSION, self.canonical)
        package.validate_inventory(inventory, VERSION)
        mutations = [
            lambda d: d.pop("schemaVersion"),
            lambda d: d.update(schemaVersion=True),
            lambda d: d.update(schemaVersion=2),
            lambda d: d.update(feature="http"),
            lambda d: d.update(version="1..2"),
            lambda d: d.update(extra=True),
            lambda d: d["assets"].pop(EXPECTED_MODELS[0]),
            lambda d: d["assets"].update({"other.smithy": d["assets"][EXPECTED_MODELS[0]]}),
            lambda d: d["assets"][EXPECTED_MODELS[0]].update(size=True),
            lambda d: d["assets"][EXPECTED_MODELS[0]].update(size=-1),
            lambda d: d["assets"][EXPECTED_MODELS[0]].update(sha256="0" * 63),
            lambda d: d["assets"][EXPECTED_MODELS[0]].update(extra="x"),
        ]
        for mutate in mutations:
            document = copy.deepcopy(inventory)
            mutate(document)
            with self.subTest(document=document), self.assertRaises(ValueError):
                package.validate_inventory(document, VERSION)
        with self.assertRaisesRegex(ValueError, "expected version"):
            package.validate_inventory(inventory, "1.2.4")
        with self.assertRaisesRegex(ValueError, "invalid release version"):
            package.stage(self.root / "wrong-version", version="01.2.3")

    def test_model_structural_and_import_validation(self):
        package.validate_models(self.canonical)
        first = EXPECTED_MODELS[0]
        model_text = self.canonical[first].decode("utf-8")

        def changed(text):
            models = dict(self.canonical)
            models[first] = text.encode("utf-8")
            return models

        cases = [
            (
                changed(model_text.replace('$version: "2.0"', "")),
                "version",
            ),
            (
                changed(
                    model_text.replace(
                        f"namespace {package.NAMESPACE}", "namespace example.bad"
                    )
                ),
                "namespace",
            ),
            (changed(model_text + "\n{"), "delimiter|unclosed|unmatched"),
            (
                changed(
                    model_text.replace(
                        f"namespace {package.NAMESPACE}",
                        f"namespace {package.NAMESPACE}\nuse smithy.api#NoSuchTrait",
                    )
                ),
                "unknown smithy.api import",
            ),
            (
                changed(model_text + "\n@notDefinedTrait\nstructure ExtraShape {}\n"),
                "unresolved applied trait",
            ),
        ]
        shape_match = re.search(r"(?m)^structure\s+([A-Za-z_][A-Za-z0-9_]*)", model_text)
        self.assertIsNotNone(shape_match)
        shape_name = shape_match.group(1)
        cases.append(
            (
                changed(model_text + f"\nstructure {shape_name} {{}}\n"),
                "duplicate shape",
            )
        )
        cases.append(
            (
                changed(
                    model_text[: shape_match.start()]
                    + model_text[shape_match.start() :].replace(
                        f"structure {shape_name}", "structure RemovedCanonicalShape", 1
                    )
                ),
                "missing canonical shapes",
            )
        )
        models = dict(self.canonical)
        models.pop(first)
        cases.append((models, "exact model set|canonical model set"))
        models = dict(self.canonical)
        models["extra.smithy"] = b"$version: \"2.0\"\n"
        cases.append((models, "exact model set|canonical model set"))

        for models, message in cases:
            with self.subTest(message=message), self.assertRaisesRegex(
                ValueError, message
            ):
                package.validate_models(models)

    def test_ignores_fake_headers_in_comments_and_text_blocks(self):
        first = EXPECTED_MODELS[0]
        text = self.canonical[first].decode("utf-8")
        missing_version = text.replace('$version: "2.0"', "", 1)
        fake_version = (
            f'/*\n$version: "2.0"\nnamespace {package.NAMESPACE}\n*/\n'
            + missing_version
        )
        with self.assertRaisesRegex(ValueError, "version"):
            package.validate_models(
                {**self.canonical, first: fake_version.encode("utf-8")}
            )
        missing_namespace = text.replace(
            f"namespace {package.NAMESPACE}", "", 1
        )
        fake_namespace = (
            f"/*\nnamespace {package.NAMESPACE}\n*/\n" + missing_namespace
        )
        with self.assertRaisesRegex(ValueError, "namespace"):
            package.validate_models(
                {**self.canonical, first: fake_namespace.encode("utf-8")}
            )
        fake_use = text + '\n/*\nuse smithy.api#NoSuchTrait\n*/\n'
        package.validate_models(
            {**self.canonical, first: fake_use.encode("utf-8")}
        )
        fake_header_in_doc = (
            text
            + '\n/// documentation\n@documentation("""\n$version: "2.0"\n'
            + 'namespace example.bad\nuse smithy.api#NoSuchTrait\n""")\n'
            + "structure DocumentationProbe {}\n"
        )
        package.validate_models(
            {**self.canonical, first: fake_header_in_doc.encode("utf-8")}
        )

    def test_repository_version_matches_staged_version(self):
        version = package.repo_version()
        self.assertRegex(version, package.VERSION_PATTERN)
        directory = self.root / "repo-version"
        manifest = package.stage(directory, archive=False)
        self.assertEqual(manifest["version"], version)
        self.assertEqual(
            package.verify_package(
                directory,
                version=version,
                canonical_models=package.load_canonical_models(),
            )["version"],
            version,
        )
        self.assertEqual(
            package.expected_manifest(version, self.canonical)["version"], version
        )


if __name__ == "__main__":
    unittest.main()
