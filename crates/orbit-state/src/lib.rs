//! ORBIT durable persistence (`SqliteStore` WAL, `PostgresStore`) and SHA-256 `LocalArtifactStore`.

pub(crate) mod analytics;
pub mod artifact;
pub mod config;
pub mod error;
pub mod postgres;
pub mod s3_artifact;
pub mod sqlite;
pub mod store;

pub use artifact::{ArtifactHealth, ArtifactStore, LocalArtifactStore};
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
    AcquireLeaseParams, ActiveAgentRunRecord, AnalyticsBucketData, AnalyticsTimeseriesData,
    AnalyticsTotalsData, CachedLlmResponse, CreateApiKeyParams, CreateBarrierParams,
    CreateReplayTaskParams, DagEdge, DagNodeInsertParams, DeleteStateParams, MetricsSnapshot,
    ModelMetrics, ModelUsageData, ProviderUsageData, PublishTopicMessageParams, PutCachedLlmParams,
    ReadStateParams, ReceiveMailboxParams, RecordEventParams, RecordPlanRevisionParams,
    RecordVerificationParams, ReleaseLeaseParams, RenewLeaseParams, SafetyShieldData,
    SaveContextBundleParams, SaveExecutionPlanParams, SendMailboxMessageParams,
    SettleLlmCallParams, SpawnChildParams, StartupReconciliationReport, StateCallerContext,
    StateStore, StateTxOperation, StateTxParams, StateTxResult, StorageHealth, StoredApiKey,
    StoredBarrier, StoredExecutionPlan, StoredLease, StoredMailboxMessage, StoredModel,
    StoredPlanRevision, StoredProvider, StoredStateConflict, StoredStateEntry, StoredStateSummary,
    StoredTask, StoredTopicSubscription, StoredVerification, StoredWorker, SubmitDagParams,
    SubmitDagResult, SubmitTaskParams, SubscribeTopicParams, SupervisionOutcome,
    SyncReconcileReport, ToolMetrics, UpdateExecutionPlanParams, UsageRecordParams,
    WorkerRegistrationParams, WorkerTelemetryUpdate, WorkflowProgressRecord, WorkflowSummaryData,
    WriteStateParams,
};
