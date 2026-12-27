<!--
Dosya Yolu: REPO_ROOT/LICENSING.md
Amac: Proje kaynaklarinin MPL-2.0 kapsamini ve harici haklari tanimlar.
Modul - Markdown
Version: 1.0.0
Aciklama: MPL-2.0 lisans karari ve kaynak kapsami.
Bagimli Oldugu Katman: Documentation | Security
-->

# Source licensing

**Project-authored source code:** [Mozilla Public License 2.0](LICENSE) (SPDX: `MPL-2.0`). The maintainer approved this selection on 2026-12-28 for the TurkuazLabs project-owned original source. The root LICENSE and this scope notice identify the covered files; new or modified covered source files should carry the SPDX identifier using the language's valid comment syntax.

## Source notice (applies to covered files)

```text
SPDX-License-Identifier: MPL-2.0
This Source Code Form is subject to the terms of the Mozilla Public
License, v. 2.0. If a copy of the MPL was not distributed with this
file, You can obtain one at https://mozilla.org/MPL/2.0/.
```

A repository-level notice is used for this initial migration rather than rewriting every existing source file. Preserve it with the covered source.

## Covered source

Only original source code and build/configuration files for which TurkuazLabs has licensing authority, in the following areas:

- rust/crates/ (first-party Community Rust engine, Studio and CLI source).
- rust/examples/, rust/scripts/ and scripts/ (project-authored source/build tools).
- rust/ Cargo manifests and first-party contract configuration.
- Project-owned build/package manifests for these modules.

A third-party or upstream file, a file carrying other license terms, generated/vendor code, or a file with unclear ownership is excluded from this grant unless separately authorized. Its existing terms and notices remain authoritative. No proprietary or private code is made public by this decision. In particular, application payloads, customer packages, signing certificates/keys, separate Pro modules, external installers and bundled dependencies are not relicensed.

## Previous rights

The baseline `02836a513aa2a08ed06707b6dee87465b13d0250` did not contain a root open-source license. Public visibility by itself did not grant such a license.

## Distribution

Distribution of modified MPL-covered source files retains the MPL-2.0 terms. Recipients of executable distributions must be informed how to obtain the corresponding MPL-covered source for that build; independent modules may have different licenses where permitted by the MPL. The license does not grant trademark rights and does not change existing dependency or asset notices. Review source availability, SBOM/third-party notices and package contents for the exact release candidate before publishing.

Official license text and interpretation: [Mozilla MPL 2.0](https://www.mozilla.org/MPL/2.0/), [MPL FAQ](https://www.mozilla.org/MPL/2.0/FAQ/).
