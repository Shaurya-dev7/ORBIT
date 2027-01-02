//! ORBIT durable persistence (`SqliteStore` WAL, `PostgresStore`) and SHA-256 `LocalArtifactStore`.

pub(crate) mod analytics;
pub mod artifact;
pub mod config;
pub mod error;
pub mod postgres;
pub mod s3_artifact;
pub mod sqlite;
pub mod store;

pub use artifact::{ArtifactHealth, ArtifactMeta, ArtifactStore, LocalArtifactStore};

/// Production [`orbit_core::OrbitClock`] backed by the OS UTC system clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl orbit_core::OrbitClock for SystemClock {
    fn now(&self) -> time::OffsetDateTime {
        time::OffsetDateTime::now_utc()
    }
}
pub use config::{
    parse_artifact_store_url, parse_database_url, redact_artifact_config, redact_database_url,
    redact_presigned_url, ArtifactBackend, DatabaseBackend, PostgresConfig, S3ArtifactConfig,
};
pub use error::StateError;
pub use postgres::{PgWakeupStream, PostgresStore, MIGRATOR_PG, ORBIT_WAKEUP_CHANNEL};
pub use s3_artifact::{ObjectArtifactStore, DEFAULT_MULTIPART_THRESHOLD_BYTES};
pub use sqlite::{
    SqliteConfig, SqliteStore, SqliteSynchronousMode, WalCheckpointMode, WalCheckpointStats,
    MIN_SQLITE_VERSION,
};
pub use store::{
    run_gc_pass, AcquireLeaseParams, ActiveAgentRunRecord, AdminAnomaliesSnapshot,
    AdminAuditFilter, AdminAuditVerifyReport, AdminF1F2VitalsCounts, AdminLeadFilter,
    AdminLicenseFilter, AdminLiveTaskSummary, AdminLiveTasksFilter, AdminMembersFilter,
    AdminMembersPage, AdminOverviewStats, AdminSecurityShieldEvent, AdminSecurityShieldFilter,
    AdminSecurityShieldKindCount, AdminSecurityShieldReport, AdminTenantSummary,
    AdminWebhookFilter, AdminWorkerCardSummary, AdminWorkerCardsFilter, AnalyticsBucketData,
    AnalyticsTimeseriesData, AnalyticsTotalsData, AppendAdminAuditParams, ApplyTrustDemotionParams,
    ApplyWorkspaceRevertParams, CachedLlmResponse, CommitWorkspacePatchOutcome,
    CommitWorkspacePatchParams, ConsumeGatekeeperTokenParams, CreateApiKeyParams,
    CreateBarrierParams, CreateCardScheduleParams, CreateNamedProviderKeyParams,
    CreateProjectParams, CreateReplayTaskParams, CreateSteeringDirectiveParams,
    CreateTrustPromotionParams, CreditDebitIdempotentResult, CreditDebitResult, CreditLedgerEntry,
    CreditTopupResult, DagEdge, DagNodeInsertParams, DeleteStateParams, ErrorGroupFilter,
    GatewayUsageEventRow, GcConfig, GcReport, IssueGatekeeperTokenParams, IssueInvoiceParams,
    LowBalanceAlertCandidate, MetricsSnapshot, ModelMetrics, ModelUsageData, ProviderUsageData,
    PublishTopicMessageParams, PutCachedLlmParams, RateLimitEventFilter, ReadStateParams,
    ReceiveMailboxParams, RecordErrorOccurrenceParams, RecordEventParams,
    RecordGatewayUsageEventParams, RecordPlanRevisionParams, RecordVerificationParams,
    RecordVerifierAttestationParams, RecordWorkspaceReadParams, RegisterWorkerCardParams,
    RegisterWorkspaceParams, ReleaseLeaseParams, RenewLeaseParams, RunningTaskCounts,
    SafetyShieldData, SaveContextBundleParams, SaveExecutionPlanParams, SaveRunReceiptParams,
    SearchSharedStateParams, SearchSharedStateResult, SendMailboxMessageParams,
    SettleLlmCallParams, SpawnChildParams, StartupReconciliationReport, StateCallerContext,
    StateStore, StateTxOperation, StateTxParams, StateTxResult, SteeringDirectiveRecord,
    StorageHealth, StoredActionOutcomeEvidence, StoredApiKey, StoredBarrier, StoredExecutionPlan,
    StoredGatekeeperToken, StoredLease, StoredMailboxMessage, StoredModel, StoredPlanRevision,
    StoredProvider, StoredProviderKeyEncrypted, StoredProviderKeyMeta, StoredRecoveryExecution,
    StoredRunReceipt, StoredStateConflict, StoredStateEntry, StoredStateSearchHit,
    StoredStateSummary, StoredTask, StoredTopicSubscription, StoredTrustPromotionRequest,
    StoredTrustTierAudit, StoredVerification, StoredVerifierAttestation, StoredWorker,
    StoredWorkerCard, StoredWorkerCardSchedule, StoredWorkspace, StoredWorkspaceCommit,
    StoredWorkspaceFile, SubmitDagParams, SubmitDagResult, SubmitTaskParams, SubscribeTopicParams,
    SupervisionOutcome, SupportTicketFilter, SyncReconcileReport, ToolMetrics,
    UpdateEnterpriseLeadParams, UpdateEnterpriseLicenseParams, UpdateExecutionPlanParams,
    UpdateNamedProviderKeyParams, UpdateProjectParams, UpdateSupportTicketParams,
    UsageRecordParams, WorkerRegistrationParams, WorkerTelemetryUpdate, WorkflowProgressRecord,
    WorkflowSummaryData, WriteStateParams,
};
