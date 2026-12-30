use orbit_core::{
    decide_low_balance_alert, evaluate_credit_access, evaluate_credit_access_with_mode,
    evaluate_invite_acceptance, evaluate_project_daily_budget, utc_day_string, CoreError,
    CreditAccessOutcome, CreditLedgerKind, LowBalanceAlertKind, ProjectRecord, ProjectRoutingMode,
    ProjectStatus, Role, TenantActivationStatus, TenantCreditAccount, TenantGuardrailPolicy,
    TenantId, TenantInviteRecord, TenantInviteStatus, TenantMemberRecord,
    DEFAULT_CREDIT_GRACE_HOURS, DEFAULT_LOW_BALANCE_THRESHOLD_NANO_USD,
    DEFAULT_MAX_INFLIGHT_OVERDRAFT_NANO_USD, LOW_BALANCE_WARNING_THRESHOLD_NANO_USD,
    MAX_PROVIDER_KEYS_PER_TENANT,
};
use sqlx::Row;
use time::OffsetDateTime;
use uuid::Uuid;

use super::{format_ts, parse_ts, parse_uuid_str, PostgresStore};
use crate::error::StateError;
use crate::store::{
    CreateNamedProviderKeyParams, CreateProjectParams, CreditDebitIdempotentResult,
    CreditDebitResult, CreditLedgerEntry, CreditTopupResult, LowBalanceAlertCandidate,
    StoredProviderKeyEncrypted, StoredProviderKeyMeta, UpdateNamedProviderKeyParams,
    UpdateProjectParams,
};

fn parse_ledger_kind(s: &str) -> Result<CreditLedgerKind, StateError> {
    serde_json::from_value(serde_json::Value::String(s.to_string()))
        .map_err(StateError::Serialization)
}

fn row_to_pg_credit_account(
    row: &sqlx::postgres::PgRow,
) -> Result<TenantCreditAccount, StateError> {
    let grace_str: Option<String> = row.try_get("soft_grace_started_at")?;
    Ok(TenantCreditAccount {
        tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
        balance_nano_usd: row.try_get("balance_nano_usd")?,
        lifetime_credited_nano_usd: row.try_get("lifetime_credited_nano_usd")?,
        lifetime_debited_nano_usd: row.try_get("lifetime_debited_nano_usd")?,
        soft_grace_started_at: grace_str.as_deref().map(parse_ts).transpose()?,
        grace_hours: row.try_get::<i32, _>("grace_hours")?.max(0) as u32,
        low_balance_threshold_nano_usd: row.try_get("low_balance_threshold_nano_usd")?,
        max_inflight_overdraft_nano_usd: row
            .try_get::<i64, _>("max_inflight_overdraft_nano_usd")
            .unwrap_or(DEFAULT_MAX_INFLIGHT_OVERDRAFT_NANO_USD),
        enforced: row.try_get("enforced")?,
        updated_at: parse_ts(&row.try_get::<String, _>("updated_at")?)?,
    })
}

fn row_to_pg_ledger_entry(row: &sqlx::postgres::PgRow) -> Result<CreditLedgerEntry, StateError> {
    Ok(CreditLedgerEntry {
        entry_id: parse_uuid_str(&row.try_get::<String, _>("entry_id")?)?,
        tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
        kind: parse_ledger_kind(&row.try_get::<String, _>("kind")?)?,
        amount_nano_usd: row.try_get("amount_nano_usd")?,
        balance_after_nano_usd: row.try_get("balance_after_nano_usd")?,
        external_ref: row.try_get("external_ref")?,
        description: row.try_get("description")?,
        created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
    })
}

impl PostgresStore {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn upsert_tenant_provider_key_impl(
        &self,
        tenant_id: &TenantId,
        provider: &str,
        key_hint: &str,
        nonce_b64: &str,
        ciphertext_b64: &str,
        key_version: i32,
        now: OffsetDateTime,
    ) -> Result<StoredProviderKeyMeta, StateError> {
        let now_str = format_ts(now)?;
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let existing_id: Option<String> = sqlx::query_scalar(
            "SELECT key_id FROM tenant_provider_keys
             WHERE tenant_id = $1 AND provider = $2
             ORDER BY priority_rank ASC, created_at ASC
             LIMIT 1",
        )
        .bind(tenant_id.as_str())
        .bind(provider)
        .fetch_optional(&mut *tx)
        .await?;

        let key_id = if let Some(id) = existing_id {
            sqlx::query(
                "UPDATE tenant_provider_keys
                 SET key_hint = $1, nonce_b64 = $2, ciphertext_b64 = $3,
                     key_version = $4, enabled = TRUE, updated_at = $5
                 WHERE key_id = $6 AND tenant_id = $7",
            )
            .bind(key_hint)
            .bind(nonce_b64)
            .bind(ciphertext_b64)
            .bind(key_version)
            .bind(&now_str)
            .bind(&id)
            .bind(tenant_id.as_str())
            .execute(&mut *tx)
            .await?;
            id
        } else {
            let count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM tenant_provider_keys WHERE tenant_id = $1",
            )
            .bind(tenant_id.as_str())
            .fetch_one(&mut *tx)
            .await?;
            if count as usize >= MAX_PROVIDER_KEYS_PER_TENANT {
                return Err(StateError::Core(CoreError::ProviderKeyLimitReached {
                    max_keys: MAX_PROVIDER_KEYS_PER_TENANT,
                }));
            }
            let id = format!("pvk_{}", Uuid::new_v4().simple());
            let default_name = default_pg_provider_key_name(provider);
            let next_rank: i32 = sqlx::query_scalar::<_, Option<i32>>(
                "SELECT MAX(priority_rank) FROM tenant_provider_keys WHERE tenant_id = $1",
            )
            .bind(tenant_id.as_str())
            .fetch_one(&mut *tx)
            .await?
            .map(|m| m + 1)
            .unwrap_or(0);
            sqlx::query(
                "INSERT INTO tenant_provider_keys (
                    key_id, tenant_id, name, provider, key_hint, nonce_b64, ciphertext_b64,
                    key_version, priority_rank, enabled, role_tags_json, created_at, updated_at
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, TRUE, '[]', $10, $10)",
            )
            .bind(&id)
            .bind(tenant_id.as_str())
            .bind(&default_name)
            .bind(provider)
            .bind(key_hint)
            .bind(nonce_b64)
            .bind(ciphertext_b64)
            .bind(key_version)
            .bind(next_rank)
            .bind(&now_str)
            .execute(&mut *tx)
            .await?;
            id
        };

        let row = sqlx::query(
            "SELECT key_id, tenant_id, name, provider, key_hint, key_version, priority_rank,
                    enabled, role_tags_json, starting_balance_nano_usd,
                    provider_reported_remaining_nano_usd, last_health_status,
                    last_health_http_status, last_health_message,
                    last_health_checked_at, created_at, updated_at
             FROM tenant_provider_keys WHERE key_id = $1 AND tenant_id = $2",
        )
        .bind(&key_id)
        .bind(tenant_id.as_str())
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        row_to_pg_provider_key_meta(&row)
    }

    pub(super) async fn list_tenant_provider_keys_impl(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Vec<StoredProviderKeyMeta>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let rows = sqlx::query(
            "SELECT key_id, tenant_id, name, provider, key_hint, key_version, priority_rank,
                    enabled, role_tags_json, starting_balance_nano_usd,
                    provider_reported_remaining_nano_usd, last_health_status,
                    last_health_http_status, last_health_message,
                    last_health_checked_at, created_at, updated_at
             FROM tenant_provider_keys
             WHERE tenant_id = $1
             ORDER BY priority_rank ASC, created_at ASC",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;

        rows.iter().map(row_to_pg_provider_key_meta).collect()
    }

    pub(super) async fn get_tenant_provider_key_encrypted_impl(
        &self,
        tenant_id: &TenantId,
        provider: &str,
    ) -> Result<Option<StoredProviderKeyEncrypted>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let row = sqlx::query(
            "SELECT key_id, tenant_id, name, provider, key_hint, nonce_b64, ciphertext_b64,
                    key_version, priority_rank, enabled, role_tags_json,
                    starting_balance_nano_usd, provider_reported_remaining_nano_usd,
                    last_health_status, last_health_checked_at, created_at, updated_at
             FROM tenant_provider_keys
             WHERE tenant_id = $1 AND provider = $2 AND enabled = TRUE
             ORDER BY priority_rank ASC, created_at ASC
             LIMIT 1",
        )
        .bind(tenant_id.as_str())
        .bind(provider)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;

        row.as_ref()
            .map(row_to_pg_provider_key_encrypted)
            .transpose()
    }

    pub(super) async fn delete_tenant_provider_key_impl(
        &self,
        tenant_id: &TenantId,
        provider: &str,
    ) -> Result<bool, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let res =
            sqlx::query("DELETE FROM tenant_provider_keys WHERE tenant_id = $1 AND provider = $2")
                .bind(tenant_id.as_str())
                .bind(provider)
                .execute(&mut *tx)
                .await?;
        tx.commit().await?;
        Ok(res.rows_affected() > 0)
    }

    pub(super) async fn get_or_create_credit_account_impl(
        &self,
        tenant_id: &TenantId,
        default_enforced: bool,
        now: OffsetDateTime,
    ) -> Result<TenantCreditAccount, StateError> {
        let now_str = format_ts(now)?;
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        sqlx::query(
            "INSERT INTO tenant_credit_accounts (
                tenant_id, balance_nano_usd, lifetime_credited_nano_usd, lifetime_debited_nano_usd,
                low_balance_threshold_nano_usd, grace_hours, soft_grace_started_at, enforced, updated_at
             ) VALUES ($1, 0, 0, 0, $2, $3, NULL, $4, $5)
             ON CONFLICT(tenant_id) DO NOTHING",
        )
        .bind(tenant_id.as_str())
        .bind(DEFAULT_LOW_BALANCE_THRESHOLD_NANO_USD)
        .bind(DEFAULT_CREDIT_GRACE_HOURS as i32)
        .bind(default_enforced)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        let row = sqlx::query("SELECT * FROM tenant_credit_accounts WHERE tenant_id = $1")
            .bind(tenant_id.as_str())
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        row_to_pg_credit_account(&row)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn credit_tenant_balance_idempotent_impl(
        &self,
        tenant_id: &TenantId,
        kind: CreditLedgerKind,
        amount_nano_usd: i64,
        external_ref: Option<&str>,
        description: &str,
        enforce_credits: Option<bool>,
        now: OffsetDateTime,
    ) -> Result<CreditTopupResult, StateError> {
        let now_str = format_ts(now)?;
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;

        sqlx::query(
            "INSERT INTO tenant_credit_accounts (
                tenant_id, balance_nano_usd, lifetime_credited_nano_usd, lifetime_debited_nano_usd,
                low_balance_threshold_nano_usd, grace_hours, soft_grace_started_at, enforced, updated_at
             ) VALUES ($1, 0, 0, 0, $2, $3, NULL, $4, $5)
             ON CONFLICT(tenant_id) DO NOTHING",
        )
        .bind(tenant_id.as_str())
        .bind(DEFAULT_LOW_BALANCE_THRESHOLD_NANO_USD)
        .bind(DEFAULT_CREDIT_GRACE_HOURS as i32)
        .bind(enforce_credits.unwrap_or(false))
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        if let Some(ext_ref) = external_ref {
            if let Some(existing_row) = sqlx::query(
                "SELECT * FROM tenant_credit_ledger WHERE tenant_id = $1 AND external_ref = $2",
            )
            .bind(tenant_id.as_str())
            .bind(ext_ref)
            .fetch_optional(&mut *tx)
            .await?
            {
                let acc_row =
                    sqlx::query("SELECT * FROM tenant_credit_accounts WHERE tenant_id = $1")
                        .bind(tenant_id.as_str())
                        .fetch_one(&mut *tx)
                        .await?;
                let account = row_to_pg_credit_account(&acc_row)?;
                let entry = row_to_pg_ledger_entry(&existing_row)?;
                tx.commit().await?;
                return Ok(CreditTopupResult {
                    account,
                    entry,
                    idempotent_replay: true,
                });
            }
        }

        let acc_row =
            sqlx::query("SELECT * FROM tenant_credit_accounts WHERE tenant_id = $1 FOR UPDATE")
                .bind(tenant_id.as_str())
                .fetch_one(&mut *tx)
                .await?;
        let current = row_to_pg_credit_account(&acc_row)?;
        if amount_nano_usd < 0 && current.balance_nano_usd.saturating_add(amount_nano_usd) < 0 {
            return Err(StateError::Core(CoreError::InvalidInput {
                reason: format!(
                    "INSUFFICIENT_BALANCE_FOR_DEDUCTION: cannot deduct {} NanoUsd from current balance {} NanoUsd",
                    amount_nano_usd.saturating_abs(),
                    current.balance_nano_usd
                ),
            }));
        }
        let new_balance = current.balance_nano_usd.saturating_add(amount_nano_usd);
        let new_credited = current
            .lifetime_credited_nano_usd
            .saturating_add(amount_nano_usd.max(0));
        let new_grace_str = if new_balance > 0 {
            None
        } else {
            current.soft_grace_started_at.map(format_ts).transpose()?
        };
        let new_enforced = enforce_credits.unwrap_or(current.enforced);

        sqlx::query(
            "UPDATE tenant_credit_accounts
             SET balance_nano_usd = $1,
                 lifetime_credited_nano_usd = $2,
                 soft_grace_started_at = $3,
                 enforced = $4,
                 updated_at = $5
             WHERE tenant_id = $6",
        )
        .bind(new_balance)
        .bind(new_credited)
        .bind(new_grace_str.as_deref())
        .bind(new_enforced)
        .bind(&now_str)
        .bind(tenant_id.as_str())
        .execute(&mut *tx)
        .await?;

        let entry_id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO tenant_credit_ledger (
                entry_id, tenant_id, kind, amount_nano_usd, balance_after_nano_usd, external_ref, description, created_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(entry_id.to_string())
        .bind(tenant_id.as_str())
        .bind(kind.as_str())
        .bind(amount_nano_usd)
        .bind(new_balance)
        .bind(external_ref)
        .bind(description)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        let updated_acc_row =
            sqlx::query("SELECT * FROM tenant_credit_accounts WHERE tenant_id = $1")
                .bind(tenant_id.as_str())
                .fetch_one(&mut *tx)
                .await?;
        let account = row_to_pg_credit_account(&updated_acc_row)?;
        tx.commit().await?;
        let _ = self
            .reset_tenant_alert_watermarks_on_credit_impl(tenant_id, new_balance, now)
            .await;

        Ok(CreditTopupResult {
            account,
            entry: CreditLedgerEntry {
                entry_id,
                tenant_id: tenant_id.clone(),
                kind,
                amount_nano_usd,
                balance_after_nano_usd: new_balance,
                external_ref: external_ref.map(str::to_string),
                description: description.to_string(),
                created_at: now,
            },
            idempotent_replay: false,
        })
    }

    pub(super) async fn debit_tenant_credits_atomic_impl(
        &self,
        tenant_id: &TenantId,
        amount_nano_usd: i64,
        description: &str,
        now: OffsetDateTime,
    ) -> Result<CreditDebitResult, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let acc_opt =
            sqlx::query("SELECT * FROM tenant_credit_accounts WHERE tenant_id = $1 FOR UPDATE")
                .bind(tenant_id.as_str())
                .fetch_optional(&mut *tx)
                .await?;

        let Some(acc_row) = acc_opt else {
            tx.commit().await?;
            return Ok(CreditDebitResult {
                account: TenantCreditAccount {
                    tenant_id: tenant_id.clone(),
                    balance_nano_usd: 0,
                    lifetime_credited_nano_usd: 0,
                    lifetime_debited_nano_usd: 0,
                    soft_grace_started_at: None,
                    grace_hours: DEFAULT_CREDIT_GRACE_HOURS,
                    low_balance_threshold_nano_usd: DEFAULT_LOW_BALANCE_THRESHOLD_NANO_USD,
                    max_inflight_overdraft_nano_usd: DEFAULT_MAX_INFLIGHT_OVERDRAFT_NANO_USD,
                    enforced: false,
                    updated_at: now,
                },
                outcome: CreditAccessOutcome::Allowed {
                    low_balance_warning: false,
                },
                entry: None,
            });
        };

        let account = row_to_pg_credit_account(&acc_row)?;
        let outcome = evaluate_credit_access(&account, amount_nano_usd, now)?;
        if !account.enforced {
            tx.commit().await?;
            return Ok(CreditDebitResult {
                account,
                outcome,
                entry: None,
            });
        }

        let now_str = format_ts(now)?;
        let new_balance = account.balance_nano_usd.saturating_sub(amount_nano_usd);
        let new_debited = account
            .lifetime_debited_nano_usd
            .saturating_add(amount_nano_usd.max(0));
        let new_grace_dt = match &outcome {
            CreditAccessOutcome::AllowedInGrace { .. } => {
                account.soft_grace_started_at.or(Some(now))
            }
            CreditAccessOutcome::Allowed { .. } => {
                if new_balance <= 0 {
                    account.soft_grace_started_at.or(Some(now))
                } else {
                    None
                }
            }
        };
        let new_grace_str = new_grace_dt.map(format_ts).transpose()?;

        sqlx::query(
            "UPDATE tenant_credit_accounts
             SET balance_nano_usd = $1,
                 lifetime_debited_nano_usd = $2,
                 soft_grace_started_at = $3,
                 updated_at = $4
             WHERE tenant_id = $5",
        )
        .bind(new_balance)
        .bind(new_debited)
        .bind(new_grace_str.as_deref())
        .bind(&now_str)
        .bind(tenant_id.as_str())
        .execute(&mut *tx)
        .await?;

        let entry_id = Uuid::now_v7();
        let debit_amount = -amount_nano_usd.abs();
        sqlx::query(
            "INSERT INTO tenant_credit_ledger (
                entry_id, tenant_id, kind, amount_nano_usd, balance_after_nano_usd, external_ref, description, created_at
             ) VALUES ($1, $2, $3, $4, $5, NULL, $6, $7)",
        )
        .bind(entry_id.to_string())
        .bind(tenant_id.as_str())
        .bind(CreditLedgerKind::UsageDebit.as_str())
        .bind(debit_amount)
        .bind(new_balance)
        .bind(description)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        let updated_row = sqlx::query("SELECT * FROM tenant_credit_accounts WHERE tenant_id = $1")
            .bind(tenant_id.as_str())
            .fetch_one(&mut *tx)
            .await?;
        let updated_acc = row_to_pg_credit_account(&updated_row)?;
        tx.commit().await?;

        Ok(CreditDebitResult {
            account: updated_acc,
            outcome,
            entry: Some(CreditLedgerEntry {
                entry_id,
                tenant_id: tenant_id.clone(),
                kind: CreditLedgerKind::UsageDebit,
                amount_nano_usd: debit_amount,
                balance_after_nano_usd: new_balance,
                external_ref: None,
                description: description.to_string(),
                created_at: now,
            }),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn debit_tenant_credits_idempotent_impl(
        &self,
        tenant_id: &TenantId,
        amount_nano_usd: i64,
        external_ref: &str,
        description: &str,
        is_inflight: bool,
        now: OffsetDateTime,
    ) -> Result<CreditDebitIdempotentResult, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let now_str = format_ts(now)?;

        sqlx::query(
            "INSERT INTO tenant_credit_accounts (
                tenant_id, balance_nano_usd, lifetime_credited_nano_usd, lifetime_debited_nano_usd,
                low_balance_threshold_nano_usd, grace_hours, soft_grace_started_at, enforced, updated_at
             ) VALUES ($1, 0, 0, 0, $2, $3, NULL, FALSE, $4)
             ON CONFLICT(tenant_id) DO NOTHING",
        )
        .bind(tenant_id.as_str())
        .bind(DEFAULT_LOW_BALANCE_THRESHOLD_NANO_USD)
        .bind(DEFAULT_CREDIT_GRACE_HOURS as i32)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        if let Some(existing_row) = sqlx::query(
            "SELECT * FROM tenant_credit_ledger WHERE tenant_id = $1 AND external_ref = $2",
        )
        .bind(tenant_id.as_str())
        .bind(external_ref)
        .fetch_optional(&mut *tx)
        .await?
        {
            let acc_row = sqlx::query("SELECT * FROM tenant_credit_accounts WHERE tenant_id = $1")
                .bind(tenant_id.as_str())
                .fetch_one(&mut *tx)
                .await?;
            let account = row_to_pg_credit_account(&acc_row)?;
            let entry = row_to_pg_ledger_entry(&existing_row)?;
            tx.commit().await?;
            return Ok(CreditDebitIdempotentResult {
                account,
                entry: Some(entry),
                idempotent_replay: true,
            });
        }

        let acc_row =
            sqlx::query("SELECT * FROM tenant_credit_accounts WHERE tenant_id = $1 FOR UPDATE")
                .bind(tenant_id.as_str())
                .fetch_one(&mut *tx)
                .await?;
        let account = row_to_pg_credit_account(&acc_row)?;
        let _outcome =
            evaluate_credit_access_with_mode(&account, amount_nano_usd, is_inflight, now)?;

        let new_balance = account.balance_nano_usd.saturating_sub(amount_nano_usd);
        let new_debited = account
            .lifetime_debited_nano_usd
            .saturating_add(amount_nano_usd.max(0));
        sqlx::query(
            "UPDATE tenant_credit_accounts
             SET balance_nano_usd = $1,
                 lifetime_debited_nano_usd = $2,
                 updated_at = $3
             WHERE tenant_id = $4",
        )
        .bind(new_balance)
        .bind(new_debited)
        .bind(&now_str)
        .bind(tenant_id.as_str())
        .execute(&mut *tx)
        .await?;

        let entry_id = Uuid::now_v7();
        let debit_amount = -amount_nano_usd.abs();
        sqlx::query(
            "INSERT INTO tenant_credit_ledger (
                entry_id, tenant_id, kind, amount_nano_usd, balance_after_nano_usd, external_ref, description, created_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(entry_id.to_string())
        .bind(tenant_id.as_str())
        .bind(CreditLedgerKind::UsageDebit.as_str())
        .bind(debit_amount)
        .bind(new_balance)
        .bind(external_ref)
        .bind(description)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        let updated_row = sqlx::query("SELECT * FROM tenant_credit_accounts WHERE tenant_id = $1")
            .bind(tenant_id.as_str())
            .fetch_one(&mut *tx)
            .await?;
        let updated_acc = row_to_pg_credit_account(&updated_row)?;
        tx.commit().await?;

        Ok(CreditDebitIdempotentResult {
            account: updated_acc,
            entry: Some(CreditLedgerEntry {
                entry_id,
                tenant_id: tenant_id.clone(),
                kind: CreditLedgerKind::UsageDebit,
                amount_nano_usd: debit_amount,
                balance_after_nano_usd: new_balance,
                external_ref: Some(external_ref.to_string()),
                description: description.to_string(),
                created_at: now,
            }),
            idempotent_replay: false,
        })
    }

    pub(super) async fn list_credit_ledger_impl(
        &self,
        tenant_id: &TenantId,
        limit: usize,
    ) -> Result<Vec<CreditLedgerEntry>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let rows = sqlx::query(
            "SELECT * FROM tenant_credit_ledger WHERE tenant_id = $1 ORDER BY created_at DESC LIMIT $2",
        )
        .bind(tenant_id.as_str())
        .bind(limit.clamp(1, 200) as i64)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;

        rows.iter().map(row_to_pg_ledger_entry).collect()
    }

    pub(super) async fn upsert_tenant_guardrails_impl(
        &self,
        policy: &TenantGuardrailPolicy,
    ) -> Result<TenantGuardrailPolicy, StateError> {
        let json_str = serde_json::to_string(policy)?;
        let now_str = format_ts(policy.updated_at)?;
        let mut tx = self.begin_tenant_tx(policy.tenant_id.as_str()).await?;
        sqlx::query(
            "INSERT INTO tenant_guardrails (tenant_id, policy_json, updated_at)
             VALUES ($1, $2, $3)
             ON CONFLICT(tenant_id) DO UPDATE SET
                 policy_json = EXCLUDED.policy_json,
                 updated_at = EXCLUDED.updated_at",
        )
        .bind(policy.tenant_id.as_str())
        .bind(&json_str)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(policy.clone())
    }

    pub(super) async fn get_tenant_guardrails_impl(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Option<TenantGuardrailPolicy>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let row = sqlx::query("SELECT policy_json FROM tenant_guardrails WHERE tenant_id = $1")
            .bind(tenant_id.as_str())
            .fetch_optional(&mut *tx)
            .await?;
        tx.commit().await?;
        row.map(|r| {
            let s: String = r.try_get("policy_json")?;
            serde_json::from_str(&s).map_err(StateError::Serialization)
        })
        .transpose()
    }

    pub(super) async fn get_tenant_profile_impl(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Option<orbit_core::TenantProfile>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let row = sqlx::query("SELECT profile_json FROM tenant_profiles WHERE tenant_id = $1")
            .bind(tenant_id.as_str())
            .fetch_optional(&mut *tx)
            .await?;
        tx.commit().await?;
        row.map(|r| {
            let s: String = r.try_get("profile_json")?;
            serde_json::from_str(&s).map_err(StateError::Serialization)
        })
        .transpose()
    }

    pub(super) async fn upsert_tenant_profile_impl(
        &self,
        profile: &orbit_core::TenantProfile,
    ) -> Result<orbit_core::TenantProfile, StateError> {
        profile.validate().map_err(StateError::Core)?;
        let json_str = serde_json::to_string(profile)?;
        let now_str = format_ts(profile.updated_at)?;
        let mut tx = self.begin_tenant_tx(profile.tenant_id.as_str()).await?;
        sqlx::query(
            "INSERT INTO tenant_profiles (
                 tenant_id, account_type, workspace_name, organization_name,
                 onboarding_completed, profile_json, updated_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT(tenant_id) DO UPDATE SET
                 account_type = EXCLUDED.account_type,
                 workspace_name = EXCLUDED.workspace_name,
                 organization_name = EXCLUDED.organization_name,
                 onboarding_completed = EXCLUDED.onboarding_completed,
                 profile_json = EXCLUDED.profile_json,
                 updated_at = EXCLUDED.updated_at",
        )
        .bind(profile.tenant_id.as_str())
        .bind(profile.account_type.as_str())
        .bind(profile.workspace_name.trim())
        .bind(profile.organization_name.as_deref().map(str::trim))
        .bind(profile.onboarding_completed)
        .bind(&json_str)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(profile.clone())
    }

    pub(super) async fn delete_all_tenant_provider_keys_impl(
        &self,
        tenant_id: &TenantId,
    ) -> Result<u64, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let res = sqlx::query("DELETE FROM tenant_provider_keys WHERE tenant_id = $1")
            .bind(tenant_id.as_str())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(res.rows_affected())
    }

    pub(super) async fn revoke_all_api_keys_for_tenant_impl(
        &self,
        tenant_id: &TenantId,
        now: OffsetDateTime,
    ) -> Result<u64, StateError> {
        let now_str = format_ts(now)?;
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let res = sqlx::query(
            "UPDATE api_keys SET revoked_at = $1 WHERE tenant_id = $2 AND revoked_at IS NULL",
        )
        .bind(&now_str)
        .bind(tenant_id.as_str())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(res.rows_affected())
    }

    pub(super) async fn reset_tenant_alert_watermarks_on_credit_impl(
        &self,
        tenant_id: &TenantId,
        new_balance_nano_usd: i64,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let now_str = format_ts(now)?;
        let reset_zero = new_balance_nano_usd > 0;
        let reset_low = new_balance_nano_usd > LOW_BALANCE_WARNING_THRESHOLD_NANO_USD;
        if !reset_zero {
            return Ok(());
        }
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        sqlx::query(
            "UPDATE tenant_alert_watermarks
             SET warned_zero_balance = FALSE,
                 warned_low_balance = CASE WHEN $1 THEN FALSE ELSE warned_low_balance END,
                 updated_at = $2
             WHERE tenant_id = $3",
        )
        .bind(reset_low)
        .bind(&now_str)
        .bind(tenant_id.as_str())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn claim_due_low_balance_alerts_impl(
        &self,
        threshold_nano_usd: i64,
        limit: u32,
        now: OffsetDateTime,
    ) -> Result<Vec<LowBalanceAlertCandidate>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let now_str = format_ts(now)?;
        let cap = i64::from(limit.clamp(1, 200));

        let rows = sqlx::query(
            "SELECT
                c.tenant_id,
                c.balance_nano_usd,
                c.enforced,
                COALESCE(w.warned_low_balance, FALSE) AS warned_low,
                COALESCE(w.warned_zero_balance, FALSE) AS warned_zero,
                tp.workspace_name,
                tp.profile_json
             FROM tenant_credit_accounts c
             JOIN tenants t ON t.tenant_id = c.tenant_id
             LEFT JOIN tenant_alert_watermarks w ON w.tenant_id = c.tenant_id
             LEFT JOIN tenant_profiles tp ON tp.tenant_id = c.tenant_id
             WHERE t.status = 'active'
               AND c.enforced = TRUE
               AND c.balance_nano_usd <= $1
             ORDER BY c.balance_nano_usd ASC
             LIMIT $2
             FOR UPDATE OF c SKIP LOCKED",
        )
        .bind(threshold_nano_usd)
        .bind(cap)
        .fetch_all(&mut *tx)
        .await?;

        let mut claimed = Vec::new();
        for row in rows {
            let tid_raw: String = row.try_get("tenant_id")?;
            let balance: i64 = row.try_get("balance_nano_usd")?;
            let enforced: bool = row.try_get("enforced")?;
            let warned_low: bool = row.try_get("warned_low")?;
            let warned_zero: bool = row.try_get("warned_zero")?;

            let Some(kind) = decide_low_balance_alert(
                balance,
                enforced,
                warned_low,
                warned_zero,
                threshold_nano_usd,
            ) else {
                continue;
            };

            let next_low = warned_low
                || matches!(
                    kind,
                    LowBalanceAlertKind::LowBalanceWarning | LowBalanceAlertKind::BalanceExhausted
                );
            let next_zero = warned_zero || matches!(kind, LowBalanceAlertKind::BalanceExhausted);

            sqlx::query(
                "INSERT INTO tenant_alert_watermarks (
                    tenant_id, warned_low_balance, warned_zero_balance, last_alert_kind, last_alerted_at, updated_at
                 ) VALUES ($1, $2, $3, $4, $5, $5)
                 ON CONFLICT(tenant_id) DO UPDATE SET
                    warned_low_balance = EXCLUDED.warned_low_balance,
                    warned_zero_balance = EXCLUDED.warned_zero_balance,
                    last_alert_kind = EXCLUDED.last_alert_kind,
                    last_alerted_at = EXCLUDED.last_alerted_at,
                    updated_at = EXCLUDED.updated_at",
            )
            .bind(&tid_raw)
            .bind(next_low)
            .bind(next_zero)
            .bind(kind.as_str())
            .bind(&now_str)
            .execute(&mut *tx)
            .await?;

            let workspace_name: Option<String> = row.try_get("workspace_name")?;
            let profile_json: Option<String> = row.try_get("profile_json")?;
            let parsed_prof = profile_json
                .as_deref()
                .and_then(|s| serde_json::from_str::<orbit_core::TenantProfile>(s).ok());
            let recipient_email = parsed_prof.as_ref().and_then(|p| {
                p.billing
                    .billing_email
                    .clone()
                    .or_else(|| p.consent.as_ref().and_then(|c| c.actor_email.clone()))
            });

            claimed.push(LowBalanceAlertCandidate {
                tenant_id: TenantId::new(tid_raw)?,
                alert_kind: kind,
                balance_nano_usd: balance,
                threshold_nano_usd,
                workspace_name,
                recipient_email,
            });
        }

        tx.commit().await?;
        Ok(claimed)
    }

    pub(super) async fn upsert_tenant_member_impl(
        &self,
        member: &TenantMemberRecord,
    ) -> Result<TenantMemberRecord, StateError> {
        let mut tx = self.begin_tenant_tx(member.tenant_id.as_str()).await?;
        let email = member.email.trim().to_ascii_lowercase();
        let role_str = format!("{:?}", member.role).to_ascii_lowercase();
        let joined = format_ts(member.joined_at)?;
        sqlx::query(
            "INSERT INTO tenant_members (
                member_id, tenant_id, email, role, status, invited_by_email, joined_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT(tenant_id, email) DO UPDATE SET
                role = EXCLUDED.role,
                status = EXCLUDED.status,
                invited_by_email = COALESCE(EXCLUDED.invited_by_email, tenant_members.invited_by_email)",
        )
        .bind(&member.member_id)
        .bind(member.tenant_id.as_str())
        .bind(&email)
        .bind(&role_str)
        .bind(&member.status)
        .bind(&member.invited_by_email)
        .bind(&joined)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(member.clone())
    }

    pub(super) async fn list_tenant_members_impl(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Vec<TenantMemberRecord>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let rows = sqlx::query(
            "SELECT member_id, tenant_id, email, role, status, invited_by_email, joined_at
             FROM tenant_members
             WHERE tenant_id = $1 AND status = 'active'
             ORDER BY joined_at ASC",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(TenantMemberRecord {
                member_id: row.try_get("member_id")?,
                tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
                email: row.try_get("email")?,
                role: parse_pg_role_str(&row.try_get::<String, _>("role")?)?,
                status: row.try_get("status")?,
                invited_by_email: row.try_get("invited_by_email")?,
                joined_at: parse_ts(&row.try_get::<String, _>("joined_at")?)?,
            });
        }
        Ok(out)
    }

    pub(super) async fn remove_tenant_member_impl(
        &self,
        tenant_id: &TenantId,
        member_id: &str,
    ) -> Result<bool, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let target = sqlx::query(
            "SELECT role, status FROM tenant_members WHERE tenant_id = $1 AND member_id = $2",
        )
        .bind(tenant_id.as_str())
        .bind(member_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = target else {
            return Ok(false);
        };
        let role_str: String = row.try_get("role")?;
        let status_str: String = row.try_get("status")?;
        if role_str == "admin" && status_str == "active" {
            let cnt: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM tenant_members
                 WHERE tenant_id = $1 AND role = 'admin' AND status = 'active'",
            )
            .bind(tenant_id.as_str())
            .fetch_one(&mut *tx)
            .await?;
            if cnt <= 1 {
                return Err(StateError::Core(CoreError::InvalidInput {
                    reason: "LAST_ADMIN_PROTECTED".to_string(),
                }));
            }
        }
        let res = sqlx::query(
            "UPDATE tenant_members SET status = 'removed' WHERE tenant_id = $1 AND member_id = $2",
        )
        .bind(tenant_id.as_str())
        .bind(member_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(res.rows_affected() > 0)
    }

    pub(super) async fn list_memberships_for_email_impl(
        &self,
        email: &str,
    ) -> Result<Vec<TenantMemberRecord>, StateError> {
        let norm = email.trim().to_ascii_lowercase();
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query(
            "SELECT member_id, tenant_id, email, role, status, invited_by_email, joined_at
             FROM tenant_members
             WHERE LOWER(email) = $1 AND status = 'active'
             ORDER BY joined_at ASC",
        )
        .bind(&norm)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(TenantMemberRecord {
                member_id: row.try_get("member_id")?,
                tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
                email: row.try_get("email")?,
                role: parse_pg_role_str(&row.try_get::<String, _>("role")?)?,
                status: row.try_get("status")?,
                invited_by_email: row.try_get("invited_by_email")?,
                joined_at: parse_ts(&row.try_get::<String, _>("joined_at")?)?,
            });
        }
        Ok(out)
    }

    pub(super) async fn create_tenant_invite_impl(
        &self,
        invite: &TenantInviteRecord,
    ) -> Result<TenantInviteRecord, StateError> {
        let mut tx = self.begin_tenant_tx(invite.tenant_id.as_str()).await?;
        let role_str = format!("{:?}", invite.role).to_ascii_lowercase();
        let expires_at = format_ts(invite.expires_at)?;
        let accepted_at = invite.accepted_at.map(format_ts).transpose()?;
        let created_at = format_ts(invite.created_at)?;
        sqlx::query(
            "INSERT INTO tenant_invites (
                invite_id, tenant_id, email, role, token_sha256, status,
                invited_by_email, expires_at, accepted_at, created_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(&invite.invite_id)
        .bind(invite.tenant_id.as_str())
        .bind(invite.email.trim().to_ascii_lowercase())
        .bind(&role_str)
        .bind(&invite.token_sha256)
        .bind(invite.status.as_str())
        .bind(&invite.invited_by_email)
        .bind(&expires_at)
        .bind(accepted_at.as_deref())
        .bind(&created_at)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(invite.clone())
    }

    pub(super) async fn list_tenant_invites_impl(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Vec<TenantInviteRecord>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let rows = sqlx::query(
            "SELECT invite_id, tenant_id, email, role, token_sha256, status,
                    invited_by_email, expires_at, accepted_at, created_at
             FROM tenant_invites
             WHERE tenant_id = $1
             ORDER BY created_at DESC",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let acc_raw: Option<String> = row.try_get("accepted_at")?;
            out.push(TenantInviteRecord {
                invite_id: row.try_get("invite_id")?,
                tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
                email: row.try_get("email")?,
                role: parse_pg_role_str(&row.try_get::<String, _>("role")?)?,
                token_sha256: row.try_get("token_sha256")?,
                status: TenantInviteStatus::parse(&row.try_get::<String, _>("status")?)?,
                invited_by_email: row.try_get("invited_by_email")?,
                expires_at: parse_ts(&row.try_get::<String, _>("expires_at")?)?,
                accepted_at: acc_raw.as_deref().map(parse_ts).transpose()?,
                created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
            });
        }
        Ok(out)
    }

    pub(super) async fn revoke_tenant_invite_impl(
        &self,
        tenant_id: &TenantId,
        invite_id: &str,
    ) -> Result<bool, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let res = sqlx::query(
            "UPDATE tenant_invites SET status = 'revoked'
             WHERE tenant_id = $1 AND invite_id = $2 AND status = 'pending'",
        )
        .bind(tenant_id.as_str())
        .bind(invite_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(res.rows_affected() > 0)
    }

    pub(super) async fn accept_tenant_invite_by_token_hash_impl(
        &self,
        token_sha256: &str,
        accepting_email: &str,
        now: OffsetDateTime,
    ) -> Result<TenantMemberRecord, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query(
            "SELECT invite_id, tenant_id, email, role, token_sha256, status,
                    invited_by_email, expires_at, accepted_at, created_at
             FROM tenant_invites
             WHERE token_sha256 = $1
             FOR UPDATE",
        )
        .bind(token_sha256)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound("invite token not found".to_string()))?;

        let acc_raw: Option<String> = row.try_get("accepted_at")?;
        let invite = TenantInviteRecord {
            invite_id: row.try_get("invite_id")?,
            tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
            email: row.try_get("email")?,
            role: parse_pg_role_str(&row.try_get::<String, _>("role")?)?,
            token_sha256: row.try_get("token_sha256")?,
            status: TenantInviteStatus::parse(&row.try_get::<String, _>("status")?)?,
            invited_by_email: row.try_get("invited_by_email")?,
            expires_at: parse_ts(&row.try_get::<String, _>("expires_at")?)?,
            accepted_at: acc_raw.as_deref().map(parse_ts).transpose()?,
            created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
        };
        evaluate_invite_acceptance(&invite, accepting_email, now).map_err(StateError::Core)?;

        let now_str = format_ts(now)?;
        sqlx::query(
            "UPDATE tenant_invites SET status = 'accepted', accepted_at = $1 WHERE invite_id = $2",
        )
        .bind(&now_str)
        .bind(&invite.invite_id)
        .execute(&mut *tx)
        .await?;

        let member = TenantMemberRecord {
            member_id: Uuid::now_v7().to_string(),
            tenant_id: invite.tenant_id.clone(),
            email: accepting_email.trim().to_ascii_lowercase(),
            role: invite.role,
            status: "active".to_string(),
            invited_by_email: Some(invite.invited_by_email.clone()),
            joined_at: now,
        };
        let role_str = format!("{:?}", member.role).to_ascii_lowercase();
        sqlx::query(
            "INSERT INTO tenant_members (
                member_id, tenant_id, email, role, status, invited_by_email, joined_at
             ) VALUES ($1, $2, $3, $4, 'active', $5, $6)
             ON CONFLICT(tenant_id, email) DO UPDATE SET
                role = EXCLUDED.role,
                status = 'active'",
        )
        .bind(&member.member_id)
        .bind(member.tenant_id.as_str())
        .bind(&member.email)
        .bind(&role_str)
        .bind(&member.invited_by_email)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(member)
    }

    pub(super) async fn get_tenant_activation_status_impl(
        &self,
        tenant_id: &TenantId,
    ) -> Result<TenantActivationStatus, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let tid = tenant_id.as_str();
        let onboarding_completed: bool = sqlx::query_scalar(
            "SELECT COALESCE(BOOL_OR(onboarding_completed), FALSE) FROM tenant_profiles WHERE tenant_id = $1",
        )
        .bind(tid)
        .fetch_one(&mut *tx)
        .await?;

        let byok_configured: bool = sqlx::query_scalar(
            "SELECT COUNT(*) > 0 FROM tenant_provider_keys WHERE tenant_id = $1",
        )
        .bind(tid)
        .fetch_one(&mut *tx)
        .await?;

        let guardrails_configured: bool =
            sqlx::query_scalar("SELECT COUNT(*) > 0 FROM tenant_guardrails WHERE tenant_id = $1")
                .bind(tid)
                .fetch_one(&mut *tx)
                .await?;

        let api_key_minted: bool = sqlx::query_scalar(
            "SELECT COUNT(*) > 0 FROM api_keys WHERE tenant_id = $1 AND revoked_at IS NULL",
        )
        .bind(tid)
        .fetch_one(&mut *tx)
        .await?;

        let first_task_at: Option<String> =
            sqlx::query_scalar("SELECT MIN(created_at) FROM tasks WHERE tenant_id = $1")
                .bind(tid)
                .fetch_one(&mut *tx)
                .await?;
        let first_debit_at: Option<String> = sqlx::query_scalar(
            "SELECT MIN(created_at) FROM tenant_credit_ledger WHERE tenant_id = $1 AND amount_nano_usd < 0",
        )
        .bind(tid)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;

        let first_req_str = match (first_task_at, first_debit_at) {
            (Some(a), Some(b)) => Some(if a <= b { a } else { b }),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let first_request_at = first_req_str.as_deref().map(parse_ts).transpose()?;

        Ok(TenantActivationStatus::from_flags(
            onboarding_completed,
            byok_configured,
            guardrails_configured,
            api_key_minted,
            first_request_at,
        ))
    }

    pub(super) async fn create_tenant_provider_key_impl(
        &self,
        params: CreateNamedProviderKeyParams,
    ) -> Result<StoredProviderKeyMeta, StateError> {
        let now_str = format_ts(params.now)?;
        let role_tags_json = serde_json::to_string(&params.role_tags)?;
        let mut tx = self.begin_tenant_tx(params.tenant_id.as_str()).await?;
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM tenant_provider_keys WHERE tenant_id = $1")
                .bind(params.tenant_id.as_str())
                .fetch_one(&mut *tx)
                .await?;
        if count as usize >= MAX_PROVIDER_KEYS_PER_TENANT {
            return Err(StateError::Core(CoreError::ProviderKeyLimitReached {
                max_keys: MAX_PROVIDER_KEYS_PER_TENANT,
            }));
        }
        let dup: Option<String> = sqlx::query_scalar(
            "SELECT key_id FROM tenant_provider_keys WHERE tenant_id = $1 AND lower(name) = lower($2) LIMIT 1",
        )
        .bind(params.tenant_id.as_str())
        .bind(&params.name)
        .fetch_optional(&mut *tx)
        .await?;
        if dup.is_some() {
            return Err(StateError::Core(CoreError::ProviderKeyNameConflict {
                name: params.name,
            }));
        }
        let next_rank: i32 = sqlx::query_scalar::<_, Option<i32>>(
            "SELECT MAX(priority_rank) FROM tenant_provider_keys WHERE tenant_id = $1",
        )
        .bind(params.tenant_id.as_str())
        .fetch_one(&mut *tx)
        .await?
        .map(|m| m + 1)
        .unwrap_or(0);

        sqlx::query(
            "INSERT INTO tenant_provider_keys (
                key_id, tenant_id, name, provider, key_hint, nonce_b64, ciphertext_b64,
                key_version, priority_rank, enabled, role_tags_json, starting_balance_nano_usd,
                created_at, updated_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $13)",
        )
        .bind(&params.key_id)
        .bind(params.tenant_id.as_str())
        .bind(&params.name)
        .bind(&params.provider)
        .bind(&params.key_hint)
        .bind(&params.nonce_b64)
        .bind(&params.ciphertext_b64)
        .bind(params.key_version)
        .bind(next_rank)
        .bind(params.enabled)
        .bind(&role_tags_json)
        .bind(params.starting_balance_nano_usd)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        Ok(StoredProviderKeyMeta {
            key_id: params.key_id,
            tenant_id: params.tenant_id,
            name: params.name,
            provider: params.provider,
            key_hint: params.key_hint,
            key_version: params.key_version,
            priority_rank: next_rank,
            enabled: params.enabled,
            role_tags: params.role_tags,
            starting_balance_nano_usd: params.starting_balance_nano_usd,
            provider_reported_remaining_nano_usd: None,
            last_health_status: None,
            last_health_http_status: None,
            last_health_message: None,
            last_health_checked_at: None,
            created_at: params.now,
            updated_at: params.now,
        })
    }

    pub(super) async fn update_tenant_provider_key_impl(
        &self,
        params: UpdateNamedProviderKeyParams,
    ) -> Result<StoredProviderKeyMeta, StateError> {
        let now_str = format_ts(params.now)?;
        let mut tx = self.begin_tenant_tx(params.tenant_id.as_str()).await?;
        let row = sqlx::query(
            "SELECT key_id, tenant_id, name, provider, key_hint, nonce_b64, ciphertext_b64,
                    key_version, priority_rank, enabled, role_tags_json,
                    starting_balance_nano_usd, provider_reported_remaining_nano_usd,
                    last_health_status, last_health_checked_at, created_at, updated_at
             FROM tenant_provider_keys WHERE key_id = $1 AND tenant_id = $2",
        )
        .bind(&params.key_id)
        .bind(params.tenant_id.as_str())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            StateError::Core(CoreError::ProviderKeyNotFound {
                key_id: params.key_id.clone(),
            })
        })?;
        let cur = row_to_pg_provider_key_encrypted(&row)?;

        let new_name = params.name.unwrap_or(cur.name);
        let dup: Option<String> = sqlx::query_scalar(
            "SELECT key_id FROM tenant_provider_keys
             WHERE tenant_id = $1 AND lower(name) = lower($2) AND key_id != $3 LIMIT 1",
        )
        .bind(params.tenant_id.as_str())
        .bind(&new_name)
        .bind(&params.key_id)
        .fetch_optional(&mut *tx)
        .await?;
        if dup.is_some() {
            return Err(StateError::Core(CoreError::ProviderKeyNameConflict {
                name: new_name,
            }));
        }

        let (new_hint, new_nonce, new_ct, new_ver) = match params.rotated_secret {
            Some((h, n, c, v)) => (h, n, c, v),
            None => (
                cur.key_hint,
                cur.nonce_b64,
                cur.ciphertext_b64,
                cur.key_version,
            ),
        };
        let new_enabled = params.enabled.unwrap_or(cur.enabled);
        let new_tags = params.role_tags.unwrap_or(cur.role_tags);
        let new_tags_json = serde_json::to_string(&new_tags)?;
        let new_rank = params.priority_rank.unwrap_or(cur.priority_rank);
        let cur_start: Option<i64> = row.try_get("starting_balance_nano_usd").ok().flatten();
        let cur_rep: Option<i64> = row
            .try_get("provider_reported_remaining_nano_usd")
            .ok()
            .flatten();
        let new_start = params.starting_balance_nano_usd.unwrap_or(cur_start);
        let new_rep = params
            .provider_reported_remaining_nano_usd
            .unwrap_or(cur_rep);
        let new_health = params.last_health_status.or(cur.last_health_status);
        let new_health_http_status = params
            .last_health_http_status
            .unwrap_or(cur.last_health_http_status);
        let new_health_http_status_i32 = new_health_http_status.map(i32::from);
        let new_health_message = params
            .last_health_message
            .unwrap_or(cur.last_health_message);
        let new_health_at = params.last_health_checked_at.or(cur.last_health_checked_at);
        let new_health_at_str = new_health_at.map(format_ts).transpose()?;

        sqlx::query(
            "UPDATE tenant_provider_keys
             SET name = $1, key_hint = $2, nonce_b64 = $3, ciphertext_b64 = $4,
                 key_version = $5, enabled = $6, role_tags_json = $7, priority_rank = $8,
                 starting_balance_nano_usd = $9, provider_reported_remaining_nano_usd = $10,
                 last_health_status = $11, last_health_http_status = $12,
                 last_health_message = $13, last_health_checked_at = $14, updated_at = $15
             WHERE key_id = $16 AND tenant_id = $17",
        )
        .bind(&new_name)
        .bind(&new_hint)
        .bind(&new_nonce)
        .bind(&new_ct)
        .bind(new_ver)
        .bind(new_enabled)
        .bind(&new_tags_json)
        .bind(new_rank)
        .bind(new_start)
        .bind(new_rep)
        .bind(&new_health)
        .bind(new_health_http_status_i32)
        .bind(&new_health_message)
        .bind(&new_health_at_str)
        .bind(&now_str)
        .bind(&params.key_id)
        .bind(params.tenant_id.as_str())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        Ok(StoredProviderKeyMeta {
            key_id: params.key_id,
            tenant_id: params.tenant_id,
            name: new_name,
            provider: cur.provider,
            key_hint: new_hint,
            key_version: new_ver,
            priority_rank: new_rank,
            enabled: new_enabled,
            role_tags: new_tags,
            starting_balance_nano_usd: new_start,
            provider_reported_remaining_nano_usd: new_rep,
            last_health_status: new_health,
            last_health_http_status: new_health_http_status,
            last_health_message: new_health_message,
            last_health_checked_at: new_health_at,
            created_at: cur.created_at,
            updated_at: params.now,
        })
    }

    pub(super) async fn delete_tenant_provider_key_by_id_impl(
        &self,
        tenant_id: &TenantId,
        key_id: &str,
    ) -> Result<bool, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let res =
            sqlx::query("DELETE FROM tenant_provider_keys WHERE key_id = $1 AND tenant_id = $2")
                .bind(key_id)
                .bind(tenant_id.as_str())
                .execute(&mut *tx)
                .await?;
        tx.commit().await?;
        Ok(res.rows_affected() > 0)
    }

    pub(super) async fn reorder_tenant_provider_keys_impl(
        &self,
        tenant_id: &TenantId,
        ordered_key_ids: &[String],
        now: OffsetDateTime,
    ) -> Result<Vec<StoredProviderKeyMeta>, StateError> {
        let now_str = format_ts(now)?;
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        for (idx, kid) in ordered_key_ids.iter().enumerate() {
            let res = sqlx::query(
                "UPDATE tenant_provider_keys SET priority_rank = $1, updated_at = $2
                 WHERE key_id = $3 AND tenant_id = $4",
            )
            .bind(idx as i32)
            .bind(&now_str)
            .bind(kid)
            .bind(tenant_id.as_str())
            .execute(&mut *tx)
            .await?;
            if res.rows_affected() == 0 {
                return Err(StateError::Core(CoreError::ProviderKeyNotFound {
                    key_id: kid.clone(),
                }));
            }
        }
        tx.commit().await?;
        self.list_tenant_provider_keys_impl(tenant_id).await
    }

    pub(super) async fn get_tenant_provider_key_encrypted_by_id_impl(
        &self,
        tenant_id: &TenantId,
        key_id: &str,
    ) -> Result<Option<StoredProviderKeyEncrypted>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let row = sqlx::query(
            "SELECT key_id, tenant_id, name, provider, key_hint, nonce_b64, ciphertext_b64,
                    key_version, priority_rank, enabled, role_tags_json,
                    starting_balance_nano_usd, provider_reported_remaining_nano_usd,
                    last_health_status, last_health_checked_at, created_at, updated_at
             FROM tenant_provider_keys
             WHERE tenant_id = $1 AND key_id = $2",
        )
        .bind(tenant_id.as_str())
        .bind(key_id)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        row.as_ref()
            .map(row_to_pg_provider_key_encrypted)
            .transpose()
    }

    pub(super) async fn list_tenant_provider_keys_encrypted_impl(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Vec<StoredProviderKeyEncrypted>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let rows = sqlx::query(
            "SELECT key_id, tenant_id, name, provider, key_hint, nonce_b64, ciphertext_b64,
                    key_version, priority_rank, enabled, role_tags_json,
                    starting_balance_nano_usd, provider_reported_remaining_nano_usd,
                    last_health_status, last_health_checked_at, created_at, updated_at
             FROM tenant_provider_keys
             WHERE tenant_id = $1
             ORDER BY priority_rank ASC, created_at ASC",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        rows.iter().map(row_to_pg_provider_key_encrypted).collect()
    }

    pub(super) async fn create_tenant_project_impl(
        &self,
        params: CreateProjectParams,
    ) -> Result<ProjectRecord, StateError> {
        let now_str = format_ts(params.now)?;
        let today = utc_day_string(params.now);
        let pinned_json = params
            .pinned_provider_key_ids
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let mut tx = self.begin_tenant_tx(params.tenant_id.as_str()).await?;
        let dup: Option<String> = sqlx::query_scalar(
            "SELECT project_id FROM tenant_projects WHERE tenant_id = $1 AND slug = $2 LIMIT 1",
        )
        .bind(params.tenant_id.as_str())
        .bind(&params.slug)
        .fetch_optional(&mut *tx)
        .await?;
        if dup.is_some() {
            return Err(StateError::Core(CoreError::ProjectSlugConflict {
                slug: params.slug,
            }));
        }
        sqlx::query(
            "INSERT INTO tenant_projects (
                project_id, tenant_id, slug, name, description, daily_budget_nano_usd,
                daily_spent_nano_usd, budget_day_utc, protection_enabled, pii_preset_override,
                routing_mode, pinned_provider_key_ids_json, default_model, routing_config_json, status,
                created_at, updated_at
             ) VALUES ($1, $2, $3, $4, $5, $6, 0, $7, $8, $9, $10, $11, $12, $13, 'active', $14, $14)",
        )
        .bind(&params.project_id)
        .bind(params.tenant_id.as_str())
        .bind(&params.slug)
        .bind(&params.name)
        .bind(&params.description)
        .bind(params.daily_budget_nano_usd)
        .bind(&today)
        .bind(params.protection_enabled)
        .bind(&params.pii_preset_override)
        .bind(params.routing_mode.as_str())
        .bind(&pinned_json)
        .bind(&params.default_model)
        .bind(&params.routing_config_json)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        Ok(ProjectRecord {
            project_id: params.project_id,
            tenant_id: params.tenant_id,
            slug: params.slug,
            name: params.name,
            description: params.description,
            daily_budget_nano_usd: params.daily_budget_nano_usd,
            daily_spent_nano_usd: 0,
            budget_day_utc: today,
            protection_enabled: params.protection_enabled,
            pii_preset_override: params.pii_preset_override,
            routing_mode: params.routing_mode,
            pinned_provider_key_ids: params.pinned_provider_key_ids,
            default_model: params.default_model,
            routing_config_json: params.routing_config_json,
            status: ProjectStatus::Active,
            created_at: params.now,
            updated_at: params.now,
        })
    }

    pub(super) async fn list_tenant_projects_impl(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Vec<ProjectRecord>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let rows = sqlx::query(
            "SELECT project_id, tenant_id, slug, name, description, daily_budget_nano_usd,
                    daily_spent_nano_usd, budget_day_utc, protection_enabled, pii_preset_override,
                    routing_mode, pinned_provider_key_ids_json, default_model, routing_config_json, status,
                    created_at, updated_at
             FROM tenant_projects
             WHERE tenant_id = $1
             ORDER BY created_at ASC",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        rows.iter().map(row_to_pg_project_record).collect()
    }

    pub(super) async fn get_tenant_project_impl(
        &self,
        tenant_id: &TenantId,
        project_ref: &str,
    ) -> Result<Option<ProjectRecord>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let row = sqlx::query(
            "SELECT project_id, tenant_id, slug, name, description, daily_budget_nano_usd,
                    daily_spent_nano_usd, budget_day_utc, protection_enabled, pii_preset_override,
                    routing_mode, pinned_provider_key_ids_json, default_model, routing_config_json, status,
                    created_at, updated_at
             FROM tenant_projects
             WHERE tenant_id = $1 AND (project_id = $2 OR slug = $2)
             LIMIT 1",
        )
        .bind(tenant_id.as_str())
        .bind(project_ref.trim())
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        row.as_ref().map(row_to_pg_project_record).transpose()
    }

    pub(super) async fn update_tenant_project_impl(
        &self,
        params: UpdateProjectParams,
    ) -> Result<ProjectRecord, StateError> {
        let now_str = format_ts(params.now)?;
        let mut tx = self.begin_tenant_tx(params.tenant_id.as_str()).await?;
        let row = sqlx::query(
            "SELECT project_id, tenant_id, slug, name, description, daily_budget_nano_usd,
                    daily_spent_nano_usd, budget_day_utc, protection_enabled, pii_preset_override,
                    routing_mode, pinned_provider_key_ids_json, default_model, routing_config_json, status,
                    created_at, updated_at
             FROM tenant_projects
             WHERE tenant_id = $1 AND (project_id = $2 OR slug = $2)
             LIMIT 1 FOR UPDATE",
        )
        .bind(params.tenant_id.as_str())
        .bind(&params.project_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            StateError::Core(CoreError::ProjectNotFound {
                project_ref: params.project_id.clone(),
            })
        })?;
        let cur = row_to_pg_project_record(&row)?;

        let new_name = params.name.unwrap_or(cur.name);
        let new_desc = params.description.unwrap_or(cur.description);
        let new_budget = params
            .daily_budget_nano_usd
            .unwrap_or(cur.daily_budget_nano_usd);
        let new_prot = params.protection_enabled.unwrap_or(cur.protection_enabled);
        let new_pii = params
            .pii_preset_override
            .unwrap_or(cur.pii_preset_override);
        let new_mode = params.routing_mode.unwrap_or(cur.routing_mode);
        let new_pinned = params
            .pinned_provider_key_ids
            .unwrap_or(cur.pinned_provider_key_ids);
        let new_pinned_json = new_pinned.as_ref().map(serde_json::to_string).transpose()?;
        let new_default_model = params.default_model.unwrap_or(cur.default_model);
        let new_rcfg = params
            .routing_config_json
            .unwrap_or(cur.routing_config_json);
        let new_status = params.status.unwrap_or(cur.status);

        sqlx::query(
            "UPDATE tenant_projects
             SET name = $1, description = $2, daily_budget_nano_usd = $3,
                 protection_enabled = $4, pii_preset_override = $5, routing_mode = $6,
                 pinned_provider_key_ids_json = $7, default_model = $8, routing_config_json = $9,
                 status = $10, updated_at = $11
             WHERE project_id = $12 AND tenant_id = $13",
        )
        .bind(&new_name)
        .bind(&new_desc)
        .bind(new_budget)
        .bind(new_prot)
        .bind(&new_pii)
        .bind(new_mode.as_str())
        .bind(&new_pinned_json)
        .bind(&new_default_model)
        .bind(&new_rcfg)
        .bind(new_status.as_str())
        .bind(&now_str)
        .bind(&cur.project_id)
        .bind(params.tenant_id.as_str())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        Ok(ProjectRecord {
            project_id: cur.project_id,
            tenant_id: cur.tenant_id,
            slug: cur.slug,
            name: new_name,
            description: new_desc,
            daily_budget_nano_usd: new_budget,
            daily_spent_nano_usd: cur.daily_spent_nano_usd,
            budget_day_utc: cur.budget_day_utc,
            protection_enabled: new_prot,
            pii_preset_override: new_pii,
            routing_mode: new_mode,
            pinned_provider_key_ids: new_pinned,
            default_model: new_default_model,
            routing_config_json: new_rcfg,
            status: new_status,
            created_at: cur.created_at,
            updated_at: params.now,
        })
    }

    pub(super) async fn delete_tenant_project_impl(
        &self,
        tenant_id: &TenantId,
        project_id: &str,
        force: bool,
    ) -> Result<bool, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let existing_id: Option<String> = sqlx::query_scalar(
            "SELECT project_id FROM tenant_projects WHERE tenant_id = $1 AND (project_id = $2 OR slug = $2) LIMIT 1",
        )
        .bind(tenant_id.as_str())
        .bind(project_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(pid) = existing_id else {
            return Ok(false);
        };
        if !force {
            let active_tasks: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM tasks
                 WHERE tenant_id = $1 AND project_id = $2
                   AND status IN ('created', 'queued', 'running', 'paused')",
            )
            .bind(tenant_id.as_str())
            .bind(&pid)
            .fetch_one(&mut *tx)
            .await?;
            if active_tasks > 0 {
                return Err(StateError::Core(CoreError::ProjectHasActiveTasks {
                    project_id: pid,
                    active_tasks: active_tasks as u64,
                }));
            }
        }
        sqlx::query("DELETE FROM tenant_projects WHERE project_id = $1 AND tenant_id = $2")
            .bind(&pid)
            .bind(tenant_id.as_str())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(true)
    }

    pub(super) async fn reserve_project_daily_budget_impl(
        &self,
        tenant_id: &TenantId,
        project_id: &str,
        required_nano_usd: i64,
        now: OffsetDateTime,
    ) -> Result<i64, StateError> {
        let today = utc_day_string(now);
        let now_str = format_ts(now)?;
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let row = sqlx::query(
            "SELECT project_id, tenant_id, slug, name, description, daily_budget_nano_usd,
                    daily_spent_nano_usd, budget_day_utc, protection_enabled, pii_preset_override,
                    routing_mode, pinned_provider_key_ids_json, default_model, routing_config_json, status,
                    created_at, updated_at
             FROM tenant_projects
             WHERE tenant_id = $1 AND (project_id = $2 OR slug = $2)
             LIMIT 1 FOR UPDATE",
        )
        .bind(tenant_id.as_str())
        .bind(project_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            StateError::Core(CoreError::ProjectNotFound {
                project_ref: project_id.to_string(),
            })
        })?;
        let proj = row_to_pg_project_record(&row)?;
        let remaining = evaluate_project_daily_budget(&proj, required_nano_usd, &today)?;
        let new_spent = if proj.budget_day_utc == today {
            proj.daily_spent_nano_usd
                .max(0)
                .saturating_add(required_nano_usd)
        } else {
            required_nano_usd
        };
        sqlx::query(
            "UPDATE tenant_projects
             SET daily_spent_nano_usd = $1, budget_day_utc = $2, updated_at = $3
             WHERE project_id = $4 AND tenant_id = $5",
        )
        .bind(new_spent)
        .bind(&today)
        .bind(&now_str)
        .bind(&proj.project_id)
        .bind(tenant_id.as_str())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(remaining)
    }

    pub(super) async fn settle_project_daily_budget_impl(
        &self,
        tenant_id: &TenantId,
        project_id: &str,
        reserved_nano_usd: i64,
        actual_nano_usd: i64,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let today = utc_day_string(now);
        let now_str = format_ts(now)?;
        let delta = actual_nano_usd.saturating_sub(reserved_nano_usd);
        if delta == 0 {
            return Ok(());
        }
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        sqlx::query(
            "UPDATE tenant_projects
             SET daily_spent_nano_usd = GREATEST(0, daily_spent_nano_usd + $1),
                 updated_at = $2
             WHERE tenant_id = $3 AND (project_id = $4 OR slug = $4) AND budget_day_utc = $5",
        )
        .bind(delta)
        .bind(&now_str)
        .bind(tenant_id.as_str())
        .bind(project_id)
        .bind(&today)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

fn default_pg_provider_key_name(provider: &str) -> String {
    let mut chars = provider.trim().chars();
    match chars.next() {
        Some(first) => format!("{}{} Key", first.to_ascii_uppercase(), chars.as_str()),
        None => "Provider Key".to_string(),
    }
}

fn row_to_pg_provider_key_meta(
    r: &sqlx::postgres::PgRow,
) -> Result<StoredProviderKeyMeta, StateError> {
    let tags_str: String = r.try_get("role_tags_json")?;
    let checked_str: Option<String> = r.try_get("last_health_checked_at")?;
    Ok(StoredProviderKeyMeta {
        key_id: r.try_get("key_id")?,
        tenant_id: TenantId::new(r.try_get::<String, _>("tenant_id")?)?,
        name: r.try_get("name")?,
        provider: r.try_get("provider")?,
        key_hint: r.try_get("key_hint")?,
        key_version: r.try_get("key_version")?,
        priority_rank: r.try_get("priority_rank")?,
        enabled: r.try_get("enabled")?,
        role_tags: serde_json::from_str(&tags_str).unwrap_or_default(),
        starting_balance_nano_usd: r.try_get("starting_balance_nano_usd").ok().flatten(),
        provider_reported_remaining_nano_usd: r
            .try_get("provider_reported_remaining_nano_usd")
            .ok()
            .flatten(),
        last_health_status: r.try_get("last_health_status")?,
        last_health_http_status: r
            .try_get::<Option<i32>, _>("last_health_http_status")
            .ok()
            .flatten()
            .and_then(|v| u16::try_from(v).ok()),
        last_health_message: r.try_get("last_health_message").ok().flatten(),
        last_health_checked_at: checked_str.as_deref().map(parse_ts).transpose()?,
        created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
        updated_at: parse_ts(&r.try_get::<String, _>("updated_at")?)?,
    })
}

fn row_to_pg_provider_key_encrypted(
    r: &sqlx::postgres::PgRow,
) -> Result<StoredProviderKeyEncrypted, StateError> {
    let meta = row_to_pg_provider_key_meta(r)?;
    Ok(StoredProviderKeyEncrypted {
        key_id: meta.key_id,
        tenant_id: meta.tenant_id,
        name: meta.name,
        provider: meta.provider,
        key_hint: meta.key_hint,
        nonce_b64: r.try_get("nonce_b64")?,
        ciphertext_b64: r.try_get("ciphertext_b64")?,
        key_version: meta.key_version,
        priority_rank: meta.priority_rank,
        enabled: meta.enabled,
        role_tags: meta.role_tags,
        last_health_status: meta.last_health_status,
        last_health_http_status: meta.last_health_http_status,
        last_health_message: meta.last_health_message,
        last_health_checked_at: meta.last_health_checked_at,
        created_at: meta.created_at,
        updated_at: meta.updated_at,
    })
}

fn row_to_pg_project_record(r: &sqlx::postgres::PgRow) -> Result<ProjectRecord, StateError> {
    let pinned_json: Option<String> = r.try_get("pinned_provider_key_ids_json")?;
    let pinned = pinned_json
        .as_deref()
        .map(serde_json::from_str::<Vec<String>>)
        .transpose()?;
    Ok(ProjectRecord {
        project_id: r.try_get("project_id")?,
        tenant_id: TenantId::new(r.try_get::<String, _>("tenant_id")?)?,
        slug: r.try_get("slug")?,
        name: r.try_get("name")?,
        description: r.try_get("description")?,
        daily_budget_nano_usd: r.try_get("daily_budget_nano_usd")?,
        daily_spent_nano_usd: r.try_get("daily_spent_nano_usd")?,
        budget_day_utc: r.try_get("budget_day_utc")?,
        protection_enabled: r.try_get("protection_enabled")?,
        pii_preset_override: r.try_get("pii_preset_override")?,
        routing_mode: ProjectRoutingMode::parse(&r.try_get::<String, _>("routing_mode")?)?,
        pinned_provider_key_ids: pinned,
        default_model: r.try_get("default_model").ok().flatten(),
        routing_config_json: r.try_get("routing_config_json")?,
        status: ProjectStatus::parse(&r.try_get::<String, _>("status")?)?,
        created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
        updated_at: parse_ts(&r.try_get::<String, _>("updated_at")?)?,
    })
}

fn parse_pg_role_str(raw: &str) -> Result<Role, StateError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "admin" => Ok(Role::Admin),
        "operator" => Ok(Role::Operator),
        "developer" => Ok(Role::Developer),
        "viewer" => Ok(Role::Viewer),
        "worker" => Ok(Role::Worker),
        other => Err(StateError::Core(CoreError::InvalidInput {
            reason: format!("invalid role '{other}'"),
        })),
    }
}

impl PostgresStore {
    pub(super) async fn record_gateway_usage_event_impl(
        &self,
        params: crate::store::RecordGatewayUsageEventParams,
    ) -> Result<(), StateError> {
        let created_str = format_ts(params.created_at)?;
        let mut tx = self.begin_tenant_tx(params.tenant_id.as_str()).await?;
        sqlx::query(
            "INSERT INTO tenant_gateway_usage_events (
                id, tenant_id, project_id, api_key_id, provider_key_id, provider_key_name,
                provider, model, status_code, outcome, failover_attempts,
                input_tokens, output_tokens, cached_tokens, tokens_exact,
                estimated_provider_cost_nano_usd, orbit_fee_nano_usd, saved_nano_usd,
                latency_ms, task_id, attempt_epoch, error_code, created_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23)",
        )
        .bind(&params.id)
        .bind(params.tenant_id.as_str())
        .bind(&params.project_id)
        .bind(&params.api_key_id)
        .bind(&params.provider_key_id)
        .bind(&params.provider_key_name)
        .bind(&params.provider)
        .bind(&params.model)
        .bind(params.status_code)
        .bind(&params.outcome)
        .bind(params.failover_attempts)
        .bind(params.input_tokens)
        .bind(params.output_tokens)
        .bind(params.cached_tokens)
        .bind(params.tokens_exact)
        .bind(params.estimated_provider_cost_nano_usd)
        .bind(params.orbit_fee_nano_usd)
        .bind(params.saved_nano_usd)
        .bind(params.latency_ms)
        .bind(&params.task_id)
        .bind(params.attempt_epoch)
        .bind(&params.error_code)
        .bind(&created_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn list_gateway_usage_events_impl(
        &self,
        tenant_id: &TenantId,
        from_ts: OffsetDateTime,
        to_ts: OffsetDateTime,
        project_id: Option<&str>,
    ) -> Result<Vec<crate::store::GatewayUsageEventRow>, StateError> {
        let from_str = format_ts(from_ts)?;
        let to_str = format_ts(to_ts)?;
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let rows = if let Some(pid) = project_id {
            sqlx::query(
                "SELECT id, tenant_id, project_id, api_key_id, provider_key_id, provider_key_name,
                        provider, model, status_code, outcome, failover_attempts,
                        input_tokens, output_tokens, cached_tokens, tokens_exact,
                        estimated_provider_cost_nano_usd, orbit_fee_nano_usd, saved_nano_usd,
                        latency_ms, task_id, attempt_epoch, error_code, created_at
                 FROM tenant_gateway_usage_events
                 WHERE tenant_id = $1 AND project_id = $2 AND created_at >= $3 AND created_at <= $4
                 ORDER BY created_at DESC LIMIT 2000",
            )
            .bind(tenant_id.as_str())
            .bind(pid)
            .bind(&from_str)
            .bind(&to_str)
            .fetch_all(&mut *tx)
            .await?
        } else {
            sqlx::query(
                "SELECT id, tenant_id, project_id, api_key_id, provider_key_id, provider_key_name,
                        provider, model, status_code, outcome, failover_attempts,
                        input_tokens, output_tokens, cached_tokens, tokens_exact,
                        estimated_provider_cost_nano_usd, orbit_fee_nano_usd, saved_nano_usd,
                        latency_ms, task_id, attempt_epoch, error_code, created_at
                 FROM tenant_gateway_usage_events
                 WHERE tenant_id = $1 AND created_at >= $2 AND created_at <= $3
                 ORDER BY created_at DESC LIMIT 2000",
            )
            .bind(tenant_id.as_str())
            .bind(&from_str)
            .bind(&to_str)
            .fetch_all(&mut *tx)
            .await?
        };
        tx.commit().await?;
        rows.iter()
            .map(|r| {
                Ok(crate::store::GatewayUsageEventRow {
                    id: r.try_get("id")?,
                    tenant_id: TenantId::new(r.try_get::<String, _>("tenant_id")?)?,
                    project_id: r.try_get("project_id")?,
                    api_key_id: r.try_get("api_key_id")?,
                    provider_key_id: r.try_get("provider_key_id")?,
                    provider_key_name: r.try_get("provider_key_name")?,
                    provider: r.try_get("provider")?,
                    model: r.try_get("model")?,
                    status_code: r.try_get("status_code")?,
                    outcome: r.try_get("outcome")?,
                    failover_attempts: r.try_get("failover_attempts")?,
                    input_tokens: r.try_get("input_tokens")?,
                    output_tokens: r.try_get("output_tokens")?,
                    cached_tokens: r.try_get("cached_tokens")?,
                    tokens_exact: r.try_get("tokens_exact")?,
                    estimated_provider_cost_nano_usd: r
                        .try_get("estimated_provider_cost_nano_usd")?,
                    orbit_fee_nano_usd: r.try_get("orbit_fee_nano_usd")?,
                    saved_nano_usd: r.try_get("saved_nano_usd")?,
                    latency_ms: r.try_get("latency_ms")?,
                    task_id: r.try_get("task_id")?,
                    attempt_epoch: r.try_get("attempt_epoch")?,
                    error_code: r.try_get("error_code")?,
                    created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
                })
            })
            .collect()
    }

    pub(super) async fn save_gateway_run_impl(
        &self,
        record: &orbit_core::GatewayRunHandoffRecord,
    ) -> Result<(), StateError> {
        let parents_json = serde_json::to_string(&record.parent_run_ids)?;
        let taint_json = serde_json::to_string(&record.taint_state)?;
        let created_at = format_ts(record.created_at)?;
        let expires_at = format_ts(record.expires_at)?;
        let mut tx = self.begin_tenant_tx(record.tenant_id.as_str()).await?;
        sqlx::query(
            "INSERT INTO gateway_runs (
                run_id, tenant_id, project_id, role, selected_key_name,
                selected_provider, selected_model, parent_run_ids_json, summary_text,
                artifact_digest, payload_bytes, taint_state_json, created_at, expires_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
             ON CONFLICT (run_id) DO UPDATE SET
                summary_text = EXCLUDED.summary_text,
                artifact_digest = EXCLUDED.artifact_digest,
                payload_bytes = EXCLUDED.payload_bytes,
                taint_state_json = EXCLUDED.taint_state_json,
                expires_at = EXCLUDED.expires_at",
        )
        .bind(&record.run_id)
        .bind(record.tenant_id.as_str())
        .bind(record.project_id.as_deref())
        .bind(record.role.as_deref())
        .bind(record.selected_key_name.as_deref())
        .bind(&record.selected_provider)
        .bind(&record.selected_model)
        .bind(&parents_json)
        .bind(&record.summary_text)
        .bind(record.artifact_digest.as_ref().map(|d| d.as_str()))
        .bind(record.payload_bytes as i64)
        .bind(&taint_json)
        .bind(&created_at)
        .bind(&expires_at)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn get_gateway_run_impl(
        &self,
        tenant_id: &TenantId,
        run_id: &str,
    ) -> Result<Option<orbit_core::GatewayRunHandoffRecord>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let row = sqlx::query(
            "SELECT run_id, tenant_id, project_id, role, selected_key_name,
                    selected_provider, selected_model, parent_run_ids_json, summary_text,
                    artifact_digest, payload_bytes, taint_state_json, created_at, expires_at
             FROM gateway_runs
             WHERE tenant_id = $1 AND run_id = $2
             LIMIT 1",
        )
        .bind(tenant_id.as_str())
        .bind(run_id)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        row.map(|r| row_to_pg_gateway_run(&r)).transpose()
    }

    pub(super) async fn list_gateway_runs_for_tenant_impl(
        &self,
        tenant_id: &TenantId,
        project_id: Option<&str>,
        limit: u32,
    ) -> Result<Vec<orbit_core::GatewayRunHandoffRecord>, StateError> {
        let lim = i64::from(limit.clamp(1, 500));
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let rows = if let Some(pid) = project_id {
            sqlx::query(
                "SELECT run_id, tenant_id, project_id, role, selected_key_name,
                        selected_provider, selected_model, parent_run_ids_json, summary_text,
                        artifact_digest, payload_bytes, taint_state_json, created_at, expires_at
                 FROM gateway_runs
                 WHERE tenant_id = $1 AND project_id = $2
                 ORDER BY created_at DESC
                 LIMIT $3",
            )
            .bind(tenant_id.as_str())
            .bind(pid)
            .bind(lim)
            .fetch_all(&mut *tx)
            .await?
        } else {
            sqlx::query(
                "SELECT run_id, tenant_id, project_id, role, selected_key_name,
                        selected_provider, selected_model, parent_run_ids_json, summary_text,
                        artifact_digest, payload_bytes, taint_state_json, created_at, expires_at
                 FROM gateway_runs
                 WHERE tenant_id = $1
                 ORDER BY created_at DESC
                 LIMIT $2",
            )
            .bind(tenant_id.as_str())
            .bind(lim)
            .fetch_all(&mut *tx)
            .await?
        };
        tx.commit().await?;
        rows.iter().map(row_to_pg_gateway_run).collect()
    }

    pub(super) async fn purge_expired_gateway_runs_impl(
        &self,
        now: OffsetDateTime,
    ) -> Result<u64, StateError> {
        let now_str = format_ts(now)?;
        let mut tx = self.begin_system_tx().await?;
        let res = sqlx::query("DELETE FROM gateway_runs WHERE expires_at <= $1")
            .bind(&now_str)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(res.rows_affected())
    }
}

fn row_to_pg_gateway_run(
    r: &sqlx::postgres::PgRow,
) -> Result<orbit_core::GatewayRunHandoffRecord, StateError> {
    let parents_json: String = r.try_get("parent_run_ids_json")?;
    let taint_json: String = r.try_get("taint_state_json")?;
    let digest_opt: Option<String> = r.try_get("artifact_digest")?;
    Ok(orbit_core::GatewayRunHandoffRecord {
        run_id: r.try_get("run_id")?,
        tenant_id: TenantId::new(r.try_get::<String, _>("tenant_id")?)?,
        project_id: r.try_get("project_id")?,
        role: r.try_get("role")?,
        selected_key_name: r.try_get("selected_key_name")?,
        selected_provider: r.try_get("selected_provider")?,
        selected_model: r.try_get("selected_model")?,
        parent_run_ids: serde_json::from_str(&parents_json)?,
        summary_text: r.try_get("summary_text")?,
        artifact_digest: digest_opt
            .map(|d| orbit_core::ContentDigest::new(&d))
            .transpose()?,
        payload_bytes: r.try_get::<i64, _>("payload_bytes")?.max(0) as u64,
        taint_state: serde_json::from_str(&taint_json)?,
        created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
        expires_at: parse_ts(&r.try_get::<String, _>("expires_at")?)?,
    })
}
