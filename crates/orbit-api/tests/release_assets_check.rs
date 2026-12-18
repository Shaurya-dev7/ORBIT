//! Static release-asset & deployment hardening verification test.

use std::path::Path;

#[test]
fn release_assets_exist_non_empty_hardened_and_secret_free() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();

    let required_files = [
        "protocol/openapi/v1/openapi.json",
        "deploy/Dockerfile.prod",
        "deploy/docker-compose.prod.yml",
        "deploy/.env.prod.example",
        "deploy/fly.toml",
        "deploy/helm/orbit/Chart.yaml",
        "deploy/helm/orbit/values.yaml",
        "deploy/helm/orbit/templates/deployment-orbitd.yaml",
        "deploy/helm/orbit/templates/service-orbitd.yaml",
        "deploy/helm/orbit/templates/deployment-worker.yaml",
        "deploy/helm/orbit/templates/hpa-worker.yaml",
        "deploy/helm/orbit/templates/networkpolicy.yaml",
        "deploy/helm/orbit/templates/ingress.yaml",
        "deploy/helm/orbit/templates/NOTES.txt",
        "SECURITY.md",
        "CHANGELOG.md",
        "README.md",
    ];

    let secret_prefixes = ["nvapi-", "sk-ant-", "AKIA"];
    for rel in required_files {
        let p = root.join(rel);
        assert!(p.exists(), "missing release asset: {}", p.display());
        let content = std::fs::read_to_string(&p).unwrap();
        assert!(
            !content.trim().is_empty(),
            "release asset is empty: {}",
            p.display()
        );
        if rel.starts_with("deploy/") || rel.starts_with("protocol/") {
            for prefix in secret_prefixes {
                assert!(
                    !content.contains(prefix),
                    "accidental secret prefix {prefix} found in {rel}"
                );
            }
        }
    }

    let dockerfile = std::fs::read_to_string(root.join("deploy/Dockerfile.prod")).unwrap();
    assert!(dockerfile.contains("USER 65532:65532"));
    assert!(dockerfile.contains("/v1/health"));

    let helm_dep =
        std::fs::read_to_string(root.join("deploy/helm/orbit/templates/deployment-orbitd.yaml"))
            .unwrap();
    assert!(helm_dep.contains("runAsUser: 65532"));
    assert!(helm_dep.contains("allowPrivilegeEscalation: false"));
    assert!(helm_dep.contains("readOnlyRootFilesystem: true"));
}
