use orbit_core::{
    compute_admin_audit_hash, find_first_broken_audit_seq_id, AdminAuditEntry, AgentId,
    AttemptEpoch, CoreError, PlatformKillSwitches, PlatformRateOverrides, PlatformSettings, Role,
    TaskId, TenantId, TenantInviteRecord, TenantInviteStatus, TenantMemberRecord, TenantQuota,
    TenantRecord, TenantStatus, WorkflowId, ADMIN_AUDIT_GENESIS_HASH,
};
use sqlx::Row;
use time::OffsetDateTime;

use super::{format_ts, parse_ts, parse_uuid_str, PostgresStore};
use crate::error::StateError;
use crate::store::{
    AdminAuditFilter, AdminAuditVerifyReport, AdminLiveTaskSummary, AdminLiveTasksFilter,
    AdminMembersFilter, AdminMembersPage, AdminOverviewStats, AdminSecurityShieldEvent,
    AdminSecurityShieldFilter, AdminSecurityShieldKindCount, AdminSecurityShieldReport,
    AdminTenantSummary, AppendAdminAuditParams, StoredApiKey, TenantKillAllResult,
};

fn parse_pg_admin_member_role(s: &str) -> Result<Role, StateError> {
    match s.trim().to_ascii_lowercase().as_str() {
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

fn pg_admin_member_role_str(r: Role) -> &'static str {
    match r {
        Role::Admin => "admin",
        Role::Operator => "operator",
        Role::Developer => "developer",
        Role::Viewer => "viewer",
        Role::Worker => "worker",
    }
}

fn tenant_status_str(s: TenantStatus) -> &'static str {
    match s {
        TenantStatus::Active => "active",
        TenantStatus::Suspended => "suspended",
    }
}

fn parse_tenant_status(s: &str) -> Result<TenantStatus, StateError> {
    serde_json::from_value(serde_json::Value::String(s.to_string()))
        .map_err(StateError::Serialization)
}

fn row_to_pg_admin_audit(row: &sqlx::postgres::PgRow) -> Result<AdminAuditEntry, StateError> {
    let before_str: Option<String> = row.try_get("before_json")?;
    let after_str: Option<String> = row.try_get("after_json")?;
    let before_json = before_str
        .as_deref()
        .map(serde_json::from_str)
        .transpose()?;
    let after_json = after_str.as_deref().map(serde_json::from_str).transpose()?;

    Ok(AdminAuditEntry {
        seq_id: row.try_get("seq_id")?,
        entry_id: row.try_get("entry_id")?,
        actor: row.try_get("actor")?,
        actor_ip: row.try_get("actor_ip")?,
        action: row.try_get("action")?,
        target_tenant_id: row.try_get("target_tenant_id")?,
        target_resource: row.try_get("target_resource")?,
        reason: row.try_get("reason")?,
        before_json,
        after_json,
        prev_hash: row.try_get("prev_hash")?,
        entry_hash: row.try_get("entry_hash")?,
        created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
    })
}

impl PostgresStore {
    pub(super) async fn append_admin_audit_entry_impl(
        &self,
        params: AppendAdminAuditParams,
    ) -> Result<AdminAuditEntry, StateError> {
        let mut tx = self.begin_system_tx().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(7919101)")
            .execute(&mut *tx)
            .await?;

        let last = sqlx::query(
            "SELECT seq_id, entry_hash FROM admin_audit_log ORDER BY seq_id DESC LIMIT 1",
        )
        .fetch_optional(&mut *tx)
        .await?;

        let (next_seq_id, prev_hash) = match last {
            Some(row) => {
                let prev_seq: i64 = row.try_get("seq_id")?;
                let prev_hash: String = row.try_get("entry_hash")?;
                (prev_seq + 1, prev_hash)
            }
            None => (1, ADMIN_AUDIT_GENESIS_HASH.to_string()),
        };

        let entry_hash = compute_admin_audit_hash(
            &prev_hash,
            next_seq_id,
            &params.entry_id,
            &params.actor,
            params.actor_ip.as_deref(),
            &params.action,
            params.target_tenant_id.as_deref(),
            params.target_resource.as_deref(),
            &params.reason,
            params.before_json.as_ref(),
            params.after_json.as_ref(),
            params.now,
        );
        let before_str = params
            .before_json
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let after_str = params
            .after_json
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let created_str = format_ts(params.now)?;

        sqlx::query(
            "INSERT INTO admin_audit_log
             (seq_id, entry_id, actor, actor_ip, action, target_tenant_id, target_resource, reason, before_json, after_json, prev_hash, entry_hash, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
        )
        .bind(next_seq_id)
        .bind(&params.entry_id)
        .bind(&params.actor)
        .bind(&params.actor_ip)
        .bind(&params.action)
        .bind(&params.target_tenant_id)
        .bind(&params.target_resource)
        .bind(&params.reason)
        .bind(&before_str)
        .bind(&after_str)
        .bind(&prev_hash)
        .bind(&entry_hash)
        .bind(&created_str)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;

        Ok(AdminAuditEntry {
            seq_id: next_seq_id,
            entry_id: params.entry_id,
            actor: params.actor,
            actor_ip: params.actor_ip,
            action: params.action,
            target_tenant_id: params.target_tenant_id,
            target_resource: params.target_resource,
            reason: params.reason,
            before_json: params.before_json,
            after_json: params.after_json,
            prev_hash,
            entry_hash,
            created_at: params.now,
        })
    }

    pub(super) async fn list_admin_audit_entries_impl(
        &self,
        filter: &AdminAuditFilter,
    ) -> Result<Vec<AdminAuditEntry>, StateError> {
        let limit = filter.limit.clamp(1, 1000) as i64;
        let offset = filter.offset as i64;
        let sql = if filter.ascending {
            "SELECT seq_id, entry_id, actor, actor_ip, action, target_tenant_id, target_resource, reason, before_json, after_json, prev_hash, entry_hash, created_at
             FROM admin_audit_log
             WHERE ($1::text IS NULL OR action = $1)
               AND ($2::text IS NULL OR target_tenant_id = $2)
             ORDER BY seq_id ASC
             LIMIT $3 OFFSET $4"
        } else {
            "SELECT seq_id, entry_id, actor, actor_ip, action, target_tenant_id, target_resource, reason, before_json, after_json, prev_hash, entry_hash, created_at
             FROM admin_audit_log
             WHERE ($1::text IS NULL OR action = $1)
               AND ($2::text IS NULL OR target_tenant_id = $2)
             ORDER BY seq_id DESC
             LIMIT $3 OFFSET $4"
        };
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query(sql)
            .bind(&filter.action)
            .bind(&filter.target_tenant_id)
            .bind(limit)
            .bind(offset)
            .fetch_all(&mut *tx)
            .await?;
        tx.commit().await?;

        rows.iter().map(row_to_pg_admin_audit).collect()
    }

    pub(super) async fn count_admin_audit_entries_impl(
        &self,
        filter: &AdminAuditFilter,
    ) -> Result<u64, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::BIGINT FROM admin_audit_log
             WHERE ($1::text IS NULL OR action = $1)
               AND ($2::text IS NULL OR target_tenant_id = $2)",
        )
        .bind(&filter.action)
        .bind(&filter.target_tenant_id)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(count.max(0) as u64)
    }

    pub(super) async fn verify_admin_audit_log_impl(
        &self,
    ) -> Result<AdminAuditVerifyReport, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query(
            "SELECT seq_id, entry_id, actor, actor_ip, action, target_tenant_id, target_resource, reason, before_json, after_json, prev_hash, entry_hash, created_at
             FROM admin_audit_log
             ORDER BY seq_id ASC
             LIMIT 10000",
        )
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;

        let entries: Vec<AdminAuditEntry> = rows
            .iter()
            .map(row_to_pg_admin_audit)
            .collect::<Result<_, _>>()?;
        let total_entries = entries.len() as u64;
        let latest_hash = entries
            .last()
            .map(|e| e.entry_hash.clone())
            .unwrap_or_else(|| ADMIN_AUDIT_GENESIS_HASH.to_string());
        let first_broken_seq_id = find_first_broken_audit_seq_id(&entries);

        Ok(AdminAuditVerifyReport {
            verified: first_broken_seq_id.is_none(),
            total_entries,
            latest_hash,
            first_broken_seq_id,
        })
    }

    pub(super) async fn get_platform_settings_impl(
        &self,
        now: OffsetDateTime,
    ) -> Result<PlatformSettings, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query("SELECT settings_json FROM platform_settings WHERE singleton_id = 1")
            .fetch_optional(&mut *tx)
            .await?;
        tx.commit().await?;
        match row {
            Some(r) => {
                let raw: String = r.try_get("settings_json")?;
                let parsed: PlatformSettings = serde_json::from_str(&raw)?;
                Ok(parsed)
            }
            None => Ok(PlatformSettings::default_at(now)),
        }
    }

    pub(super) async fn upsert_platform_settings_impl(
        &self,
        settings: &PlatformSettings,
    ) -> Result<PlatformSettings, StateError> {
        settings.validate().map_err(StateError::Core)?;
        let json_str = serde_json::to_string(settings)?;
        let updated_str = format_ts(settings.updated_at)?;
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO platform_settings (
                singleton_id, settings_json, updated_at,
                maintenance_mode, maintenance_message, status_override, promo_badge_text, site_updated_at
             )
             VALUES (1, $1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT(singleton_id) DO UPDATE SET
                 settings_json = EXCLUDED.settings_json,
                 updated_at = EXCLUDED.updated_at,
                 maintenance_mode = EXCLUDED.maintenance_mode,
                 maintenance_message = EXCLUDED.maintenance_message,
                 status_override = EXCLUDED.status_override,
                 promo_badge_text = EXCLUDED.promo_badge_text,
                 site_updated_at = EXCLUDED.site_updated_at",
        )
        .bind(&json_str)
        .bind(&updated_str)
        .bind(settings.maintenance_mode)
        .bind(&settings.maintenance_message)
        .bind(&settings.status_override)
        .bind(&settings.promo_badge_text)
        .bind(&updated_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(settings.clone())
    }

    pub(super) async fn get_admin_overview_stats_impl(
        &self,
    ) -> Result<AdminOverviewStats, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let tenant_row = sqlx::query(
            "SELECT
                COUNT(*) AS total_tenants,
                COALESCE(SUM(CASE WHEN status = 'active' THEN 1 ELSE 0 END), 0) AS active_tenants,
                COALESCE(SUM(CASE WHEN status = 'suspended' THEN 1 ELSE 0 END), 0) AS suspended_tenants
             FROM tenants",
        )
        .fetch_one(&mut *tx)
        .await?;

        let task_row = sqlx::query(
            "SELECT
                COALESCE(SUM(CASE WHEN status IN ('queued', 'running', 'leased', 'reconciling') THEN 1 ELSE 0 END), 0) AS active_tasks,
                COALESCE(SUM(CASE WHEN status = 'paused' THEN 1 ELSE 0 END), 0) AS paused_tasks,
                COALESCE(SUM(CASE WHEN status IN ('failed', 'timed_out') THEN 1 ELSE 0 END), 0) AS failed_tasks
             FROM tasks",
        )
        .fetch_one(&mut *tx)
        .await?;

        let credit_row = sqlx::query(
            "SELECT
                COALESCE(SUM(balance_nano_usd), 0)::BIGINT AS total_float,
                COALESCE(SUM(lifetime_credited_nano_usd), 0)::BIGINT AS total_credited,
                COALESCE(SUM(lifetime_debited_nano_usd), 0)::BIGINT AS total_debited
             FROM tenant_credit_accounts",
        )
        .fetch_one(&mut *tx)
        .await?;

        let key_row =
            sqlx::query("SELECT COUNT(*) AS active_keys FROM api_keys WHERE revoked_at IS NULL")
                .fetch_one(&mut *tx)
                .await?;

        let byok_row = sqlx::query("SELECT COUNT(*) AS byok_keys FROM tenant_provider_keys")
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;

        Ok(AdminOverviewStats {
            total_tenants: tenant_row.try_get::<i64, _>("total_tenants")?.max(0) as u64,
            active_tenants: tenant_row.try_get::<i64, _>("active_tenants")?.max(0) as u64,
            suspended_tenants: tenant_row.try_get::<i64, _>("suspended_tenants")?.max(0) as u64,
            active_tasks: task_row.try_get::<i64, _>("active_tasks")?.max(0) as u64,
            paused_tasks: task_row.try_get::<i64, _>("paused_tasks")?.max(0) as u64,
            failed_tasks: task_row.try_get::<i64, _>("failed_tasks")?.max(0) as u64,
            total_credit_float_nano_usd: credit_row.try_get("total_float")?,
            total_lifetime_credited_nano_usd: credit_row.try_get("total_credited")?,
            total_lifetime_debited_nano_usd: credit_row.try_get("total_debited")?,
            total_active_api_keys: key_row.try_get::<i64, _>("active_keys")?.max(0) as u64,
            total_byok_keys: byok_row.try_get::<i64, _>("byok_keys")?.max(0) as u64,
        })
    }

    pub(super) async fn list_admin_tenant_summaries_impl(
        &self,
        status_filter: Option<TenantStatus>,
        search: Option<&str>,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<AdminTenantSummary>, StateError> {
        let status_str = status_filter.map(|s| tenant_status_str(s).to_string());
        let search_like = search
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("%{}%", s.to_ascii_lowercase()));
        let limit = limit.clamp(1, 500) as i64;
        let offset = offset as i64;

        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query(
            "SELECT
                t.tenant_id,
                t.display_name,
                t.status,
                t.created_at,
                COALESCE(c.balance_nano_usd, 0) AS balance_nano_usd,
                COALESCE(c.enforced, FALSE) AS enforced,
                (SELECT COUNT(*) FROM tasks tk WHERE tk.tenant_id = t.tenant_id AND tk.status IN ('queued', 'running', 'leased', 'reconciling')) AS active_tasks,
                (SELECT COUNT(*) FROM api_keys ak WHERE ak.tenant_id = t.tenant_id AND ak.revoked_at IS NULL) AS active_api_keys,
                (SELECT COUNT(*) FROM tenant_provider_keys pk WHERE pk.tenant_id = t.tenant_id) AS byok_provider_count,
                tp.account_type AS tp_account_type,
                tp.workspace_name AS tp_workspace_name,
                tp.organization_name AS tp_organization_name,
                COALESCE(tp.onboarding_completed, FALSE) AS tp_onboarding_completed,
                tp.profile_json AS tp_profile_json
             FROM tenants t
             LEFT JOIN tenant_credit_accounts c ON c.tenant_id = t.tenant_id
             LEFT JOIN tenant_profiles tp ON tp.tenant_id = t.tenant_id
             WHERE ($1::text IS NULL OR t.status = $1)
               AND ($2::text IS NULL OR LOWER(t.tenant_id) LIKE $2 OR LOWER(t.display_name) LIKE $2)
             ORDER BY t.created_at DESC
             LIMIT $3 OFFSET $4",
        )
        .bind(&status_str)
        .bind(&search_like)
        .bind(limit)
        .bind(offset)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;

        rows.iter()
            .map(|row| {
                let profile_json: Option<String> = row.try_get("tp_profile_json")?;
                let parsed_prof = profile_json
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<orbit_core::TenantProfile>(s).ok());
                let country_code = parsed_prof
                    .as_ref()
                    .and_then(|p| p.billing.country_code.clone());
                let has_gstin = parsed_prof.as_ref().is_some_and(|p| {
                    p.billing
                        .gstin
                        .as_deref()
                        .is_some_and(|g| !g.trim().is_empty())
                });
                let consent_withdrawn = parsed_prof
                    .as_ref()
                    .and_then(|p| p.consent.as_ref())
                    .is_some_and(|c| c.withdrawn_at.is_some());
                let deletion_requested_at =
                    parsed_prof.as_ref().and_then(|p| p.deletion_requested_at);
                let scheduled_purge_at = parsed_prof.as_ref().and_then(|p| p.scheduled_purge_at);
                Ok(AdminTenantSummary {
                    tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
                    display_name: row.try_get("display_name")?,
                    status: parse_tenant_status(&row.try_get::<String, _>("status")?)?,
                    balance_nano_usd: row.try_get("balance_nano_usd")?,
                    enforced: row.try_get("enforced")?,
                    active_tasks: row.try_get::<i64, _>("active_tasks")?.max(0) as u64,
                    active_api_keys: row.try_get::<i64, _>("active_api_keys")?.max(0) as u64,
                    byok_provider_count: row.try_get::<i64, _>("byok_provider_count")?.max(0)
                        as u64,
                    created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
                    account_type: row.try_get("tp_account_type")?,
                    workspace_name: row.try_get("tp_workspace_name")?,
                    organization_name: row.try_get("tp_organization_name")?,
                    onboarding_completed: row.try_get("tp_onboarding_completed")?,
                    country_code,
                    has_gstin,
                    consent_withdrawn,
                    deletion_requested_at,
                    scheduled_purge_at,
                })
            })
            .collect()
    }

    pub(super) async fn count_admin_tenant_summaries_impl(
        &self,
        status_filter: Option<TenantStatus>,
        search: Option<&str>,
    ) -> Result<u64, StateError> {
        let status_str = status_filter.map(|s| tenant_status_str(s).to_string());
        let search_like = search
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("%{}%", s.to_ascii_lowercase()));
        let mut tx = self.begin_system_tx().await?;
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::BIGINT FROM tenants t
             WHERE ($1::text IS NULL OR t.status = $1)
               AND ($2::text IS NULL OR LOWER(t.tenant_id) LIKE $2 OR LOWER(t.display_name) LIKE $2)",
        )
        .bind(&status_str)
        .bind(&search_like)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(count.max(0) as u64)
    }

    pub(super) async fn list_admin_members_paged_impl(
        &self,
        filter: &AdminMembersFilter,
    ) -> Result<AdminMembersPage, StateError> {
        let limit = filter.limit.clamp(1, 200) as i64;
        let offset = filter.offset as i64;
        let tenant_id = filter
            .tenant_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let role = filter
            .role
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
        let search_like = filter
            .search
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("%{}%", s.to_ascii_lowercase()));

        let mut tx = self.begin_system_tx().await?;
        let member_rows = sqlx::query(
            "SELECT member_id, tenant_id, email, role, status, invited_by_email, joined_at
             FROM tenant_members
             WHERE status = 'active'
               AND ($1::text IS NULL OR tenant_id = $1)
               AND ($2::text IS NULL OR LOWER(role) = $2)
               AND ($3::text IS NULL OR LOWER(email) LIKE $3 OR LOWER(tenant_id) LIKE $3)
             ORDER BY joined_at DESC
             LIMIT $4 OFFSET $5",
        )
        .bind(&tenant_id)
        .bind(&role)
        .bind(&search_like)
        .bind(limit)
        .bind(offset)
        .fetch_all(&mut *tx)
        .await?;

        let members_total: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::BIGINT FROM tenant_members
             WHERE status = 'active'
               AND ($1::text IS NULL OR tenant_id = $1)
               AND ($2::text IS NULL OR LOWER(role) = $2)
               AND ($3::text IS NULL OR LOWER(email) LIKE $3 OR LOWER(tenant_id) LIKE $3)",
        )
        .bind(&tenant_id)
        .bind(&role)
        .bind(&search_like)
        .fetch_one(&mut *tx)
        .await?;

        let invite_rows = sqlx::query(
            "SELECT invite_id, tenant_id, email, role, status,
                    invited_by_email, expires_at, accepted_at, created_at
             FROM tenant_invites
             WHERE status = 'pending'
               AND ($1::text IS NULL OR tenant_id = $1)
               AND ($2::text IS NULL OR LOWER(role) = $2)
               AND ($3::text IS NULL OR LOWER(email) LIKE $3 OR LOWER(tenant_id) LIKE $3)
             ORDER BY created_at DESC
             LIMIT $4 OFFSET $5",
        )
        .bind(&tenant_id)
        .bind(&role)
        .bind(&search_like)
        .bind(limit)
        .bind(offset)
        .fetch_all(&mut *tx)
        .await?;

        let invites_total: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::BIGINT FROM tenant_invites
             WHERE status = 'pending'
               AND ($1::text IS NULL OR tenant_id = $1)
               AND ($2::text IS NULL OR LOWER(role) = $2)
               AND ($3::text IS NULL OR LOWER(email) LIKE $3 OR LOWER(tenant_id) LIKE $3)",
        )
        .bind(&tenant_id)
        .bind(&role)
        .bind(&search_like)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;

        let mut members = Vec::with_capacity(member_rows.len());
        for row in member_rows {
            members.push(TenantMemberRecord {
                member_id: row.try_get("member_id")?,
                tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
                email: row.try_get("email")?,
                role: parse_pg_admin_member_role(&row.try_get::<String, _>("role")?)?,
                status: row.try_get("status")?,
                invited_by_email: row.try_get("invited_by_email")?,
                joined_at: parse_ts(&row.try_get::<String, _>("joined_at")?)?,
            });
        }

        let mut invites = Vec::with_capacity(invite_rows.len());
        for row in invite_rows {
            let acc_raw: Option<String> = row.try_get("accepted_at")?;
            invites.push(TenantInviteRecord {
                invite_id: row.try_get("invite_id")?,
                tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
                email: row.try_get("email")?,
                role: parse_pg_admin_member_role(&row.try_get::<String, _>("role")?)?,
                token_sha256: String::new(),
                status: TenantInviteStatus::parse(&row.try_get::<String, _>("status")?)?,
                invited_by_email: row.try_get("invited_by_email")?,
                expires_at: parse_ts(&row.try_get::<String, _>("expires_at")?)?,
                accepted_at: acc_raw.as_deref().map(parse_ts).transpose()?,
                created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
            });
        }

        Ok(AdminMembersPage {
            members,
            invites,
            members_total: members_total.max(0) as u64,
            invites_total: invites_total.max(0) as u64,
        })
    }

    pub(super) async fn update_admin_tenant_member_role_impl(
        &self,
        tenant_id: &TenantId,
        member_id: &str,
        new_role: Role,
        force: bool,
    ) -> Result<Option<(TenantMemberRecord, Role)>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("tenant_members:{}", tenant_id.as_str()))
            .execute(&mut *tx)
            .await?;
        let row = sqlx::query(
            "SELECT member_id, tenant_id, email, role, status, invited_by_email, joined_at
             FROM tenant_members
             WHERE tenant_id = $1 AND member_id = $2 AND status = 'active'
             FOR UPDATE",
        )
        .bind(tenant_id.as_str())
        .bind(member_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = row else {
            tx.commit().await?;
            return Ok(None);
        };
        let old_role = parse_pg_admin_member_role(&row.try_get::<String, _>("role")?)?;
        if old_role == Role::Admin && new_role != Role::Admin && !force {
            let cnt: i64 = sqlx::query_scalar(
                "SELECT COUNT(*)::BIGINT FROM tenant_members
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
        sqlx::query("UPDATE tenant_members SET role = $1 WHERE tenant_id = $2 AND member_id = $3")
            .bind(pg_admin_member_role_str(new_role))
            .bind(tenant_id.as_str())
            .bind(member_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;

        Ok(Some((
            TenantMemberRecord {
                member_id: row.try_get("member_id")?,
                tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
                email: row.try_get("email")?,
                role: new_role,
                status: row.try_get("status")?,
                invited_by_email: row.try_get("invited_by_email")?,
                joined_at: parse_ts(&row.try_get::<String, _>("joined_at")?)?,
            },
            old_role,
        )))
    }

    pub(super) async fn remove_admin_tenant_member_impl(
        &self,
        tenant_id: &TenantId,
        member_id: &str,
        force: bool,
    ) -> Result<Option<TenantMemberRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("tenant_members:{}", tenant_id.as_str()))
            .execute(&mut *tx)
            .await?;
        let row = sqlx::query(
            "SELECT member_id, tenant_id, email, role, status, invited_by_email, joined_at
             FROM tenant_members
             WHERE tenant_id = $1 AND member_id = $2 AND status = 'active'
             FOR UPDATE",
        )
        .bind(tenant_id.as_str())
        .bind(member_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = row else {
            tx.commit().await?;
            return Ok(None);
        };
        let role = parse_pg_admin_member_role(&row.try_get::<String, _>("role")?)?;
        if role == Role::Admin && !force {
            let cnt: i64 = sqlx::query_scalar(
                "SELECT COUNT(*)::BIGINT FROM tenant_members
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
        sqlx::query(
            "UPDATE tenant_members SET status = 'removed' WHERE tenant_id = $1 AND member_id = $2",
        )
        .bind(tenant_id.as_str())
        .bind(member_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        Ok(Some(TenantMemberRecord {
            member_id: row.try_get("member_id")?,
            tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
            email: row.try_get("email")?,
            role,
            status: "removed".to_string(),
            invited_by_email: row.try_get("invited_by_email")?,
            joined_at: parse_ts(&row.try_get::<String, _>("joined_at")?)?,
        }))
    }

    pub(super) async fn revoke_admin_tenant_invite_impl(
        &self,
        tenant_id: &TenantId,
        invite_id: &str,
    ) -> Result<Option<TenantInviteRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query(
            "SELECT invite_id, tenant_id, email, role, status, invited_by_email, expires_at, accepted_at, created_at
             FROM tenant_invites
             WHERE tenant_id = $1 AND invite_id = $2 AND status = 'pending'
             FOR UPDATE",
        )
        .bind(tenant_id.as_str())
        .bind(invite_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = row else {
            tx.commit().await?;
            return Ok(None);
        };
        sqlx::query(
            "UPDATE tenant_invites SET status = 'revoked' WHERE tenant_id = $1 AND invite_id = $2",
        )
        .bind(tenant_id.as_str())
        .bind(invite_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        let acc_raw: Option<String> = row.try_get("accepted_at")?;
        Ok(Some(TenantInviteRecord {
            invite_id: row.try_get("invite_id")?,
            tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
            email: row.try_get("email")?,
            role: parse_pg_admin_member_role(&row.try_get::<String, _>("role")?)?,
            token_sha256: String::new(),
            status: TenantInviteStatus::Revoked,
            invited_by_email: row.try_get("invited_by_email")?,
            expires_at: parse_ts(&row.try_get::<String, _>("expires_at")?)?,
            accepted_at: acc_raw.as_deref().map(parse_ts).transpose()?,
            created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
        }))
    }

    pub(super) async fn update_tenant_status_and_quotas_impl(
        &self,
        tenant_id: &TenantId,
        status: Option<TenantStatus>,
        quota: Option<&TenantQuota>,
        _now: OffsetDateTime,
    ) -> Result<TenantRecord, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query(
            "SELECT tenant_id, display_name, status, quota_json, created_at FROM tenants WHERE tenant_id = $1 FOR UPDATE",
        )
        .bind(tenant_id.as_str())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("tenant {}", tenant_id)))?;

        let display_name: String = row.try_get("display_name")?;
        let current_status = parse_tenant_status(&row.try_get::<String, _>("status")?)?;
        let current_quota: TenantQuota =
            serde_json::from_str(&row.try_get::<String, _>("quota_json")?)?;
        let created_at = parse_ts(&row.try_get::<String, _>("created_at")?)?;

        let new_status = status.unwrap_or(current_status);
        let new_quota = quota.cloned().unwrap_or(current_quota);
        let quota_json = serde_json::to_string(&new_quota)?;

        sqlx::query("UPDATE tenants SET status = $1, quota_json = $2 WHERE tenant_id = $3")
            .bind(tenant_status_str(new_status))
            .bind(&quota_json)
            .bind(tenant_id.as_str())
            .execute(&mut *tx)
            .await?;

        tx.commit().await?;

        Ok(TenantRecord {
            tenant_id: tenant_id.clone(),
            display_name,
            status: new_status,
            quota: new_quota,
            created_at,
        })
    }

    pub(super) async fn list_api_keys_for_tenant_impl(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Vec<StoredApiKey>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let rows = sqlx::query(
            "SELECT key_id, tenant_id, name, project_id, key_prefix, roles_json, expires_at, revoked_at, last_used_at, total_requests, created_at
             FROM api_keys
             WHERE tenant_id = $1
             ORDER BY created_at DESC",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;

        rows.iter()
            .map(|row| {
                let key_id_str: String = row.try_get("key_id")?;
                let expires_str: Option<String> = row.try_get("expires_at")?;
                let revoked_str: Option<String> = row.try_get("revoked_at")?;
                let last_used_str: Option<String> = row.try_get("last_used_at").ok().flatten();
                Ok(StoredApiKey {
                    key_id: parse_uuid_str(&key_id_str)?,
                    tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
                    name: row.try_get("name")?,
                    project_id: row.try_get("project_id").ok().flatten(),
                    key_prefix: row.try_get("key_prefix")?,
                    key_suffix: None,
                    key_hash_sha256: String::new(),
                    encrypted_secret_blob: None,
                    roles: serde_json::from_str(&row.try_get::<String, _>("roles_json")?)?,
                    expires_at: expires_str.as_deref().map(parse_ts).transpose()?,
                    revoked_at: revoked_str.as_deref().map(parse_ts).transpose()?,
                    last_used_at: last_used_str.as_deref().map(parse_ts).transpose()?,
                    total_requests: row.try_get("total_requests").unwrap_or(0),
                    created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
                })
            })
            .collect()
    }

    pub(super) async fn get_platform_kill_switches_impl(
        &self,
        now: OffsetDateTime,
    ) -> Result<PlatformKillSwitches, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row =
            sqlx::query("SELECT switches_json FROM platform_kill_switches WHERE singleton_id = 1")
                .fetch_optional(&mut *tx)
                .await?;
        tx.commit().await?;
        match row {
            Some(r) => {
                let raw: String = r.try_get("switches_json")?;
                Ok(serde_json::from_str(&raw)?)
            }
            None => Ok(PlatformKillSwitches::default_at(now)),
        }
    }

    pub(super) async fn upsert_platform_kill_switches_impl(
        &self,
        switches: &PlatformKillSwitches,
    ) -> Result<PlatformKillSwitches, StateError> {
        switches.validate().map_err(StateError::Core)?;
        let json_str = serde_json::to_string(switches)?;
        let updated_str = format_ts(switches.updated_at)?;
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO platform_kill_switches (singleton_id, switches_json, updated_at)
             VALUES (1, $1, $2)
             ON CONFLICT(singleton_id) DO UPDATE SET
                 switches_json = EXCLUDED.switches_json,
                 updated_at = EXCLUDED.updated_at",
        )
        .bind(&json_str)
        .bind(&updated_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(switches.clone())
    }

    pub(super) async fn get_platform_rate_overrides_impl(
        &self,
        now: OffsetDateTime,
    ) -> Result<PlatformRateOverrides, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query(
            "SELECT overrides_json FROM platform_rate_overrides WHERE singleton_id = 1",
        )
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        match row {
            Some(r) => {
                let raw: String = r.try_get("overrides_json")?;
                Ok(serde_json::from_str(&raw)?)
            }
            None => Ok(PlatformRateOverrides::default_at(now)),
        }
    }

    pub(super) async fn upsert_platform_rate_overrides_impl(
        &self,
        overrides: &PlatformRateOverrides,
    ) -> Result<PlatformRateOverrides, StateError> {
        overrides.validate().map_err(StateError::Core)?;
        let json_str = serde_json::to_string(overrides)?;
        let updated_str = format_ts(overrides.updated_at)?;
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO platform_rate_overrides (singleton_id, overrides_json, updated_at)
             VALUES (1, $1, $2)
             ON CONFLICT(singleton_id) DO UPDATE SET
                 overrides_json = EXCLUDED.overrides_json,
                 updated_at = EXCLUDED.updated_at",
        )
        .bind(&json_str)
        .bind(&updated_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(overrides.clone())
    }

    pub(super) async fn list_admin_live_tasks_impl(
        &self,
        filter: &AdminLiveTasksFilter,
    ) -> Result<Vec<AdminLiveTaskSummary>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let limit = filter.limit.clamp(1, 200) as i64;
        let offset = filter.offset as i64;
        let rows = sqlx::query(
            "SELECT task_id, tenant_id, workflow_id, agent_id, status, attempt_epoch, priority, created_at, updated_at
             FROM tasks
             WHERE ($1::text IS NULL OR tenant_id = $1)
               AND ($2::text IS NULL OR status = $2)
             ORDER BY updated_at DESC
             LIMIT $3 OFFSET $4",
        )
        .bind(&filter.tenant_id)
        .bind(&filter.status)
        .bind(limit)
        .bind(offset)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;

        rows.iter()
            .map(|row| {
                let tid_str: String = row.try_get("task_id")?;
                let wid_str: String = row.try_get("workflow_id")?;
                let aid_str: String = row.try_get("agent_id")?;
                Ok(AdminLiveTaskSummary {
                    task_id: TaskId::from_uuid(parse_uuid_str(&tid_str)?),
                    tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
                    workflow_id: WorkflowId::from_uuid(parse_uuid_str(&wid_str)?),
                    agent_id: AgentId::from_uuid(parse_uuid_str(&aid_str)?),
                    status: row.try_get("status")?,
                    attempt_epoch: AttemptEpoch::new(
                        row.try_get::<i64, _>("attempt_epoch")?.max(0) as u64,
                    ),
                    priority: row.try_get("priority")?,
                    error_code: None,
                    created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
                    updated_at: parse_ts(&row.try_get::<String, _>("updated_at")?)?,
                })
            })
            .collect()
    }

    pub(super) async fn count_admin_live_tasks_impl(
        &self,
        filter: &AdminLiveTasksFilter,
    ) -> Result<u64, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::BIGINT FROM tasks
             WHERE ($1::text IS NULL OR tenant_id = $1)
               AND ($2::text IS NULL OR status = $2)",
        )
        .bind(&filter.tenant_id)
        .bind(&filter.status)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(count.max(0) as u64)
    }

    pub(super) async fn cancel_all_active_tasks_for_tenant_impl(
        &self,
        tenant_id: &TenantId,
        reason: &str,
        now: OffsetDateTime,
    ) -> Result<TenantKillAllResult, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let now_str = format_ts(now)?;

        let active_rows = sqlx::query(
            "SELECT task_id, workflow_id, attempt_epoch, status
             FROM tasks
             WHERE tenant_id = $1
               AND status IN ('created', 'queued', 'running', 'waiting_sync', 'paused', 'recovering')
             FOR UPDATE",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&mut *tx)
        .await?;

        let released = sqlx::query(
            "DELETE FROM leases
             WHERE holder_task_id IN (
                 SELECT task_id FROM tasks
                 WHERE tenant_id = $1
                   AND status IN ('created', 'queued', 'running', 'waiting_sync', 'paused', 'recovering')
             )",
        )
        .bind(tenant_id.as_str())
        .execute(&mut *tx)
        .await?
        .rows_affected();

        let cancelled = sqlx::query(
            "UPDATE tasks
             SET status = 'cancelled', updated_at = $2
             WHERE tenant_id = $1
               AND status IN ('created', 'queued', 'running', 'waiting_sync', 'paused', 'recovering')",
        )
        .bind(tenant_id.as_str())
        .bind(&now_str)
        .execute(&mut *tx)
        .await?
        .rows_affected();

        for row in &active_rows {
            let task_id: String = row.try_get("task_id")?;
            let workflow_id: String = row.try_get("workflow_id")?;
            let attempt_epoch: i64 = row.try_get("attempt_epoch")?;
            let from_status: String = row.try_get("status")?;
            let detail = serde_json::json!({
                "from": from_status,
                "to": "cancelled",
                "reason": reason,
                "source": "admin_kill_all",
            })
            .to_string();
            sqlx::query(
                "INSERT INTO events (ts, workflow_id, task_id, attempt_epoch, execution_mode, event_kind, detail_json, tenant_id)
                 VALUES ($1, $2, $3, $4, 'live', 'task_state_changed', $5, $6)",
            )
            .bind(&now_str)
            .bind(&workflow_id)
            .bind(&task_id)
            .bind(attempt_epoch)
            .bind(&detail)
            .bind(tenant_id.as_str())
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;

        Ok(TenantKillAllResult {
            cancelled_tasks: cancelled,
            released_leases: released,
        })
    }

    pub(super) async fn list_admin_security_shield_events_impl(
        &self,
        filter: &AdminSecurityShieldFilter,
    ) -> Result<AdminSecurityShieldReport, StateError> {
        let limit = filter.limit.clamp(1, 200) as i64;
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query(
            "SELECT seq_id, tenant_id, workflow_id, task_id, event_kind, detail_json, ts
             FROM events
             WHERE event_kind IN (
                 'auth_denied', 'tool_quarantined', 'tool_denied', 'tool_surface_violation',
                 'taint_blocked', 'capability_denied', 'budget_exceeded', 'sandbox_quota_exceeded',
                 'zombie_epoch_rejected', 'pii_redacted'
             )
               AND ($1::text IS NULL OR tenant_id = $1)
               AND ($2::text IS NULL OR event_kind = $2)
             ORDER BY seq_id DESC
             LIMIT $3",
        )
        .bind(&filter.tenant_id)
        .bind(&filter.kind)
        .bind(limit)
        .fetch_all(&mut *tx)
        .await?;

        let events = rows
            .iter()
            .map(|row| {
                Ok(AdminSecurityShieldEvent {
                    seq_id: row.try_get("seq_id")?,
                    tenant_id: row.try_get("tenant_id")?,
                    workflow_id: row.try_get("workflow_id")?,
                    task_id: row.try_get("task_id")?,
                    event_kind: row.try_get("event_kind")?,
                    detail_json: row.try_get("detail_json")?,
                    ts: parse_ts(&row.try_get::<String, _>("ts")?)?,
                })
            })
            .collect::<Result<Vec<_>, StateError>>()?;

        let count_rows = sqlx::query(
            "SELECT event_kind, COUNT(*) AS cnt
             FROM events
             WHERE event_kind IN (
                 'auth_denied', 'tool_quarantined', 'tool_denied', 'tool_surface_violation',
                 'taint_blocked', 'capability_denied', 'budget_exceeded', 'sandbox_quota_exceeded',
                 'zombie_epoch_rejected', 'pii_redacted'
             )
               AND ($1::text IS NULL OR tenant_id = $1)
             GROUP BY event_kind
             ORDER BY cnt DESC",
        )
        .bind(&filter.tenant_id)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;

        let totals_by_kind = count_rows
            .iter()
            .map(|row| {
                Ok(AdminSecurityShieldKindCount {
                    event_kind: row.try_get("event_kind")?,
                    count: row.try_get::<i64, _>("cnt")?.max(0) as u64,
                })
            })
            .collect::<Result<Vec<_>, StateError>>()?;

        Ok(AdminSecurityShieldReport {
            events,
            totals_by_kind,
        })
    }

    pub(super) async fn record_payment_webhook_delivery_impl(
        &self,
        record: &orbit_core::PaymentWebhookDelivery,
    ) -> Result<orbit_core::PaymentWebhookDelivery, StateError> {
        let payload_str = serde_json::to_string(&record.payload_sanitized_json)?;
        let created_at = format_ts(record.created_at)?;
        let last_replayed_at = record.last_replayed_at.map(format_ts).transpose()?;
        let mut tx = match record.tenant_id.as_deref() {
            Some(tid) => self.begin_tenant_tx(tid).await?,
            None => self.begin_system_tx().await?,
        };
        sqlx::query(
            "INSERT INTO payment_webhook_deliveries (
                 delivery_id, provider, event_type, external_payment_id, external_ref,
                 tenant_id, currency, amount_minor_units, computed_nano_usd, signature_verified,
                 status, error_message, payload_sanitized_json, replay_count, created_at, last_replayed_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)",
        )
        .bind(&record.delivery_id)
        .bind(record.provider.as_str())
        .bind(&record.event_type)
        .bind(&record.external_payment_id)
        .bind(&record.external_ref)
        .bind(&record.tenant_id)
        .bind(&record.currency)
        .bind(record.amount_minor_units)
        .bind(record.computed_nano_usd)
        .bind(record.signature_verified)
        .bind(record.status.as_str())
        .bind(&record.error_message)
        .bind(&payload_str)
        .bind(record.replay_count as i32)
        .bind(&created_at)
        .bind(&last_replayed_at)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(record.clone())
    }

    pub(super) async fn get_payment_webhook_delivery_impl(
        &self,
        delivery_id: &str,
    ) -> Result<Option<orbit_core::PaymentWebhookDelivery>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query(
            "SELECT delivery_id, provider, event_type, external_payment_id, external_ref,
                    tenant_id, currency, amount_minor_units, computed_nano_usd, signature_verified,
                    status, error_message, payload_sanitized_json, replay_count, created_at, last_replayed_at
             FROM payment_webhook_deliveries
             WHERE delivery_id = $1",
        )
        .bind(delivery_id)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        row.as_ref().map(row_to_webhook_delivery_pg).transpose()
    }

    pub(super) async fn list_payment_webhook_deliveries_impl(
        &self,
        filter: &crate::store::AdminWebhookFilter,
    ) -> Result<Vec<orbit_core::PaymentWebhookDelivery>, StateError> {
        let limit = filter.limit.clamp(1, 200) as i64;
        let offset = filter.offset as i64;
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query(
            "SELECT delivery_id, provider, event_type, external_payment_id, external_ref,
                    tenant_id, currency, amount_minor_units, computed_nano_usd, signature_verified,
                    status, error_message, payload_sanitized_json, replay_count, created_at, last_replayed_at
             FROM payment_webhook_deliveries
             WHERE ($1::text IS NULL OR provider = $1)
               AND ($2::text IS NULL OR status = $2)
               AND ($3::text IS NULL OR tenant_id = $3)
             ORDER BY created_at DESC
             LIMIT $4 OFFSET $5",
        )
        .bind(&filter.provider)
        .bind(&filter.status)
        .bind(&filter.tenant_id)
        .bind(limit)
        .bind(offset)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        rows.iter().map(row_to_webhook_delivery_pg).collect()
    }

    pub(super) async fn count_payment_webhook_deliveries_impl(
        &self,
        filter: &crate::store::AdminWebhookFilter,
    ) -> Result<u64, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::BIGINT FROM payment_webhook_deliveries
             WHERE ($1::text IS NULL OR provider = $1)
               AND ($2::text IS NULL OR status = $2)
               AND ($3::text IS NULL OR tenant_id = $3)",
        )
        .bind(&filter.provider)
        .bind(&filter.status)
        .bind(&filter.tenant_id)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(count.max(0) as u64)
    }

    pub(super) async fn update_payment_webhook_replay_result_impl(
        &self,
        delivery_id: &str,
        status: orbit_core::WebhookDeliveryStatus,
        error_message: Option<&str>,
        replayed_at: OffsetDateTime,
    ) -> Result<orbit_core::PaymentWebhookDelivery, StateError> {
        let ts = format_ts(replayed_at)?;
        let mut tx = self.begin_system_tx().await?;
        let res = sqlx::query(
            "UPDATE payment_webhook_deliveries
             SET status = $2,
                 error_message = $3,
                 replay_count = replay_count + 1,
                 last_replayed_at = $4
             WHERE delivery_id = $1",
        )
        .bind(delivery_id)
        .bind(status.as_str())
        .bind(error_message)
        .bind(&ts)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        if res.rows_affected() == 0 {
            return Err(StateError::NotFound(format!(
                "webhook delivery '{delivery_id}' not found"
            )));
        }
        self.get_payment_webhook_delivery_impl(delivery_id)
            .await?
            .ok_or_else(|| {
                StateError::NotFound(format!("webhook delivery '{delivery_id}' not found"))
            })
    }

    pub(super) async fn create_enterprise_lead_impl(
        &self,
        lead: &orbit_core::EnterpriseLead,
    ) -> Result<orbit_core::EnterpriseLead, StateError> {
        let compliance_json = serde_json::to_string(&lead.compliance_needs)?;
        let created_at = format_ts(lead.created_at)?;
        let updated_at = format_ts(lead.updated_at)?;
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO enterprise_leads (
                 lead_id, company_name, contact_name, email, deployment_model,
                 estimated_agents, compliance_needs_json, notes, status, assigned_tenant_id,
                 created_at, updated_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
        )
        .bind(&lead.lead_id)
        .bind(&lead.company_name)
        .bind(&lead.contact_name)
        .bind(&lead.email)
        .bind(lead.deployment_model.as_str())
        .bind(lead.estimated_agents.map(|v| v as i32))
        .bind(&compliance_json)
        .bind(&lead.notes)
        .bind(lead.status.as_str())
        .bind(&lead.assigned_tenant_id)
        .bind(&created_at)
        .bind(&updated_at)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(lead.clone())
    }

    pub(super) async fn list_enterprise_leads_impl(
        &self,
        filter: &crate::store::AdminLeadFilter,
    ) -> Result<Vec<orbit_core::EnterpriseLead>, StateError> {
        let limit = filter.limit.clamp(1, 200) as i64;
        let search = filter
            .search
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query(
            "SELECT lead_id, company_name, contact_name, email, deployment_model,
                    estimated_agents, compliance_needs_json, notes, status, assigned_tenant_id,
                    created_at, updated_at
             FROM enterprise_leads
             WHERE ($1::text IS NULL OR status = $1)
               AND ($2::text IS NULL
                    OR company_name ILIKE '%' || $2 || '%'
                    OR contact_name ILIKE '%' || $2 || '%'
                    OR email ILIKE '%' || $2 || '%')
             ORDER BY created_at DESC
             LIMIT $3",
        )
        .bind(&filter.status)
        .bind(&search)
        .bind(limit)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        rows.iter().map(row_to_enterprise_lead_pg).collect()
    }

    pub(super) async fn get_enterprise_lead_impl(
        &self,
        lead_id: &str,
    ) -> Result<Option<orbit_core::EnterpriseLead>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query(
            "SELECT lead_id, company_name, contact_name, email, deployment_model,
                    estimated_agents, compliance_needs_json, notes, status, assigned_tenant_id,
                    created_at, updated_at
             FROM enterprise_leads
             WHERE lead_id = $1",
        )
        .bind(lead_id)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        row.as_ref().map(row_to_enterprise_lead_pg).transpose()
    }

    pub(super) async fn update_enterprise_lead_impl(
        &self,
        lead_id: &str,
        patch: &crate::store::UpdateEnterpriseLeadParams,
    ) -> Result<orbit_core::EnterpriseLead, StateError> {
        let updated_at = format_ts(patch.updated_at)?;
        let status_str = patch.status.map(|s| s.as_str().to_string());
        let mut tx = self.begin_system_tx().await?;
        let res = sqlx::query(
            "UPDATE enterprise_leads
             SET status = COALESCE($2, status),
                 assigned_tenant_id = COALESCE($3, assigned_tenant_id),
                 notes = COALESCE($4, notes),
                 updated_at = $5
             WHERE lead_id = $1",
        )
        .bind(lead_id)
        .bind(&status_str)
        .bind(&patch.assigned_tenant_id)
        .bind(&patch.notes)
        .bind(&updated_at)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        if res.rows_affected() == 0 {
            return Err(StateError::NotFound(format!(
                "enterprise lead '{lead_id}' not found"
            )));
        }
        self.get_enterprise_lead_impl(lead_id)
            .await?
            .ok_or_else(|| StateError::NotFound(format!("enterprise lead '{lead_id}' not found")))
    }

    pub(super) async fn create_enterprise_license_record_impl(
        &self,
        record: &orbit_core::EnterpriseLicenseRecord,
    ) -> Result<orbit_core::EnterpriseLicenseRecord, StateError> {
        let features_json = serde_json::to_string(&record.features)?;
        let issued_at = format_ts(record.issued_at)?;
        let expires_at = format_ts(record.expires_at)?;
        let eula_accepted_at = record.eula_accepted_at.map(format_ts).transpose()?;
        let created_at = format_ts(record.created_at)?;
        let updated_at = format_ts(record.updated_at)?;
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO enterprise_license_registry (
                 registry_id, license_id, kid, subject, tier, status,
                 issued_at, expires_at, grace_hours, max_tenants, max_concurrent_tasks,
                 features_json, deployment_binding, max_orbit_version, ghcr_pull_token_issued,
                 eula_accepted_at, notes, created_at, updated_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19)",
        )
        .bind(&record.registry_id)
        .bind(&record.license_id)
        .bind(&record.kid)
        .bind(&record.subject)
        .bind(&record.tier)
        .bind(record.status.as_str())
        .bind(&issued_at)
        .bind(&expires_at)
        .bind(record.grace_hours as i32)
        .bind(record.max_tenants.map(|v| v as i32))
        .bind(record.max_concurrent_tasks.map(|v| v as i32))
        .bind(&features_json)
        .bind(&record.deployment_binding)
        .bind(&record.max_orbit_version)
        .bind(record.ghcr_pull_token_issued)
        .bind(&eula_accepted_at)
        .bind(&record.notes)
        .bind(&created_at)
        .bind(&updated_at)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(record.clone())
    }

    pub(super) async fn list_enterprise_license_records_impl(
        &self,
        filter: &crate::store::AdminLicenseFilter,
    ) -> Result<Vec<orbit_core::EnterpriseLicenseRecord>, StateError> {
        let limit = filter.limit.clamp(1, 200) as i64;
        let expiry_cutoff = filter
            .expiring_within_days
            .map(|days| format_ts(filter.now + time::Duration::days(days as i64)))
            .transpose()?;
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query(
            "SELECT registry_id, license_id, kid, subject, tier, status,
                    issued_at, expires_at, grace_hours, max_tenants, max_concurrent_tasks,
                    features_json, deployment_binding, max_orbit_version, ghcr_pull_token_issued,
                    eula_accepted_at, notes, created_at, updated_at
             FROM enterprise_license_registry
             WHERE ($1::text IS NULL OR status = $1)
               AND ($2::text IS NULL OR expires_at <= $2)
             ORDER BY expires_at ASC
             LIMIT $3",
        )
        .bind(&filter.status)
        .bind(&expiry_cutoff)
        .bind(limit)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        rows.iter().map(row_to_enterprise_license_pg).collect()
    }

    pub(super) async fn get_enterprise_license_record_impl(
        &self,
        registry_id: &str,
    ) -> Result<Option<orbit_core::EnterpriseLicenseRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query(
            "SELECT registry_id, license_id, kid, subject, tier, status,
                    issued_at, expires_at, grace_hours, max_tenants, max_concurrent_tasks,
                    features_json, deployment_binding, max_orbit_version, ghcr_pull_token_issued,
                    eula_accepted_at, notes, created_at, updated_at
             FROM enterprise_license_registry
             WHERE registry_id = $1",
        )
        .bind(registry_id)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        row.as_ref().map(row_to_enterprise_license_pg).transpose()
    }

    pub(super) async fn update_enterprise_license_record_impl(
        &self,
        registry_id: &str,
        patch: &crate::store::UpdateEnterpriseLicenseParams,
    ) -> Result<orbit_core::EnterpriseLicenseRecord, StateError> {
        let updated_at = format_ts(patch.updated_at)?;
        let status_str = patch.status.map(|s| s.as_str().to_string());
        let eula = patch.eula_accepted_at.map(format_ts).transpose()?;
        let mut tx = self.begin_system_tx().await?;
        let res = sqlx::query(
            "UPDATE enterprise_license_registry
             SET status = COALESCE($2, status),
                 ghcr_pull_token_issued = COALESCE($3, ghcr_pull_token_issued),
                 eula_accepted_at = COALESCE($4, eula_accepted_at),
                 notes = COALESCE($5, notes),
                 updated_at = $6
             WHERE registry_id = $1",
        )
        .bind(registry_id)
        .bind(&status_str)
        .bind(patch.ghcr_pull_token_issued)
        .bind(&eula)
        .bind(&patch.notes)
        .bind(&updated_at)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        if res.rows_affected() == 0 {
            return Err(StateError::NotFound(format!(
                "enterprise license registry '{registry_id}' not found"
            )));
        }
        self.get_enterprise_license_record_impl(registry_id)
            .await?
            .ok_or_else(|| {
                StateError::NotFound(format!(
                    "enterprise license registry '{registry_id}' not found"
                ))
            })
    }

    pub(super) async fn get_admin_f1_f2_vitals_counts_impl(
        &self,
    ) -> Result<crate::store::AdminF1F2VitalsCounts, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let task_row = sqlx::query(
            "SELECT
                COALESCE(SUM(CASE WHEN status = 'quarantined' THEN 1 ELSE 0 END), 0)::BIGINT AS quarantined_cnt,
                COALESCE(SUM(CASE WHEN status = 'conflicted' THEN 1 ELSE 0 END), 0)::BIGINT AS conflicted_cnt
             FROM tasks",
        )
        .fetch_one(&mut *tx)
        .await?;
        let sched_row = sqlx::query(
            "SELECT COUNT(DISTINCT (tenant_id, card_digest))::BIGINT AS scheduled_cnt
             FROM worker_card_trust_states
             WHERE trust_tier = 'scheduled'",
        )
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(crate::store::AdminF1F2VitalsCounts {
            quarantined_tasks_count: task_row.try_get::<i64, _>("quarantined_cnt")?.max(0) as u64,
            conflicted_tasks_count: task_row.try_get::<i64, _>("conflicted_cnt")?.max(0) as u64,
            scheduled_worker_cards_count: sched_row.try_get::<i64, _>("scheduled_cnt")?.max(0)
                as u64,
        })
    }

    pub(super) async fn list_admin_worker_cards_impl(
        &self,
        filter: &crate::store::AdminWorkerCardsFilter,
    ) -> Result<Vec<crate::store::AdminWorkerCardSummary>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let limit = filter.limit.clamp(1, 200) as i64;
        let rows = sqlx::query(
            "SELECT c.card_id, c.tenant_id, c.slug, c.version_seq, c.card_digest,
                    c.model_pin, c.status, c.schedule_eligible, c.created_at
             FROM worker_cards c
             WHERE ($1::text IS NULL OR c.tenant_id = $1)
               AND ($2::text IS NULL OR c.status = $2)
               AND ($3::text IS NULL OR EXISTS (
                   SELECT 1 FROM worker_card_trust_states t
                   WHERE t.tenant_id = c.tenant_id
                     AND t.card_digest = c.card_digest
                     AND t.trust_tier = $3
               ))
             ORDER BY c.created_at DESC
             LIMIT $4",
        )
        .bind(&filter.tenant_id)
        .bind(&filter.status)
        .bind(&filter.trust_tier)
        .bind(limit)
        .fetch_all(&mut *tx)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            let tenant_str: String = row.try_get("tenant_id")?;
            let digest_str: String = row.try_get("card_digest")?;
            let t_rows = sqlx::query(
                "SELECT action_risk_class, trust_tier
                 FROM worker_card_trust_states
                 WHERE tenant_id = $1 AND card_digest = $2",
            )
            .bind(&tenant_str)
            .bind(&digest_str)
            .fetch_all(&mut *tx)
            .await?;
            let mut trust_tiers = std::collections::BTreeMap::new();
            for tr in t_rows {
                trust_tiers.insert(
                    tr.try_get::<String, _>("action_risk_class")?,
                    tr.try_get::<String, _>("trust_tier")?,
                );
            }
            out.push(crate::store::AdminWorkerCardSummary {
                card_id: orbit_core::WorkerCardId::from_uuid(parse_uuid_str(
                    &row.try_get::<String, _>("card_id")?,
                )?),
                tenant_id: TenantId::new(tenant_str)?,
                slug: row.try_get("slug")?,
                version_seq: row.try_get::<i64, _>("version_seq")?.max(0) as u64,
                card_digest: orbit_core::ContentDigest::new(digest_str)?,
                model_pin: row.try_get("model_pin")?,
                status: row.try_get("status")?,
                schedule_eligible: row.try_get::<bool, _>("schedule_eligible")?,
                trust_tiers,
                created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
            });
        }
        tx.commit().await?;
        Ok(out)
    }

    pub(super) async fn force_quarantine_worker_card_impl(
        &self,
        card_id: orbit_core::WorkerCardId,
        actor: &str,
        reason: &str,
        now: OffsetDateTime,
    ) -> Result<Option<(crate::store::AdminWorkerCardSummary, usize)>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let card_row = sqlx::query(
            "SELECT card_id, tenant_id, slug, version_seq, card_digest,
                    model_pin, status, schedule_eligible, created_at
             FROM worker_cards
             WHERE card_id = $1",
        )
        .bind(card_id.to_string())
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = card_row else {
            tx.commit().await?;
            return Ok(None);
        };
        let tenant_str: String = row.try_get("tenant_id")?;
        let digest_str: String = row.try_get("card_digest")?;
        let now_str = format_ts(now)?;

        let existing_states = sqlx::query(
            "SELECT action_risk_class, trust_tier
             FROM worker_card_trust_states
             WHERE tenant_id = $1 AND card_digest = $2
             FOR UPDATE",
        )
        .bind(&tenant_str)
        .bind(&digest_str)
        .fetch_all(&mut *tx)
        .await?;

        let mut prior_by_risk = std::collections::BTreeMap::new();
        for sr in existing_states {
            prior_by_risk.insert(
                sr.try_get::<String, _>("action_risk_class")?,
                sr.try_get::<String, _>("trust_tier")?,
            );
        }
        let risks: Vec<String> = if prior_by_risk.is_empty() {
            orbit_core::ActionRiskClass::ALL
                .iter()
                .map(|r| r.as_str().to_string())
                .collect()
        } else {
            prior_by_risk.keys().cloned().collect()
        };

        let mut trust_tiers = std::collections::BTreeMap::new();
        for risk in &risks {
            let from_tier = prior_by_risk
                .get(risk)
                .cloned()
                .unwrap_or_else(|| "manual".to_string());
            sqlx::query(
                "INSERT INTO worker_card_trust_states (
                     tenant_id, card_digest, action_risk_class, trust_tier,
                     evidence_window_reset_at, updated_by, updated_at
                 ) VALUES ($1, $2, $3, 'quarantined', $4, $5, $4)
                 ON CONFLICT(tenant_id, card_digest, action_risk_class) DO UPDATE SET
                     trust_tier = 'quarantined',
                     evidence_window_reset_at = EXCLUDED.evidence_window_reset_at,
                     updated_by = EXCLUDED.updated_by,
                     updated_at = EXCLUDED.updated_at",
            )
            .bind(&tenant_str)
            .bind(&digest_str)
            .bind(risk)
            .bind(&now_str)
            .bind(actor)
            .execute(&mut *tx)
            .await?;

            sqlx::query(
                "INSERT INTO trust_tier_audit_log (
                     audit_id, tenant_id, card_digest, action_risk_class,
                     from_tier, to_tier, trigger_kind, actor, reason,
                     evidence_window_reset_at, created_at
                 ) VALUES ($1, $2, $3, $4, $5, 'quarantined', 'admin_force_quarantine', $6, $7, $8, $8)",
            )
            .bind(uuid::Uuid::new_v4().to_string())
            .bind(&tenant_str)
            .bind(&digest_str)
            .bind(risk)
            .bind(&from_tier)
            .bind(actor)
            .bind(reason)
            .bind(&now_str)
            .execute(&mut *tx)
            .await?;
            trust_tiers.insert(risk.clone(), "quarantined".to_string());
        }

        let count = risks.len();
        tx.commit().await?;
        Ok(Some((
            crate::store::AdminWorkerCardSummary {
                card_id: orbit_core::WorkerCardId::from_uuid(parse_uuid_str(
                    &row.try_get::<String, _>("card_id")?,
                )?),
                tenant_id: TenantId::new(tenant_str)?,
                slug: row.try_get("slug")?,
                version_seq: row.try_get::<i64, _>("version_seq")?.max(0) as u64,
                card_digest: orbit_core::ContentDigest::new(digest_str)?,
                model_pin: row.try_get("model_pin")?,
                status: row.try_get("status")?,
                schedule_eligible: row.try_get::<bool, _>("schedule_eligible")?,
                trust_tiers,
                created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
            },
            count,
        )))
    }
}

fn row_to_webhook_delivery_pg(
    row: &sqlx::postgres::PgRow,
) -> Result<orbit_core::PaymentWebhookDelivery, StateError> {
    let provider_str: String = row.try_get("provider")?;
    let status_str: String = row.try_get("status")?;
    let payload_str: String = row.try_get("payload_sanitized_json")?;
    let last_replayed: Option<String> = row.try_get("last_replayed_at")?;
    Ok(orbit_core::PaymentWebhookDelivery {
        delivery_id: row.try_get("delivery_id")?,
        provider: orbit_core::PaymentProvider::parse(&provider_str)?,
        event_type: row.try_get("event_type")?,
        external_payment_id: row.try_get("external_payment_id")?,
        external_ref: row.try_get("external_ref")?,
        tenant_id: row.try_get("tenant_id")?,
        currency: row.try_get("currency")?,
        amount_minor_units: row.try_get("amount_minor_units")?,
        computed_nano_usd: row.try_get("computed_nano_usd")?,
        signature_verified: row.try_get("signature_verified")?,
        status: orbit_core::WebhookDeliveryStatus::parse(&status_str)?,
        error_message: row.try_get("error_message")?,
        payload_sanitized_json: serde_json::from_str(&payload_str)?,
        replay_count: row.try_get::<i32, _>("replay_count")?.max(0) as u32,
        created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
        last_replayed_at: last_replayed.as_deref().map(parse_ts).transpose()?,
    })
}

fn row_to_enterprise_lead_pg(
    row: &sqlx::postgres::PgRow,
) -> Result<orbit_core::EnterpriseLead, StateError> {
    let model_str: String = row.try_get("deployment_model")?;
    let status_str: String = row.try_get("status")?;
    let compliance_str: String = row.try_get("compliance_needs_json")?;
    Ok(orbit_core::EnterpriseLead {
        lead_id: row.try_get("lead_id")?,
        company_name: row.try_get("company_name")?,
        contact_name: row.try_get("contact_name")?,
        email: row.try_get("email")?,
        deployment_model: orbit_core::EnterpriseDeploymentModel::parse(&model_str)?,
        estimated_agents: row
            .try_get::<Option<i32>, _>("estimated_agents")?
            .map(|v| v.max(0) as u32),
        compliance_needs: serde_json::from_str(&compliance_str)?,
        notes: row.try_get("notes")?,
        status: orbit_core::EnterpriseLeadStatus::parse(&status_str)?,
        assigned_tenant_id: row.try_get("assigned_tenant_id")?,
        created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
        updated_at: parse_ts(&row.try_get::<String, _>("updated_at")?)?,
    })
}

fn row_to_enterprise_license_pg(
    row: &sqlx::postgres::PgRow,
) -> Result<orbit_core::EnterpriseLicenseRecord, StateError> {
    let status_str: String = row.try_get("status")?;
    let features_str: String = row.try_get("features_json")?;
    let eula_str: Option<String> = row.try_get("eula_accepted_at")?;
    Ok(orbit_core::EnterpriseLicenseRecord {
        registry_id: row.try_get("registry_id")?,
        license_id: row.try_get("license_id")?,
        kid: row.try_get("kid")?,
        subject: row.try_get("subject")?,
        tier: row.try_get("tier")?,
        status: orbit_core::EnterpriseLicenseStatus::parse(&status_str)?,
        issued_at: parse_ts(&row.try_get::<String, _>("issued_at")?)?,
        expires_at: parse_ts(&row.try_get::<String, _>("expires_at")?)?,
        grace_hours: row.try_get::<i32, _>("grace_hours")?.max(0) as u32,
        max_tenants: row
            .try_get::<Option<i32>, _>("max_tenants")?
            .map(|v| v.max(0) as u32),
        max_concurrent_tasks: row
            .try_get::<Option<i32>, _>("max_concurrent_tasks")?
            .map(|v| v.max(0) as u32),
        features: serde_json::from_str(&features_str)?,
        deployment_binding: row.try_get("deployment_binding")?,
        max_orbit_version: row.try_get("max_orbit_version")?,
        ghcr_pull_token_issued: row.try_get("ghcr_pull_token_issued")?,
        eula_accepted_at: eula_str.as_deref().map(parse_ts).transpose()?,
        notes: row.try_get("notes")?,
        created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
        updated_at: parse_ts(&row.try_get::<String, _>("updated_at")?)?,
    })
}
