//! `orbit` — P0 Operator & Developer CLI (`REQ-DX-005`, `REQ-DX-006`).

mod client;
mod top;

use std::path::PathBuf;
use std::process::Command;

use clap::{Parser, Subcommand, ValueEnum};
use orbit_core::{
    ContentDigest, ExecutionMode, ModelHealthStatus, Role, TaskState, TenantId, TenantQuota,
};
use orbit_protocol::{CreateApiKeyRequest, CreateTenantRequest, ResolvedEffectTarget};
use serde::Serialize;
use uuid::Uuid;

use crate::client::OrbitHttpClient;

#[derive(Parser)]
#[command(
    name = "orbit",
    version,
    about = "ORBIT userspace execution kernel CLI"
)]
struct Cli {
    /// ORBIT kernel HTTP base URL.
    #[arg(
        long,
        env = "ORBIT_URL",
        default_value = "http://127.0.0.1:8080",
        global = true
    )]
    url: String,

    /// Optional Bearer API key.
    #[arg(long, env = "ORBIT_API_KEY", global = true)]
    api_key: Option<String>,

    /// Emit machine-readable JSON output.
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Start the local `orbitd` kernel daemon.
    Up {
        #[arg(long, default_value = "127.0.0.1:8080")]
        bind: String,
        #[arg(long, default_value = ".orbit")]
        data_dir: PathBuf,
        #[arg(long, default_value_t = 8)]
        max_concurrency: usize,
    },
    /// Show kernel health, SQLite version, active concurrency, and queue depth.
    Status,
    /// Manage registered agents.
    Agents {
        #[command(subcommand)]
        action: AgentsAction,
    },
    /// Inspect and control tasks.
    Tasks {
        #[command(subcommand)]
        action: TasksAction,
    },
    /// Display chronological execution timeline, checkpoints, and side effects for a task.
    Trace { task_id: Uuid },
    /// Resolve a PAUSED OUTCOME_UNKNOWN external side effect.
    Approve {
        effect_id: Uuid,
        #[arg(long, value_enum)]
        outcome: ApproveOutcome,
        #[arg(long)]
        actor: String,
        #[arg(long, default_value = "")]
        note: String,
    },
    /// Cancel or forcibly terminate a queued/running task.
    Kill {
        task_id: Uuid,
        #[arg(long, default_value = "killed via orbit CLI")]
        reason: String,
        #[arg(long)]
        force: bool,
    },
    /// Replay a recorded execution in zero-network or hybrid-fork mode (or `orbit replay honest <task_id>`).
    Replay {
        /// Task UUID, or literal `honest` for F1.3 honest 3-mode replay.
        target: String,
        /// Task UUID when using `orbit replay honest <task_id>`.
        honest_task_id: Option<Uuid>,
        #[arg(long, value_enum, default_value_t = ReplayModeArg::Recorded)]
        mode: ReplayModeArg,
        #[arg(long = "fork-after")]
        fork_after: Option<String>,
        #[arg(long = "fork-after-step")]
        fork_after_step: Option<String>,
        #[arg(long)]
        workspace: Option<Uuid>,
        #[arg(long = "expected-base-tree-sha")]
        expected_base_tree_sha: Option<String>,
        #[arg(long)]
        wait: bool,
        #[arg(long)]
        json: bool,
    },
    /// Inspect and manage registered external tools.
    Tools {
        #[command(subcommand)]
        action: ToolsAction,
    },
    /// Show execution reliability, Measured vs. Estimated cost, and gateway overhead metrics.
    Metrics,
    /// Inspect active and historical OS worker processes.
    Workers {
        #[command(subcommand)]
        action: WorkersAction,
    },
    /// Connect a Stage 2 remote worker to `orbitd` over gRPC/TLS.
    Worker {
        #[command(subcommand)]
        action: Box<WorkerAction>,
    },
    /// Inspect workflow DAGs, task dependencies, and quorum barriers.
    Workflows {
        #[command(subcommand)]
        action: WorkflowsAction,
    },
    /// Inspect versioned shared blackboard state.
    State {
        #[command(subcommand)]
        action: StateAction,
    },
    /// Inspect active TTL resource leases.
    Leases {
        #[command(subcommand)]
        action: LeasesAction,
    },
    /// Inspect dead-lettered and expired mailbox messages.
    Dlq {
        #[command(subcommand)]
        action: DlqAction,
    },
    /// Inspect and manage registered LLM models.
    Models {
        #[command(subcommand)]
        action: ModelsAction,
    },
    /// Live operator monitor (or single non-interactive snapshot with --once).
    Top {
        #[arg(long = "interval-ms", default_value_t = 1000)]
        interval_ms: u64,
        #[arg(long)]
        once: bool,
    },
    /// Generate and optionally execute an execution plan from a high-level goal.
    Plan {
        goal: String,
        #[arg(long)]
        require_approval: bool,
        #[arg(long, default_value_t = 20)]
        max_tasks: u32,
        #[arg(long, default_value_t = 2)]
        max_replans: u32,
        #[arg(long)]
        budget_nano_usd: Option<u64>,
    },
    /// Inspect and approve execution plans.
    Plans {
        #[command(subcommand)]
        action: PlansAction,
    },
    /// Run a goal end-to-end (automatically short-circuits simple goals to one agent).
    RunGoal {
        goal: String,
        #[arg(long, value_enum, default_value_t = GoalModeArg::Auto)]
        mode: GoalModeArg,
        #[arg(long)]
        wait: bool,
        #[arg(long = "timeout-ms", default_value_t = 120_000)]
        timeout_ms: u64,
        #[arg(long)]
        require_approval: bool,
        #[arg(long = "max-usd")]
        max_usd: Option<f64>,
        #[arg(long)]
        project: Option<String>,
    },
    /// List and inspect Smart Goals.
    Goals {
        #[command(subcommand)]
        action: GoalsAction,
    },
    /// Inspect cross-model context bundles.
    Context {
        #[command(subcommand)]
        action: ContextAction,
    },
    /// Inspect verification engine runs.
    Verifications {
        #[command(subcommand)]
        action: VerificationsAction,
    },
    /// Manage multi-tenant namespaces.
    Tenants {
        #[command(subcommand)]
        action: TenantsAction,
    },
    /// Manage hashed API keys for tenants.
    Auth {
        #[command(subcommand)]
        action: AuthActionCli,
    },
    /// Export tamper-evident tenant audit logs.
    Audit {
        #[command(subcommand)]
        action: AuditAction,
    },
    /// Inspect and register multi-provider LLM endpoints.
    Providers {
        #[command(subcommand)]
        action: ProvidersAction,
    },
    /// Inject or list live steering directives for a running/paused task.
    Steer {
        task_id: Uuid,
        message: Option<String>,
        #[arg(long)]
        list: bool,
    },
    /// Inspect and verify signed Run Receipts (`orbit.receipt.v1`).
    Receipts {
        #[command(subcommand)]
        action: ReceiptsAction,
    },
    /// Manage receipt signing keys and export public keyrings.
    Keys {
        #[command(subcommand)]
        action: KeysAction,
    },
    /// Inspect isolated workspaces, versioned files, and active leases.
    Workspaces {
        #[command(subcommand)]
        action: WorkspacesAction,
    },
    /// Manage compiled, content-addressed Worker Cards (F2.1).
    Cards {
        #[command(subcommand)]
        action: CardsAction,
    },
    /// Inspect earned automation status, promotion queue, drift, and audit logs (F2.3).
    Autonomy {
        #[command(subcommand)]
        action: AutonomyAction,
    },
    /// List and trigger policy-guarded Worker Card schedules (F2.3).
    Schedules {
        #[command(subcommand)]
        action: SchedulesAction,
    },
    /// Preview and execute scoped CoW recovery (Lancet file revert + LIFO Saga compensators).
    Recover {
        #[command(subcommand)]
        action: RecoverAction,
    },
    /// Offline commercial license verification (zero network calls).
    License {
        #[command(subcommand)]
        action: LicenseAction,
    },
    /// Offline embedded documentation guides (zero network calls).
    Guide {
        /// Topic name (`quickstart`, `decorators`, `gateway`, `security`, `traps`).
        topic: Option<String>,
        /// List available offline guide topics.
        #[arg(long)]
        list: bool,
    },
}

#[derive(Subcommand)]
enum ReceiptsAction {
    /// Inspect a signed run receipt by receipt_id or task_id.
    Inspect {
        id: String,
        #[arg(long)]
        json: bool,
    },
    /// Verify a signed run receipt (works 100% offline with a JSON file + `--keyring`).
    Verify {
        target: String,
        #[arg(long)]
        keyring: Option<PathBuf>,
        #[arg(long)]
        strict_revoked: bool,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum KeysAction {
    /// List public receipt signing keys.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Export the public receipt signing keyring JSON for offline verification.
    Export {
        #[arg(long)]
        out: PathBuf,
    },
    /// Rotate the active receipt signing key.
    Rotate {
        #[arg(long)]
        json: bool,
    },
    /// Revoke a receipt signing key by kid.
    Revoke {
        kid: String,
        #[arg(long)]
        reason: String,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum LicenseAction {
    /// Verify an `orb_lic_v1...` offline Ed25519 license key.
    Verify {
        key: String,
        #[arg(long)]
        public_key_hex: Option<String>,
    },
}

#[derive(Subcommand)]
enum ProvidersAction {
    /// List built-in and custom LLM providers.
    List {
        #[arg(long)]
        configured: bool,
    },
    /// Register or override an LLM provider endpoint (keys live in env/SecretVault).
    Add {
        provider_id: String,
        #[arg(long)]
        base_url: String,
        #[arg(long, default_value = "openai")]
        protocol: ProviderProtocolArg,
        #[arg(long)]
        display_name: Option<String>,
        #[arg(long)]
        rpm: Option<u32>,
        #[arg(long)]
        tpm: Option<u32>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum ProviderProtocolArg {
    Openai,
    Anthropic,
}

#[derive(Subcommand)]
enum TenantsAction {
    /// List visible tenants.
    List,
    /// Create a new tenant namespace.
    Create {
        tenant_id: String,
        #[arg(long)]
        name: String,
    },
}

#[derive(Subcommand)]
enum AuthActionCli {
    /// Manage tenant API keys.
    Keys {
        #[command(subcommand)]
        action: AuthKeysAction,
    },
}

#[derive(Subcommand)]
enum AuthKeysAction {
    /// Issue a new hashed API key (prints plaintext once).
    Create {
        tenant_id: String,
        #[arg(long)]
        name: String,
        #[arg(long, default_value = "developer")]
        roles: String,
        #[arg(long)]
        expires_in: Option<u64>,
    },
    /// List API key metadata (non-secret).
    List {
        #[arg(long)]
        tenant_id: Option<String>,
    },
    /// Revoke an API key by UUID.
    Revoke { key_id: Uuid },
}

#[derive(Subcommand)]
enum AuditAction {
    /// Export tenant audit events with a SHA-256 bundle digest.
    Export {
        #[arg(long)]
        since: Option<String>,
        #[arg(long)]
        limit: Option<u32>,
    },
}

#[derive(Subcommand)]
enum WorkersAction {
    /// List registered workers and heartbeat timestamps.
    List,
    /// Gracefully drain (or resume) a worker node.
    Drain {
        worker_id: Uuid,
        /// Pass `--resume` to clear the draining flag and accept new dispatches again.
        #[arg(long)]
        resume: bool,
    },
}

#[derive(Subcommand)]
enum WorkerAction {
    /// Connect a remote worker over gRPC (`WorkerStream`) until Ctrl+C.
    Connect {
        /// Target gRPC endpoint (e.g., `http://127.0.0.1:50051` or `https://...`).
        endpoint: String,
        #[arg(long, default_value = "mock")]
        runtime: String,
        #[arg(long, default_value = "")]
        tags: String,
        /// Repeatable placement tag (e.g. `--tag gpu`).
        #[arg(long = "tag")]
        tag_list: Vec<String>,
        /// Repeatable placement label (e.g. `--label region=us-east`).
        #[arg(long = "label")]
        labels: Vec<String>,
        #[arg(long, default_value_t = 4)]
        max_concurrent: u32,
        #[arg(long, env = "ORBIT_WORKER_AUTH_TOKEN")]
        auth_token: Option<String>,
        #[arg(long)]
        tls_ca: Option<PathBuf>,
        #[arg(long, default_value = "localhost")]
        tls_domain: String,
        #[arg(long)]
        tls_cert: Option<PathBuf>,
        #[arg(long)]
        tls_key: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum WorkflowsAction {
    /// Show workflow DAG nodes, dependency edges, and barrier states.
    Show { workflow_id: Uuid },
}

#[derive(Clone, Copy, ValueEnum)]
enum StateScopeArg {
    #[value(name = "private_agent")]
    PrivateAgent,
    #[value(name = "task")]
    Task,
    #[value(name = "workflow")]
    Workflow,
    #[value(name = "shared_project")]
    SharedProject,
}

impl StateScopeArg {
    const fn as_str(self) -> &'static str {
        match self {
            Self::PrivateAgent => "private_agent",
            Self::Task => "task",
            Self::Workflow => "workflow",
            Self::SharedProject => "shared_project",
        }
    }
}

#[derive(Subcommand)]
enum StateAction {
    /// List versioned blackboard keys.
    List {
        #[arg(long, value_enum)]
        scope: Option<StateScopeArg>,
        #[arg(long = "scope-id")]
        scope_id: Option<String>,
    },
    /// Get a versioned blackboard entry by scope, scope ID, and key.
    Get {
        #[arg(long, value_enum)]
        scope: StateScopeArg,
        #[arg(long = "scope-id")]
        scope_id: String,
        #[arg(long)]
        key: String,
    },
    /// Search shared blackboard entries with 1-level progressive disclosure.
    Search {
        /// Search query text (FTS5/tsvector sanitized).
        query: String,
        #[arg(long = "scope-kind", value_enum)]
        scope_kind: Option<StateScopeArg>,
        #[arg(long = "scope-id")]
        scope_id: Option<String>,
        #[arg(long = "tag")]
        tags: Vec<String>,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
}

#[derive(Subcommand)]
enum LeasesAction {
    /// List active TTL resource leases.
    List,
}

#[derive(Subcommand)]
enum DlqAction {
    /// List dead-lettered and expired mailbox messages.
    List {
        #[arg(long = "workflow-id")]
        workflow_id: Option<Uuid>,
        #[arg(long = "mailbox-id")]
        mailbox_id: Option<String>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum ModelHealthArg {
    Healthy,
    Degraded,
    Unavailable,
}

impl From<ModelHealthArg> for ModelHealthStatus {
    fn from(value: ModelHealthArg) -> Self {
        match value {
            ModelHealthArg::Healthy => Self::Healthy,
            ModelHealthArg::Degraded => Self::Degraded,
            ModelHealthArg::Unavailable => Self::Unavailable,
        }
    }
}

#[derive(Subcommand)]
enum ModelsAction {
    /// List registered LLM models and their health/tier.
    List,
    /// Update a model's health status.
    Health {
        model_id: String,
        #[arg(value_enum)]
        health: ModelHealthArg,
    },
}

#[derive(Subcommand)]
enum PlansAction {
    /// List execution plans.
    List,
    /// Show details and revision history for an execution plan.
    Show { plan_id: String },
    /// Approve a `paused_for_approval` execution plan.
    Approve { plan_id: String },
}

#[derive(Clone, Copy, ValueEnum)]
enum GoalModeArg {
    Auto,
    Single,
    Multi,
}

#[derive(Subcommand)]
enum GoalsAction {
    /// List submitted goals for the current tenant.
    List {
        #[arg(long, default_value_t = 50)]
        limit: u32,
    },
    /// Show details for a single goal.
    Show { goal_id: Uuid },
}

#[derive(Subcommand)]
enum ContextAction {
    /// List context bundles assembled for a workflow.
    List {
        #[arg(long = "workflow-id")]
        workflow_id: String,
    },
}

#[derive(Subcommand)]
enum VerificationsAction {
    /// List verification runs for a workflow.
    List {
        #[arg(long = "workflow-id")]
        workflow_id: String,
    },
}

#[derive(Subcommand)]
enum ToolsAction {
    /// List registered external tools and quarantine/pin state.
    List,
    /// Un-quarantine a tool and update its pinned definition digest after human review.
    ApprovePin {
        tool_id: Uuid,
        #[arg(long)]
        digest: String,
    },
    /// Search authorized tools for a task using capability-filtered BM25.
    Search {
        #[arg(long)]
        task_id: Uuid,
        #[arg(long)]
        epoch: u64,
        query: String,
        #[arg(long, default_value_t = 10)]
        max_results: usize,
    },
}

#[derive(Subcommand)]
enum CardsAction {
    /// Register and compile a Worker Card from a YAML or JSON manifest file.
    Register {
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Dry-run validate and compute card_digest without DB writes.
    Validate {
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// List registered Worker Cards.
    List {
        #[arg(long)]
        slug: Option<String>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Inspect a compiled Worker Card and its trust states.
    Inspect {
        card_id: Uuid,
        #[arg(long)]
        json: bool,
    },
    /// Revoke a Worker Card and quarantine its trust states.
    Revoke {
        card_id: Uuid,
        #[arg(long)]
        reason: String,
        #[arg(long)]
        json: bool,
    },
    /// Export an A2A-compatible discovery card JSON.
    A2a {
        card_id: Uuid,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum AutonomyAction {
    /// Show earned autonomy status, Wilson 95% LCB, and drift report for a Worker Card.
    Status {
        card_id: Uuid,
        #[arg(long)]
        statistical_governance: bool,
        #[arg(long)]
        min_baseline: Option<u64>,
        #[arg(long)]
        json: bool,
    },
    /// Request a human-gated trust-tier promotion.
    RequestPromotion {
        card_id: Uuid,
        #[arg(long)]
        risk: String,
        #[arg(long)]
        to: String,
        #[arg(long)]
        json: bool,
    },
    /// List trust-tier promotion requests.
    Queue {
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Approve or reject a pending promotion request.
    Decide {
        request_id: Uuid,
        #[arg(long)]
        decision: String,
        #[arg(long, default_value = "")]
        note: String,
        #[arg(long)]
        json: bool,
    },
    /// Evaluate zero-tolerance faults and CUSUM/dual-window drift for a Worker Card.
    EvaluateDrift {
        card_id: Uuid,
        #[arg(long)]
        json: bool,
    },
    /// Show append-only trust-tier audit log for a Worker Card.
    AuditLog {
        card_id: Uuid,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum SchedulesAction {
    /// List policy-guarded Worker Card schedules.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Trigger a policy-guarded schedule run.
    Trigger {
        schedule_id: Uuid,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum WorkspacesAction {
    /// List registered workspaces.
    List {
        #[arg(long)]
        json: bool,
    },
    /// List tracked versioned files in a workspace.
    Files {
        workspace_id: Uuid,
        #[arg(long)]
        json: bool,
    },
    /// List active workspace leases and contention state.
    Leases {
        workspace_id: Uuid,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum RecoveryScopeArg {
    Full,
    #[value(name = "local_workspace_only")]
    LocalWorkspaceOnly,
}

#[derive(Subcommand)]
enum RecoverAction {
    /// Preview a scoped CoW recovery plan without mutating files or external systems.
    Preview {
        workspace_id: Uuid,
        #[arg(long)]
        task: Uuid,
        #[arg(long, value_enum, default_value_t = RecoveryScopeArg::Full)]
        scope: RecoveryScopeArg,
        #[arg(long = "ack-irreversible")]
        ack_irreversible: bool,
        #[arg(long)]
        json: bool,
    },
    /// Execute a scoped CoW revert (fails closed on irreversible effects or sibling conflicts).
    Revert {
        workspace_id: Uuid,
        #[arg(long)]
        task: Uuid,
        #[arg(long, value_enum, default_value_t = RecoveryScopeArg::Full)]
        scope: RecoveryScopeArg,
        #[arg(long = "ack-irreversible")]
        ack_irreversible: bool,
        #[arg(long = "skip-conflicts")]
        skip_conflicts: bool,
        #[arg(long = "run-sagas")]
        run_sagas: bool,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum ReplayModeArg {
    Recorded,
    Hybrid,
    #[value(name = "forensic_inspect")]
    ForensicInspect,
    #[value(name = "recorded_replay")]
    RecordedReplay,
    #[value(name = "hybrid_fork")]
    HybridFork,
}

#[derive(Subcommand)]
enum AgentsAction {
    /// List registered agents.
    List,
}

#[derive(Subcommand)]
enum TasksAction {
    /// List tasks (optionally filtered by status).
    List {
        #[arg(long)]
        status: Option<String>,
    },
    /// Quarantine a task to block downstream commits and DAG edges.
    Quarantine {
        task_id: Uuid,
        #[arg(long)]
        reason: String,
        #[arg(long)]
        json: bool,
    },
    /// Release a quarantined task after operator review.
    ReleaseQuarantine {
        task_id: Uuid,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum ApproveOutcome {
    Succeeded,
    FailedSafe,
}

#[derive(Serialize)]
struct TraceBundle<E, EV, C, EF> {
    execution: E,
    events: EV,
    checkpoints: C,
    effects: EF,
}

fn main() {
    let exit_code = std::thread::Builder::new()
        .name("orbit-cli-main".to_string())
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("failed to initialize tokio runtime");
            rt.block_on(async {
                if let Err(err) = run().await {
                    eprintln!("error: {err}");
                    return 1;
                }
                0
            })
        })
        .expect("failed to spawn orbit-cli main thread")
        .join()
        .expect("orbit-cli main thread panicked");
    if exit_code != 0 {
        std::process::exit(exit_code);
    }
}

async fn run() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let client = OrbitHttpClient::new(cli.url.clone(), cli.api_key.clone());

    match cli.command {
        Commands::Up {
            bind,
            data_dir,
            max_concurrency,
        } => {
            let orbitd_bin = find_orbitd_bin();
            let mut cmd = Command::new(&orbitd_bin);
            cmd.env("ORBIT_BIND_ADDR", bind)
                .env("ORBIT_DATA_DIR", data_dir)
                .env("ORBIT_MAX_CONCURRENCY", max_concurrency.to_string());
            if let Some(key) = cli.api_key {
                cmd.env("ORBIT_API_KEY", key);
            }
            let mut child = cmd.spawn()?;
            let status = child.wait()?;
            if !status.success() {
                anyhow::bail!("orbitd exited with status {status}");
            }
        }
        Commands::Status => {
            let h = client.health().await?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&h)?);
            } else {
                println!("status:             {}", h.status);
                println!("version:            {}", h.version);
                println!("sqlite_version:     {}", h.sqlite_version);
                println!("wal_enabled:        {}", h.wal_enabled);
                println!("active_concurrency: {}", h.active_concurrency);
                println!("queued_count:       {}", h.queued_count);
                if let Some(grpc) = h.grpc_enabled {
                    println!(
                        "grpc_enabled:       {} (remote_workers={})",
                        grpc,
                        h.remote_workers_connected.unwrap_or(0)
                    );
                }
                if let Some(wasm) = h.wasm_sandbox_enabled {
                    println!(
                        "wasm_sandbox:       {} (oci_available={})",
                        wasm,
                        h.oci_sandbox_available.unwrap_or(false)
                    );
                }
                if let Some(ref lic) = h.license {
                    println!(
                        "license_tier:       {} (valid={}, in_grace_period={})",
                        lic.tier, lic.valid, lic.in_grace_period
                    );
                    if let Some(ref id) = lic.license_id {
                        println!("license_id:         {}", id);
                    }
                    if let Some(ref subj) = lic.subject {
                        println!("license_subject:    {}", subj);
                    }
                    if let Some(ref exp) = lic.expires_at {
                        println!("license_expires_at: {}", exp);
                    }
                    if let Some(ref det) = lic.detail {
                        println!("license_detail:     {}", det);
                    }
                }
            }
        }
        Commands::Agents { action } => match action {
            AgentsAction::List => {
                let res = client.list_agents().await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else {
                    println!(
                        "{:<36}  {:<10}  {:<20}  {:<10}  {:<12}",
                        "AGENT_ID", "VERSION", "NAME", "RUNTIME", "STATUS"
                    );
                    for a in res.agents {
                        println!(
                            "{:<36}  {:<10}  {:<20}  {:<10}  {:<12}",
                            a.agent_id, a.version, a.name, a.runtime, a.status
                        );
                    }
                }
            }
        },
        Commands::Tasks { action } => match action {
            TasksAction::List { status } => {
                let res = client.list_tasks(status.as_deref()).await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else {
                    println!(
                        "{:<36}  {:<36}  {:<12}  {:<6}  {:<8}",
                        "TASK_ID", "AGENT_ID", "STATUS", "EPOCH", "PRIORITY"
                    );
                    for t in res.tasks {
                        println!(
                            "{:<36}  {:<36}  {:<12}  {:<6}  {:?}",
                            t.task_id, t.agent_id, t.state, t.attempt_epoch, t.priority
                        );
                    }
                }
            }
            TasksAction::Quarantine {
                task_id,
                reason,
                json,
            } => {
                let http = reqwest::Client::new();
                let url = format!(
                    "{}/v1/tasks/{task_id}/quarantine",
                    cli.url.trim_end_matches('/')
                );
                let mut req = http
                    .post(&url)
                    .json(&serde_json::json!({ "reason": reason }));
                if let Some(ref k) = cli.api_key {
                    req = req.header("authorization", format!("Bearer {k}"));
                }
                let resp = req.send().await?;
                let status = resp.status();
                let body: serde_json::Value = resp.json().await?;
                if !status.is_success() {
                    anyhow::bail!("quarantine failed ({status}): {body}");
                }
                if json || cli.json {
                    println!("{}", serde_json::to_string_pretty(&body)?);
                } else {
                    println!("Task {task_id} -> QUARANTINED ({reason})");
                }
            }
            TasksAction::ReleaseQuarantine { task_id, json } => {
                let http = reqwest::Client::new();
                let url = format!(
                    "{}/v1/tasks/{task_id}/quarantine/clear",
                    cli.url.trim_end_matches('/')
                );
                let mut req = http.post(&url).json(&serde_json::json!({}));
                if let Some(ref k) = cli.api_key {
                    req = req.header("authorization", format!("Bearer {k}"));
                }
                let resp = req.send().await?;
                let status = resp.status();
                let body: serde_json::Value = resp.json().await?;
                if !status.is_success() {
                    anyhow::bail!("release-quarantine failed ({status}): {body}");
                }
                if json || cli.json {
                    println!("{}", serde_json::to_string_pretty(&body)?);
                } else {
                    println!("Task {task_id} -> QUARANTINE RELEASED");
                }
            }
        },
        Commands::Trace { task_id } => {
            let exec = client.get_execution(task_id).await?;
            let evs = client.get_events(task_id).await?;
            let cps = client.get_checkpoints(task_id).await?;
            let effs = client.get_effects(task_id).await?;

            if cli.json {
                let bundle = TraceBundle {
                    execution: exec,
                    events: evs.events,
                    checkpoints: cps,
                    effects: effs.effects,
                };
                println!("{}", serde_json::to_string_pretty(&bundle)?);
            } else {
                println!(
                    "Task {} | state={} | epoch={} | mode={:?}",
                    exec.task_id, exec.state, exec.attempt_epoch, exec.execution_mode
                );
                println!("\n--- Events ({}) ---", evs.events.len());
                for ev in evs.events {
                    let ep = ev
                        .attempt_epoch
                        .map(|e| e.to_string())
                        .unwrap_or_else(|| "-".into());
                    println!(
                        "  #{} [{}] epoch={} {:?} {}",
                        ev.seq_id, ev.ts, ep, ev.kind, ev.detail
                    );
                }
                println!("\n--- Checkpoints ({}) ---", cps.len());
                for cp in cps {
                    println!(
                        "  step={} epoch={} kind={:?} cost={}nUSD digest={}",
                        cp.step_key, cp.attempt_epoch, cp.kind, cp.cost_nano_usd, cp.payload_digest
                    );
                }
                println!("\n--- Effects ({}) ---", effs.effects.len());
                for ef in effs.effects {
                    println!(
                        "  effect={} key={} status={} epoch={}",
                        ef.effect_id, ef.idempotency_key, ef.status, ef.attempt_epoch
                    );
                }
            }
        }
        Commands::Approve {
            effect_id,
            outcome,
            actor,
            note,
        } => {
            let target = match outcome {
                ApproveOutcome::Succeeded => ResolvedEffectTarget::Succeeded,
                ApproveOutcome::FailedSafe => ResolvedEffectTarget::FailedSafe,
            };
            let res = client
                .resolve_effect(effect_id, target, actor, note)
                .await?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                println!(
                    "Effect {} resolved to {} (task {})",
                    res.effect_id, res.status, res.task_id
                );
            }
        }
        Commands::Kill {
            task_id,
            reason,
            force,
        } => {
            let res = client.cancel_task(task_id, reason, force).await?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                println!("Task {} -> {}", res.task_id, res.state);
            }
        }
        Commands::Replay {
            target,
            honest_task_id,
            mode,
            fork_after,
            fork_after_step,
            workspace,
            expected_base_tree_sha,
            wait,
            json,
        } => {
            if target.eq_ignore_ascii_case("honest") {
                let tid = honest_task_id.ok_or_else(|| {
                    anyhow::anyhow!("usage: orbit replay honest <task_id> --mode <forensic_inspect|recorded_replay|hybrid_fork>")
                })?;
                let mode_str = match mode {
                    ReplayModeArg::ForensicInspect => "forensic_inspect",
                    ReplayModeArg::Recorded | ReplayModeArg::RecordedReplay => "recorded_replay",
                    ReplayModeArg::Hybrid | ReplayModeArg::HybridFork => "hybrid_fork",
                };
                let http = reqwest::Client::new();
                let url = format!(
                    "{}/v1/tasks/{tid}/replay/honest",
                    cli.url.trim_end_matches('/')
                );
                let mut payload = serde_json::json!({ "mode": mode_str });
                if let Some(ws) = workspace {
                    payload["workspace_id"] = serde_json::json!(ws);
                }
                if let Some(step) = fork_after_step.or(fork_after) {
                    payload["fork_after_step"] = serde_json::json!(step);
                }
                if let Some(sha) = expected_base_tree_sha {
                    payload["expected_base_tree_sha"] = serde_json::json!(sha);
                }
                let mut req = http.post(&url).json(&payload);
                if let Some(ref k) = cli.api_key {
                    req = req.header("authorization", format!("Bearer {k}"));
                }
                let resp = req.send().await?;
                let status = resp.status();
                let body: serde_json::Value = resp.json().await?;
                if !status.is_success() {
                    if json || cli.json {
                        println!("{}", serde_json::to_string_pretty(&body)?);
                    }
                    anyhow::bail!("honest replay failed ({status}): {body}");
                }
                if json || cli.json {
                    println!("{}", serde_json::to_string_pretty(&body)?);
                } else {
                    println!(
                        "Honest replay mode={} source={} forked={} zero_external_io={}",
                        body["mode"].as_str().unwrap_or(mode_str),
                        tid,
                        body["forked_task_id"].as_str().unwrap_or("-"),
                        body["zero_external_io"].as_bool().unwrap_or(false)
                    );
                    if let Some(steps) = body["replayed_steps"].as_array() {
                        println!("  Replayed steps: {}", steps.len());
                    }
                    if let Some(skipped) = body["skipped_committed_effects"].as_array() {
                        if !skipped.is_empty() {
                            println!(
                                "  Skipped committed effects (ALREADY_COMMITTED_SKIPPED): {}",
                                skipped.len()
                            );
                        }
                    }
                }
                return Ok(());
            }
            let task_id = Uuid::parse_str(&target).map_err(|_| {
                anyhow::anyhow!("invalid task_id '{target}' (expected UUID or 'honest')")
            })?;
            let exec_mode = match mode {
                ReplayModeArg::Recorded | ReplayModeArg::RecordedReplay => {
                    ExecutionMode::RecordedReplay
                }
                ReplayModeArg::Hybrid | ReplayModeArg::HybridFork => ExecutionMode::HybridFork,
                ReplayModeArg::ForensicInspect => {
                    anyhow::bail!("use `orbit replay honest <task_id> --mode forensic_inspect`")
                }
            };
            let res = client
                .replay_execution(task_id, exec_mode, fork_after)
                .await?;
            if wait {
                let replay_uuid = res.replay_task_id.as_uuid();
                let mut final_task = client.get_task(replay_uuid).await?;
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
                while !matches!(
                    final_task.state,
                    TaskState::Completed
                        | TaskState::Failed
                        | TaskState::Cancelled
                        | TaskState::Paused
                ) && std::time::Instant::now() < deadline
                {
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    final_task = client.get_task(replay_uuid).await?;
                }
                if json || cli.json {
                    println!("{}", serde_json::to_string_pretty(&final_task)?);
                } else {
                    println!(
                        "Replay task {} (source {}) mode={:?} status={}",
                        final_task.task_id, res.source_task_id, exec_mode, final_task.state
                    );
                }
                if final_task.state != TaskState::Completed {
                    anyhow::bail!(
                        "replay task {} finished with non-completed status {}",
                        final_task.task_id,
                        final_task.state
                    );
                }
            } else if json || cli.json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                println!(
                    "Replay task {} created from {} (mode={:?}, status={})",
                    res.replay_task_id, res.source_task_id, res.mode, res.status
                );
            }
        }
        Commands::Tools { action } => match action {
            ToolsAction::List => {
                let res = client.list_tools().await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else if res.tools.is_empty() {
                    println!("No tools registered.");
                } else {
                    println!(
                        "{:<36}  {:<18}  {:<10}  {:<11}  {:<10}  PIN",
                        "TOOL_ID", "NAME", "KIND", "QUARANTINED", "TRUST"
                    );
                    for t in res.tools {
                        println!(
                            "{:<36}  {:<18}  {:<10?}  {:<11}  {:<10?}  {}",
                            t.tool_id,
                            t.name,
                            t.kind,
                            t.quarantined,
                            t.trust_level,
                            t.pinned_definition_digest
                                .as_str()
                                .chars()
                                .take(12)
                                .collect::<String>()
                        );
                    }
                }
            }
            ToolsAction::ApprovePin { tool_id, digest } => {
                let parsed = ContentDigest::new(digest)?;
                let res = client.approve_tool_pin(tool_id, parsed).await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else {
                    println!(
                        "Tool {} ({}) un-quarantined with pin {}",
                        res.name, res.tool_id, res.pinned_definition_digest
                    );
                }
            }
            ToolsAction::Search {
                task_id,
                epoch,
                query,
                max_results,
            } => {
                let res = client
                    .search_tools(&orbit_protocol::SearchToolsRequest {
                        task_id: task_id.to_string(),
                        attempt_epoch: epoch,
                        query,
                        max_results: Some(max_results),
                        side_effect_filter: None,
                        include_schemas: Some(false),
                    })
                    .await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else if res.matches.is_empty() {
                    println!(
                        "No authorized tools matched (total_authorized={}).",
                        res.total_authorized
                    );
                } else {
                    println!(
                        "{:<24}  {:<10}  {:<10}  {:<7}  DESCRIPTION",
                        "TOOL", "KIND", "EFFECT", "SCORE"
                    );
                    for m in res.matches {
                        println!(
                            "{:<24}  {:<10}  {:<10}  {:<7.2}  {}",
                            m.name, m.kind, m.side_effect_class, m.score, m.description
                        );
                    }
                }
            }
        },
        Commands::Metrics => {
            let m = client.get_metrics().await?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&m)?);
            } else {
                println!(
                    "Tasks: total={} completed={} failed={} paused={} queue_depth={} backpressure_rejections={} (success={:.1}%)",
                    m.tasks_total,
                    m.tasks_completed,
                    m.tasks_failed,
                    m.tasks_paused,
                    m.queue_depth,
                    m.backpressure_rejections_total,
                    m.task_success_rate * 100.0
                );
                println!(
                    "Measured:  in={} out={} cost_nano_usd={}",
                    m.measured_input_tokens, m.measured_output_tokens, m.measured_cost_nano_usd
                );
                println!(
                    "Estimated: in={} out={} cost_nano_usd={} (replay_avoided={}, cache_avoided={})",
                    m.estimated_input_tokens,
                    m.estimated_output_tokens,
                    m.estimated_cost_nano_usd,
                    m.replay_avoided_cost_nano_usd,
                    m.cache_avoided_cost_nano_usd
                );
                println!(
                    "Overhead: median={:.3}ms p95={:.3}ms | LLM calls={} (replayed={}, cache_hits={}, fallbacks={}, tier_restricted={}) | Tool calls={} (replayed={})",
                    m.gateway_overhead_median_ms,
                    m.gateway_overhead_p95_ms,
                    m.llm_calls_total,
                    m.llm_calls_replayed,
                    m.llm_cache_hits_total,
                    m.model_fallbacks_total,
                    m.budget_tier_restrictions_total,
                    m.tool_calls_total,
                    m.tool_calls_replayed
                );
                println!(
                    "Multi-node: remote_dispatches={} preemptions={} unschedulable_placement={}",
                    m.remote_dispatches_total, m.preemptions_total, m.unschedulable_placement_tasks
                );
            }
        }
        Commands::Workers { action } => match action {
            WorkersAction::List => {
                let res = client.list_workers().await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else if res.workers.is_empty() {
                    println!("No workers registered.");
                } else {
                    println!(
                        "{:<36}  {:<10}  {:<7}  {:<10}  {:<7}  {:<8}  {:<8}  LABELS",
                        "WORKER_ID", "RUNTIME", "REMOTE", "STATUS", "LOAD", "DRAINING", "CPU%"
                    );
                    for w in res.workers {
                        let cpu = w
                            .cpu_load_pct
                            .map(|c| format!("{c:.1}"))
                            .unwrap_or_else(|| "-".to_string());
                        let labels = if w.labels.is_empty() {
                            "-".to_string()
                        } else {
                            w.labels
                                .iter()
                                .map(|(k, v)| format!("{k}={v}"))
                                .collect::<Vec<_>>()
                                .join(",")
                        };
                        println!(
                            "{:<36}  {:<10}  {:<7}  {:<10?}  {:<7}  {:<8}  {:<8}  {}",
                            w.worker_id,
                            w.runtime,
                            if w.is_remote { "yes" } else { "no" },
                            w.status,
                            format!("{}/{}", w.active_tasks, w.max_concurrency),
                            w.draining,
                            cpu,
                            labels
                        );
                    }
                }
            }
            WorkersAction::Drain { worker_id, resume } => {
                let res = client.drain_worker(worker_id, !resume).await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else {
                    println!(
                        "Worker {} draining={} status={:?}",
                        res.worker_id, res.draining, res.status
                    );
                }
            }
        },
        Commands::Workflows { action } => match action {
            WorkflowsAction::Show { workflow_id } => {
                let wf = client.get_workflow(workflow_id).await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&wf)?);
                } else {
                    println!(
                        "Workflow {} (failure_policy={:?}, tasks={}, edges={}, barriers={})",
                        wf.workflow_id,
                        wf.failure_policy,
                        wf.tasks.len(),
                        wf.dependencies.len(),
                        wf.barriers.len()
                    );
                    println!(
                        "{:<36}  {:<14}  {:<12}  {:<6}  DAG_NODE",
                        "TASK_ID", "STATE", "PRIORITY", "EPOCH"
                    );
                    for t in &wf.tasks {
                        println!(
                            "{:<36}  {:<14}  {:<12?}  {:<6}  {}",
                            t.task_id,
                            t.state,
                            t.priority,
                            t.attempt_epoch,
                            t.dag_node_key.as_deref().unwrap_or("-")
                        );
                    }
                    if !wf.barriers.is_empty() {
                        println!("\nBarriers:");
                        for b in &wf.barriers {
                            println!(
                                "  {} key={:?} status={:?} quorum={}/{}",
                                b.barrier_id,
                                b.barrier_key,
                                b.status,
                                b.quorum_count,
                                b.watched_task_ids.len()
                            );
                        }
                    }
                }
            }
        },
        Commands::State { action } => match action {
            StateAction::List { scope, scope_id } => {
                let entries = client
                    .list_state(scope.map(StateScopeArg::as_str), scope_id.as_deref())
                    .await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&entries)?);
                } else if entries.is_empty() {
                    println!("No blackboard state entries found.");
                } else {
                    println!(
                        "{:<15}  {:<36}  {:<24}  {:<8}  {:<16}  OFFLOADED",
                        "SCOPE", "SCOPE_ID", "KEY", "VERSION", "POLICY"
                    );
                    for e in entries {
                        println!(
                            "{:<15}  {:<36}  {:<24}  {:<8}  {:<16?}  {}",
                            e.scope, e.scope_id, e.key, e.version, e.conflict_policy, e.offloaded
                        );
                    }
                }
            }
            StateAction::Get {
                scope,
                scope_id,
                key,
            } => {
                let entry = client.get_state(scope.as_str(), &scope_id, &key).await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&entry)?);
                } else {
                    println!(
                        "{}.{}.{} (v{}, policy={:?}, offloaded={}, taint={:?}):\n{}",
                        entry.scope,
                        entry.scope_id,
                        entry.key,
                        entry.version,
                        entry.conflict_policy,
                        entry.offloaded,
                        entry.taint_state,
                        serde_json::to_string_pretty(&entry.value)?
                    );
                }
            }
            StateAction::Search {
                query,
                scope_kind,
                scope_id,
                tags,
                limit,
            } => {
                let res = client
                    .search_state(&orbit_protocol::SearchStateRequest {
                        task_id: None,
                        attempt_epoch: None,
                        query,
                        scope_kind: scope_kind.map(|s| s.as_str().to_string()),
                        scope_id,
                        tags,
                        limit: Some(limit),
                        include_snippet: Some(true),
                        hydrate_top_k: None,
                        max_hydrated_bytes: None,
                        query_embedding: None,
                        rrf_k: None,
                    })
                    .await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else if res.hits.is_empty() {
                    println!("No matching blackboard entries found.");
                } else {
                    println!(
                        "{:<15}  {:<24}  {:<4}  {:<6}  {:<20}  {:<36}  ARTIFACT",
                        "SCOPE", "KEY", "VER", "SCORE", "TAGS", "SUMMARY"
                    );
                    for h in res.hits {
                        let tags_disp = h.tags.join(",");
                        let sum_disp: String = h.summary.chars().take(36).collect();
                        println!(
                            "{:<15}  {:<24}  v{:<3}  {:<6.2}  {:<20}  {:<36}  {}",
                            h.scope_kind,
                            h.key,
                            h.version,
                            h.score,
                            tags_disp,
                            sum_disp,
                            h.artifact_ref.unwrap_or_else(|| "-".to_string())
                        );
                    }
                }
            }
        },
        Commands::Leases { action } => match action {
            LeasesAction::List => {
                let leases = client.list_leases().await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&leases)?);
                } else if leases.is_empty() {
                    println!("No active leases.");
                } else {
                    println!(
                        "{:<36}  {:<36}  {:<6}  {:<8}  EXPIRES_AT",
                        "RESOURCE_KEY", "HOLDER_TASK_ID", "EPOCH", "TOKEN"
                    );
                    for l in leases {
                        println!(
                            "{:<36}  {:<36}  {:<6}  {:<8}  {}",
                            l.resource_key,
                            l.holder_task_id,
                            l.attempt_epoch,
                            l.fencing_token,
                            l.expires_at
                        );
                    }
                }
            }
        },
        Commands::Dlq { action } => match action {
            DlqAction::List {
                workflow_id,
                mailbox_id,
            } => {
                let msgs = client.list_dlq(workflow_id, mailbox_id.as_deref()).await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&msgs)?);
                } else if msgs.is_empty() {
                    println!("DLQ is empty.");
                } else {
                    println!(
                        "{:<36}  {:<24}  {:<20}  {:<12}  {:<8}  REASON",
                        "MESSAGE_ID", "MAILBOX", "TYPE", "STATUS", "ATTEMPTS"
                    );
                    for m in msgs {
                        println!(
                            "{:<36}  {:<24}  {:<20}  {:<12?}  {:<8}  {}",
                            m.message_id,
                            m.recipient_mailbox,
                            m.message_type,
                            m.status,
                            m.delivery_attempts,
                            m.dlq_reason.as_deref().unwrap_or("-")
                        );
                    }
                }
            }
        },
        Commands::Models { action } => match action {
            ModelsAction::List => {
                let res = client.list_models().await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else if res.models.is_empty() {
                    println!("No models registered.");
                } else {
                    println!(
                        "{:<24}  {:<10}  {:<10}  {:<12}  {:<8}  CAPABILITIES",
                        "MODEL_ID", "PROVIDER", "TIER", "HEALTH", "CTX"
                    );
                    for m in res.models {
                        println!(
                            "{:<24}  {:<10}  {:<10?}  {:<12?}  {:<8}  {:?}",
                            m.model_id,
                            m.provider,
                            m.cost_tier,
                            m.health,
                            m.context_window_tokens,
                            m.capabilities
                        );
                    }
                }
            }
            ModelsAction::Health { model_id, health } => {
                let updated = client.set_model_health(&model_id, health.into()).await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&updated)?);
                } else {
                    println!(
                        "Model {} health set to {:?}",
                        updated.model_id, updated.health
                    );
                }
            }
        },
        Commands::Top { interval_ms, once } => {
            top::run_top(&client, interval_ms, once, cli.json).await?;
        }
        Commands::Worker { action } => match *action {
            WorkerAction::Connect {
                endpoint,
                runtime,
                tags,
                tag_list,
                labels,
                max_concurrent,
                auth_token,
                tls_ca,
                tls_domain,
                tls_cert,
                tls_key,
            } => {
                let tls = match tls_ca {
                    Some(ca) => Some(orbit_grpc::ClientTlsConfig::from_files(
                        ca,
                        tls_domain,
                        tls_cert.as_deref(),
                        tls_key.as_deref(),
                    )?),
                    None => None,
                };
                let mut capabilities_tags: Vec<String> = tags
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
                for t in tag_list {
                    let trimmed = t.trim();
                    if !trimmed.is_empty() && !capabilities_tags.iter().any(|x| x == trimmed) {
                        capabilities_tags.push(trimmed.to_string());
                    }
                }
                let mut label_map = std::collections::BTreeMap::new();
                for kv in labels {
                    if let Some((k, v)) = kv.split_once('=') {
                        label_map.insert(k.trim().to_string(), v.trim().to_string());
                    }
                }
                let worker_id = Uuid::new_v4();
                let cfg = orbit_grpc::RemoteClientConfig {
                    endpoint,
                    worker_id,
                    runtime,
                    capabilities_tags,
                    labels: label_map,
                    max_concurrent_tasks: max_concurrent,
                    tls,
                    bearer_token: auth_token,
                    ..Default::default()
                };
                let grpc_client = orbit_grpc::OrbitRemoteWorkerClient::new(cfg);
                let shutdown = tokio_util::sync::CancellationToken::new();
                let sig_shutdown = shutdown.clone();
                tokio::spawn(async move {
                    let _ = tokio::signal::ctrl_c().await;
                    sig_shutdown.cancel();
                });
                println!("Connecting remote worker {worker_id} via gRPC...");
                grpc_client
                    .run_until_cancelled(std::sync::Arc::new(CliRemoteExecutor), shutdown)
                    .await;
            }
        },
        Commands::Plan {
            goal,
            require_approval,
            max_tasks,
            max_replans,
            budget_nano_usd,
        } => {
            let planner_config = orbit_protocol::PlannerConfig {
                require_human_approval: require_approval,
                max_plan_tasks: max_tasks,
                max_replans,
                budget_limit_nano_usd: budget_nano_usd,
                ..Default::default()
            };
            let req = orbit_protocol::CreatePlanRequest {
                goal,
                workflow_id: None,
                planner_config,
                capability_ceiling: Vec::new(),
                available_agent_ids: None,
                auto_execute: !require_approval,
            };
            let res = client.create_plan(&req).await?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                println!(
                    "Plan {} (v{}, status={:?}, workflow={}) created with {} tasks (model={}).",
                    res.plan.plan_id,
                    res.plan.plan_version,
                    res.plan.status,
                    res.plan.workflow_id,
                    res.plan.tasks.len(),
                    res.plan.planner_model_id
                );
            }
        }
        Commands::RunGoal {
            goal,
            mode,
            wait,
            timeout_ms,
            require_approval,
            max_usd,
            project,
        } => {
            let execution_mode = match mode {
                GoalModeArg::Auto => orbit_core::GoalExecutionMode::Auto,
                GoalModeArg::Single => orbit_core::GoalExecutionMode::ForceSingleAgent,
                GoalModeArg::Multi => orbit_core::GoalExecutionMode::ForceMultiAgent,
            };
            let budget_limits = max_usd.map(|usd| {
                let nano = ((usd.max(0.0)) * 1_000_000_000.0).round() as u64;
                orbit_core::BudgetLimits {
                    cost_nano_usd: orbit_core::NanoUsd::try_from_u64(nano).ok(),
                    ..Default::default()
                }
            });
            let req = orbit_protocol::RunGoalRequest {
                goal,
                mode: execution_mode,
                planner_config: None,
                budget_limits,
                require_human_approval: require_approval,
                wait,
                timeout_ms: Some(timeout_ms),
                project_slug: project,
                verification: None,
            };
            let res = client.run_goal(&req).await?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                println!("Goal:     {}", res.goal_id);
                println!("Status:   {}", res.status.as_str());
                println!("Routing:  {:?}", res.routing_decision);
                if let Some(wf) = res.workflow_id {
                    println!("Workflow: {wf}");
                }
                if let Some(rt) = res.root_task_id {
                    println!("Task:     {rt}");
                }
                if let Some(pid) = res.plan_id {
                    println!("Plan:     {pid}");
                }
            }
        }
        Commands::Goals { action } => match action {
            GoalsAction::List { limit } => {
                let res = client.list_goals(Some(limit)).await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else if res.goals.is_empty() {
                    println!("No goals found.");
                } else {
                    println!("{:<36}  {:<18}  GOAL", "GOAL_ID", "STATUS");
                    for g in res.goals {
                        println!("{:<36}  {:<18}  {}", g.goal_id, g.status.as_str(), g.goal);
                    }
                }
            }
            GoalsAction::Show { goal_id } => {
                let res = client.get_goal(goal_id).await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else {
                    println!("Goal:     {}", res.goal_id);
                    println!("Status:   {}", res.status.as_str());
                    println!("Routing:  {:?}", res.routing_decision);
                    println!("GoalText: {}", res.goal);
                    if let Some(out) = res.final_output {
                        println!("Output:   {}", serde_json::to_string_pretty(&out)?);
                    }
                }
            }
        },
        Commands::Plans { action } => match action {
            PlansAction::List => {
                let res = client.list_plans().await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else if res.plans.is_empty() {
                    println!("No execution plans found.");
                } else {
                    println!(
                        "{:<36}  {:<4}  {:<18}  {:<6}  GOAL",
                        "PLAN_ID", "VER", "STATUS", "TASKS"
                    );
                    for p in res.plans {
                        println!(
                            "{:<36}  {:<4}  {:<18?}  {:<6}  {}",
                            p.plan_id,
                            p.plan_version,
                            p.status,
                            p.tasks.len(),
                            p.goal
                        );
                    }
                }
            }
            PlansAction::Show { plan_id } => {
                let res = client.get_plan(&plan_id).await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else {
                    println!(
                        "Plan {} (v{}, status={:?}, workflow={}, model={})",
                        res.plan.plan_id,
                        res.plan.plan_version,
                        res.plan.status,
                        res.plan.workflow_id,
                        res.plan.planner_model_id
                    );
                    println!("Goal: {}", res.plan.goal);
                    for t in &res.plan.tasks {
                        println!(
                            "  - [{}] agent={} deps={:?}",
                            t.node_key, t.agent_id, t.depends_on
                        );
                    }
                    println!("Revisions: {}", res.revisions.len());
                }
            }
            PlansAction::Approve { plan_id } => {
                let res = client.approve_plan(&plan_id).await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else {
                    println!(
                        "Plan {} approved (status={:?}, submitted_tasks={}).",
                        res.plan.plan_id,
                        res.plan.status,
                        res.submitted_task_ids_by_node.len()
                    );
                }
            }
        },
        Commands::Context { action } => match action {
            ContextAction::List { workflow_id } => {
                let res = client.list_context_bundles(&workflow_id).await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else if res.bundles.is_empty() {
                    println!("No context bundles found.");
                } else {
                    println!(
                        "{:<36}  {:<36}  {:<8}  {:<8}  DIGEST",
                        "BUNDLE_ID", "TARGET_TASK", "INLINE", "OMITTED"
                    );
                    for b in res.bundles {
                        println!(
                            "{:<36}  {:<36}  {:<8}  {:<8}  {}",
                            b.bundle_id,
                            b.target_task_id,
                            b.total_inline_bytes,
                            b.omitted_raw_history_bytes,
                            b.context_digest
                                .as_str()
                                .chars()
                                .take(16)
                                .collect::<String>()
                        );
                    }
                }
            }
        },
        Commands::Verifications { action } => match action {
            VerificationsAction::List { workflow_id } => {
                let res = client.list_verifications(&workflow_id).await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else if res.verifications.is_empty() {
                    println!("No verifications found.");
                } else {
                    println!(
                        "{:<36}  {:<18}  {:<5}  DETAIL",
                        "VERIFICATION_ID", "VERDICT", "REM"
                    );
                    for v in res.verifications {
                        println!(
                            "{:<36}  {:<18?}  {:<5}  {}",
                            v.verification_id, v.verdict, v.remediation_count, v.detail
                        );
                    }
                }
            }
        },
        Commands::Tenants { action } => match action {
            TenantsAction::List => {
                let res = client.list_tenants().await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else {
                    println!("{:<24}  {:<10}  NAME", "TENANT_ID", "STATUS");
                    for t in res.tenants {
                        println!("{:<24}  {:<10?}  {}", t.tenant_id, t.status, t.display_name);
                    }
                }
            }
            TenantsAction::Create { tenant_id, name } => {
                let tid = TenantId::new(&tenant_id)?;
                let res = client
                    .create_tenant(&CreateTenantRequest {
                        tenant_id: tid,
                        display_name: name,
                        quota: TenantQuota::default(),
                    })
                    .await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else {
                    println!(
                        "Created tenant {} ({})",
                        res.tenant.tenant_id, res.tenant.display_name
                    );
                }
            }
        },
        Commands::Auth { action } => match action {
            AuthActionCli::Keys { action } => match action {
                AuthKeysAction::Create {
                    tenant_id,
                    name,
                    roles,
                    expires_in,
                } => {
                    let tid = TenantId::new(&tenant_id)?;
                    let mut parsed_roles = Vec::new();
                    for raw_role in roles.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                        match raw_role.to_ascii_lowercase().as_str() {
                            "admin" => parsed_roles.push(Role::Admin),
                            "operator" => parsed_roles.push(Role::Operator),
                            "developer" => parsed_roles.push(Role::Developer),
                            "viewer" => parsed_roles.push(Role::Viewer),
                            "worker" => parsed_roles.push(Role::Worker),
                            other => anyhow::bail!("unknown role '{other}'"),
                        }
                    }
                    let res = client
                        .create_api_key(&CreateApiKeyRequest {
                            tenant_id: tid,
                            name,
                            project_id: None,
                            roles: if parsed_roles.is_empty() {
                                vec![Role::Developer]
                            } else {
                                parsed_roles
                            },
                            expires_in_seconds: expires_in,
                        })
                        .await?;
                    if cli.json {
                        println!("{}", serde_json::to_string_pretty(&res)?);
                    } else {
                        println!(
                            "Issued key {} (prefix={}): {}",
                            res.key.key_id, res.key.key_prefix, res.plaintext_key
                        );
                    }
                }
                AuthKeysAction::List { tenant_id } => {
                    let res = client.list_api_keys(tenant_id.as_deref()).await?;
                    if cli.json {
                        println!("{}", serde_json::to_string_pretty(&res)?);
                    } else {
                        println!("{:<36}  {:<12}  {:<14}  NAME", "KEY_ID", "TENANT", "PREFIX");
                        for k in res.keys {
                            println!(
                                "{:<36}  {:<12}  {:<14}  {}",
                                k.key_id, k.tenant_id, k.key_prefix, k.name
                            );
                        }
                    }
                }
                AuthKeysAction::Revoke { key_id } => {
                    let res = client.revoke_api_key(key_id).await?;
                    if cli.json {
                        println!("{}", serde_json::to_string_pretty(&res)?);
                    } else {
                        println!("Revoked key {}", res.key_id);
                    }
                }
            },
        },
        Commands::Audit { action } => match action {
            AuditAction::Export { since, limit } => {
                let res = client.export_audit(since.as_deref(), limit).await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else {
                    println!(
                        "tenant={} events={} digest={}",
                        res.tenant_id, res.event_count, res.bundle_digest
                    );
                }
            }
        },
        Commands::Providers { action } => match action {
            ProvidersAction::List { configured } => {
                let mut res = client.list_providers().await?;
                if configured {
                    res.providers.retain(|p| p.configured);
                }
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else {
                    println!(
                        "{:<14}  {:<12}  {:<12}  {:<8}  {:<6}  {:<9}  {:<8}  BASE_URL",
                        "PROVIDER", "STATUS", "CIRCUIT", "EWMA", "ERR%", "IN_FLIGHT", "REQ_REM"
                    );
                    for p in res.providers {
                        let status = if p.auth_scheme == orbit_core::ProviderAuthScheme::None {
                            "local"
                        } else if p.configured {
                            "configured"
                        } else {
                            "unconfigured"
                        };
                        let (circuit, ewma, err_pct, in_flight, req_rem) =
                            if let Some(ref h) = p.health {
                                let c = match h.circuit_state.as_str() {
                                    "open" if h.cooldown_remaining_secs > 0 => {
                                        format!("open ({}s)", h.cooldown_remaining_secs)
                                    }
                                    other => other.to_string(),
                                };
                                let ew = if h.total_requests > 0 {
                                    format!("{:.0}ms", h.ewma_latency_ms)
                                } else {
                                    "-".to_string()
                                };
                                let ep = format!("{:.1}%", h.error_rate * 100.0);
                                let inf = h.in_flight.to_string();
                                let rr = h
                                    .remaining_requests
                                    .map_or_else(|| "-".to_string(), |n| n.to_string());
                                (c, ew, ep, inf, rr)
                            } else {
                                (
                                    "-".to_string(),
                                    "-".to_string(),
                                    "-".to_string(),
                                    "-".to_string(),
                                    "-".to_string(),
                                )
                            };
                        println!(
                            "{:<14}  {:<12}  {:<12}  {:<8}  {:<6}  {:<9}  {:<8}  {}",
                            p.provider_id,
                            status,
                            circuit,
                            ewma,
                            err_pct,
                            in_flight,
                            req_rem,
                            p.base_url
                        );
                    }
                }
            }
            ProvidersAction::Add {
                provider_id,
                base_url,
                protocol,
                display_name,
                rpm,
                tpm,
            } => {
                let proto = match protocol {
                    ProviderProtocolArg::Openai => orbit_core::ProviderProtocol::OpenAiCompatible,
                    ProviderProtocolArg::Anthropic => {
                        orbit_core::ProviderProtocol::AnthropicMessages
                    }
                };
                let auth_scheme = match proto {
                    orbit_core::ProviderProtocol::OpenAiCompatible => {
                        orbit_core::ProviderAuthScheme::Bearer
                    }
                    orbit_core::ProviderProtocol::AnthropicMessages => {
                        orbit_core::ProviderAuthScheme::ApiKeyHeader {
                            header_name: "x-api-key".to_string(),
                        }
                    }
                };
                let req = orbit_protocol::RegisterProviderRequest {
                    provider_id: provider_id.clone(),
                    display_name: display_name.unwrap_or(provider_id),
                    protocol: proto,
                    base_url,
                    auth_scheme,
                    default_headers: std::collections::BTreeMap::new(),
                    quirks: orbit_core::ProviderQuirks::default(),
                    default_rpm: rpm,
                    default_tpm: tpm,
                    enabled: true,
                };
                let res = client.register_provider(&req).await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else {
                    println!(
                        "Registered provider '{}' ({}) configured={}",
                        res.provider_id, res.base_url, res.configured
                    );
                }
            }
        },
        Commands::Steer {
            task_id,
            message,
            list,
        } => {
            if list || message.is_none() {
                let res = client.list_steering(task_id).await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else if res.directives.is_empty() {
                    println!("No steering directives for task {task_id}.");
                } else {
                    println!(
                        "{:<10}  {:<9}  {:<14}  {:<7}  MESSAGE",
                        "STATUS", "SOURCE", "ACTOR", "EPOCH"
                    );
                    for d in res.directives {
                        let ep = d
                            .consumed_attempt_epoch
                            .map(|e| e.to_string())
                            .unwrap_or_else(|| "-".to_string());
                        println!(
                            "{:<10}  {:<9}  {:<14}  {:<7}  {}",
                            d.status, d.source, d.actor, ep, d.message
                        );
                    }
                }
            } else {
                let msg = message.unwrap_or_default();
                let res = client.steer_task(task_id, &msg).await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else {
                    println!(
                        "Enqueued steering directive {} for task {} (status={})",
                        res.directive_id, res.task_id, res.status
                    );
                }
            }
        }
        Commands::Receipts { action } => match action {
            ReceiptsAction::Inspect { id, json } => {
                let http = reqwest::Client::new();
                let auth_hdr = cli.api_key.as_deref().map(|k| format!("Bearer {k}"));
                let url = if Uuid::parse_str(&id).is_ok() {
                    format!("{}/v1/receipts/{id}", cli.url.trim_end_matches('/'))
                } else {
                    format!("{}/v1/receipts?task_id={id}", cli.url.trim_end_matches('/'))
                };
                let mut req = http.get(&url);
                if let Some(ref auth) = auth_hdr {
                    req = req.header("authorization", auth);
                }
                let resp = req
                    .send()
                    .await
                    .map_err(|e| anyhow::anyhow!("failed to query receipts: {e}"))?;
                let val: serde_json::Value = if resp.status().is_success() {
                    resp.json().await?
                } else {
                    let list_url =
                        format!("{}/v1/receipts?task_id={id}", cli.url.trim_end_matches('/'));
                    let mut list_req = http.get(&list_url);
                    if let Some(ref auth) = auth_hdr {
                        list_req = list_req.header("authorization", auth);
                    }
                    let list_resp = list_req.send().await?;
                    if !list_resp.status().is_success() {
                        anyhow::bail!("receipt/task '{id}' not found");
                    }
                    list_resp.json().await?
                };
                let _ = json;
                println!("{}", serde_json::to_string_pretty(&val)?);
            }
            ReceiptsAction::Verify {
                target,
                keyring,
                strict_revoked,
                json,
            } => {
                let target_path = PathBuf::from(&target);
                if target_path.exists() {
                    // 100% offline verification path (zero orbitd network calls!).
                    let raw_receipt = std::fs::read_to_string(&target_path).map_err(|e| {
                        anyhow::anyhow!("failed to read {}: {e}", target_path.display())
                    })?;
                    let doc: serde_json::Value = serde_json::from_str(&raw_receipt)?;
                    let envelope: orbit_core::SignedRunReceipt =
                        if let Some(env_val) = doc.get("envelope") {
                            serde_json::from_value(env_val.clone())?
                        } else {
                            serde_json::from_value(doc)?
                        };
                    let kr_path = keyring.ok_or_else(|| {
                        anyhow::anyhow!(
                            "--keyring <path> is required for offline receipt file verification"
                        )
                    })?;
                    let raw_kr = std::fs::read_to_string(&kr_path).map_err(|e| {
                        anyhow::anyhow!("failed to read {}: {e}", kr_path.display())
                    })?;
                    let kr_val: serde_json::Value = serde_json::from_str(&raw_kr)?;
                    let keys: Vec<orbit_core::SigningKeyRecord> =
                        if let Some(k_arr) = kr_val.get("keys") {
                            serde_json::from_value(k_arr.clone())?
                        } else {
                            serde_json::from_value(kr_val)?
                        };
                    let result =
                        orbit_core::verify_receipt_offline(&envelope, &keys, None, strict_revoked);
                    if json {
                        println!("{}", serde_json::to_string_pretty(&result)?);
                    } else {
                        println!(
                            "Receipt verification: {} ({})",
                            result.status.code().to_uppercase(),
                            result.detail
                        );
                    }
                    if !result.valid {
                        std::process::exit(1);
                    }
                } else {
                    let http = reqwest::Client::new();
                    let url = format!(
                        "{}/v1/receipts/{target}/verify",
                        cli.url.trim_end_matches('/')
                    );
                    let mut req = http
                        .post(&url)
                        .json(&serde_json::json!({ "strict_reject_revoked": strict_revoked }));
                    if let Some(ref k) = cli.api_key {
                        req = req.header("authorization", format!("Bearer {k}"));
                    }
                    let resp = req
                        .send()
                        .await
                        .map_err(|e| anyhow::anyhow!("failed to verify receipt via orbitd: {e}"))?;
                    let body: orbit_protocol::VerifyReceiptResponse = resp.json().await?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&body)?);
                    } else {
                        println!(
                            "Receipt verification: {} ({})",
                            body.result.status.code().to_uppercase(),
                            body.result.detail
                        );
                    }
                    if !body.result.valid {
                        std::process::exit(1);
                    }
                }
            }
        },
        Commands::Keys { action } => {
            let http = reqwest::Client::new();
            let auth_hdr = cli.api_key.as_deref().map(|k| format!("Bearer {k}"));
            match action {
                KeysAction::List { json } => {
                    let url = format!("{}/v1/keys/receipts", cli.url.trim_end_matches('/'));
                    let mut req = http.get(&url);
                    if let Some(ref auth) = auth_hdr {
                        req = req.header("authorization", auth);
                    }
                    let body: orbit_protocol::ReceiptKeyringResponse =
                        req.send().await?.json().await?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&body)?);
                    } else {
                        for k in &body.keys {
                            println!(
                                "{} | {} | {} | {}",
                                k.kid,
                                k.signer_trust_tier.as_str(),
                                k.status.as_str(),
                                &k.public_key_hex[..16.min(k.public_key_hex.len())]
                            );
                        }
                    }
                }
                KeysAction::Export { out } => {
                    let url = format!("{}/v1/keys/receipts", cli.url.trim_end_matches('/'));
                    let mut req = http.get(&url);
                    if let Some(ref auth) = auth_hdr {
                        req = req.header("authorization", auth);
                    }
                    let body: orbit_protocol::ReceiptKeyringResponse =
                        req.send().await?.json().await?;
                    std::fs::write(&out, serde_json::to_string_pretty(&body)?).map_err(|e| {
                        anyhow::anyhow!("failed to write keyring to {}: {e}", out.display())
                    })?;
                    println!(
                        "Exported {} public key(s) to {}",
                        body.keys.len(),
                        out.display()
                    );
                }
                KeysAction::Rotate { json } => {
                    let url = format!("{}/v1/keys/receipts/rotate", cli.url.trim_end_matches('/'));
                    let mut req = http.post(&url);
                    if let Some(ref auth) = auth_hdr {
                        req = req.header("authorization", auth);
                    }
                    let body: orbit_protocol::RotateSigningKeyResponse =
                        req.send().await?.json().await?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&body)?);
                    } else {
                        println!(
                            "Rotated active receipt signing key to {} ({})",
                            body.active_key.kid,
                            body.active_key.signer_trust_tier.as_str()
                        );
                    }
                }
                KeysAction::Revoke { kid, reason, json } => {
                    let url = format!(
                        "{}/v1/keys/receipts/{kid}/revoke",
                        cli.url.trim_end_matches('/')
                    );
                    let mut req = http
                        .post(&url)
                        .json(&serde_json::json!({ "reason": reason }));
                    if let Some(ref auth) = auth_hdr {
                        req = req.header("authorization", auth);
                    }
                    let body: orbit_core::SigningKeyRecord = req.send().await?.json().await?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&body)?);
                    } else {
                        println!("Revoked receipt signing key {}", body.kid);
                    }
                }
            }
        }
        Commands::Workspaces { action } => {
            let http = reqwest::Client::new();
            let auth_hdr = cli.api_key.as_deref().map(|k| format!("Bearer {k}"));
            match action {
                WorkspacesAction::List { json } => {
                    let url = format!("{}/v1/workspaces", cli.url.trim_end_matches('/'));
                    let mut req = http.get(&url);
                    if let Some(ref auth) = auth_hdr {
                        req = req.header("authorization", auth);
                    }
                    let resp = req.send().await?;
                    let status = resp.status();
                    let body: serde_json::Value = resp.json().await?;
                    if !status.is_success() {
                        anyhow::bail!("workspaces list failed ({status}): {body}");
                    }
                    if json || cli.json {
                        println!("{}", serde_json::to_string_pretty(&body)?);
                    } else {
                        println!(
                            "{:<36}  {:<18}  {:<22}  ROOT",
                            "WORKSPACE_ID", "NAME", "POLICY"
                        );
                        if let Some(list) = body["workspaces"].as_array() {
                            for w in list {
                                println!(
                                    "{:<36}  {:<18}  {:<22}  {}",
                                    w["workspace_id"].as_str().unwrap_or("-"),
                                    w["name"].as_str().unwrap_or("-"),
                                    w["enforcement_policy"].as_str().unwrap_or("-"),
                                    w["root_path"].as_str().unwrap_or("-")
                                );
                            }
                        }
                    }
                }
                WorkspacesAction::Files { workspace_id, json } => {
                    let url = format!(
                        "{}/v1/workspaces/{workspace_id}/files",
                        cli.url.trim_end_matches('/')
                    );
                    let mut req = http.get(&url);
                    if let Some(ref auth) = auth_hdr {
                        req = req.header("authorization", auth);
                    }
                    let resp = req.send().await?;
                    let status = resp.status();
                    let body: serde_json::Value = resp.json().await?;
                    if !status.is_success() {
                        anyhow::bail!("workspaces files failed ({status}): {body}");
                    }
                    if json || cli.json {
                        println!("{}", serde_json::to_string_pretty(&body)?);
                    } else {
                        println!(
                            "{:<32}  {:<6}  {:<14}  TASK_ID",
                            "REL_PATH", "VER", "SHA256"
                        );
                        if let Some(files) = body["files"].as_array() {
                            for f in files {
                                let sha = f["content_sha256"].as_str().unwrap_or("-");
                                let short = &sha[..sha.len().min(12)];
                                println!(
                                    "{:<32}  {:<6}  {:<14}  {}",
                                    f["rel_path"].as_str().unwrap_or("-"),
                                    f["file_version"].as_u64().unwrap_or(0),
                                    short,
                                    f["updated_by_task_id"].as_str().unwrap_or("-")
                                );
                            }
                        }
                    }
                }
                WorkspacesAction::Leases { workspace_id, json } => {
                    let url = format!(
                        "{}/v1/workspaces/{workspace_id}/leases",
                        cli.url.trim_end_matches('/')
                    );
                    let mut req = http.get(&url);
                    if let Some(ref auth) = auth_hdr {
                        req = req.header("authorization", auth);
                    }
                    let resp = req.send().await?;
                    let status = resp.status();
                    let body: serde_json::Value = resp.json().await?;
                    if !status.is_success() {
                        anyhow::bail!("workspaces leases failed ({status}): {body}");
                    }
                    if json || cli.json {
                        println!("{}", serde_json::to_string_pretty(&body)?);
                    } else {
                        let now = time::OffsetDateTime::now_utc();
                        println!(
                            "{:<36}  {:<36}  {:<6}  TTL_S",
                            "RESOURCE_KEY", "HOLDER_TASK", "EPOCH"
                        );
                        if let Some(leases) = body["leases"].as_array() {
                            for l in leases {
                                let ttl = l["expires_at"]
                                    .as_str()
                                    .and_then(|s| {
                                        time::OffsetDateTime::parse(
                                            s,
                                            &time::format_description::well_known::Rfc3339,
                                        )
                                        .ok()
                                    })
                                    .map(|exp| (exp - now).whole_seconds().max(0))
                                    .unwrap_or(0);
                                println!(
                                    "{:<36}  {:<36}  {:<6}  {}s",
                                    l["resource_key"].as_str().unwrap_or("-"),
                                    l["holder_task_id"].as_str().unwrap_or("-"),
                                    l["attempt_epoch"].as_u64().unwrap_or(0),
                                    ttl
                                );
                            }
                        }
                    }
                }
            }
        }
        Commands::Recover { action } => {
            let http = reqwest::Client::new();
            let auth_hdr = cli.api_key.as_deref().map(|k| format!("Bearer {k}"));
            match action {
                RecoverAction::Preview {
                    workspace_id,
                    task,
                    scope,
                    ack_irreversible,
                    json,
                } => {
                    let scope_str = match scope {
                        RecoveryScopeArg::Full => "full",
                        RecoveryScopeArg::LocalWorkspaceOnly => "local_workspace_only",
                    };
                    let url = format!(
                        "{}/v1/workspaces/{workspace_id}/recover/preview",
                        cli.url.trim_end_matches('/')
                    );
                    let mut req = http.post(&url).json(&serde_json::json!({
                        "target_task_id": task,
                        "scope": scope_str,
                        "acknowledge_irreversible_effects": ack_irreversible,
                    }));
                    if let Some(ref auth) = auth_hdr {
                        req = req.header("authorization", auth);
                    }
                    let resp = req.send().await?;
                    let status = resp.status();
                    let body: serde_json::Value = resp.json().await?;
                    if !status.is_success() {
                        anyhow::bail!("recover preview failed ({status}): {body}");
                    }
                    if json || cli.json {
                        println!("{}", serde_json::to_string_pretty(&body)?);
                    } else {
                        let p = &body["preview"];
                        println!(
                            "Recovery Preview (status={})",
                            p["status"].as_str().unwrap_or("-")
                        );
                        println!(
                            "LOCAL FILES ({}):",
                            p["file_actions"].as_array().map_or(0, Vec::len)
                        );
                        if let Some(actions) = p["file_actions"].as_array() {
                            for a in actions {
                                println!(
                                    "  - {} {}",
                                    a["action"].as_str().unwrap_or("-"),
                                    a["rel_path"].as_str().unwrap_or("-")
                                );
                            }
                        }
                        println!(
                            "SAGA COMPENSATORS ({}):",
                            p["saga_compensations"].as_array().map_or(0, Vec::len)
                        );
                        if let Some(sagas) = p["saga_compensations"].as_array() {
                            for s in sagas {
                                println!(
                                    "  - seq={} tool={}",
                                    s["step_seq"].as_u64().unwrap_or(0),
                                    s["compensator_tool_id"].as_str().unwrap_or("-")
                                );
                            }
                        }
                        println!(
                            "IRREVERSIBLE EXTERNAL EFFECTS ({}):",
                            p["irreversible_effects"].as_array().map_or(0, Vec::len)
                        );
                        if let Some(irr) = p["irreversible_effects"].as_array() {
                            for e in irr {
                                println!(
                                    "  ! {} [{}] {}",
                                    e["capability"].as_str().unwrap_or("-"),
                                    e["status"].as_str().unwrap_or("-"),
                                    e["honest_notice"].as_str().unwrap_or("")
                                );
                            }
                        }
                    }
                }
                RecoverAction::Revert {
                    workspace_id,
                    task,
                    scope,
                    ack_irreversible,
                    skip_conflicts,
                    run_sagas,
                    json,
                } => {
                    let scope_str = match scope {
                        RecoveryScopeArg::Full => "full",
                        RecoveryScopeArg::LocalWorkspaceOnly => "local_workspace_only",
                    };
                    let url = format!(
                        "{}/v1/workspaces/{workspace_id}/recover/revert",
                        cli.url.trim_end_matches('/')
                    );
                    let mut req = http.post(&url).json(&serde_json::json!({
                        "target_task_id": task,
                        "scope": scope_str,
                        "acknowledge_irreversible_effects": ack_irreversible,
                        "skip_conflicted_files": skip_conflicts,
                        "run_saga_compensations": run_sagas,
                    }));
                    if let Some(ref auth) = auth_hdr {
                        req = req.header("authorization", auth);
                    }
                    let resp = req.send().await?;
                    let status = resp.status();
                    let body: serde_json::Value = resp.json().await?;
                    if !status.is_success() {
                        if json || cli.json {
                            println!("{}", serde_json::to_string_pretty(&body)?);
                        }
                        anyhow::bail!("recover revert failed ({status}): {body}");
                    }
                    if json || cli.json {
                        println!("{}", serde_json::to_string_pretty(&body)?);
                    } else {
                        println!(
                            "Recovery {} status={} reverted_files={} skipped_conflicts={} badges={}",
                            body["recovery_id"].as_str().unwrap_or("-"),
                            body["status"].as_str().unwrap_or("-"),
                            body["reverted_files"].as_array().map_or(0, Vec::len),
                            body["skipped_dependency_conflicts"].as_array().map_or(0, Vec::len),
                            body["badges"]
                        );
                    }
                }
            }
        }
        Commands::Cards { action } => {
            let http = reqwest::Client::new();
            let auth_hdr = cli.api_key.as_deref().map(|k| format!("Bearer {k}"));
            let base = cli.url.trim_end_matches('/');
            let send_f2 = |req: reqwest::RequestBuilder| -> reqwest::RequestBuilder {
                if let Some(ref auth) = auth_hdr {
                    req.header("authorization", auth)
                } else {
                    req
                }
            };
            match action {
                CardsAction::Register { path, json } => {
                    let raw = std::fs::read_to_string(&path)?;
                    let payload = if path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                        e.eq_ignore_ascii_case("yaml") || e.eq_ignore_ascii_case("yml")
                    }) {
                        serde_json::json!({ "manifest_yaml": raw })
                    } else {
                        let m: serde_json::Value = serde_json::from_str(&raw)?;
                        serde_json::json!({ "manifest": m })
                    };
                    let resp = send_f2(http.post(format!("{base}/v1/worker-cards")).json(&payload))
                        .send()
                        .await?;
                    let status = resp.status();
                    let body: serde_json::Value = resp.json().await?;
                    if !status.is_success() {
                        if json || cli.json {
                            println!("{}", serde_json::to_string_pretty(&body)?);
                        }
                        anyhow::bail!("cards register failed ({status}): {body}");
                    }
                    if json || cli.json {
                        println!("{}", serde_json::to_string_pretty(&body)?);
                    } else {
                        println!(
                            "Registered card {} slug={} v{} digest={}",
                            body["card_id"].as_str().unwrap_or("-"),
                            body["slug"].as_str().unwrap_or("-"),
                            body["version_seq"].as_u64().unwrap_or(0),
                            body["card_digest"].as_str().unwrap_or("-"),
                        );
                    }
                }
                CardsAction::Validate { path, json } => {
                    let raw = std::fs::read_to_string(&path)?;
                    let payload = if path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                        e.eq_ignore_ascii_case("yaml") || e.eq_ignore_ascii_case("yml")
                    }) {
                        serde_json::json!({ "manifest_yaml": raw })
                    } else {
                        let m: serde_json::Value = serde_json::from_str(&raw)?;
                        serde_json::json!({ "manifest": m })
                    };
                    let resp = send_f2(
                        http.post(format!("{base}/v1/worker-cards/validate"))
                            .json(&payload),
                    )
                    .send()
                    .await?;
                    let status = resp.status();
                    let body: serde_json::Value = resp.json().await?;
                    if !status.is_success() {
                        if json || cli.json {
                            println!("{}", serde_json::to_string_pretty(&body)?);
                        }
                        anyhow::bail!("cards validate failed ({status}): {body}");
                    }
                    if json || cli.json {
                        println!("{}", serde_json::to_string_pretty(&body)?);
                    } else {
                        println!(
                            "valid={} digest={} budget={}",
                            body["valid"].as_bool().unwrap_or(false),
                            body["card_digest"].as_str().unwrap_or("-"),
                            body["max_budget_nano_usd"].as_u64().unwrap_or(0),
                        );
                    }
                }
                CardsAction::List { slug, status, json } => {
                    let mut q = Vec::new();
                    if let Some(s) = slug {
                        q.push(format!("slug={s}"));
                    }
                    if let Some(st) = status {
                        q.push(format!("status={st}"));
                    }
                    let qs = if q.is_empty() {
                        String::new()
                    } else {
                        format!("?{}", q.join("&"))
                    };
                    let resp = send_f2(http.get(format!("{base}/v1/worker-cards{qs}")))
                        .send()
                        .await?;
                    let st_code = resp.status();
                    let body: serde_json::Value = resp.json().await?;
                    if !st_code.is_success() {
                        anyhow::bail!("cards list failed ({st_code}): {body}");
                    }
                    if json || cli.json {
                        println!("{}", serde_json::to_string_pretty(&body)?);
                    } else if let Some(arr) = body["worker_cards"].as_array() {
                        for c in arr {
                            println!(
                                "{}  {} v{}  {}  {}",
                                c["card_id"].as_str().unwrap_or("-"),
                                c["slug"].as_str().unwrap_or("-"),
                                c["version_seq"].as_u64().unwrap_or(0),
                                c["status"].as_str().unwrap_or("-"),
                                c["card_digest"].as_str().unwrap_or("-"),
                            );
                        }
                    }
                }
                CardsAction::Inspect { card_id, json } => {
                    let resp = send_f2(http.get(format!("{base}/v1/worker-cards/{card_id}")))
                        .send()
                        .await?;
                    let st_code = resp.status();
                    let body: serde_json::Value = resp.json().await?;
                    if !st_code.is_success() {
                        anyhow::bail!("cards inspect failed ({st_code}): {body}");
                    }
                    if json || cli.json {
                        println!("{}", serde_json::to_string_pretty(&body)?);
                    } else {
                        println!(
                            "card_id={} slug={} v{} status={}",
                            body["card_id"].as_str().unwrap_or("-"),
                            body["slug"].as_str().unwrap_or("-"),
                            body["version_seq"].as_u64().unwrap_or(0),
                            body["status"].as_str().unwrap_or("-"),
                        );
                        println!(
                            "digest={} model_pin={} max_budget_nano_usd={}",
                            body["card_digest"].as_str().unwrap_or("-"),
                            body["model_pin"].as_str().unwrap_or("-"),
                            body["max_budget_nano_usd"].as_u64().unwrap_or(0),
                        );
                        println!("trust_states={}", body["trust_states_by_risk"]);
                    }
                }
                CardsAction::Revoke {
                    card_id,
                    reason,
                    json,
                } => {
                    let resp = send_f2(
                        http.post(format!("{base}/v1/worker-cards/{card_id}/revoke"))
                            .json(&serde_json::json!({ "reason": reason })),
                    )
                    .send()
                    .await?;
                    let st_code = resp.status();
                    let body: serde_json::Value = resp.json().await?;
                    if !st_code.is_success() {
                        anyhow::bail!("cards revoke failed ({st_code}): {body}");
                    }
                    if json || cli.json {
                        println!("{}", serde_json::to_string_pretty(&body)?);
                    } else {
                        println!("Revoked card {card_id}");
                    }
                }
                CardsAction::A2a { card_id, json } => {
                    let resp =
                        send_f2(http.get(format!("{base}/v1/worker-cards/{card_id}/a2a-card")))
                            .send()
                            .await?;
                    let st_code = resp.status();
                    let body: serde_json::Value = resp.json().await?;
                    if !st_code.is_success() {
                        anyhow::bail!("cards a2a failed ({st_code}): {body}");
                    }
                    let _ = json;
                    println!("{}", serde_json::to_string_pretty(&body)?);
                }
            }
        }
        Commands::Autonomy { action } => {
            let http = reqwest::Client::new();
            let auth_hdr = cli.api_key.as_deref().map(|k| format!("Bearer {k}"));
            let base = cli.url.trim_end_matches('/');
            let send_f2 = |req: reqwest::RequestBuilder| -> reqwest::RequestBuilder {
                if let Some(ref auth) = auth_hdr {
                    req.header("authorization", auth)
                } else {
                    req
                }
            };
            match action {
                AutonomyAction::Status {
                    card_id,
                    statistical_governance,
                    min_baseline,
                    json,
                } => {
                    let mut q = Vec::new();
                    if statistical_governance {
                        q.push("statistical_governance=true".to_string());
                    }
                    if let Some(mb) = min_baseline {
                        q.push(format!("min_baseline={mb}"));
                    }
                    let qs = if q.is_empty() {
                        String::new()
                    } else {
                        format!("?{}", q.join("&"))
                    };
                    let resp =
                        send_f2(http.get(format!("{base}/v1/worker-cards/{card_id}/autonomy{qs}")))
                            .send()
                            .await?;
                    let st_code = resp.status();
                    let body: serde_json::Value = resp.json().await?;
                    if !st_code.is_success() {
                        anyhow::bail!("autonomy status failed ({st_code}): {body}");
                    }
                    if json || cli.json {
                        println!("{}", serde_json::to_string_pretty(&body)?);
                    } else {
                        println!(
                            "card={} stage={} min_baseline={}",
                            card_id,
                            body["stage"].as_str().unwrap_or("-"),
                            body["min_baseline_evidence_count"].as_u64().unwrap_or(0)
                        );
                    }
                }
                AutonomyAction::RequestPromotion {
                    card_id,
                    risk,
                    to,
                    json,
                } => {
                    let resp = send_f2(
                        http.post(format!("{base}/v1/worker-cards/{card_id}/promotions"))
                            .json(&serde_json::json!({
                                "action_risk_class": risk,
                                "target_tier": to,
                            })),
                    )
                    .send()
                    .await?;
                    let st_code = resp.status();
                    let body: serde_json::Value = resp.json().await?;
                    if !st_code.is_success() {
                        if json || cli.json {
                            println!("{}", serde_json::to_string_pretty(&body)?);
                        }
                        anyhow::bail!("autonomy request-promotion failed ({st_code}): {body}");
                    }
                    println!("{}", serde_json::to_string_pretty(&body)?);
                }
                AutonomyAction::Queue { status, json } => {
                    let qs = status.map(|s| format!("?status={s}")).unwrap_or_default();
                    let resp = send_f2(http.get(format!("{base}/v1/autonomy/promotions{qs}")))
                        .send()
                        .await?;
                    let st_code = resp.status();
                    let body: serde_json::Value = resp.json().await?;
                    if !st_code.is_success() {
                        anyhow::bail!("autonomy queue failed ({st_code}): {body}");
                    }
                    let _ = json;
                    println!("{}", serde_json::to_string_pretty(&body)?);
                }
                AutonomyAction::Decide {
                    request_id,
                    decision,
                    note,
                    json,
                } => {
                    let approve = match decision.as_str() {
                        "approve" => true,
                        "reject" => false,
                        other => anyhow::bail!("invalid decision '{other}'; use approve|reject"),
                    };
                    let resp = send_f2(
                        http.post(format!("{base}/v1/autonomy/promotions/{request_id}/decide"))
                            .json(&serde_json::json!({ "approve": approve, "note": note })),
                    )
                    .send()
                    .await?;
                    let st_code = resp.status();
                    let body: serde_json::Value = resp.json().await?;
                    if !st_code.is_success() {
                        anyhow::bail!("autonomy decide failed ({st_code}): {body}");
                    }
                    let _ = json;
                    println!("{}", serde_json::to_string_pretty(&body)?);
                }
                AutonomyAction::EvaluateDrift { card_id, json } => {
                    let resp = send_f2(
                        http.post(format!("{base}/v1/worker-cards/{card_id}/evaluate-drift"))
                            .json(&serde_json::json!({})),
                    )
                    .send()
                    .await?;
                    let st_code = resp.status();
                    let body: serde_json::Value = resp.json().await?;
                    if !st_code.is_success() {
                        anyhow::bail!("autonomy evaluate-drift failed ({st_code}): {body}");
                    }
                    let _ = json;
                    println!("{}", serde_json::to_string_pretty(&body)?);
                }
                AutonomyAction::AuditLog { card_id, json } => {
                    let resp =
                        send_f2(http.get(format!("{base}/v1/worker-cards/{card_id}/audit-log")))
                            .send()
                            .await?;
                    let st_code = resp.status();
                    let body: serde_json::Value = resp.json().await?;
                    if !st_code.is_success() {
                        anyhow::bail!("autonomy audit-log failed ({st_code}): {body}");
                    }
                    let _ = json;
                    println!("{}", serde_json::to_string_pretty(&body)?);
                }
            }
        }
        Commands::Schedules { action } => {
            let http = reqwest::Client::new();
            let auth_hdr = cli.api_key.as_deref().map(|k| format!("Bearer {k}"));
            let base = cli.url.trim_end_matches('/');
            let send_f2 = |req: reqwest::RequestBuilder| -> reqwest::RequestBuilder {
                if let Some(ref auth) = auth_hdr {
                    req.header("authorization", auth)
                } else {
                    req
                }
            };
            match action {
                SchedulesAction::List { json } => {
                    let resp = send_f2(http.get(format!("{base}/v1/schedules")))
                        .send()
                        .await?;
                    let st_code = resp.status();
                    let body: serde_json::Value = resp.json().await?;
                    if !st_code.is_success() {
                        anyhow::bail!("schedules list failed ({st_code}): {body}");
                    }
                    let _ = json;
                    println!("{}", serde_json::to_string_pretty(&body)?);
                }
                SchedulesAction::Trigger { schedule_id, json } => {
                    let resp =
                        send_f2(http.post(format!("{base}/v1/schedules/{schedule_id}/trigger")))
                            .send()
                            .await?;
                    let st_code = resp.status();
                    let body: serde_json::Value = resp.json().await?;
                    if !st_code.is_success() {
                        if json || cli.json {
                            println!("{}", serde_json::to_string_pretty(&body)?);
                        }
                        anyhow::bail!("schedules trigger failed ({st_code}): {body}");
                    }
                    let _ = json;
                    println!("{}", serde_json::to_string_pretty(&body)?);
                }
            }
        }
        Commands::License { action } => match action {
            LicenseAction::Verify {
                key,
                public_key_hex,
            } => {
                let hex = public_key_hex
                    .or_else(|| {
                        std::env::var("ORBIT_LICENSE_PUBLIC_KEY")
                            .ok()
                            .filter(|s| !s.trim().is_empty())
                    })
                    .unwrap_or_else(|| {
                        orbit_core::DEFAULT_ORBIT_LICENSE_PUBLIC_KEY_HEX.to_string()
                    });
                let pk = orbit_core::parse_verifying_key_hex(&hex)?;
                let status =
                    orbit_core::verify_license_key(&key, &pk, time::OffsetDateTime::now_utc())?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&status)?);
                } else {
                    println!("valid:              {}", status.valid);
                    println!("tier:               {}", status.tier);
                    println!("in_grace_period:    {}", status.in_grace_period);
                    if let Some(id) = status.license_id {
                        println!("license_id:         {}", id);
                    }
                    if let Some(subj) = status.subject {
                        println!("subject:            {}", subj);
                    }
                    if let Some(exp) = status.expires_at {
                        println!("expires_at:         {}", exp);
                    }
                    if let Some(det) = status.detail {
                        println!("detail:             {}", det);
                    }
                }
            }
        },
        Commands::Guide { topic, list } => {
            if list {
                let topics: Vec<(&str, &str)> = GUIDE_TOPICS
                    .iter()
                    .map(|(name, summary, _)| (*name, *summary))
                    .collect();
                if cli.json {
                    let json_items: Vec<serde_json::Value> = topics
                        .iter()
                        .map(|(name, summary)| {
                            serde_json::json!({ "topic": name, "summary": summary })
                        })
                        .collect();
                    println!("{}", serde_json::to_string_pretty(&json_items)?);
                } else {
                    for (name, summary) in topics {
                        println!("{name:<12} {summary}");
                    }
                }
            } else {
                let selected = topic.as_deref().unwrap_or("index");
                let content = lookup_guide_topic(selected).ok_or_else(|| {
                    let avail = GUIDE_TOPICS
                        .iter()
                        .map(|(n, _, _)| *n)
                        .collect::<Vec<_>>()
                        .join(", ");
                    anyhow::anyhow!("unknown guide topic '{selected}'. Available topics: {avail}")
                })?;
                if cli.json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "topic": selected,
                            "content": content,
                        }))?
                    );
                } else {
                    print!("{content}");
                }
            }
        }
    }

    Ok(())
}

const GUIDE_TOPICS: &[(&str, &str, &str)] = &[
    (
        "index",
        "Overview & 60-second quickstart",
        include_str!("../guides/index.md"),
    ),
    (
        "quickstart",
        "Overview & 60-second quickstart",
        include_str!("../guides/index.md"),
    ),
    (
        "decorators",
        "Python & TypeScript OrbitApp, LangGraph & OpenAI Agents adapters",
        include_str!("../guides/decorators.md"),
    ),
    (
        "gateway",
        "3-tier verification, compaction, AIMD, soft budgets & SingleFlight",
        include_str!("../guides/gateway.md"),
    ),
    (
        "security",
        "6 kernel invariants, CaMeL provenance, MCP quarantine & sandboxes",
        include_str!("../guides/security.md"),
    ),
    (
        "traps",
        "Common production footguns and ORBIT defenses",
        include_str!("../guides/traps.md"),
    ),
];

fn lookup_guide_topic(topic: &str) -> Option<&'static str> {
    let key = topic.trim().to_ascii_lowercase();
    GUIDE_TOPICS
        .iter()
        .find(|(name, _, _)| *name == key)
        .map(|(_, _, body)| *body)
}

fn find_orbitd_bin() -> PathBuf {
    let name = if cfg!(windows) {
        "orbitd.exe"
    } else {
        "orbitd"
    };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let sibling = parent.join(name);
            if sibling.exists() {
                return sibling;
            }
        }
    }
    PathBuf::from(name)
}

struct CliRemoteExecutor;

#[async_trait::async_trait]
impl orbit_grpc::client::RemoteTaskExecutor for CliRemoteExecutor {
    async fn execute(
        &self,
        dispatch: orbit_grpc::pb::TaskDispatch,
        ctx: orbit_grpc::client::RemoteTaskContext,
    ) -> Result<serde_json::Value, orbit_grpc::client::RemoteTaskFailure> {
        let input: serde_json::Value =
            serde_json::from_str(&dispatch.input_json).unwrap_or(serde_json::json!({}));
        let _ = ctx
            .commit_checkpoint("remote_step", serde_json::json!({ "ok": true }), "", 0)
            .await;
        Ok(serde_json::json!({
            "remote_worker": true,
            "entrypoint": dispatch.entrypoint,
            "input": input,
        }))
    }
}

#[cfg(test)]
mod guide_tests {
    use super::*;

    #[test]
    fn all_guide_topics_are_embedded_and_non_empty() {
        for (name, summary, body) in GUIDE_TOPICS {
            assert!(!name.is_empty());
            assert!(!summary.is_empty());
            assert!(body.trim().len() > 80, "guide '{name}' unexpectedly short");
            assert_eq!(lookup_guide_topic(name), Some(*body));
        }
        assert!(lookup_guide_topic("nonexistent-topic").is_none());
    }
}
