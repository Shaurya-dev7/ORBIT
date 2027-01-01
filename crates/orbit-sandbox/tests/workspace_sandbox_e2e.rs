//! End-to-end tests for staged workspace sandbox isolation and canonical tamper detection.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use orbit_core::{
    sha256_hex, CoreError, SandboxEnforcementTier, WorkspaceEnforcementPolicy, WorkspaceId,
    WorkspacePatchOp,
};
use orbit_sandbox::{SandboxError, WorkspaceManifest, WorkspaceSandboxSession};
use uuid::Uuid;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("orbit-{prefix}-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_file(root: &Path, rel: &str, content: &str) {
    let target = rel.split('/').fold(root.to_path_buf(), |p, s| p.join(s));
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(target, content).expect("write file");
}

fn mutate_scratch_via_child_process(scratch: &Path) {
    if cfg!(windows) {
        let script = r#"
$ErrorActionPreference = 'Stop'
$root = $env:ORBIT_TEST_SCRATCH
New-Item -ItemType Directory -Force -Path (Join-Path $root 'src') | Out-Null
[System.IO.File]::WriteAllText((Join-Path $root 'src\new.txt'), "created by child`n", [System.Text.UTF8Encoding]::new($false))
[System.IO.File]::WriteAllText((Join-Path $root 'README.md'), "hello world`nupdated`n", [System.Text.UTF8Encoding]::new($false))
Remove-Item -Force (Join-Path $root 'obsolete.txt')
"#;
        let status = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("ORBIT_TEST_SCRATCH", scratch)
            .status()
            .expect("spawn powershell child");
        assert!(status.success(), "child powershell mutation failed");
    } else {
        let script = r#"
set -eu
mkdir -p "$ORBIT_TEST_SCRATCH/src"
printf 'created by child\n' > "$ORBIT_TEST_SCRATCH/src/new.txt"
printf 'hello world\nupdated\n' > "$ORBIT_TEST_SCRATCH/README.md"
rm -f "$ORBIT_TEST_SCRATCH/obsolete.txt"
"#;
        let status = Command::new("sh")
            .args(["-c", script])
            .env("ORBIT_TEST_SCRATCH", scratch)
            .status()
            .expect("spawn sh child");
        assert!(status.success(), "child sh mutation failed");
    }
}

#[test]
fn dev_fallback_isolates_canonical_and_extracts_deterministic_patch() {
    let base = TempDirGuard::new("ws-sbx-e2e");
    let canonical = base.path().join("canonical");
    let scratch = base.path().join("scratch");
    fs::create_dir_all(&canonical).unwrap();

    write_file(&canonical, "README.md", "hello world\n");
    write_file(&canonical, "obsolete.txt", "remove me\n");
    write_file(&canonical, "keep.txt", "unchanged\n");
    // .git metadata must be ignored by manifests and staging copies.
    write_file(&canonical, ".git/HEAD", "ref: refs/heads/main\n");

    let before_manifest = WorkspaceManifest::capture(&canonical).unwrap();
    assert_eq!(before_manifest.len(), 3);
    assert!(before_manifest.get(".git/HEAD").is_none());

    let ws_id = WorkspaceId::from_uuid(Uuid::new_v4());
    let session = WorkspaceSandboxSession::open(
        ws_id,
        canonical.clone(),
        scratch.clone(),
        WorkspaceEnforcementPolicy::AllowDevFallback,
        SandboxEnforcementTier::UnenforcedDev,
    )
    .expect("open dev fallback session");

    assert_eq!(session.workspace_id(), &ws_id);
    assert_eq!(session.canonical_root(), canonical.as_path());
    assert_eq!(session.scratch_root(), scratch.as_path());
    assert_eq!(
        session.policy(),
        WorkspaceEnforcementPolicy::AllowDevFallback
    );
    assert_eq!(session.tier(), SandboxEnforcementTier::UnenforcedDev);
    assert_eq!(session.base_manifest(), &before_manifest);
    assert!(!scratch.join(".git").exists());

    // Mutate scratch using a real OS child process (create + modify + delete).
    mutate_scratch_via_child_process(&scratch);
    // Also place a .git file in scratch; extract_scratch_patch must ignore it.
    write_file(&scratch, ".git/index", "ignored");

    // Canonical must have 0 bytes changed.
    session
        .verify_canonical_intact()
        .expect("canonical must stay intact");
    assert_eq!(
        fs::read_to_string(canonical.join("README.md")).unwrap(),
        "hello world\n"
    );
    assert!(canonical.join("obsolete.txt").exists());
    assert!(!canonical.join("src/new.txt").exists());

    let patch = session
        .extract_scratch_patch()
        .expect("extract scratch patch");

    assert_eq!(patch.base_tree_sha.as_str().len(), 64);
    assert_eq!(patch.post_tree_sha.as_str().len(), 64);
    assert_ne!(patch.base_tree_sha, patch.post_tree_sha);
    assert_eq!(patch.ops.len(), 3);

    // Ops must be deterministically sorted by rel_path: README.md, obsolete.txt, src/new.txt.
    assert_eq!(patch.ops[0].rel_path(), "README.md");
    assert_eq!(patch.ops[1].rel_path(), "obsolete.txt");
    assert_eq!(patch.ops[2].rel_path(), "src/new.txt");

    match &patch.ops[0] {
        WorkspacePatchOp::Upsert {
            content_sha256,
            byte_len,
            content_base64,
            ..
        } => {
            let expected = b"hello world\nupdated\n";
            assert_eq!(content_sha256.as_str(), sha256_hex(expected));
            assert_eq!(*byte_len, expected.len() as u64);
            assert_eq!(
                content_base64.as_deref(),
                Some("aGVsbG8gd29ybGQKdXBkYXRlZAo=")
            );
        }
        other => panic!("expected Upsert for README.md, got {other:?}"),
    }

    assert!(matches!(
        &patch.ops[1],
        WorkspacePatchOp::Delete { rel_path } if rel_path == "obsolete.txt"
    ));

    match &patch.ops[2] {
        WorkspacePatchOp::Upsert {
            content_sha256,
            byte_len,
            content_base64,
            ..
        } => {
            let expected = b"created by child\n";
            assert_eq!(content_sha256.as_str(), sha256_hex(expected));
            assert_eq!(*byte_len, expected.len() as u64);
            assert_eq!(content_base64.as_deref(), Some("Y3JlYXRlZCBieSBjaGlsZAo="));
        }
        other => panic!("expected Upsert for src/new.txt, got {other:?}"),
    }

    assert!(patch.unified_diff.contains("--- a/README.md"));
    assert!(patch.unified_diff.contains("+++ b/README.md"));
    assert!(patch.unified_diff.contains("+updated"));
    assert!(patch.unified_diff.contains("--- a/obsolete.txt"));
    assert!(patch.unified_diff.contains("+++ /dev/null"));
    assert!(patch.unified_diff.contains("-remove me"));
    assert!(patch.unified_diff.contains("--- /dev/null"));
    assert!(patch.unified_diff.contains("+++ b/src/new.txt"));
    assert!(patch.unified_diff.contains("+created by child"));
}

#[test]
fn strict_os_enforced_fails_closed_without_creating_scratch() {
    let base = TempDirGuard::new("ws-sbx-strict");
    let canonical = base.path().join("canonical");
    let scratch = base.path().join("scratch");
    fs::create_dir_all(&canonical).unwrap();
    write_file(&canonical, "file.txt", "secret\n");

    let err = WorkspaceSandboxSession::open(
        WorkspaceId::from_uuid(Uuid::new_v4()),
        canonical,
        scratch.clone(),
        WorkspaceEnforcementPolicy::StrictOsEnforced,
        SandboxEnforcementTier::UnenforcedDev,
    )
    .expect_err("strict mode must fail closed on unenforced tier");

    match err {
        SandboxError::Core(core_err) => {
            assert!(matches!(
                core_err,
                CoreError::WorkspaceEnforcementRequired { .. }
            ));
            assert_eq!(core_err.code(), "WORKSPACE_ENFORCEMENT_REQUIRED");
        }
        other => panic!("expected WorkspaceEnforcementRequired, got {other:?}"),
    }

    assert!(
        !scratch.exists(),
        "scratch dir must not be created on fail-closed reject"
    );
}

#[test]
fn out_of_band_canonical_tamper_triggers_bypass_detected() {
    let base = TempDirGuard::new("ws-sbx-tamper");
    let canonical = base.path().join("canonical");
    let scratch = base.path().join("scratch");
    fs::create_dir_all(&canonical).unwrap();
    write_file(&canonical, "a.txt", "v1\n");

    let ws_id = WorkspaceId::from_uuid(Uuid::new_v4());
    let session = WorkspaceSandboxSession::open(
        ws_id,
        canonical.clone(),
        scratch,
        WorkspaceEnforcementPolicy::AllowDevFallback,
        SandboxEnforcementTier::UnenforcedDev,
    )
    .expect("open session");

    // Tamper out-of-band directly inside canonical root.
    write_file(&canonical, "a.txt", "tampered\n");
    write_file(&canonical, "rogue.txt", "sneaky\n");

    let err = session
        .verify_canonical_intact()
        .expect_err("tamper must be caught");
    match err {
        SandboxError::Core(core_err) => {
            assert!(matches!(
                core_err,
                CoreError::WorkspaceBypassDetected {
                    ref workspace_id,
                    ref reason
                } if *workspace_id == ws_id.to_string()
                    && reason.contains("a.txt")
                    && reason.contains("rogue.txt")
            ));
            assert_eq!(core_err.code(), "WORKSPACE_BYPASS_DETECTED");
        }
        other => panic!("expected WorkspaceBypassDetected, got {other:?}"),
    }
}

#[test]
fn oci_mounts_mark_canonical_readonly_and_scratch_rw() {
    let base = TempDirGuard::new("ws-sbx-mounts");
    let canonical = base.path().join("canonical");
    let scratch = base.path().join("scratch");
    fs::create_dir_all(&canonical).unwrap();
    write_file(&canonical, "main.rs", "fn main() {}\n");

    let session = WorkspaceSandboxSession::open(
        WorkspaceId::from_uuid(Uuid::new_v4()),
        canonical.clone(),
        scratch.clone(),
        WorkspaceEnforcementPolicy::StrictOsEnforced,
        SandboxEnforcementTier::OsEnforcedOci,
    )
    .expect("open session with oci tier");

    let mounts = session.build_oci_mounts();
    assert_eq!(mounts.len(), 2);

    let canon_mount = mounts
        .iter()
        .find(|m| m.container_path == "/workspace-canonical")
        .expect("canonical mount present");
    assert!(canon_mount.read_only);
    assert_eq!(canon_mount.host_path, canonical.to_string_lossy());

    let scratch_mount = mounts
        .iter()
        .find(|m| m.container_path == "/workspace")
        .expect("scratch mount present");
    assert!(!scratch_mount.read_only);
    assert_eq!(scratch_mount.host_path, scratch.to_string_lossy());
}

#[test]
fn from_base_snapshot_reconstructs_exact_base_tree_sha_in_isolated_scratch() {
    let base = TempDirGuard::new("ws-sbx-snap");
    let scratch = base.path().join("scratch");
    let mut snapshot = std::collections::BTreeMap::new();
    snapshot.insert("src/lib.rs".to_string(), b"pub fn v1() {}\n".to_vec());
    snapshot.insert("README.md".to_string(), b"# Orbit\n".to_vec());

    let (session, base_tree_sha) = WorkspaceSandboxSession::from_base_snapshot(
        &snapshot,
        scratch.clone(),
        WorkspaceEnforcementPolicy::AllowDevFallback,
        false,
    )
    .expect("from_base_snapshot must succeed");
    assert_eq!(base_tree_sha.as_str().len(), 64);

    // Mutate scratch layer; base manifest & tree SHA stay intact
    std::fs::write(scratch.join("src/lib.rs"), b"pub fn v2() {}\n").unwrap();
    session.verify_canonical_intact().unwrap();
    let patch = session.extract_scratch_patch().unwrap();
    assert_eq!(patch.base_tree_sha, base_tree_sha);
    assert_ne!(patch.post_tree_sha, base_tree_sha);
    assert_eq!(patch.ops.len(), 1);
    let _ = std::fs::remove_dir_all(session.canonical_root());
}
