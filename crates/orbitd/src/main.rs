//! ORBIT userspace execution kernel daemon (`orbitd`).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use orbit_api::{
    auth::{hash_api_key, AuthConfig, AuthMode, OidcConfig},
    build_router, AppState,
};
use orbit_core::{BudgetLimits, NanoUsd, Role, TenantId, WatchdogConfig};
use orbit_gateway::{
    ContextBuilderService, GatewayConfig, LlmGateway, PlanningEngine, PricingTable,
    RateLimitConfig, RateLimitShaper, SecretVault, ToolGateway, ToolGatewayConfig,
    VelocityWatchdog, VerificationEngine,
};
use orbit_grpc::{
    serve_grpc, BearerAuthConfig, GrpcServerConfig, RemoteWorkerRegistry, ServerTlsConfig,
    DEFAULT_MAX_GRPC_FRAME_BYTES,
};
use orbit_state::{
    parse_artifact_store_url, parse_database_url, redact_artifact_config, redact_database_url,
    ArtifactBackend, ArtifactStore, DatabaseBackend, LocalArtifactStore, ObjectArtifactStore,
    PostgresStore, SqliteConfig, SqliteStore, SqliteSynchronousMode, StateStore,
};
use orbit_worker::{
    default_ipc_address, RemoteDispatcher, SchedulerConfig, Supervisor, SupervisorConfig,
};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tracing::info;
use uuid::Uuid;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let telemetry_guard =
        orbit_observability::init_telemetry(&orbit_observability::TelemetryConfig::default());

    let bind_addr: SocketAddr = std::env::var("ORBIT_BIND_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:8080".to_string())
        .parse()?;
    let data_dir = PathBuf::from(
        std::env::var("ORBIT_DATA_DIR").unwrap_or_else(|_| ".orbit-data".to_string()),
    );
    std::fs::create_dir_all(&data_dir)?;

    let api_key = std::env::var("ORBIT_API_KEY")
        .ok()
        .filter(|s| !s.is_empty());
    let max_concurrency: usize = std::env::var("ORBIT_MAX_CONCURRENCY")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(4);

    let worker_bin = std::env::var("ORBIT_WORKER_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let mut exe =
                std::env::current_exe().unwrap_or_else(|_| PathBuf::from("orbit_mock_worker"));
            exe.set_file_name(if cfg!(windows) {
                "orbit_mock_worker.exe"
            } else {
                "orbit_mock_worker"
            });
            exe
        });

    let cli_args: Vec<String> = std::env::args().collect();
    let cli_auth_mode = cli_args
        .windows(2)
        .find(|w| w[0] == "--auth-mode")
        .map(|w| w[1].clone());
    let auth_mode = cli_auth_mode
        .or_else(|| {
            std::env::var("ORBIT_AUTH_MODE")
                .ok()
                .filter(|s| !s.is_empty())
        })
        .map(|raw| AuthMode::parse(&raw))
        .transpose()
        .map_err(|e| anyhow::anyhow!(e))?
        .unwrap_or(AuthMode::Local);
    let worker_secret = std::env::var("ORBIT_WORKER_AUTH_TOKEN")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("orb_wrk_{}", Uuid::new_v4().simple()));
    let auth_config = AuthConfig {
        mode: auth_mode,
        oidc: OidcConfig::from_env(),
        worker_secret: Some(worker_secret.clone()),
    };
    let bootstrap_admin_key = cli_args
        .windows(2)
        .find(|w| w[0] == "--bootstrap-admin-key")
        .map(|w| w[1].clone())
        .or_else(|| {
            std::env::var("ORBIT_BOOTSTRAP_ADMIN_KEY")
                .ok()
                .filter(|s| !s.is_empty())
        });
    let ui_dir = cli_args
        .windows(2)
        .find(|w| w[0] == "--ui-dir")
        .map(|w| PathBuf::from(&w[1]))
        .or_else(|| {
            std::env::var("ORBIT_UI_DIR")
                .ok()
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
        });
    let cors_origins: Vec<String> = cli_args
        .windows(2)
        .find(|w| w[0] == "--cors-origins")
        .map(|w| w[1].clone())
        .or_else(|| {
            std::env::var("ORBIT_CORS_ORIGINS")
                .ok()
                .filter(|s| !s.is_empty())
        })
        .map(|raw| {
            raw.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let cli_db_url = cli_args
        .windows(2)
        .find(|w| w[0] == "--database-url")
        .map(|w| w[1].clone());
    let db_url = cli_db_url.or_else(|| {
        std::env::var("ORBIT_DATABASE_URL")
            .ok()
            .filter(|s| !s.is_empty())
    });

    type StoreHandles = (
        Arc<dyn StateStore>,
        Option<Arc<SqliteStore>>,
        Option<Arc<PostgresStore>>,
    );
    let (store, sqlite_store_opt, pg_store_opt): StoreHandles =
        match db_url.as_deref().map(parse_database_url).transpose()? {
            Some(DatabaseBackend::Postgres(pg_cfg)) => {
                let redacted = redact_database_url(&pg_cfg.url);
                info!(
                    database_url = %redacted,
                    max_connections = pg_cfg.max_connections,
                    pgbouncer_compatible = pg_cfg.pgbouncer_compatible,
                    "initializing PostgreSQL store"
                );
                let pg_store = Arc::new(PostgresStore::connect(pg_cfg).await?);
                info!(
                    database_url = %redacted,
                    "PostgreSQL migrations initialized"
                );
                (
                    Arc::clone(&pg_store) as Arc<dyn StateStore>,
                    None,
                    Some(pg_store),
                )
            }
            Some(DatabaseBackend::Sqlite { path, config }) => {
                let sync_mode = SqliteSynchronousMode::from_env();
                let mut cfg = config;
                cfg.synchronous_mode = sync_mode;
                let sqlite_store = Arc::new(
                    SqliteStore::connect_with_config(std::path::Path::new(&path), cfg).await?,
                );
                info!(
                    path = %path,
                    synchronous_mode = sync_mode.as_str(),
                    "initialized SQLite WAL store"
                );
                (
                    Arc::clone(&sqlite_store) as Arc<dyn StateStore>,
                    Some(sqlite_store),
                    None,
                )
            }
            None => {
                let db_path = data_dir.join("orbit.db");
                let sync_mode = SqliteSynchronousMode::from_env();
                let sqlite_store = Arc::new(
                    SqliteStore::connect_with_config(
                        &db_path,
                        SqliteConfig {
                            synchronous_mode: sync_mode,
                            ..Default::default()
                        },
                    )
                    .await?,
                );
                info!(
                    synchronous_mode = sync_mode.as_str(),
                    "initialized SQLite WAL store"
                );
                (
                    Arc::clone(&sqlite_store) as Arc<dyn StateStore>,
                    Some(sqlite_store),
                    None,
                )
            }
        };
    let cli_artifact_url = cli_args
        .windows(2)
        .find(|w| w[0] == "--artifact-store-url")
        .map(|w| w[1].clone());
    let artifact_url = cli_artifact_url.or_else(|| {
        std::env::var("ORBIT_ARTIFACT_STORE_URL")
            .ok()
            .filter(|s| !s.is_empty())
    });
    let artifacts: Arc<dyn ArtifactStore> = match artifact_url {
        Some(ref url) => match parse_artifact_store_url(url)? {
            ArtifactBackend::Local(path) => {
                let local = LocalArtifactStore::new(&path);
                let cleaned_temps = local.cleanup_orphaned_temps()?;
                if cleaned_temps > 0 {
                    info!(cleaned_temps, "cleaned orphaned artifact temp files");
                }
                info!(backend = "local", "initialized local artifact store");
                Arc::new(local)
            }
            ArtifactBackend::S3(s3_cfg) => {
                let desc = redact_artifact_config(&s3_cfg);
                let s3 = ObjectArtifactStore::from_s3_config(&s3_cfg)?;
                info!(backend = "s3", store = %desc, "initialized S3-compatible artifact store");
                Arc::new(s3)
            }
        },
        None => {
            let local = LocalArtifactStore::new(&data_dir);
            let cleaned_temps = local.cleanup_orphaned_temps()?;
            if cleaned_temps > 0 {
                info!(cleaned_temps, "cleaned orphaned artifact temp files");
            }
            Arc::new(local)
        }
    };

    // Bind TCP listener first so ephemeral port (e.g. :0) can be passed as ORBIT_GATEWAY_URL
    let listener = TcpListener::bind(bind_addr).await?;
    let actual_addr = listener.local_addr()?;
    let gateway_url = format!("http://{actual_addr}");

    // Configure LLM Gateway (Vault + Per-Provider TPM/RPM Shaper + Fleet Budget)
    let vault = Arc::new(SecretVault::from_env_all_providers());
    let rpm: u32 = std::env::var("ORBIT_LLM_RPM")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(600);
    let tpm: u32 = std::env::var("ORBIT_LLM_TPM")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1_000_000);
    let resolved_presets: Vec<orbit_core::ProviderSpec> = orbit_core::builtin_provider_presets()
        .into_iter()
        .map(orbit_gateway::resolve_provider_env)
        .collect();
    let configured_ids = vault.configured_provider_ids(&resolved_presets);
    info!(
        configured_providers = ?configured_ids,
        "initialized SecretVault and multi-provider preset catalog"
    );
    let shaper = Arc::new(RateLimitShaper::from_env_with_providers(
        RateLimitConfig {
            rpm,
            tpm,
            window: Duration::from_secs(60),
        },
        &resolved_presets,
    ));

    let fleet_cap_nano = std::env::var("ORBIT_FLEET_BUDGET_NANO_USD")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(NanoUsd::try_from_u64)
        .transpose()?;

    let mut gw_config = GatewayConfig::default();
    if let Some(upstream) = std::env::var("ORBIT_LLM_UPSTREAM_URL")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::env::var("ORBIT_LLM_BASE_URL")
                .ok()
                .filter(|s| !s.is_empty())
        })
    {
        gw_config.upstream_url = upstream;
    }
    if let Some(timeout_ms) = std::env::var("ORBIT_LLM_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        gw_config.request_timeout_ms = timeout_ms;
    }
    if let Some(cap) = fleet_cap_nano {
        gw_config.fleet_limits = BudgetLimits {
            cost_nano_usd: Some(cap),
            ..Default::default()
        };
    }

    let watchdog = Arc::new(VelocityWatchdog::new(WatchdogConfig::default()));

    let gateway = Arc::new(
        LlmGateway::new(
            Arc::clone(&store),
            gw_config,
            Arc::clone(&vault),
            shaper,
            PricingTable::default(),
        )?
        .with_watchdog(Arc::clone(&watchdog))
        .with_artifacts(Arc::clone(&artifacts)),
    );

    if let Some(ref pg_store) = pg_store_opt {
        let pub_store = Arc::clone(&store);
        gateway
            .health_registry()
            .set_cooldown_notification_publisher(Arc::new(move |notif| {
                let s = Arc::clone(&pub_store);
                if let Ok(json) = serde_json::to_string(&notif) {
                    tokio::spawn(async move {
                        let _ = s.publish_provider_cooldown(&json).await;
                    });
                }
            }));

        let pg_sub_store = Arc::clone(pg_store);
        let gw_sync = Arc::clone(&gateway);
        tokio::spawn(async move {
            let mut backoff_ms = 250u64;
            loop {
                match pg_sub_store.subscribe_provider_cooldowns().await {
                    Ok(mut cooldown_rx) => {
                        backoff_ms = 250;
                        loop {
                            match cooldown_rx.next_notification().await {
                                Ok(payload) => {
                                    if let Some(notif) =
                                        orbit_core::ProviderCooldownNotification::parse_json(
                                            &payload,
                                        )
                                    {
                                        gw_sync
                                            .health_registry()
                                            .apply_remote_cooldown_notification(
                                                &notif,
                                                time::OffsetDateTime::now_utc(),
                                            );
                                    } else if let Ok(sig) =
                                        serde_json::from_str::<orbit_core::ProviderCooldownSignal>(
                                            &payload,
                                        )
                                    {
                                        gw_sync.health_registry().apply_remote_cooldown(
                                            &sig,
                                            time::OffsetDateTime::now_utc(),
                                        );
                                    } else {
                                        tracing::debug!(
                                            "ignoring malformed provider cooldown pg_notify payload"
                                        );
                                    }
                                }
                                Err(err) => {
                                    tracing::warn!(
                                        error = %err,
                                        retry_in_ms = backoff_ms,
                                        "provider cooldown pg_notify stream disconnected; reconnecting"
                                    );
                                    break;
                                }
                            }
                        }
                    }
                    Err(err) => {
                        tracing::warn!(
                            error = %err,
                            retry_in_ms = backoff_ms,
                            "provider cooldown pg_notify subscribe failed; retrying"
                        );
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(backoff_ms)).await;
                backoff_ms = (backoff_ms.saturating_mul(2)).min(30_000);
            }
        });
    }

    let tool_gateway = Arc::new(
        ToolGateway::new(
            Arc::clone(&store),
            Arc::clone(&artifacts),
            vault,
            ToolGatewayConfig::default(),
        )?
        .with_shared_budget(gateway.shared_budget())
        .with_watchdog(Arc::clone(&watchdog)),
    );

    let ipc_address = default_ipc_address(&data_dir, Uuid::new_v4());
    let mut sup_config = SupervisorConfig::new(worker_bin, ipc_address);
    sup_config.gateway_url = Some(gateway_url);
    sup_config.worker_auth_token = Some(worker_secret);
    sup_config.allow_local_http_push = std::env::var("ORBIT_ALLOW_LOCAL_HTTP_PUSH")
        .ok()
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "on"))
        .unwrap_or(auth_config.mode == orbit_api::auth::AuthMode::Local);
    sup_config.scheduler = SchedulerConfig {
        max_global_concurrency: max_concurrency,
        max_per_agent_concurrency: max_concurrency,
    };

    let wd_hook = Arc::clone(&watchdog);
    let mut sup =
        Supervisor::new(Arc::clone(&store), sup_config).with_progress_hook(Arc::new(move |tid| {
            wd_hook.record_progress(tid);
        }));

    let cli_arg = |flag: &str| -> Option<String> {
        cli_args
            .windows(2)
            .find(|w| w[0] == flag)
            .map(|w| w[1].clone())
    };
    let grpc_bind = cli_arg("--grpc-bind").or_else(|| {
        std::env::var("ORBIT_GRPC_BIND")
            .ok()
            .filter(|s| !s.is_empty())
    });
    let grpc_server_cfg = if let Some(ref bind_str) = grpc_bind {
        let bind_addr: SocketAddr = bind_str.parse()?;
        let auth_tok = cli_arg("--worker-auth-token").or_else(|| {
            std::env::var("ORBIT_WORKER_AUTH_TOKEN")
                .ok()
                .filter(|s| !s.is_empty())
        });
        let tls_cert = cli_arg("--grpc-tls-cert").or_else(|| {
            std::env::var("ORBIT_GRPC_TLS_CERT")
                .ok()
                .filter(|s| !s.is_empty())
        });
        let tls_key = cli_arg("--grpc-tls-key").or_else(|| {
            std::env::var("ORBIT_GRPC_TLS_KEY")
                .ok()
                .filter(|s| !s.is_empty())
        });
        let client_ca = cli_arg("--grpc-client-ca").or_else(|| {
            std::env::var("ORBIT_GRPC_CLIENT_CA")
                .ok()
                .filter(|s| !s.is_empty())
        });
        let tls = match (tls_cert, tls_key) {
            (Some(c), Some(k)) => Some(ServerTlsConfig::from_files(
                c,
                k,
                client_ca.as_deref().map(std::path::Path::new),
            )?),
            (None, None) => None,
            _ => anyhow::bail!("both --grpc-tls-cert and --grpc-tls-key must be provided"),
        };
        let registry = Arc::new(RemoteWorkerRegistry::new(
            Arc::clone(&store),
            DEFAULT_MAX_GRPC_FRAME_BYTES,
        ));
        sup = sup.with_remote_dispatcher(Arc::clone(&registry) as Arc<dyn RemoteDispatcher>);
        Some((
            GrpcServerConfig {
                bind_addr,
                tls,
                bearer_auth: auth_tok.map(BearerAuthConfig::new),
                max_frame_bytes: DEFAULT_MAX_GRPC_FRAME_BYTES,
                ..Default::default()
            },
            registry,
        ))
    } else {
        None
    };

    let supervisor = Arc::new(sup);
    let report = supervisor.recover_on_startup().await?;
    info!(
        tasks_marked_recovering = report.tasks_marked_recovering,
        effects_marked_unknown = report.effects_marked_unknown,
        tasks_paused_for_unknown_effect = report.tasks_paused_for_unknown_effect,
        orphaned_reservations_released = report.orphaned_reservations_released,
        workers_marked_offline = report.workers_marked_offline,
        "startup crash reconciliation complete"
    );

    let sup_handle = supervisor.handle();
    if let Some(ref pg_store) = pg_store_opt {
        let pg_for_wakeup = Arc::clone(pg_store);
        let sup_wakeup = sup_handle.clone();
        tokio::spawn(async move {
            let mut backoff = Duration::from_secs(1);
            loop {
                match pg_for_wakeup.subscribe_wakeups().await {
                    Ok(mut wakeups) => {
                        backoff = Duration::from_secs(1);
                        while let Ok(payload) = wakeups.next_notification().await {
                            tracing::debug!(payload = %payload, "pg wakeup -> notify scheduler");
                            sup_wakeup.notify_work();
                        }
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "pg wakeup listener subscribe failed; retrying");
                    }
                }
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(30));
            }
        });
    }
    let shutdown = CancellationToken::new();
    let sup_shutdown = shutdown.clone();
    let sup_task = tokio::spawn(async move {
        if let Err(e) = supervisor.run(sup_shutdown).await {
            tracing::error!(error = %e, "supervisor exited with error");
        }
    });

    let planner = Arc::new(PlanningEngine::new(
        Arc::clone(&store),
        Arc::clone(&gateway),
    ));
    let context_builder = Arc::new(ContextBuilderService::new(
        Arc::clone(&store),
        Arc::clone(&artifacts),
    ));
    let verifier = Arc::new(VerificationEngine::new(
        Arc::clone(&store),
        Arc::clone(&gateway),
        Arc::clone(&planner),
    ));

    if let Some(raw_key) = bootstrap_admin_key.as_deref() {
        let key_hash = hash_api_key(raw_key);
        if store.lookup_api_key_by_hash(&key_hash).await?.is_none() {
            let prefix: String = raw_key.chars().take(12).collect();
            store
                .create_api_key(orbit_state::CreateApiKeyParams {
                    key_id: Uuid::new_v4(),
                    tenant_id: TenantId::default_tenant(),
                    name: "bootstrap-admin".to_string(),
                    project_id: None,
                    key_prefix: prefix,
                    key_suffix: None,
                    encrypted_secret_blob: None,
                    key_hash_sha256: key_hash,
                    roles: vec![Role::Admin],
                    expires_at: None,
                    created_at: time::OffsetDateTime::now_utc(),
                })
                .await?;
            info!("seeded bootstrap admin API key for default tenant");
        }
    }

    let draining = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ops_raw = orbit_api::OpsRuntimeState::from_env(auth_config.mode)
        .with_sandbox_disabled_flag(tool_gateway.sandbox_kill_switch_handle());
    if let Ok(endpoint) = std::env::var("ORBIT_SIGNER_ENDPOINT") {
        let ep = endpoint.trim();
        if !ep.is_empty() {
            ops_raw.set_receipt_signer(Arc::new(orbit_signer::IsolatedSocketSigner::new(ep)));
        }
    }
    let boot_now = time::OffsetDateTime::now_utc();
    if let Ok(ks) = store.get_platform_kill_switches(boot_now).await {
        ops_raw.apply_kill_switches(ks);
    }
    if let Ok(ro) = store.get_platform_rate_overrides(boot_now).await {
        gateway.update_model_pricing_overrides(&ro.model_pricing_overrides);
        ops_raw.apply_rate_overrides(ro);
    }
    let ops = Arc::new(ops_raw);
    {
        let mut keyring: Vec<(String, [u8; 32])> = orbit_core::VERIFYING_KEY_RING
            .iter()
            .map(|e| (e.kid.to_string(), e.public_key))
            .collect();
        if !cfg!(feature = "commercial") {
            if let Ok(pub_hex) = std::env::var("ORBIT_LICENSE_PUBLIC_KEY") {
                let trimmed = pub_hex.trim();
                if !trimmed.is_empty() {
                    let pk = orbit_core::parse_verifying_key_hex(trimmed)
                        .map_err(|e| anyhow::anyhow!("invalid ORBIT_LICENSE_PUBLIC_KEY: {e}"))?;
                    // Allow override for default kid "k1" in non-commercial dev/test builds.
                    if let Some(entry) = keyring.iter_mut().find(|(k, _)| k == "k1") {
                        entry.1 = pk;
                    } else {
                        keyring.push(("k1".to_string(), pk));
                    }
                }
            }
        } else if std::env::var("ORBIT_LICENSE_PUBLIC_KEY")
            .ok()
            .is_some_and(|s| !s.trim().is_empty())
        {
            tracing::warn!(
                "ORBIT_LICENSE_PUBLIC_KEY is ignored in commercial builds; using compiled-in VERIFYING_KEY_RING only"
            );
        }

        let raw_lic_opt = std::env::var("ORBIT_LICENSE_KEY")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let deployment_id = std::env::var("ORBIT_DEPLOYMENT_ID")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        if let Some(raw_lic) = raw_lic_opt {
            let enforce = cfg!(feature = "commercial")
                || std::env::var("ORBIT_LICENSE_ENFORCE")
                    .map(|v| v.trim() != "0" && !v.eq_ignore_ascii_case("false"))
                    .unwrap_or(true);
            ops.configure_license(
                Some(raw_lic),
                keyring,
                deployment_id,
                orbit_core::LicenseStatus::community(),
            );
            match ops.verify_and_enforce_license(store.as_ref()).await {
                Ok(status) => {
                    info!(
                        tier = %status.tier,
                        license_id = status.license_id.as_deref().unwrap_or(""),
                        subject = status.subject.as_deref().unwrap_or(""),
                        in_grace_period = status.in_grace_period,
                        "verified offline ORBIT license"
                    );
                    if status.in_grace_period {
                        tracing::warn!(
                            license_id = status.license_id.as_deref().unwrap_or(""),
                            "ORBIT license is in renewal grace period; please renew soon"
                        );
                    }
                }
                Err(err) => {
                    if enforce {
                        return Err(anyhow::anyhow!("invalid ORBIT_LICENSE_KEY: {err}"));
                    }
                    tracing::warn!(error = %err, "ORBIT_LICENSE_KEY invalid; falling back to community mode because ORBIT_LICENSE_ENFORCE=0");
                    ops.configure_license(
                        None,
                        Vec::new(),
                        None,
                        orbit_core::LicenseStatus::community(),
                    );
                }
            }
        } else if cfg!(feature = "commercial") {
            return Err(anyhow::anyhow!(
                "ORBIT_LICENSE_KEY is required when orbitd is built with --features commercial"
            ));
        }
    }

    // Periodic 60-second runtime license & anti-clock-rollback guard
    {
        let lic_store = Arc::clone(&store);
        let lic_ops = Arc::clone(&ops);
        let lic_draining = Arc::clone(&draining);
        let lic_shutdown = shutdown.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(60));
            ticker.tick().await;
            loop {
                tokio::select! {
                    _ = lic_shutdown.cancelled() => break,
                    _ = ticker.tick() => {
                        if lic_draining.load(std::sync::atomic::Ordering::SeqCst) {
                            break;
                        }
                        match lic_ops.verify_and_enforce_license(lic_store.as_ref()).await {
                            Ok(status) => {
                                if status.in_grace_period {
                                    tracing::warn!(
                                        license_id = status.license_id.as_deref().unwrap_or(""),
                                        "ORBIT license is in renewal grace period"
                                    );
                                }
                            }
                            Err(err) => {
                                tracing::error!(error = %err, "runtime license guard failed; mutating endpoints will fail closed");
                            }
                        }
                    }
                }
            }
        });
    }

    let gc_interval_secs: u64 = std::env::var("ORBIT_GC_INTERVAL_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300);
    if gc_interval_secs > 0 {
        let gc_cfg = orbit_state::GcConfig {
            event_retention_days: std::env::var("ORBIT_EVENT_RETENTION_DAYS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
            artifact_gc_enabled: std::env::var("ORBIT_ARTIFACT_GC_ENABLED")
                .map(|v| v != "0" && !v.eq_ignore_ascii_case("false"))
                .unwrap_or(true),
            min_artifact_age_secs: std::env::var("ORBIT_ARTIFACT_GC_MIN_AGE_SECS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(3600),
        };
        let gc_store = Arc::clone(&store);
        let gc_artifacts = Arc::clone(&artifacts);
        let gc_ops = Arc::clone(&ops);
        let gc_draining = Arc::clone(&draining);
        let gc_sup = sup_handle.clone();
        let gc_shutdown = shutdown.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(gc_interval_secs));
            ticker.tick().await;
            loop {
                tokio::select! {
                    _ = gc_shutdown.cancelled() => break,
                    _ = ticker.tick() => {
                        if gc_draining.load(std::sync::atomic::Ordering::SeqCst) {
                            break;
                        }
                        gc_sup.prune_retries(4096).await;
                        match orbit_state::run_gc_pass(
                            gc_store.as_ref(),
                            gc_artifacts.as_ref(),
                            &gc_cfg,
                            time::OffsetDateTime::now_utc(),
                        ).await {
                            Ok(report) => {
                                gc_ops.gc_runs_total.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                gc_ops.gc_rows_reclaimed_total.fetch_add(
                                    report.expired_state_deleted + report.expired_cache_deleted + report.old_events_deleted,
                                    std::sync::atomic::Ordering::Relaxed,
                                );
                                gc_ops.gc_artifacts_reclaimed_total.fetch_add(
                                    report.artifacts_deleted,
                                    std::sync::atomic::Ordering::Relaxed,
                                );
                            }
                            Err(err) => {
                                tracing::warn!(error = %err, "background GC pass failed");
                            }
                        }
                    }
                }
            }
        });
    }

    let app = build_router(AppState {
        store: Arc::clone(&store),
        artifacts,
        supervisor: sup_handle,
        gateway: Some(gateway),
        tool_gateway: Some(tool_gateway),
        planner: Some(planner),
        context_builder: Some(context_builder),
        verifier: Some(verifier),
        api_key,
        auth_config,
        ui_dir,
        cors_origins,
        draining: Arc::clone(&draining),
        ops,
    });

    info!(%actual_addr, "orbitd HTTP/JSON control plane listening");

    let grpc_task = if let Some((grpc_cfg, registry)) = grpc_server_cfg {
        let grpc_addr = grpc_cfg.bind_addr;
        let grpc_shutdown = shutdown.clone();
        info!(%grpc_addr, "orbitd gRPC remote worker listener starting");
        Some(tokio::spawn(async move {
            if let Err(e) = serve_grpc(grpc_cfg, registry, grpc_shutdown).await {
                tracing::error!(error = %e, "gRPC server exited with error");
            }
        }))
    } else {
        None
    };

    let grace_secs: u64 = std::env::var("ORBIT_SHUTDOWN_GRACE_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(15)
        .max(1);
    let drain_flag = Arc::clone(&draining);
    let serve_shutdown = shutdown.clone();
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            wait_for_shutdown_signal().await;
            info!(
                "shutdown signal received; marking draining=true and cancelling active dispatchers"
            );
            drain_flag.store(true, std::sync::atomic::Ordering::SeqCst);
            serve_shutdown.cancel();
        })
        .await?;

    let drain_timeout = Duration::from_secs(grace_secs);
    let _ = tokio::time::timeout(drain_timeout, async {
        if let Some(gt) = grpc_task {
            let _ = gt.await;
        }
        let _ = sup_task.await;
    })
    .await;

    // Flush SQLite WAL cleanly on shutdown if running SQLite backend.
    if let Some(ref sq) = sqlite_store_opt {
        if let Ok(stats) = sq
            .wal_checkpoint(orbit_state::WalCheckpointMode::Truncate)
            .await
        {
            info!(
                busy = stats.busy,
                log_frames = stats.log_frames,
                checkpointed_frames = stats.checkpointed_frames,
                "SQLite WAL checkpoint(TRUNCATE) on shutdown"
            );
        }
    }
    telemetry_guard.shutdown();
    Ok(())
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                if let Some(ref mut s) = sigterm {
                    let _ = s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
