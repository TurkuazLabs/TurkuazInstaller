<!--
Dosya Yolu: REPO_ROOT/rust/INSTALL_WORKFLOW.md
Amac: Verified full package install ve forward update orkestrasyon sözleşmesini açıklamak
Modul - Markdown Specification
Version: 0.2.34
Aciklama: Kilit, stage, etkin deployment ve kurulu state adımlarının sırasını kaydeder
Bagimli Oldugu Katman: Service | Documentation
-->

# Install Workflow

Status: implementation draft. The Rust service wires verified full packages into first-install, forward-update, and policy-gated rollback operations. The development CLI exposes install, update, same-version repair, and policy-gated rollback. This is not a production installer.

## Inputs

The caller supplies a `VerifiedArtifact`, a typed `PackageRelease`, operation type, requested target path, and package extraction limits. The descriptor must equal the signed release artifact descriptor. The artifact token is produced by the existing artifact-validation layer after exact size, digest, and applicable Authenticode checks.

## Operation sequence

1. Acquire the package-scoped OS file lock.
2. Read installed state and current deployment. For install both must be absent. For update both must exist and identify the same version.
3. For update, require the target path to remain the same and the new SemVer precedence to be higher.
4. Write the operation journal checkpoint, then extract the verified archive into a unique staging directory.
5. Copy the staged files to a new immutable version directory and atomically switch the active record.
6. Persist installed state.
7. If state persistence fails, restore the former active version; for a first install remove the active record. Return a distinct compensation failure if the restore also fails.
8. Remove the temporary stage on both success and failure, then complete the operation context.

Signed install, update, repair, rollback and uninstall require a journal repository and successful initial and pre-apply checkpoints under the package lock. Pending journals cannot be overwritten. On pre-apply checkpoint failure, staging is cleaned best-effort and deployment mutation does not begin. The later SavingState marker remains best-effort: the previously persisted Applying marker supports recovery and existing state compensation. A committed operation with a completion or deletion failure returns a distinct recovery-required error; the last checkpoint is not deliberately deleted after a failed completion write. These are I/O failure guards, not a proof of power-loss durability (directory metadata flush and interruption testing remain open). The CLI retains an explicit recovery command for manual use. Online install/update/repair/rollback and verified offline bundle operations check for a pending journal after verifying the incoming signed release and artifact when applicable, then run conservative recovery before starting the requested operation. The CLI also checks and recovers before `launch`, `verify`, `uninstall`, and each `list` entry backed by installed state with a known target path. On a no-argument launch, CLI and GUI startup scan the default data root's canonical journal files and attempt conservative recovery using each recorded target. A malformed or ambiguous record blocks the GUI or stops CLI startup. A custom data root is checked by the per-package preflight when an operation is selected. A missing journal with mismatched state or an ambiguous first-install state fails closed and may require manual recovery.

## Repair

The repair method requires installed state and active deployment to agree on package, version, and target path. The caller supplies the signed release and verified artifact for that exact installed version. The workflow stages a fresh package copy in a unique immutable deployment directory, writes its inventory, and atomically updates the active record. The previous rollback hint is preserved. A crash before pointer replacement leaves the old deployment active; after replacement, the complete repaired deployment is active. An interrupted repair journal can be cleared by explicit recovery and the repair safely retried.

## Rollback

The service rollback method requires the caller to provide the signed current release policy. It selects the previous version recorded in active.json, updates installed state, and restores the former active version if state persistence fails. The CLI exposes this operation when given the signed manifest for the currently installed version. It can move one recorded activation at a time; release history is not implemented. A no-argument launch scans the default journal root and attempts conservative recovery for each record; custom data roots still rely on per-package preflight.

## Current limits

- Install, forward Update, same-version Repair, and policy-gated rollback are supported by the development CLI and service.
- The package must be a full `.tzpkg`; delta application is not wired. Releases declaring prerequisites, Windows integration actions, or preserved paths are rejected until those adapters are implemented.
- The deployment directory is selected by caller configuration. The workflow records the requested target path in installed state, but does not create shortcuts or a stable launch entry.
- Prerequisite checks/installers and Windows registry/shortcut integration remain future work. On no-argument launch, the GUI shows startup recovery results and blocks new setup if recovery is ambiguous; custom data roots are checked per package operation.
- The Windows CLI CI artifact is a development binary, not the Turkuaz setup.
- CI also creates an ephemeral Windows test certificate, verifies a detached CMS-signed offline bundle, runs install/update/launch/tamper detection/repair/rollback/uninstall, builds the single Rust primary setup, Authenticode-signs the self-extracting primary with the test certificate, and installs from that signed executable. Acceptance with the production publisher certificate and on a clean end-user VM remains unrun.

## Journal storage fault regression

The existing Windows signed offline lifecycle smoke uses an isolated temporary data root to replace the journal directory temporarily with a regular file. For each install, update, repair, rollback and uninstall command it requires a nonzero exit with a journal-related diagnostic, compares target and installed-state file names, lengths and SHA-256 hashes, restores journal storage and runs the original successful lifecycle operation. This exercises the CLI and service boundary; rejection may occur in CLI recovery preflight, so it is not proof that every individual post-start write failure or power-loss point is covered. No real disk filling, ACL changes or user data are involved.

## Recovery boundary regression

A package-specific uninstall quarantine blocks new signed workflow operations under the package lock. Recovery refuses orphan quarantine, quarantine paired with a different operation, and uninstall quarantine whose journal phase does not authorize mutation. Windows signed smoke constructs a post-activation/pre-state update boundary and a post-quarantine/pre-state-delete uninstall boundary from real signed test deployments. It checks rejection of incompatible phases, successful recovery with Applying, journal cleanup, repeated recovery and unmanaged file preservation. These are synthetic on-disk interruption states, not actual process termination or power-loss tests. Local records remain unauthenticated and require a trusted data root.

## Journal publication durability

Journal writes reject oversized JSON before creating a temporary file. The existing file is flushed before publication; Windows uses same-directory MoveFileExW with REPLACE_EXISTING and WRITE_THROUGH (as in deployment activation), and Unix syncs the containing directory after rename and deletion. A post-rename sync error is a failed required checkpoint even if the new record is visible. This does not guarantee fresh ancestor directory durability, Windows deletion durability, storage hardware power-loss behavior or an atomic transaction spanning deployment and installed state. Regression tests verify replacement and preservation after oversized writes; physical interruption acceptance remains open.

## State write compensation

A failed update or rollback state write restores the exact prior active snapshot (including previous version/directory and entry points), not a fresh activation that would place the failed candidate in rollback history. Windows signed smoke holds a read-only state handle without delete sharing to induce real state replacement/deletion failure during update, rollback and uninstall. It checks the diagnostic, prior state and active JSON hashes, Failed journal, recovery, active deployment verification and unmanaged sentinel. An inactive published candidate can remain after failure; the same signed update is now retried using a fresh unique directory and independent inventory. Existing bytes are not reused or deleted. The trusted root and package lock remain assumptions; post-write ambiguous storage failures and physical power-loss acceptance remain separate.

## Same-version retry after failed activation commit

When the canonical version directory already exists but that version is not active, a fresh verified stage is published to a unique retry directory with its own integrity inventory. The active version cannot be republished through this path; use repair instead. A non-directory canonical publication is rejected. Existing inactive bytes and inventories are preserved. Windows smoke locks installed state during a signed update, restores the old active snapshot, deliberately changes the inactive release file, then retries the exact signed update and verifies the new active directory and old file hash. Automatic garbage collection, bounded retention, and a real power-loss test remain separate gates. The deployment root must be trusted and the package lock held.

## Read-only retention plan

Run `turkuaz-installer retention-plan --package-id ID --target DIR --data-root DIR` to classify direct version-root entries as active, rollback, inactive-unverified or unknown. The command requires the package lock, consistent verified active state and no pending journal or uninstall quarantine. It does not automatically recover a journal, traverse inactive payloads, estimate reclaimable space or delete anything. Inactive entries are not proven disposable; this is a bounded 1024-entry diagnostic, not an automatic garbage collector. Windows signed smoke checks all four roles, byte preservation and refusal to clear a pending journal. Explicit ownership proof, running-process detection, deletion policy and retention limits remain future gates.

## Inactive publication audit and rollback preflight

Retention planning accepts optional paired `--audit-key KEY --audit-version SEMVER` arguments. It audits one inactive direct entry against its bounded local inventory, checks package and version identity, rejects unsafe paths and reparse points, and compares file names, sizes and SHA-256. Active and rollback entries are not accepted by this audit. Rollback activation separately verifies its selected publication before replacing active.json. Windows smoke checks intact and tampered inactive audits plus tampered rollback rejection. These checks are not cryptographic publisher ownership proof: local inventories are not signed, empty directories and runtime file use are not established, and a trusted root and package lock remain assumptions. No deletion is performed.

## Inactive binary usage audit (Windows)

The selected inactive publication audit reuses the package engine Restart Manager query after verifying its full inventory. It checks verified executable/module extensions (EXE, DLL, COM, OCX), with a 4096-resource bound; a reported running resource or query failure rejects the audit. It never stops an application or authorizes deletion. Linux and other platforms report usage detection as unavailable. The signed Windows smoke starts only an isolated inactive fixture, checks rejection and unchanged files while it runs, then closes that test fixture and retries. This is a point-in-time binary usage query, not a guarantee that all open files or later process launches are excluded. Local ownership proof, handle-pinned removal and deletion policy remain separate.

## Independent signed inactive audit

Use the existing retention audit key/version options plus paired `--audit-bundle FILE.tzsetup --audit-trust-store POLICY.yaml`. The CLI holds the package lock, validates the detached signed manifest with the selected trust policy, verifies the artifact descriptor and extracts a bounded package stage into a disposable data-root directory. The selected inactive publication must match both its local inventory and the independent signed payload's file paths, sizes and SHA-256 values. The temporary extraction is removed on normal scope exit. Windows smoke proves that an intact publication matches and that a locally consistent but modified payload/inventory is rejected by the signed comparison. This is evidence of content equivalence to the supplied trusted package, not proof of historical installation ownership or deletion authority; empty directories, hard-link identity, handle-pinned removal, runtime races, cleanup after abrupt exit and publisher trust selection remain separate. No automatic deletion is enabled.

## Windows signed audit handle preflight

After independent signed content and Restart Manager checks, the Windows signed audit attempts DELETE + read access to every verified payload file, denies write and delete sharing, rejects reparse paths, checks the file object's size and SHA-256 and retains all handles until the bounded 1024-file preflight returns. It never calls file disposition or deletes content. Windows smoke holds an ordinary data file open without delete sharing, requires rejection without mutation and repeats successfully after releasing the handle. This is a diagnostic, not a deletion transaction: handles are released at return, ancestors are checked but not pinned, hard-link ownership is not established, and process/file races after return remain possible. Larger publications fail closed. Automatic cleanup remains disabled.

## Retention directory pinning and hard-link rejection

Windows signed preflight pins ancestors from volume root to each payload parent using directory handles without delete sharing; reparse points are rejected on opened directory objects. A separate 4096-directory limit bounds the handles. Every verified file is checked through GetFileInformationByHandle for exactly one hard link. Windows package-engine regression checks directory rename refusal until pins are released, and signed smoke checks an external hard link is rejected with both names intact. These are preflight restrictions, not a deletion transaction; directory metadata write sharing remains permitted, and all handles are released on return. No ownership receipt is created and automatic cleanup is disabled. The three rustfmt diagnostics from CI #48278640393 were also applied to this branch.

## Retention cleanup recovery boundary (reserved, no mutating command)

Operation number 5 is reserved for RetentionCleanup; existing numeric operation values 0 through 4 remain unchanged. Current recovery deliberately refuses all phases of this operation, including Completed, and preserves the record. The generic recovery code must not treat matching active and installed versions as evidence of cleanup completion. Older readers reject the unknown operation number. Windows smoke creates synthetic records for Started, Applying, Completed and Failed, checks explicit recovery and automatic verify recovery refusal, and compares journal and managed-state hashes. Only the isolated test harness removes these records. No production writer or deletion path is enabled.

### Required contract before enabling cleanup

- Acquire the existing package lock, reject pending journals and quarantine, validate installed target and protected active/rollback identities; do not accept arbitrary filesystem paths.
- Bind the cleanup intent to an exact inactive directory key, package/version, signed artifact digest and trusted publisher policy, canonical target, expected file inventory digest and unique operation ID. Do not reuse the generic version field as a directory identifier.
- Persist a durable complete intent before mutation. Keep directory and verified file handles live through the mutation; use exact-handle disposition only, never recursive directory deletion. Unknown content and nonempty directories must survive. Recheck protected identities and link counts immediately before disposition.
- Persist per-file progress or a recoverable monotonic transaction boundary; interrupted cleanup must revalidate remaining objects against signed evidence. Missing or ambiguous evidence blocks replay. Do not infer success solely from absence of a path, and never reconstruct or activate a partially removed publication.
- Preserve the journal on any ambiguous I/O outcome. Complete only after verifiable final state and inventory handling, then remove the journal with existing required completion semantics. No automatic process termination, reboot or silent cleanup.
- Acceptance requires actual locked-file, late replacement, hard-link, unknown-content, partial disposition and process termination scenarios, including idempotent recovery and unchanged active/rollback/user bytes. Physical power-loss and Windows filesystem semantics require separate acceptance.

These are planned transaction requirements; the operation reservation and recovery refusal are implemented, but intent storage, per-file progress and disposal/recovery are not yet implemented.

## Directory share-access correction

CI #48328851851 rejected the metadata-only directory pin: rename succeeded while the handle was live. The pin now requests FILE_LIST_DIRECTORY together with FILE_READ_ATTRIBUTES, while continuing to omit FILE_SHARE_DELETE. The original rename-refusal regression is preserved without weakening its assertion. Three observed rustfmt diagnostics are applied verbatim. The new access mask still needs independent Windows CI; no deletion is enabled.

## Durable retention plan contract (repository only)

The reserved cleanup journal can now carry a validated optional RetentionPlan. The same bounded atomic journal publication stores package/operation/version/target identity, protected active and rollback keys, signed artifact, trust policy and inventory SHA-256, ordered file paths and digests, a confirmed prefix and one outstanding disposition intent. The dedicated checkpoint writer requires an existing matching intent or a fresh Started plan under the package lock; it rejects identity changes, skipped progress, and invalid phase transitions. A pending disposition must remain ambiguous until independent evidence establishes its result. Completed is accepted only after every file is confirmed. Existing journals without the optional field remain readable, including reserved synthetic records, which generic recovery still refuses. The initial plan format conservatively restricts paths to ASCII and 1024 files, and the existing 1 MiB serialized bound still applies. Digests are caller-supplied bindings, not authenticated merely by serialization. No production caller writes a plan or performs deletion; ownership proof, exact-handle execution, outcome verification and recovery remain open. Unit regression covers persisted intent, skipped checkpoint refusal, premature completion and regression refusal.

CI #48343008311 passed formatting, workspace compile and Clippy but failed the operation-number roundtrip: the persisted decoder lacked value 5. Restore the explicit mapping and keep the original regression. The plan checkpoint regression also exercises the decoder; no test result is claimed for this branch yet.

## Verified cleanup plan preview

The signed audit accepts `--preview-cleanup YES` only together with the signed bundle, trust policy, directory key and version. It snapshots the bounded operator policy into the isolated audit extraction, uses that copy for verification and hashes its exact bytes. The preview binds the signed artifact digest, verified ordered file list and protected active/rollback directory keys to the retention plan. It checks the active pointer again and prints only file count and deterministic compact JSON plan SHA-256. The preview has a conservative 900 KiB compact representation limit; the actual journal still has its separate 1 MiB pretty-serialized bound. This is not a persistent transaction or deletion authority. Generic journal save/delete now refuse to overwrite or erase an existing retention cleanup record. Windows smoke repeats the preview and checks the digest and unchanged managed bytes, absence of a journal, and refusal without signed evidence. New tests are not yet verified. Future execution needs a fresh audit, verified historical ownership, and durable checkpoint handling with live pins.

## Retention inventory digest enforcement

The journal and preview now share the same ordered compact JSON file-list digest routine. Plan validation recomputes the SHA-256 after bounded path, count and size validation, both before publication and when decoding a stored checkpoint. A changed file list with a stale digest is rejected. The regression modifies the stored size field, verifies read, checkpoint and deletion refusal, then restores the isolated fixture and continues the original monotonic progress checks. This is consistency protection against corruption, not authentication against an attacker who can rewrite both the plan and its digest. Revalidation against independent signed evidence remains mandatory before any future execution. No production cleanup writer or deletion is enabled.

## CI artifact discovery completeness

CI #48354727185 uploaded the four-file verifier kit successfully (artifact 16309222655), but the immediate download listing contained only five of six expected artifacts and omitted that kit. The Windows lifecycle, journal and receipt tests succeeded before this failure. The workflow now checks the six expected downloaded directories, moves an incomplete first download to a separate diagnostic root, waits five seconds and retries discovery once into the original fresh root. All six directories are mandatory after the retry. Existing source-script hashes, independent inventory, downloaded byte hashes and tamper tests remain unchanged and mandatory; a hash mismatch never triggers a retry or a fallback to local files. A persistent missing artifact fails CI. This is a bounded mitigation for observed incomplete discovery, not proof of a platform incident or a successful new run.

## Windows file-object identity capture

The Windows signed preflight now obtains FILE_ID_INFO (64-bit volume serial and 128-bit file ID) from each open verified file handle after the single-link check. Duplicate and unavailable identities fail closed. The existing count-only API remains compatible and the new API returns ordered identity strings. The isolated Windows regression keeps the original object alive while creating a byte-identical replacement, verifies different object identities, and restores the original. File IDs can be reused over time, so this is observation rather than historic ownership proof. Plan binding, directory identity, actual disposition and recovery remain separate. No cleanup execution is enabled. CI verification is pending.

## Windows identity-bound plan preview and checkpoints

Audited retention file evidence now carries the observed Windows object identity separately from the existing content-only deployment inventory, whose JSON format is unchanged. The ordered file-list digest and the preview digest bind this identity. Plans reject mixed, malformed or duplicate identities; durable checkpoints require all files to have an identity. Non-Windows read-only previews can omit them. The Windows signed smoke adds an isolated byte-identical replacement case, keeping the original object alive outside the publication, and requires a changed preview hash with identical managed bytes; restoring the original object must restore the preview. IDs can be reused after deletion; these observations do not establish historical ownership or protect against all path changes after the handles close. Directory identity, execution-time revalidation, durable disposition and outcome evidence are still required. No production cleanup writer, deletion or replay is enabled. New tests await CI.

## Live Windows retention guard

The package engine now exposes an opaque read-only PinnedWindowsRetention guard. It retains the already verified file handles and ancestor directory handles for its lifetime and records the publication root's FILE_ID_INFO alongside the ordered file identities. The existing audit APIs still release the guard before returning their count or IDs. Callers can keep the new guard alive across additional validation without gaining a disposition API. A Windows regression exercises rename and write refusal while the guard is alive, distinguishes a byte-identical replacement root and restores the original object. The root ID is not yet included in the durable journal or preview. This is not a guarantee against all metadata or namespace races, historical ownership is not established, and no file deletion is enabled. CI has not run on this change.

## Publication root identity and live preview guard

The signed audit can return an owned AuditedRetentionPublication that retains the verified Windows guard while the caller checks the active pointer and builds the preview. Its observed root directory ID is included in the serialized plan identity. Plans require consistent root and file identities, reject malformed IDs, file/root collisions and cross-volume evidence; durable plans without Windows identity evidence remain refused. The existing count/file-list APIs still release their guard on return and the legacy deployment content inventory is unchanged. Linux previews remain read-only without Windows identities. No disposition API or production journal writer is enabled. Root identity is evidence of the observed object, not historical ownership. The new binding awaits independent CI; active/rollback object identity and execution-time recovery remain open.

## Protected active and rollback root identities

The live Windows retention guard can also pin protected sibling publication roots without opening their payloads, so a running protected application need not exit. The signed preview pins the active and optional rollback roots before rechecking the active pointer and constructing the plan. The plan binds all observed root identities, rejects missing, duplicate, cross-volume and file/root-alias identities, and rejects a changed protected identity at checkpoint comparison. Non-Windows previews have no Windows identities. New Windows and portable unit regressions exercise sibling rename refusal, user-file write preservation, alias refusal and protected identity changes. Root pins do not authenticate historical ownership, freeze active/rollback file contents or exclude all metadata changes. No production journal writer or deletion is enabled; this change is not yet CI verified.

## UAC process smoke diagnostic boundary

CI #48362883969 failed the existing first consent-smuggling process scenario because the test process had not exited after 15 seconds; four UAC parser/argument tests passed. The cause of the process timeout was not established, and later retention Windows tests were skipped. The negative process smoke now records the executable hash, scenario start, elapsed time and exit code, permits a bounded 45-second process exit window and bounds stderr collection. On timeout it attempts to stop only the isolated test process tree, collects available diagnostics and still fails unconditionally. Nonzero exit and the exact expected rejection substring remain mandatory. No runtime UAC policy, consent handling or parser behavior is changed. This diagnostic adjustment requires new CI; no passing result is claimed.

## Retention acceptance boundary and next release gates

The successful prior reference is c7f6d06 (CI #48360711479). In CI #48365481716 for 89ee017, the UAC process rejection, journal, operation-context and Windows local receipt test steps completed successfully. The signed lifecycle and artifact roundtrip were still pending at observation; Linux stopped at rustfmt. Commit 360bba2 applies all five reported formatting hunks, with no behavior change. Require a new exact-head full CI result before promotion.

The release candidate retention feature is read-only. A matching signed package, local inventory, observed file ID and live directory guard do not independently establish historical ownership. Do not treat the preview digest as consent or as a deletion authorization. Automatic destructive cleanup remains an independent acceptance gate, not a prerequisite for testing the read-only candidate.

Before enabling cleanup, require all of the following:

- Independently validated publication ownership, bound to package, release, canonical target and original publication object identities; reject unproven legacy publications.
- Fresh signed evidence, protected root identities and live same-object verification under the package lock; reject ambiguous paths, changed state, unexpected entries, unsupported filesystems and concurrent use.
- Explicit operation-specific approval bound to exact immutable plan identity; no approval inherited from an audit or previous operation.
- Durable intent before each exact-handle disposition and independently checked outcome before advancing; never infer completion merely from a missing path.
- Fault injection at every checkpoint and disposition boundary, including process interruption, ambiguous outcomes, replacements and storage failures; preserve unknown files, active and rollback publications.
- Recovery must refuse ambiguous evidence and must never fall back to recursive deletion. A persistent retention record cannot be cleared by ordinary recovery.
- Real Windows 10/11 acceptance with supported storage and running applications, followed by separate approval for any production release.

In parallel with retention acceptance, the non-destructive release candidate can be evaluated for signed Windows integrations, publisher Authenticode/timestamp verification, manual setup/uninstall UI acceptance and the TurkuazOffice pilot. No merge, release or destructive implementation is authorized by this checklist.

## Signed Windows integration lexical preflight (issue #64)

Harden the existing domain models before enabling signed runtime adapters. Shortcut and protocol executable targets reject empty segments, traversal, Windows device names, trailing dots/spaces, ADS/invalid characters, control characters and conservative tilde/short-name ambiguity; paths are bounded and backslashes normalized. Protocol schemes are ASCII only; distinct shortcut IDs cannot claim the same case-folded name in one location. Same display name across Desktop and Start Menu remains allowed. These checks are deliberately conservative, may reject previously accepted ambiguous manifests, and are not a substitute for actual filesystem identity, ownership, reserved protocol collision and reparse checks. Existing signed workflow fail-closed gates remain unchanged. No registry, shortcut or external installer action is enabled. Unit regressions await CI.

## Read-only signed integration target evidence

The package engine exposes a separate inspection API for a PackageStage and matching release identity. It resolves each manifest shortcut/protocol EXE by exact stored path components, rejects missing, nonregular and linked/reparse files or directories, bounds the unique target sizes, and hashes the file content once per exact target. Evidence is deterministically ordered and does not write shortcuts or registry values. This stage identity comparison is not a replacement for signed manifest/artifact verification; later callers must keep the verified release chain and revalidate published targets with live handles. Path/open races are not solved by this read-only inspector. Added unit regressions for missing, wrong-case, directory, shared and linked targets. Signed workflow rejection remains in effect until ownership and lifecycle integration exist. CI pending.

## Signed shortcut receipt evidence (issue #64)

A bounded typed JSON receipt binds recorded shortcuts to the exact package, version, artifact digest and independently verified manifest shortcut actions. It stores logical action ID, name, location and relative EXE target rather than absolute shortcut paths, plus target and shortcut content digests. Unknown fields, mismatched actions and duplicate IDs are refused. The pure observation classifier distinguishes vacant, foreign, missing, matching and changed bytes; a byte match never authorizes an overwrite or removal. The local receipt can be forged and is not a historical ownership guarantee; actual Known Folder resolution, object identity, pinned handles, atomic persistence and transaction recovery remain independent gates. Explicit Windows CI steps exercise the domain, target inspector and receipt tests; the signed runtime continues to reject all integration actions until the full lifecycle is accepted. No shortcut/registry writes are enabled.

## Live shortcut object evidence

The Windows-only shortcut inspector opens the logical .lnk name beneath a caller-resolved Known Folder without write or DELETE access, pins its ancestor directories, denies write/delete sharing on the file, rejects reparse points and multiple hard links, and captures its content digest and Windows file object identity on the same live handle. The optional object identity is validated when decoding a receipt; a legacy byte-only match stays a byte-only match. A new regression keeps the original object alive while replacing its path with identical bytes and expects RecordedObjectChanged, then rejects a hard-linked file. This is evidence only: no ShellLink creation, overwrite, deletion, or historical ownership authentication. Missing-path observation does not reserve that path. Known Folder resolution and transaction persistence remain caller responsibilities. The six exact P1 rustfmt diagnostics were applied in the preceding commit; new tests await CI.

## Signed current-user Known Folder adapter

The package engine now resolves signed Desktop and Start Menu (Programs) actions through SHGetKnownFolderPath with the current-user token and KF_FLAG_DONT_VERIFY, never via environment paths or a common/all-users fallback. The API allocation is freed on all returns. No folder is created. The OS-resolved path feeds the read-only live shortcut inspector; missing folders, unsupported object identity, and reparse ancestors remain fail-closed. This deliberately excludes system-wide integration, and does not authenticate the effective user for a future mutation transaction. The Windows-specific test resolves both real known folders without writing to them. Existing unsigned GUI adapter is unchanged; signed runtime integration remains disabled. CI pending.

## Real ShellLink compatibility regression and target evidence binding

The existing Windows GUI ShellLink no-clobber writer is exercised with a signed-style typed shortcut action in an isolated temporary fixture. The regression refuses foreign bytes, creates a real ShellLink via COM, records the live object ID and digest, and refuses a second publication without changing its bytes. It does not use a production signed release or touch real Desktop/Programs locations. The shortcut receipt additionally exposes independent target-evidence comparison, refuses duplicate object IDs, and binds pinned observations to their original action. This closes an action/evidence mix-up in the read-only model but does not authenticate historical ownership. A future signed transaction must explicitly call target-evidence validation and keep guards, journal and user scope consistent. No new production writer, registry mutation or lifecycle bypass is enabled. CI pending.

## Initial shortcut receipt publication boundary

A Windows-only initial-record writer validates the release/action binding and independently measured target digests, requires Windows file object evidence for every recorded shortcut, and writes bounded JSON to an existing private repository under a package-scoped lock supplied by the caller. The file name is derived only from the typed package ID. A unique same-directory create-new temporary is flushed before MoveFileExW with WRITE_THROUGH and no replacement flag; a preexisting record is never overwritten. The portable test primitive uses hard-link no-clobber publication and Unix directory sync. Regressions cover foreign and existing record preservation, size limit and absence of leftover temporary files after ordinary collisions. The caller must establish the private repository, verified release chain and live guards; this does not authenticate local receipts or make a complete transaction durable. An error after publication may leave the initial record visible. No replacement, automatic retry, deletion or runtime integration is wired. The new code is not yet CI verified.

## Reserved integration checkpoint recovery boundary

The existing ApplyingIntegrations phase (numeric 13) is now explicitly reserved until a dedicated signed integration transaction writer exists. Generic journal save refuses entering that phase or replacing an existing record in it; generic delete refuses clearing it. CLI recovery refuses phase 13 before any repair, uninstall or consistent-state cleanup. This prevents a consistent active version from being treated as proof that external integration effects finished. Unit regression seeds a synthetic persisted checkpoint and checks exact-byte preservation against generic save/delete. Windows signed lifecycle smoke seeds phase 13 for all five legacy operation kinds and checks recovery and verify refusal with unchanged journal and deployment fingerprints. The test harness alone clears these fixtures. This is a fail-closed boundary, not implemented integration recovery; later phases need typed intent and outcome evidence. No production integration writer or shortcut/registry mutation is enabled. CI pending.

## Initial shortcut transaction checkpoint (issue #64)

A typed optional ShortcutCreationPlan is embedded in the existing package journal. It is scoped to initial Install only, with a preceding Applying journal and a dedicated ApplyingIntegrations checkpoint writer. Immutable evidence includes artifact, manifest and trust policy digests, current-user SID digest, publication root ID, exact manifest-style actions, target digests and destination folder IDs. The plan digest detects accidental changes; it does not authenticate local records. A bounded confirmed outcome prefix records observed shortcut object ID, size and digest. Each action requires a durable pending intent before a separate outcome confirmation; skipped, reversed, changed and duplicate evidence is refused. The existing 1 MiB journal and atomic write-through checkpoint store are reused. Generic recovery continues to refuse the reserved phase even after all action outcomes exist; a receipt confirmation and dedicated completion/recovery contract are still required. Tests model synthetic intent and outcome records only. The caller must verify signed manifest equality, user identity, exact target and live object provenance; no runtime integration mutation or recovery executor is enabled. CI pending.

## Artifact transfer failure retry boundary

CI #48395399667 (de902c8) passed Linux and all Windows functional test steps, including the current-user Known Folder test and signed offline lifecycle, but the first artifact download failed for ID 16330837334. The run artifact API subsequently listed all six IDs, including the failed one; the transfer failure cause is not established. The existing retry only handled successful but incomplete download listings. The first download is now allowed to report a failed outcome so the completeness step can isolate partial files and attempt a single fresh download. The retry is mandatory if the first outcome was not success or any expected directory is missing. The retry has no continue-on-error, and all six directories, source-script hashes, byte integrity, inventory and tamper gates remain mandatory. No fallback to checkout artifacts is permitted. New CI required.

## Initial shortcut completion consistency (issue #64)

The install-workflow service compares a completed initial-install journal against the independently re-established identity, verified release policy, decoded receipt, target evidence and every confirmed link object ID, digest and size. Pending plans, different user identity, missing executable evidence and legacy byte-only receipts are rejected. This remains read-only: the signed runtime gate, recovery refusal and journal retention remain unchanged. The caller must establish live guards and signed provenance; this is not Windows mutation or lifecycle acceptance. New regression tests await CI.

## Windows live shortcut completion evidence

The existing read-only shortcut pin now captures the exact parent folder object identity from its retained handle. The workflow completion checker reopens the current user's logical Known Folder links, compares the pinned folder ID, link ID, digest, size and receipt entry, and returns the guards together with the checked receipt. Missing or replaced objects are refused. A Windows temporary-directory regression tests retained handles and identical-byte replacement; the existing Windows CI integration evidence step explicitly runs the workflow completion suite. No journal clearing, shortcut mutation, lifecycle bypass or publisher trust assertion is added. CI pending.

## Required operation context integration checkpoints

The existing installer operation context now exposes the dedicated shortcut checkpoint path, preserving its in-memory state until the package journal accepts the candidate. The initial plan, pending intent and confirmed outcome use the same operation ID and existing journal transition checks. A regression covers refusal before Applying, failed storage preserving pending intent, successful outcome persistence, stale progress rejection and generic completion refusal. The signed lifecycle mutation gate remains unchanged until the platform adapter and dedicated completion/recovery path are integrated. CI pending.

## Guarded Windows ShellLink publication fixture

The package engine now pins a published executable against independently supplied stage evidence (exact path, size, SHA-256, regular single-link object and non-reparse ancestor handles). A separate retained folder guard exposes the object ID of an existing destination, including an OS-resolved current-user Known Folder. The existing real COM ShellLink regression uses both guards in an isolated directory, rejects a changed digest, verifies that the target cannot be overwritten while pinned, and checks the resulting shortcut folder ID. The guards do not reserve a vacant child name, authenticate stage provenance, or establish ownership of a link after an interrupted publication. The signed lifecycle gate remains closed; the production transaction, current-user identity binding and durable receipt completion still need integration. CI pending.

## Initial shortcut publication transaction fixture

The Windows workflow service preflights all prepared target/folder guards and destination collisions before creating a journal plan. Each adapter call follows a durable pending intent; the pinned result is bound to its exact action and saved before proceeding. The completed journal and receipt are checked before no-replacement receipt publication. The existing ShellLink CI test suite now includes a two-link COM fixture with an isolated journal, collision preservation, pending-before-write checks and receipt roundtrip. This is not production activation: effective-user binding, actual adapter publication provenance, state commit and recovery/finalization remain open. Failure preserves the checkpoint for diagnosis, not automatic retry or cleanup. CI pending.

## Durable shortcut receipt confirmation

The shortcut plan now retains an optional, monotonic receipt SHA-256 checkpoint after all link outcomes. Legacy records without the field still decode. The initial publication service reads back the exact bounded receipt from a read-only Windows handle that denies write/delete sharing, rejects changed bytes or a reparse object, and persists the receipt digest before returning the retained handle and link guards. Completion verification checks the digest when present. Regressions cover premature confirmation, stale progress, changed bytes and the real ShellLink fixture's durable receipt state. The digest is consistency evidence, not authentication or a license to clear the journal. Production integration, installed-state commit and interrupted-operation recovery are still disabled. CI pending.

## Signed ShellLink publication object continuity

The Windows adapter reuses the existing COM serialization and passes the staging link to a dedicated no-replacement, write-through publication primitive. A read-only staging handle remains open across the move; its file ID, folder ID, size and digest must match the retained destination observation. The real journaled two-link fixture now uses this adapter instead of creating a link and independently reopening its name. The COM apartment is confined to each synchronous adapter invocation. This is not proof of historical ownership or of provenance before the staging handle was opened; production wiring and lifecycle recovery remain gated. CI pending.

## Current-user shortcut preparation and recovery diagnostics

Windows preparation now derives a SHA-256 digest from the binary process-token user SID and refuses thread impersonation. The workflow's current-user entry resolves the real Desktop and Programs Known Folders, selects exact retained executable guards, and checks the user and folder identity around each synchronous publisher call. No alternative absolute destination is accepted by this entry. The existing recovery command still refuses generic replay and now reports confirmed outcome count, pending intent and receipt checkpoint presence without logging paths or SID values. The CI concurrency policy retains a running acceptance job when a new candidate arrives; queued candidates may still be superseded by GitHub. The signed install entry point is not switched on: installed-state commit, journal finalization, lifecycle ownership and recovery remain open. CI pending.

## Confirmed first-install state commit and journal retirement

The workflow now provides a dedicated Windows finalization service under the existing package lock. It requires independently verified release identity, retained target guards, matching first active deployment, current user, live Known Folder links and exact receipt bytes confirmed by the journal. It refuses a conflicting installed state; if absent it writes the expected state, reads it back, and retires only the exact matching complete journal snapshot. Pending or unconfirmed receipts, mismatched bytes and stale operation IDs cannot use the retirement writer. Regression coverage exercises journal retirement refusals and receipt digest mismatch. The generic recovery path and production install gate stay unchanged until the caller, full lifecycle support and end-to-end acceptance are wired. No new CLI entry point. CI pending; the Windows finalization service still needs real lifecycle acceptance.

## Single-lock first-install integration candidate

The Windows workflow now contains an integration candidate that rejects existing state, active publications, receipt collisions and existing Known Folder links before staging. It inspects executable evidence from the verified stage, activates a fresh publication, pins each published target, executes journaled shortcut publication, and commits the installed state and exact confirmed journal under the same package lock. The finalization service has a private already-locked continuation to avoid recursive lock acquisition. Failure leaves durable recovery evidence instead of guessing shortcut ownership. The candidate is not invoked from CLI or setup; current signed intake must supply a verified manifest/trust snapshot, and lifecycle removal/repair/recovery and end-to-end acceptance remain required. CI pending. The prior CI formatting diagnostics have been applied.

## Real Known Folder first-install acceptance candidate

A dedicated ignored-by-default Windows test now builds a fixture TZPKG with a real executable, validates the artifact, and calls the single-lock first-install service with the existing COM publisher. It runs explicitly in Windows CI, using unique test link names in the runner's actual Desktop and Programs Known Folders. It rejects a foreign Start Menu collision before any deployment/state/journal mutation, checks the active executable, committed state, retired journal and both exact receipt/object matches, then rejects a repeated install. Test-only cleanup is not an uninstall implementation. The fixture uses synthetic manifest/trust digests and does not verify RSA intake in this test; existing signing tests remain separate. No user-visible CLI option is enabled. CI pending.

## Verified shortcut removal preflight

The package engine reuses its existing Windows handle-disposition primitive. A separate preparation API opens a recorded shortcut with read/DELETE access, denies write/delete sharing, retains folder ancestors, and requires exact action, size, digest and Windows object ID. Missing recorded links are treated as absent; byte-only legacy receipts, replacements and hard links fail closed. Dropping a prepared handle does not delete the file. The explicit removal method disposes only that retained handle, without reopening its name. The existing shortcut_receipt Windows test group covers sharing, same-byte replacement, hard links, drop without deletion and repeat absence. The caller still needs trusted receipt provenance, current-user scope, the package lock and durable removal planning. Production uninstall remains gated for signed integration candidates; this primitive does not perform package uninstall or recover interrupted removal. Applied all four formatting corrections reported by CI #48608404867. New CI pending.

## Installed shortcut ownership binding

Successful candidate finalization now retains the exact receipt, user SID and artifact SHA-256 digests in the installed-state document before retiring the operation journal. Legacy plain state still decodes. Ordinary state overwrite/removal, update, repair, rollback and uninstall refuse a bound installation, and generic journal recovery cannot rewrite it. The Windows first-install acceptance fixture checks this binding and refusal, then exercises verified-handle removal for its own unique links instead of path-based deletion. State roundtrip and refusal tests cover the new persisted field. This deliberately does not yet implement transactional package uninstall: receipt provenance, durable removal progress and coordinated package/state retirement still need a dedicated lifecycle path. CI pending.

## Reserved shortcut uninstall plan and durable progress

A separate typed removal plan binds the independently established release/user/root identity, receipt digest and folder, and every exact recorded shortcut object. It orders link removal, payload quarantine, installed-state removal, quarantined payload removal and receipt removal. Each step requires a durable pending intent followed by a separately confirmed postcondition. The journal starts directly in ApplyingIntegrations for uninstall and refuses stale, skipped, conflicting or generic writes; normal recovery cannot delete it. Context methods persist before advancing memory. This is a transaction contract, not yet the destructive uninstall executor or its recovery/finalization implementation. The prior CI formatting diagnostic is applied. CI pending.

## Journaled removal of exact current-user link objects

The first-install lifecycle acceptance now exercises the real link-removal portion of the dedicated uninstall candidate. Under the package lock it verifies installed version, artifact and user binding, active inventory and independent executable guards. It opens the bounded receipt without write/delete sharing, checks its digest against installed state and rejects hard links. All recorded shortcuts are prepared before any link mutation. Each removal persists a pending intent, disposes only a verified handle, checks absence and confirms the step. A changed receipt fails before journal creation. The candidate deliberately returns with the reserved journal at QuarantinePayload; payload, installed state and receipt remain, and ordinary recovery cannot retire this record. No production entry point is enabled. The fixture checks these postconditions. CI pending.

## Windows local shortcut publication regression repair

CI #48613869153 passed the real signed first-install and journaled link-removal acceptance but failed the local registration Desktop opt-out case because an owned shortcut did not satisfy the single-link check. The former local publication path created a hard link and relied on best-effort staging deletion. The local ShellLink adapter now releases COM references and uses MoveFileExW with write-through, without REPLACE_EXISTING or COPY_ALLOWED. A successful move leaves no second staging name. Tests cover collision preservation, single-link object observation and immediate registry ownership capture. This addresses a plausible cause of the reported failure; repeat Windows CI is required to establish the actual fix. Both exact formatting diagnostics from that run were applied. No removal of package payload/state/receipt was enabled, and no ownership checks were relaxed.
