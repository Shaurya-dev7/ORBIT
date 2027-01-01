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
    assert!(dockerfile.contains("/v1/health/live"));
    assert!(
        !dockerfile.contains("orbit-keygen"),
        "private orbit-keygen issuer must NEVER be shipped in deploy/Dockerfile.prod"
    );

    let helm_dep =
        std::fs::read_to_string(root.join("deploy/helm/orbit/templates/deployment-orbitd.yaml"))
            .unwrap();
    assert!(helm_dep.contains("runAsUser: 65532"));
    assert!(helm_dep.contains("allowPrivilegeEscalation: false"));
    assert!(helm_dep.contains("readOnlyRootFilesystem: true"));
    assert!(helm_dep.contains("/v1/health/live"));
    assert!(helm_dep.contains("/v1/health/ready"));
    assert!(helm_dep.contains("prometheus.io/scrape"));

    let fly_toml = std::fs::read_to_string(root.join("deploy/fly.toml")).unwrap();
    assert!(fly_toml.contains("/v1/health/ready"));

    let cargo_toml = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
    let workspace_version = cargo_toml
        .lines()
        .find_map(|line| {
            let trimmed = line.trim();
            trimmed
                .strip_prefix("version = \"")
                .and_then(|rest| rest.strip_suffix('"'))
        })
        .expect("workspace version missing from root Cargo.toml");
    assert!(
        !workspace_version.trim().is_empty(),
        "workspace version in root Cargo.toml must be non-empty"
    );
    assert!(
        cargo_toml.contains(&format!("version = \"{workspace_version}\"")),
        "root Cargo.toml missing workspace version {workspace_version}"
    );
    let py_toml = std::fs::read_to_string(root.join("sdk/python/pyproject.toml")).unwrap();
    assert!(
        py_toml.contains(&format!("version = \"{workspace_version}\"")),
        "sdk/python/pyproject.toml version does not match workspace version {workspace_version}"
    );
    let py_init =
        std::fs::read_to_string(root.join("sdk/python/src/orbit_sdk/__init__.py")).unwrap();
    assert!(
        py_init.contains("__version__ = \""),
        "sdk/python/src/orbit_sdk/__init__.py missing __version__"
    );
    let ts_pkg = std::fs::read_to_string(root.join("sdk/typescript/package.json")).unwrap();
    assert!(
        ts_pkg.contains(&format!("\"version\": \"{workspace_version}\"")),
        "sdk/typescript/package.json version does not match workspace version {workspace_version}"
    );
    let web_pkg = std::fs::read_to_string(root.join("web/package.json")).unwrap();
    assert!(
        web_pkg.contains("\"version\": \""),
        "web/package.json missing version"
    );
    let openapi = std::fs::read_to_string(root.join("protocol/openapi/v1/openapi.json")).unwrap();
    assert!(
        openapi.contains(&format!("\"version\": \"{workspace_version}\"")),
        "protocol/openapi/v1/openapi.json version does not match workspace version {workspace_version}"
    );
    let chart = std::fs::read_to_string(root.join("deploy/helm/orbit/Chart.yaml")).unwrap();
    assert!(
        chart.contains("version: "),
        "deploy/helm/orbit/Chart.yaml missing version"
    );
}
