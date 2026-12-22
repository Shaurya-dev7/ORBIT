use std::process::Command;

use tempfile::TempDir;

#[test]
fn orbit_keygen_generate_issue_verify_inspect_e2e() {
    let bin = env!("CARGO_BIN_EXE_orbit-keygen");
    let dir = TempDir::new().expect("tempdir");
    let seed_path = dir.path().join("master.seed");
    let lic_path = dir.path().join("customer.lic");

    // 1. generate-keypair
    let gen_out = Command::new(bin)
        .args([
            "generate-keypair",
            "--out-seed",
            seed_path.to_str().unwrap(),
        ])
        .output()
        .expect("run generate-keypair");
    assert!(
        gen_out.status.success(),
        "generate-keypair failed: {}",
        String::from_utf8_lossy(&gen_out.stderr)
    );
    let gen_stdout = String::from_utf8_lossy(&gen_out.stdout);
    let pub_hex = gen_stdout
        .lines()
        .find_map(|l| l.strip_prefix("ORBIT_BUILD_LICENSE_PUBKEY_HEX="))
        .expect("missing pubkey line")
        .trim()
        .to_string();
    assert_eq!(pub_hex.len(), 64);

    // 2. issue --days 14
    let issue_out = Command::new(bin)
        .args([
            "issue",
            "--seed-file",
            seed_path.to_str().unwrap(),
            "--kid",
            "k1",
            "--subject",
            "Acme Pilot Inc.",
            "--tier",
            "startup",
            "--days",
            "14",
            "--grace-hours",
            "72",
            "--max-tenants",
            "5",
            "--features",
            "analytics,sso",
            "--out-file",
            lic_path.to_str().unwrap(),
        ])
        .output()
        .expect("run issue");
    assert!(
        issue_out.status.success(),
        "issue failed: {}",
        String::from_utf8_lossy(&issue_out.stderr)
    );
    let token = std::fs::read_to_string(&lic_path)
        .expect("read .lic")
        .trim()
        .to_string();
    assert!(token.starts_with("orb_lic_v1."));

    // 3. verify
    let ver_out = Command::new(bin)
        .args(["verify", &token, "--public-key-hex", &pub_hex])
        .output()
        .expect("run verify");
    assert!(
        ver_out.status.success(),
        "verify failed: {}",
        String::from_utf8_lossy(&ver_out.stderr)
    );
    let ver_json: serde_json::Value = serde_json::from_slice(&ver_out.stdout).expect("verify json");
    assert_eq!(ver_json["valid"], true);
    assert_eq!(ver_json["tier"], "startup");
    assert_eq!(ver_json["subject"], "Acme Pilot Inc.");

    // 4. inspect
    let insp_out = Command::new(bin)
        .args(["inspect", &token])
        .output()
        .expect("run inspect");
    assert!(insp_out.status.success());
    let insp_json: serde_json::Value =
        serde_json::from_slice(&insp_out.stdout).expect("inspect json");
    assert_eq!(insp_json["kid"], "k1");
    assert_eq!(insp_json["grace_hours"], 72);
    assert_eq!(insp_json["max_tenants"], 5);
}
