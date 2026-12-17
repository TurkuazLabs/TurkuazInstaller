# Dosya Yolu: REPO_ROOT/rust/scripts/link_windows_sbom.py
# Amac: Ayni CI checkout'ina ait Windows EXE ve SBOM kanitlarini eslestirmek
# Modul - Python QA Tool
# Version: 0.1.0
# Aciklama: Imzasiz test kaniti; binary icerik analizi veya guven kokeni degildir
# Bagimli Oldugu Katman: QA | Security

import argparse
import hashlib
import json
from pathlib import Path
import re

PROFILES = {
    "cli": ("installer-cli", "installer", []),
    "setup-gui": ("setup-gui-stub", "setup-gui-stub", ["setup-gui"]),
    "setup-authoring-gui": ("setup-builder", "setup-builder", ["setup-authoring-gui"]),
}
TARGET = "x86_64-pc-windows-msvc"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def regular(path):
    # Reject local aliases, including Windows junctions, before reading.
    path = path.absolute()
    for entry in (path, *path.parents):
        require(not entry.is_symlink() and not getattr(entry, "is_junction", lambda: False)(),
                "Reparse or symbolic link in evidence path")
    require(path.is_file(), "Missing regular evidence file")
    return path


def digest(path):
    with regular(path).open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def text(path):
    return regular(path).read_text(encoding="utf-8-sig")


def read_json(path):
    return json.loads(text(path))


def canonical_hash(value, length):
    return isinstance(value, str) and re.fullmatch(f"[a-f0-9]{{{length}}}", value) is not None


def link(evidence_dir, artifact_root, sbom_root):
    evidence_path = evidence_dir / "build-evidence.json"
    inventory_path = evidence_dir / "test-artifact-inventory.json"
    evidence = read_json(evidence_path)
    inventory = read_json(inventory_path)
    require(evidence["schema_version"] == 1 and evidence["test_only"] is True
            and evidence["signed_attestation"] is False
            and evidence["evidence_type"] == "unsigned-ci-build-record", "Unexpected build evidence")
    require(digest(inventory_path) == evidence["inventory_sha256"], "Inventory digest mismatch")
    inputs = evidence["inputs"]
    checkout, source, lock = (inputs["checkout_commit"], inputs["source_commit"],
                              inputs["lockfile_sha256"])
    require(canonical_hash(checkout, 40) and canonical_hash(source, 40)
            and canonical_hash(lock, 64) and inputs["target"] == TARGET, "Invalid build identity")
    version = evidence["package_version"]
    require(isinstance(version, str) and re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version),
            "Invalid package version")
    require(inventory["schema_version"] == 1 and inventory["test_only"] is True
            and inventory["package_version"] == version
            and inventory["checkout_commit"] == checkout
            and inventory["source_commit"] == source, "Inventory identity mismatch")
    subjects = inventory["files"] + inventory["verification_tools"]
    require(len(subjects) == 11 and subjects == evidence["subjects"], "Subject inventory mismatch")
    identities = [(s["artifact"], s["path"]) for s in subjects]
    require(len(set(identities)) == len(identities), "Duplicate subject")
    profiles = evidence["build_profiles"]
    require(len(profiles) == len(PROFILES), "Unexpected profile count")
    mapped = []
    for profile, (artifact_kind, exe_kind, features) in PROFILES.items():
        artifact = f"turkuaz-{artifact_kind}-v{version}-windows-x64"
        exe = f"turkuaz-{exe_kind}-v{version}-windows-x64.exe"
        require([p for p in profiles if p["profile"] == profile] ==
                [{"profile": profile, "features": features, "artifact": artifact}],
                "Build profile mismatch")
        rows = [s for s in subjects if (s["artifact"], s["path"]) == (artifact, exe)]
        require(len(rows) == 1, "Missing or duplicate executable subject")
        row = rows[0]
        executable = regular(artifact_root / artifact / exe)
        actual_hash = digest(executable)
        require(canonical_hash(row["sha256"], 64) and actual_hash == row["sha256"]
                and type(row["size_bytes"]) is int and row["size_bytes"] > 0
                and executable.stat().st_size == row["size_bytes"], "Executable identity mismatch")
        directory = sbom_root / f"rust-dependency-sbom-{profile}"
        require(text(directory / "source-sha.txt").strip() == checkout, "SBOM checkout mismatch")
        require(text(directory / "lockfile-sha256.txt").split() == [lock, "rust/Cargo.lock"],
                "SBOM lockfile mismatch")
        require(text(directory / "target.txt").strip() == TARGET
                and text(directory / "profile.txt").strip() == profile, "SBOM profile mismatch")
        bom_path = directory / "installer.cdx.json"
        bom_hash = digest(bom_path)
        require(text(directory / "SHA256SUMS").split() == [bom_hash, "installer.cdx.json"],
                "SBOM digest mismatch")
        bom = read_json(bom_path)
        component = bom["metadata"]["component"]
        require(bom["bomFormat"] == "CycloneDX" and bom["specVersion"] == "1.5"
                and component["name"] == "turkuaz-installer" and component["version"] == version
                and bool(bom["components"]) and bool(bom["dependencies"]), "SBOM identity mismatch")
        mapped.append({
            "profile": profile, "artifact": artifact, "executable": exe,
            "executable_sha256": actual_hash, "executable_size_bytes": row["size_bytes"],
            "sbom_sha256": bom_hash, "sbom_components": len(bom["components"]),
            "sbom_generator": text(directory / "generator-version.txt").strip(),
        })
    return {
        "schema_version": 1, "test_only": True, "signed_attestation": False,
        "source_commit": source, "checkout_commit": checkout, "lockfile_sha256": lock,
        "package_version": version, "target": TARGET,
        "build_evidence_sha256": digest(evidence_path), "inventory_sha256": digest(inventory_path),
        "profiles": mapped,
        "scope": "Source graph linked to three verified test EXEs; not binary composition proof.",
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("evidence-dir", "artifact-root", "sbom-root", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    args = parser.parse_args()
    try:
        report = link(args.evidence_dir, args.artifact_root, args.sbom_root)
        # Never overwrite existing evidence.
        with args.output.open("x", encoding="utf-8") as stream:
            json.dump(report, stream, indent=2, sort_keys=True)
            stream.write("\n")
    except (OSError, ValueError, KeyError, TypeError) as error:
        parser.exit(1, f"SBOM linkage rejected: {error}\n")


if __name__ == "__main__":
    main()
