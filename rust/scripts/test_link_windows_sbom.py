# Dosya Yolu: REPO_ROOT/rust/scripts/test_link_windows_sbom.py
# Amac: SBOM ve EXE eslestirme kanitinin red sinirlarini test etmek
# Modul - Python Unit Tests
# Version: 0.1.0
# Aciklama: Yapay fixture; gercek Windows CI kaniti degildir
# Bagimli Oldugu Katman: QA

import hashlib
import json
from pathlib import Path
import tempfile
import unittest

from link_windows_sbom import PROFILES, TARGET, link


class LinkTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        root = Path(self.temp.name)
        self.evidence = root / "evidence"
        self.artifacts = root / "artifacts"
        self.sbom = root / "sbom"
        self.evidence.mkdir()
        self.checkout = "a" * 40
        self.lock = "b" * 64
        self.version = "0.2.24"
        records = []
        profiles = []
        for profile, (kind, exe_kind, features) in PROFILES.items():
            artifact = f"turkuaz-{kind}-v{self.version}-windows-x64"
            exe = f"turkuaz-{exe_kind}-v{self.version}-windows-x64.exe"
            file = self.artifacts / artifact / exe
            file.parent.mkdir(parents=True)
            data = profile.encode()
            file.write_bytes(data)
            records.append({"artifact": artifact, "path": exe, "size_bytes": len(data),
                            "sha256": hashlib.sha256(data).hexdigest()})
            profiles.append({"profile": profile, "artifact": artifact, "features": features})
            directory = self.sbom / f"rust-dependency-sbom-{profile}"
            directory.mkdir(parents=True)
            bom = {"bomFormat": "CycloneDX", "specVersion": "1.5",
                   "metadata": {"component": {"name": "turkuaz-installer", "version": self.version}},
                   "components": [{"name": "fixture"}], "dependencies": [{"ref": "fixture"}]}
            data = json.dumps(bom).encode()
            (directory / "installer.cdx.json").write_bytes(data)
            for name, value in {
                "source-sha.txt": self.checkout, "lockfile-sha256.txt": self.lock + "  rust/Cargo.lock",
                "target.txt": TARGET, "profile.txt": profile, "generator-version.txt": "fixture",
                "SHA256SUMS": hashlib.sha256(data).hexdigest() + "  installer.cdx.json",
            }.items():
                (directory / name).write_text(value, encoding="utf-8")
        extra = [{"artifact": "fixture", "path": str(i), "size_bytes": 1, "sha256": "c" * 64}
                 for i in range(8)]
        inventory = {"schema_version": 1, "test_only": True, "package_version": self.version,
                     "source_commit": self.checkout, "checkout_commit": self.checkout,
                     "files": records + extra[:5], "verification_tools": extra[5:]}
        data = json.dumps(inventory).encode()
        (self.evidence / "test-artifact-inventory.json").write_bytes(data)
        record = {"schema_version": 1, "test_only": True, "signed_attestation": False,
                  "evidence_type": "unsigned-ci-build-record", "package_version": self.version,
                  "inputs": {"checkout_commit": self.checkout, "source_commit": self.checkout,
                             "lockfile_sha256": self.lock, "target": TARGET},
                  "inventory_sha256": hashlib.sha256(data).hexdigest(),
                  "subjects": records + extra, "build_profiles": profiles}
        (self.evidence / "build-evidence.json").write_text(json.dumps(record), encoding="utf-8")

    def run_link(self):
        return link(self.evidence, self.artifacts, self.sbom)

    def test_exact_profiles(self):
        report = self.run_link()
        self.assertEqual(len(report["profiles"]), 3)
        self.assertFalse(report["signed_attestation"])

    def test_same_length_executable_change(self):
        exe = next(self.artifacts.glob("*installer-cli*/*.exe"))
        exe.write_bytes(b"bad")
        with self.assertRaisesRegex(ValueError, "Executable identity mismatch"):
            self.run_link()

    def test_other_checkout(self):
        (self.sbom / "rust-dependency-sbom-cli/source-sha.txt").write_text("d" * 40)
        with self.assertRaisesRegex(ValueError, "SBOM checkout mismatch"):
            self.run_link()

    def test_other_lockfile(self):
        (self.sbom / "rust-dependency-sbom-cli/lockfile-sha256.txt").write_text("d" * 64 + "  rust/Cargo.lock")
        with self.assertRaisesRegex(ValueError, "SBOM lockfile mismatch"):
            self.run_link()

    def test_other_profile(self):
        (self.sbom / "rust-dependency-sbom-cli/profile.txt").write_text("setup-gui")
        with self.assertRaisesRegex(ValueError, "SBOM profile mismatch"):
            self.run_link()

    def test_changed_bom(self):
        file = self.sbom / "rust-dependency-sbom-cli/installer.cdx.json"
        file.write_bytes(file.read_bytes() + b" ")
        with self.assertRaisesRegex(ValueError, "SBOM digest mismatch"):
            self.run_link()

    def test_changed_inventory(self):
        file = self.evidence / "test-artifact-inventory.json"
        file.write_bytes(file.read_bytes() + b" ")
        with self.assertRaisesRegex(ValueError, "Inventory digest mismatch"):
            self.run_link()


if __name__ == "__main__":
    unittest.main()
