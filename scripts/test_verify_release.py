from contextlib import redirect_stdout
from io import StringIO
import json
import shutil
import tempfile
import unittest
from pathlib import Path
from uuid import uuid4
from zipfile import ZipFile

from test_desktop_session import verify as verify_session
from test_packaged_desktop import verify_drivers
from update_registry_manifests import update_aur_packages, update_flatpak_manifest
from verify_release import ARCHES, DRIVERS, PLATFORMS, digest, verify


class SourcePackages(unittest.TestCase):
    def test_source_and_build_options_match_the_release(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            linux = Path("packaging/linux")
            for folder in ("arch", "flatpak"):
                shutil.copytree(Path(__file__).resolve().parents[1] / linux / folder, root / linux / folder)
            manifest = root / linux / "flatpak/cd.cc.kosh.Kosh.yml"
            with self.assertRaises(ValueError):
                update_flatpak_manifest(root, "0.6.1", "main")
            for commit in ("a" * 40, "b" * 40):
                update_flatpak_manifest(root, "0.6.1", commit)
                text = manifest.read_text()
                self.assertIn(f"tag: v0.6.1\n        commit: '{commit}'", text)
                self.assertNotIn("type: dir", text)
                self.assertIn("cargo-sources.json", text)
            for version, bundled in (("0.5.7", False), ("0.6.1", True)):
                update_aur_packages(root, version, *["c" * 64] * 3)
                build = (root / linux / "arch/PKGBUILD").read_text()
                self.assertEqual("--features bundled" in build, bundled)


class PackagedDesktop(unittest.TestCase):
    def test_only_sqlite_included_and_all_other_engines_installable(self):
        optional = DRIVERS | {"mariadb", "valkey"}
        sqlite = dict(id="sqlite", included=True, package=False)
        records = [sqlite] + [dict(id=f, included=False, package=True) for f in optional]
        verify_drivers(records, "0.6.5")
        for engine in records:
            for field in ("included", "package"):
                broken = [dict(d) for d in records]
                broken[records.index(engine)][field] = not engine[field]
                with self.subTest(engine=engine["id"], field=field), self.assertRaises(ValueError):
                    verify_drivers(broken, "0.6.5")

    def test_rollback_registrations(self):
        old = {"clickhouse", "duckdb", "libsql", "mongodb", "postgresql", "redis",
               "valkey", "mysql", "mariadb", "sqlserver", "s3", "sqlite"}
        for version, builtin in (("0.6.3", {"mysql", "mariadb"}), ("0.6.4", {"sqlite"})):
            records = [dict(id=d, included=d in builtin, package=d not in builtin) for d in old]
            verify_drivers(records, version)
            with self.assertRaisesRegex(ValueError, "registrations"):
                verify_drivers(records, "0.6.5")

    def test_duplicated_engine_does_not_mask_a_missing_alias(self):
        records = [dict(id="sqlite", included=True, package=False)]
        records.extend(dict(id=f, included=False, package=True) for f in DRIVERS)
        with self.assertRaisesRegex(ValueError, "registrations"):
            verify_drivers(records + [records[1], records[1]], "0.6.5")


class SessionBudget(unittest.TestCase):
    def test_strict_decimal_limit(self):
        result = "KOSH_SESSION offline=50000000 combined={} samples=600"
        verify_session(result.format(149_999_999), True)
        for peak in (150_000_000, 150_000_001):
            with self.assertRaisesRegex(SystemExit, "150 MB"):
                verify_session(result.format(peak), True)

    def test_dedicated_workers_warn_at_target_and_stop_at_publication_threshold(self):
        result = "KOSH_SESSION offline=50000000 combined={} samples=600"
        for peak in (150_000_000, 499_999_999):
            with redirect_stdout(StringIO()) as log:
                verify_session(result.format(peak), True, "dedicated")
            self.assertIn("::warning::", log.getvalue())
        for peak in (500_000_000, 500_000_001):
            with self.assertRaisesRegex(SystemExit, "500 MB"):
                verify_session(result.format(peak), True, "dedicated")
        with redirect_stdout(StringIO()) as log:
            verify_session(result.format(500_000_000), False, "dedicated")
        self.assertIn("::warning::", log.getvalue())

    def test_incomplete_or_inconsistent_session_fails_even_in_rehearsal(self):
        result = "KOSH_SESSION offline=50000000 combined=60000000 samples=600"
        for output in ("", result + "\n" + result, result.replace("60000000", "1"),
                       result.replace("samples=600", "samples=1")):
            with self.assertRaises(ValueError):
                verify_session(output, False)


class ReleaseAssets(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.metadata = Path(temp.name)
        self.assets = self.metadata / "assets"
        self.assets.mkdir()
        for name in ("source.tar.gz", "source.zip", "universal.dmg", "universal.pkg",
                     "macos-universal.tar.gz", "x86_64-setup.exe"):
            (self.assets / f"Kosh-1.0.0-{name}").write_bytes(b"installer")
        for arch, win, deb in ARCHES:
            for name in (f"{arch}.msi", f"{arch}.msix", f"{arch}-windows.zip",
                         f"{arch}.AppImage", f"{arch}.flatpak", f"{arch}.rpm", f"{deb}.deb"):
                (self.assets / f"Kosh-1.0.0-{name}").write_bytes(b"installer")
            msi = self.assets / f"Kosh-1.0.0-{arch}.msi"
            metadata = dict(product_code="{" + str(uuid4()) + "}", msi=msi.name,
                            arch=win, file_arch=arch, sha256=digest(msi))
            (self.metadata / f"msi-metadata-{arch}.json").write_text(json.dumps(metadata))
            if win == "x64":
                with ZipFile(self.assets / "kosh.1.0.0.nupkg", "w") as package:
                    package.writestr("tools/chocolateyinstall.ps1",
                                     f"url64bit = '/download/v1.0.0/{msi.name}'\nchecksum64 = '{digest(msi)}'")
            for platform in PLATFORMS:
                target = f"{arch}-{platform}"
                ext = ".exe" if platform == "pc-windows-msvc" else ""
                if not ext:
                    (self.assets / f"Kosh-1.0.0-{target}.tar.gz").write_bytes(b"archive")
                index = {}
                for name in DRIVERS:
                    driver = self.assets / f"kosh-driver-{name}-1.0.0-{target}{ext}"
                    driver.write_bytes(b"driver")
                    index[name] = dict(asset=driver.name, bytes=6, sha256=digest(driver))
                (self.assets / f"kosh-drivers-1.0.0-{target}.json").write_text(json.dumps(index))

    def test_complete(self):
        verify("1.0.0", self.assets, self.metadata)

    def test_reject_previous_driver_set(self):
        path = next(self.assets.glob("kosh-drivers-*.json"))
        entries = json.loads(path.read_bytes())
        entries["sqlite"] = entries.pop("mysql")
        path.write_text(json.dumps(entries))
        with self.assertRaisesRegex(ValueError, "Unexpected driver list"):
            verify("1.0.0", self.assets, self.metadata)

    def test_corruption_or_omission(self):
        for pattern in ("*.msi", "kosh-driver-mysql-*.exe", "*.AppImage", "*.flatpak", "*.msix", "*.pkg", "*.json"):
            path = next(self.assets.glob(pattern))
            original = path.read_bytes()
            with self.subTest(pattern=pattern):
                if pattern.endswith((".msi", ".exe")):
                    path.write_bytes(b"x" * len(original))
                else:
                    path.unlink()
                with self.assertRaises(ValueError):
                    verify("1.0.0", self.assets, self.metadata)
            path.write_bytes(original)

    def test_reject_unexpected_file(self):
        (self.assets / "unlisted").touch()
        with self.assertRaisesRegex(ValueError, "Unexpected"):
            verify("1.0.0", self.assets, self.metadata)


if __name__ == "__main__":
    unittest.main()
