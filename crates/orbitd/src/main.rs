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
    let auth_config = AuthConfig {
        mode: auth_mode,
        oidc: OidcConfig::from_env(),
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

    let store: Arc<dyn StateStore> = match db_url.as_deref().map(parse_database_url).transpose()? {
        Some(DatabaseBackend::Postgres(pg_cfg)) => {
            let redacted = redact_database_url(&pg_cfg.url);
            info!(
                database_url = %redacted,
                max_connections = pg_cfg.max_connections,
                pgbouncer_compatible = pg_cfg.pgbouncer_compatible,
                "initializing PostgreSQL store"
            );
            let pg_store = Arc::new(PostgresStore::connect(pg_cfg).await?);
            if let Ok(mut wakeups) = pg_store.subscribe_wakeups().await {
                tokio::spawn(async move {
                    while let Ok(payload) = wakeups.next_notification().await {
                        tracing::debug!(payload = %payload, "pg wakeup");
                    }
                });
            }
            info!(
                database_url = %redacted,
                "PostgreSQL migrations and wakeup listener initialized"
            );
            pg_store
        }
        Some(DatabaseBackend::Sqlite { path, config }) => {
            let sync_mode = SqliteSynchronousMode::from_env();
            let mut cfg = config;
            cfg.synchronous_mode = sync_mode;
            let sqlite_store =
                Arc::new(SqliteStore::connect_with_config(std::path::Path::new(&path), cfg).await?);
            info!(
                path = %path,
                synchronous_mode = sync_mode.as_str(),
                "initialized SQLite WAL store"
            );
            sqlite_store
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
            sqlite_store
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
        .with_watchdog(Arc::clone(&watchdog)),
    );

    let tool_gateway = Arc::new(
        ToolGateway::new(
            Arc::clone(&store),
            Arc::clone(&artifacts),
            vault,
            ToolGatewayConfig::default(),
        )?
        .with_watchdog(Arc::clone(&watchdog)),
    );

    let ipc_address = default_ipc_address(&data_dir, Uuid::new_v4());
    let mut sup_config = SupervisorConfig::new(worker_bin, ipc_address);
    sup_config.gateway_url = Some(gateway_url);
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
                    key_prefix: prefix,
                    key_hash_sha256: key_hash,
                    roles: vec![Role::Admin],
                    expires_at: None,
                    created_at: time::OffsetDateTime::now_utc(),
                })
                .await?;
            info!("seeded bootstrap admin API key for default tenant");
        }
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

    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
            info!("shutdown signal received");
            shutdown.cancel();
        })
        .await?;

    if let Some(gt) = grpc_task {
        let _ = gt.await;
    }
    let _ = sup_task.await;
    telemetry_guard.shutdown();
    Ok(())
}
