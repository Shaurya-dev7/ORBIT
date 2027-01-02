//! PostgreSQL 17 implementation of God-Mode v2 storage methods.
//! All cross-tenant admin/public/telemetry queries run strictly inside `begin_system_tx()`
//! (`SET LOCAL orbit.bypass_rls = '1'`). Zero bare `&self.pool` calls.

use orbit_core::{
    ErrorGroupRecord, ErrorSampleRecord, IpAccessRuleRecord, RateLimitEventRecord,
    SupportTicketRecord, TenantFeatureFlagRecord, TenantId, TenantNoticeRecord,
    TenantRateLimitOverrideRecord, MAX_ERROR_SAMPLES_PER_GROUP,
};
use sqlx::{postgres::PgRow, Postgres, QueryBuilder, Row};
use time::{Duration as TimeDuration, OffsetDateTime};

use super::{format_ts as fmt_ts, parse_ts, PostgresStore};
use crate::error::StateError;
use crate::store::{
    AdminAnomaliesSnapshot, ErrorGroupFilter, RateLimitEventFilter, RecordErrorOccurrenceParams,
    SupportTicketFilter, UpdateSupportTicketParams,
};

fn row_to_pg_ticket(r: &PgRow) -> Result<SupportTicketRecord, StateError> {
    let meta_raw: String = r.try_get("metadata_json")?;
    let resolved_at: Option<String> = r.try_get("resolved_at")?;
    Ok(SupportTicketRecord {
        ticket_id: r.try_get("ticket_id")?,
        tenant_id: r.try_get("tenant_id")?,
        user_email: r.try_get("user_email")?,
        user_name: r.try_get("user_name")?,
        source: r.try_get("source")?,
        category: r.try_get("category")?,
        severity: r.try_get("severity")?,
        status: r.try_get("status")?,
        subject: r.try_get("subject")?,
        description: r.try_get("description")?,
        page_url: r.try_get("page_url")?,
        app_version: r.try_get("app_version")?,
        request_id: r.try_get("request_id")?,
        task_id: r.try_get("task_id")?,
        metadata_json: serde_json::from_str(&meta_raw).unwrap_or_else(|_| serde_json::json!({})),
        admin_notes: r.try_get("admin_notes")?,
        resolution_note: r.try_get("resolution_note")?,
        resolved_by: r.try_get("resolved_by")?,
        created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
        updated_at: parse_ts(&r.try_get::<String, _>("updated_at")?)?,
        resolved_at: resolved_at.as_deref().map(parse_ts).transpose()?,
    })
}

fn row_to_pg_error_group(r: &PgRow) -> Result<ErrorGroupRecord, StateError> {
    let resolved_at: Option<String> = r.try_get("resolved_at")?;
    Ok(ErrorGroupRecord {
        fingerprint: r.try_get("fingerprint")?,
        source: r.try_get("source")?,
        error_code: r.try_get("error_code")?,
        http_status: r.try_get("http_status")?,
        route: r.try_get("route")?,
        title: r.try_get("title")?,
        status: r.try_get("status")?,
        occurrence_count: r.try_get("occurrence_count")?,
        affected_tenants_count: r.try_get("affected_tenants_count")?,
        first_seen_at: parse_ts(&r.try_get::<String, _>("first_seen_at")?)?,
        last_seen_at: parse_ts(&r.try_get::<String, _>("last_seen_at")?)?,
        last_tenant_id: r.try_get("last_tenant_id")?,
        last_request_id: r.try_get("last_request_id")?,
        last_task_id: r.try_get("last_task_id")?,
        admin_notes: r.try_get("admin_notes")?,
        resolved_at: resolved_at.as_deref().map(parse_ts).transpose()?,
    })
}

fn row_to_pg_error_sample(r: &PgRow) -> Result<ErrorSampleRecord, StateError> {
    let ctx_raw: String = r.try_get("context_json")?;
    Ok(ErrorSampleRecord {
        sample_id: r.try_get("sample_id")?,
        fingerprint: r.try_get("fingerprint")?,
        tenant_id: r.try_get("tenant_id")?,
        request_id: r.try_get("request_id")?,
        task_id: r.try_get("task_id")?,
        http_status: r.try_get("http_status")?,
        route: r.try_get("route")?,
        message: r.try_get("message")?,
        redacted_stack: r.try_get("redacted_stack")?,
        context_json: serde_json::from_str(&ctx_raw).unwrap_or_else(|_| serde_json::json!({})),
        occurred_at: parse_ts(&r.try_get::<String, _>("occurred_at")?)?,
    })
}

fn row_to_pg_rate_limit_event(r: &PgRow) -> Result<RateLimitEventRecord, StateError> {
    Ok(RateLimitEventRecord {
        event_id: r.try_get("event_id")?,
        tenant_id: r.try_get("tenant_id")?,
        api_key_prefix: r.try_get("api_key_prefix")?,
        client_ip: r.try_get("client_ip")?,
        route: r.try_get("route")?,
        limit_kind: r.try_get("limit_kind")?,
        observed_value: r.try_get("observed_value")?,
        limit_value: r.try_get("limit_value")?,
        retry_after_secs: r.try_get("retry_after_secs")?,
        http_status: r.try_get("http_status")?,
        occurred_at: parse_ts(&r.try_get::<String, _>("occurred_at")?)?,
    })
}

fn row_to_pg_override(r: &PgRow) -> Result<TenantRateLimitOverrideRecord, StateError> {
    let exp: Option<String> = r.try_get("expires_at")?;
    Ok(TenantRateLimitOverrideRecord {
        tenant_id: r.try_get("tenant_id")?,
        rpm_limit: r.try_get("rpm_limit")?,
        burst_limit: r.try_get("burst_limit")?,
        max_concurrent_tasks_override: r.try_get("max_concurrent_tasks_override")?,
        daily_spend_cap_override_nano_usd: r.try_get("daily_spend_cap_override_nano_usd")?,
        bypass_rate_limit: r.try_get("bypass_rate_limit")?,
        reason: r.try_get("reason")?,
        updated_by: r.try_get("updated_by")?,
        expires_at: exp.as_deref().map(parse_ts).transpose()?,
        updated_at: parse_ts(&r.try_get::<String, _>("updated_at")?)?,
    })
}

fn row_to_pg_ip_rule(r: &PgRow) -> Result<IpAccessRuleRecord, StateError> {
    let exp: Option<String> = r.try_get("expires_at")?;
    Ok(IpAccessRuleRecord {
        rule_id: r.try_get("rule_id")?,
        ip_or_cidr: r.try_get("ip_or_cidr")?,
        action: r.try_get("action")?,
        reason: r.try_get("reason")?,
        created_by: r.try_get("created_by")?,
        expires_at: exp.as_deref().map(parse_ts).transpose()?,
        created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
    })
}

fn row_to_pg_flag(r: &PgRow) -> Result<TenantFeatureFlagRecord, StateError> {
    Ok(TenantFeatureFlagRecord {
        tenant_id: r.try_get("tenant_id")?,
        flag_key: r.try_get("flag_key")?,
        enabled: r.try_get("enabled")?,
        reason: r.try_get("reason")?,
        updated_by: r.try_get("updated_by")?,
        updated_at: parse_ts(&r.try_get::<String, _>("updated_at")?)?,
    })
}

fn row_to_pg_notice(r: &PgRow) -> Result<TenantNoticeRecord, StateError> {
    let exp: Option<String> = r.try_get("expires_at")?;
    Ok(TenantNoticeRecord {
        notice_id: r.try_get("notice_id")?,
        target_scope: r.try_get("target_scope")?,
        target_tenant_id: r.try_get("target_tenant_id")?,
        level: r.try_get("level")?,
        title: r.try_get("title")?,
        message: r.try_get("message")?,
        cta_label: r.try_get("cta_label")?,
        cta_url: r.try_get("cta_url")?,
        active: r.try_get("active")?,
        expires_at: exp.as_deref().map(parse_ts).transpose()?,
        created_by: r.try_get("created_by")?,
        created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
    })
}

impl PostgresStore {
    pub(super) async fn create_support_ticket_impl(
        &self,
        t: &SupportTicketRecord,
    ) -> Result<SupportTicketRecord, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let meta = serde_json::to_string(&t.metadata_json)?;
        sqlx::query(
            "INSERT INTO support_tickets (
                ticket_id, tenant_id, user_email, user_name, source, category, severity, status,
                subject, description, page_url, app_version, request_id, task_id, metadata_json,
                admin_notes, resolution_note, resolved_by, created_at, updated_at, resolved_at
            ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21)",
        )
        .bind(&t.ticket_id)
        .bind(&t.tenant_id)
        .bind(&t.user_email)
        .bind(&t.user_name)
        .bind(&t.source)
        .bind(&t.category)
        .bind(&t.severity)
        .bind(&t.status)
        .bind(&t.subject)
        .bind(&t.description)
        .bind(&t.page_url)
        .bind(&t.app_version)
        .bind(&t.request_id)
        .bind(&t.task_id)
        .bind(meta)
        .bind(&t.admin_notes)
        .bind(&t.resolution_note)
        .bind(&t.resolved_by)
        .bind(fmt_ts(t.created_at)?)
        .bind(fmt_ts(t.updated_at)?)
        .bind(t.resolved_at.map(fmt_ts).transpose()?)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(t.clone())
    }

    pub(super) async fn get_support_ticket_impl(
        &self,
        ticket_id: &str,
    ) -> Result<Option<SupportTicketRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query("SELECT * FROM support_tickets WHERE ticket_id = $1")
            .bind(ticket_id)
            .fetch_optional(&mut *tx)
            .await?;
        tx.commit().await?;
        row.as_ref().map(row_to_pg_ticket).transpose()
    }

    pub(super) async fn list_support_tickets_impl(
        &self,
        filter: &SupportTicketFilter,
    ) -> Result<(Vec<SupportTicketRecord>, u64), StateError> {
        let mut tx = self.begin_system_tx().await?;
        let mut count_qb: QueryBuilder<Postgres> =
            QueryBuilder::new("SELECT COUNT(*) FROM support_tickets WHERE 1=1");
        let mut qb: QueryBuilder<Postgres> =
            QueryBuilder::new("SELECT * FROM support_tickets WHERE 1=1");
        for q in [&mut count_qb, &mut qb] {
            if let Some(st) = filter.status.as_deref().filter(|s| !s.is_empty()) {
                q.push(" AND status = ").push_bind(st);
            }
            if let Some(cat) = filter.category.as_deref().filter(|s| !s.is_empty()) {
                q.push(" AND category = ").push_bind(cat);
            }
            if let Some(sev) = filter.severity.as_deref().filter(|s| !s.is_empty()) {
                q.push(" AND severity = ").push_bind(sev);
            }
            if let Some(tid) = filter.tenant_id.as_deref().filter(|s| !s.is_empty()) {
                q.push(" AND tenant_id = ").push_bind(tid);
            }
            if let Some(s) = filter.search.as_deref().filter(|s| !s.trim().is_empty()) {
                let pat = format!("%{}%", s.trim().to_ascii_lowercase());
                q.push(" AND (LOWER(subject) LIKE ")
                    .push_bind(pat.clone())
                    .push(" OR LOWER(user_email) LIKE ")
                    .push_bind(pat.clone())
                    .push(" OR LOWER(description) LIKE ")
                    .push_bind(pat)
                    .push(")");
            }
        }
        let total: i64 = count_qb.build_query_scalar().fetch_one(&mut *tx).await?;
        qb.push(" ORDER BY created_at DESC LIMIT ")
            .push_bind(filter.limit.clamp(1, 200) as i64)
            .push(" OFFSET ")
            .push_bind(filter.offset as i64);
        let rows = qb.build().fetch_all(&mut *tx).await?;
        tx.commit().await?;
        let items = rows
            .iter()
            .map(row_to_pg_ticket)
            .collect::<Result<Vec<_>, _>>()?;
        Ok((items, total.max(0) as u64))
    }

    pub(super) async fn update_support_ticket_impl(
        &self,
        ticket_id: &str,
        patch: &UpdateSupportTicketParams,
    ) -> Result<Option<SupportTicketRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let Some(row) =
            sqlx::query("SELECT * FROM support_tickets WHERE ticket_id = $1 FOR UPDATE")
                .bind(ticket_id)
                .fetch_optional(&mut *tx)
                .await?
        else {
            return Ok(None);
        };
        let mut rec = row_to_pg_ticket(&row)?;
        if let Some(st) = &patch.status {
            rec.status = st.clone();
            if matches!(st.as_str(), "resolved" | "wont_fix") {
                rec.resolved_at = Some(patch.now);
                rec.resolved_by = patch.resolved_by.clone();
            } else {
                rec.resolved_at = None;
                rec.resolved_by = None;
            }
        }
        if let Some(sev) = &patch.severity {
            rec.severity = sev.clone();
        }
        if let Some(notes) = &patch.admin_notes {
            rec.admin_notes = Some(notes.clone());
        }
        if let Some(res_note) = &patch.resolution_note {
            rec.resolution_note = Some(res_note.clone());
        }
        rec.updated_at = patch.now;
        sqlx::query(
            "UPDATE support_tickets SET
                status = $1, severity = $2, admin_notes = $3, resolution_note = $4,
                resolved_by = $5, updated_at = $6, resolved_at = $7
             WHERE ticket_id = $8",
        )
        .bind(&rec.status)
        .bind(&rec.severity)
        .bind(&rec.admin_notes)
        .bind(&rec.resolution_note)
        .bind(&rec.resolved_by)
        .bind(fmt_ts(rec.updated_at)?)
        .bind(rec.resolved_at.map(fmt_ts).transpose()?)
        .bind(ticket_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(rec))
    }

    pub(super) async fn record_error_occurrence_impl(
        &self,
        p: &RecordErrorOccurrenceParams,
    ) -> Result<ErrorGroupRecord, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let ts = fmt_ts(p.occurred_at)?;
        let ctx_str = serde_json::to_string(&p.context_json)?;

        let existing = sqlx::query(
            "SELECT status FROM platform_error_groups WHERE fingerprint = $1 FOR UPDATE",
        )
        .bind(&p.fingerprint)
        .fetch_optional(&mut *tx)
        .await?;

        if let Some(row) = existing {
            let prev_status: String = row.try_get("status")?;
            let next_status = if prev_status == "resolved" {
                "regression".to_string()
            } else {
                prev_status
            };
            sqlx::query(
                "INSERT INTO platform_error_samples (
                    sample_id, fingerprint, tenant_id, request_id, task_id, http_status,
                    route, message, redacted_stack, context_json, occurred_at
                ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
            )
            .bind(&p.sample_id)
            .bind(&p.fingerprint)
            .bind(&p.tenant_id)
            .bind(&p.request_id)
            .bind(&p.task_id)
            .bind(p.http_status)
            .bind(&p.route)
            .bind(&p.message)
            .bind(&p.redacted_stack)
            .bind(ctx_str)
            .bind(&ts)
            .execute(&mut *tx)
            .await?;

            sqlx::query(
                "DELETE FROM platform_error_samples
                 WHERE fingerprint = $1 AND sample_id NOT IN (
                     SELECT sample_id FROM platform_error_samples
                     WHERE fingerprint = $1
                     ORDER BY occurred_at DESC
                     LIMIT $2
                 )",
            )
            .bind(&p.fingerprint)
            .bind(MAX_ERROR_SAMPLES_PER_GROUP as i64)
            .execute(&mut *tx)
            .await?;

            let tenant_count: i64 = sqlx::query_scalar(
                "SELECT COUNT(DISTINCT tenant_id) FROM platform_error_samples
                 WHERE fingerprint = $1 AND tenant_id IS NOT NULL AND tenant_id <> ''",
            )
            .bind(&p.fingerprint)
            .fetch_one(&mut *tx)
            .await?;

            sqlx::query(
                "UPDATE platform_error_groups SET
                    status = $1,
                    occurrence_count = occurrence_count + 1,
                    affected_tenants_count = $2,
                    last_seen_at = $3,
                    last_tenant_id = COALESCE($4, last_tenant_id),
                    last_request_id = COALESCE($5, last_request_id),
                    last_task_id = COALESCE($6, last_task_id),
                    resolved_at = CASE WHEN $1 = 'regression' THEN NULL ELSE resolved_at END
                 WHERE fingerprint = $7",
            )
            .bind(&next_status)
            .bind(tenant_count)
            .bind(&ts)
            .bind(&p.tenant_id)
            .bind(&p.request_id)
            .bind(&p.task_id)
            .bind(&p.fingerprint)
            .execute(&mut *tx)
            .await?;
        } else {
            let initial_tenants = i64::from(p.tenant_id.as_deref().is_some_and(|s| !s.is_empty()));
            sqlx::query(
                "INSERT INTO platform_error_groups (
                    fingerprint, source, error_code, http_status, route, title, status,
                    occurrence_count, affected_tenants_count, first_seen_at, last_seen_at,
                    last_tenant_id, last_request_id, last_task_id
                ) VALUES ($1,$2,$3,$4,$5,$6,'open',1,$7,$8,$8,$9,$10,$11)
                ON CONFLICT (fingerprint) DO UPDATE SET
                    occurrence_count = platform_error_groups.occurrence_count + 1,
                    status = CASE WHEN platform_error_groups.status = 'resolved' THEN 'regression' ELSE platform_error_groups.status END,
                    last_seen_at = EXCLUDED.last_seen_at",
            )
            .bind(&p.fingerprint)
            .bind(&p.source)
            .bind(&p.error_code)
            .bind(p.http_status)
            .bind(&p.route)
            .bind(&p.title)
            .bind(initial_tenants)
            .bind(&ts)
            .bind(&p.tenant_id)
            .bind(&p.request_id)
            .bind(&p.task_id)
            .execute(&mut *tx)
            .await?;

            sqlx::query(
                "INSERT INTO platform_error_samples (
                    sample_id, fingerprint, tenant_id, request_id, task_id, http_status,
                    route, message, redacted_stack, context_json, occurred_at
                ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
            )
            .bind(&p.sample_id)
            .bind(&p.fingerprint)
            .bind(&p.tenant_id)
            .bind(&p.request_id)
            .bind(&p.task_id)
            .bind(p.http_status)
            .bind(&p.route)
            .bind(&p.message)
            .bind(&p.redacted_stack)
            .bind(ctx_str)
            .bind(&ts)
            .execute(&mut *tx)
            .await?;
        }

        let updated = sqlx::query("SELECT * FROM platform_error_groups WHERE fingerprint = $1")
            .bind(&p.fingerprint)
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        row_to_pg_error_group(&updated)
    }

    pub(super) async fn list_error_groups_impl(
        &self,
        filter: &ErrorGroupFilter,
    ) -> Result<(Vec<ErrorGroupRecord>, u64), StateError> {
        let mut tx = self.begin_system_tx().await?;
        let mut count_qb: QueryBuilder<Postgres> =
            QueryBuilder::new("SELECT COUNT(*) FROM platform_error_groups WHERE 1=1");
        let mut qb: QueryBuilder<Postgres> =
            QueryBuilder::new("SELECT * FROM platform_error_groups WHERE 1=1");
        for q in [&mut count_qb, &mut qb] {
            if let Some(st) = filter.status.as_deref().filter(|s| !s.is_empty()) {
                q.push(" AND status = ").push_bind(st);
            }
            if let Some(src) = filter.source.as_deref().filter(|s| !s.is_empty()) {
                q.push(" AND source = ").push_bind(src);
            }
            if let Some(tid) = filter.tenant_id.as_deref().filter(|s| !s.is_empty()) {
                q.push(" AND last_tenant_id = ").push_bind(tid);
            }
            if let Some(s) = filter.search.as_deref().filter(|s| !s.trim().is_empty()) {
                let pat = format!("%{}%", s.trim().to_ascii_lowercase());
                q.push(" AND (LOWER(title) LIKE ")
                    .push_bind(pat.clone())
                    .push(" OR LOWER(error_code) LIKE ")
                    .push_bind(pat.clone())
                    .push(" OR LOWER(COALESCE(route,'')) LIKE ")
                    .push_bind(pat)
                    .push(")");
            }
        }
        let total: i64 = count_qb.build_query_scalar().fetch_one(&mut *tx).await?;
        qb.push(" ORDER BY last_seen_at DESC LIMIT ")
            .push_bind(filter.limit.clamp(1, 200) as i64)
            .push(" OFFSET ")
            .push_bind(filter.offset as i64);
        let rows = qb.build().fetch_all(&mut *tx).await?;
        tx.commit().await?;
        let groups = rows
            .iter()
            .map(row_to_pg_error_group)
            .collect::<Result<Vec<_>, _>>()?;
        Ok((groups, total.max(0) as u64))
    }

    pub(super) async fn get_error_group_with_samples_impl(
        &self,
        fingerprint: &str,
        sample_limit: usize,
    ) -> Result<Option<(ErrorGroupRecord, Vec<ErrorSampleRecord>)>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let Some(row) = sqlx::query("SELECT * FROM platform_error_groups WHERE fingerprint = $1")
            .bind(fingerprint)
            .fetch_optional(&mut *tx)
            .await?
        else {
            return Ok(None);
        };
        let group = row_to_pg_error_group(&row)?;
        let srows = sqlx::query(
            "SELECT * FROM platform_error_samples WHERE fingerprint = $1 ORDER BY occurred_at DESC LIMIT $2",
        )
        .bind(fingerprint)
        .bind(sample_limit.clamp(1, 100) as i64)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        let samples = srows
            .iter()
            .map(row_to_pg_error_sample)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Some((group, samples)))
    }

    pub(super) async fn list_error_samples_for_tenant_impl(
        &self,
        tenant_id: &str,
        limit: usize,
    ) -> Result<Vec<ErrorSampleRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query(
            "SELECT * FROM platform_error_samples WHERE tenant_id = $1 ORDER BY occurred_at DESC LIMIT $2",
        )
        .bind(tenant_id)
        .bind(limit.clamp(1, 100) as i64)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        rows.iter().map(row_to_pg_error_sample).collect()
    }

    pub(super) async fn update_error_group_impl(
        &self,
        fingerprint: &str,
        status: Option<&str>,
        admin_notes: Option<&str>,
        now: OffsetDateTime,
    ) -> Result<Option<ErrorGroupRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let Some(row) =
            sqlx::query("SELECT * FROM platform_error_groups WHERE fingerprint = $1 FOR UPDATE")
                .bind(fingerprint)
                .fetch_optional(&mut *tx)
                .await?
        else {
            return Ok(None);
        };
        let mut group = row_to_pg_error_group(&row)?;
        if let Some(st) = status {
            group.status = st.to_string();
            group.resolved_at = if st == "resolved" { Some(now) } else { None };
        }
        if let Some(notes) = admin_notes {
            group.admin_notes = Some(notes.to_string());
        }
        sqlx::query(
            "UPDATE platform_error_groups SET status = $1, admin_notes = $2, resolved_at = $3 WHERE fingerprint = $4",
        )
        .bind(&group.status)
        .bind(&group.admin_notes)
        .bind(group.resolved_at.map(fmt_ts).transpose()?)
        .bind(fingerprint)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(group))
    }

    pub(super) async fn record_rate_limit_event_impl(
        &self,
        ev: &RateLimitEventRecord,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO rate_limit_events (
                event_id, tenant_id, api_key_prefix, client_ip, route, limit_kind,
                observed_value, limit_value, retry_after_secs, http_status, occurred_at
            ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
        )
        .bind(&ev.event_id)
        .bind(&ev.tenant_id)
        .bind(&ev.api_key_prefix)
        .bind(&ev.client_ip)
        .bind(&ev.route)
        .bind(&ev.limit_kind)
        .bind(ev.observed_value)
        .bind(ev.limit_value)
        .bind(ev.retry_after_secs)
        .bind(ev.http_status)
        .bind(fmt_ts(ev.occurred_at)?)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn list_rate_limit_events_impl(
        &self,
        filter: &RateLimitEventFilter,
    ) -> Result<(Vec<RateLimitEventRecord>, u64), StateError> {
        let mut tx = self.begin_system_tx().await?;
        let mut count_qb: QueryBuilder<Postgres> =
            QueryBuilder::new("SELECT COUNT(*) FROM rate_limit_events WHERE 1=1");
        let mut qb: QueryBuilder<Postgres> =
            QueryBuilder::new("SELECT * FROM rate_limit_events WHERE 1=1");
        for q in [&mut count_qb, &mut qb] {
            if let Some(tid) = filter.tenant_id.as_deref().filter(|s| !s.is_empty()) {
                q.push(" AND tenant_id = ").push_bind(tid);
            }
            if let Some(k) = filter.limit_kind.as_deref().filter(|s| !s.is_empty()) {
                q.push(" AND limit_kind = ").push_bind(k);
            }
            if let Some(ip) = filter.client_ip.as_deref().filter(|s| !s.is_empty()) {
                q.push(" AND client_ip = ").push_bind(ip);
            }
        }
        let total: i64 = count_qb.build_query_scalar().fetch_one(&mut *tx).await?;
        qb.push(" ORDER BY occurred_at DESC LIMIT ")
            .push_bind(filter.limit.clamp(1, 200) as i64)
            .push(" OFFSET ")
            .push_bind(filter.offset as i64);
        let rows = qb.build().fetch_all(&mut *tx).await?;
        tx.commit().await?;
        let events = rows
            .iter()
            .map(row_to_pg_rate_limit_event)
            .collect::<Result<Vec<_>, _>>()?;
        Ok((events, total.max(0) as u64))
    }

    pub(super) async fn get_tenant_rate_limit_override_impl(
        &self,
        tenant_id: &str,
    ) -> Result<Option<TenantRateLimitOverrideRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query("SELECT * FROM tenant_rate_limit_overrides WHERE tenant_id = $1")
            .bind(tenant_id)
            .fetch_optional(&mut *tx)
            .await?;
        tx.commit().await?;
        row.as_ref().map(row_to_pg_override).transpose()
    }

    pub(super) async fn list_active_tenant_rate_limit_overrides_impl(
        &self,
        now: OffsetDateTime,
    ) -> Result<Vec<TenantRateLimitOverrideRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let now_str = fmt_ts(now)?;
        let rows = sqlx::query(
            "SELECT * FROM tenant_rate_limit_overrides WHERE expires_at IS NULL OR expires_at > $1",
        )
        .bind(now_str)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        rows.iter().map(row_to_pg_override).collect()
    }

    pub(super) async fn upsert_tenant_rate_limit_override_impl(
        &self,
        r: &TenantRateLimitOverrideRecord,
    ) -> Result<TenantRateLimitOverrideRecord, StateError> {
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO tenant_rate_limit_overrides (
                tenant_id, rpm_limit, burst_limit, max_concurrent_tasks_override,
                daily_spend_cap_override_nano_usd, bypass_rate_limit, reason, updated_by, expires_at, updated_at
            ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)
            ON CONFLICT(tenant_id) DO UPDATE SET
                rpm_limit = EXCLUDED.rpm_limit,
                burst_limit = EXCLUDED.burst_limit,
                max_concurrent_tasks_override = EXCLUDED.max_concurrent_tasks_override,
                daily_spend_cap_override_nano_usd = EXCLUDED.daily_spend_cap_override_nano_usd,
                bypass_rate_limit = EXCLUDED.bypass_rate_limit,
                reason = EXCLUDED.reason,
                updated_by = EXCLUDED.updated_by,
                expires_at = EXCLUDED.expires_at,
                updated_at = EXCLUDED.updated_at",
        )
        .bind(&r.tenant_id)
        .bind(r.rpm_limit)
        .bind(r.burst_limit)
        .bind(r.max_concurrent_tasks_override)
        .bind(r.daily_spend_cap_override_nano_usd)
        .bind(r.bypass_rate_limit)
        .bind(&r.reason)
        .bind(&r.updated_by)
        .bind(r.expires_at.map(fmt_ts).transpose()?)
        .bind(fmt_ts(r.updated_at)?)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(r.clone())
    }

    pub(super) async fn list_ip_access_rules_impl(
        &self,
    ) -> Result<Vec<IpAccessRuleRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query("SELECT * FROM ip_access_rules ORDER BY created_at DESC")
            .fetch_all(&mut *tx)
            .await?;
        tx.commit().await?;
        rows.iter().map(row_to_pg_ip_rule).collect()
    }

    pub(super) async fn create_ip_access_rule_impl(
        &self,
        r: &IpAccessRuleRecord,
    ) -> Result<IpAccessRuleRecord, StateError> {
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO ip_access_rules (
                rule_id, ip_or_cidr, action, reason, created_by, expires_at, created_at
            ) VALUES ($1,$2,$3,$4,$5,$6,$7)
            ON CONFLICT(ip_or_cidr) DO UPDATE SET
                action = EXCLUDED.action,
                reason = EXCLUDED.reason,
                created_by = EXCLUDED.created_by,
                expires_at = EXCLUDED.expires_at,
                created_at = EXCLUDED.created_at",
        )
        .bind(&r.rule_id)
        .bind(&r.ip_or_cidr)
        .bind(&r.action)
        .bind(&r.reason)
        .bind(&r.created_by)
        .bind(r.expires_at.map(fmt_ts).transpose()?)
        .bind(fmt_ts(r.created_at)?)
        .execute(&mut *tx)
        .await?;
        let saved = sqlx::query("SELECT * FROM ip_access_rules WHERE ip_or_cidr = $1")
            .bind(&r.ip_or_cidr)
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        row_to_pg_ip_rule(&saved)
    }

    pub(super) async fn delete_ip_access_rule_impl(
        &self,
        rule_id: &str,
    ) -> Result<Option<IpAccessRuleRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let Some(row) = sqlx::query("SELECT * FROM ip_access_rules WHERE rule_id = $1 FOR UPDATE")
            .bind(rule_id)
            .fetch_optional(&mut *tx)
            .await?
        else {
            return Ok(None);
        };
        let rule = row_to_pg_ip_rule(&row)?;
        sqlx::query("DELETE FROM ip_access_rules WHERE rule_id = $1")
            .bind(rule_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Some(rule))
    }

    pub(super) async fn list_tenant_feature_flags_impl(
        &self,
        tenant_id: &str,
    ) -> Result<Vec<TenantFeatureFlagRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query(
            "SELECT * FROM tenant_feature_flags WHERE tenant_id = $1 ORDER BY flag_key ASC",
        )
        .bind(tenant_id)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        rows.iter().map(row_to_pg_flag).collect()
    }

    pub(super) async fn upsert_tenant_feature_flag_impl(
        &self,
        f: &TenantFeatureFlagRecord,
    ) -> Result<TenantFeatureFlagRecord, StateError> {
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO tenant_feature_flags (tenant_id, flag_key, enabled, reason, updated_by, updated_at)
             VALUES ($1,$2,$3,$4,$5,$6)
             ON CONFLICT(tenant_id, flag_key) DO UPDATE SET
                 enabled = EXCLUDED.enabled,
                 reason = EXCLUDED.reason,
                 updated_by = EXCLUDED.updated_by,
                 updated_at = EXCLUDED.updated_at",
        )
        .bind(&f.tenant_id)
        .bind(&f.flag_key)
        .bind(f.enabled)
        .bind(&f.reason)
        .bind(&f.updated_by)
        .bind(fmt_ts(f.updated_at)?)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(f.clone())
    }

    pub(super) async fn create_tenant_notice_impl(
        &self,
        n: &TenantNoticeRecord,
    ) -> Result<TenantNoticeRecord, StateError> {
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO tenant_notices (
                notice_id, target_scope, target_tenant_id, level, title, message,
                cta_label, cta_url, active, expires_at, created_by, created_at
            ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)",
        )
        .bind(&n.notice_id)
        .bind(&n.target_scope)
        .bind(&n.target_tenant_id)
        .bind(&n.level)
        .bind(&n.title)
        .bind(&n.message)
        .bind(&n.cta_label)
        .bind(&n.cta_url)
        .bind(n.active)
        .bind(n.expires_at.map(fmt_ts).transpose()?)
        .bind(&n.created_by)
        .bind(fmt_ts(n.created_at)?)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(n.clone())
    }

    pub(super) async fn list_all_tenant_notices_impl(
        &self,
    ) -> Result<Vec<TenantNoticeRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query("SELECT * FROM tenant_notices ORDER BY created_at DESC")
            .fetch_all(&mut *tx)
            .await?;
        tx.commit().await?;
        rows.iter().map(row_to_pg_notice).collect()
    }

    pub(super) async fn update_tenant_notice_active_impl(
        &self,
        notice_id: &str,
        active: bool,
    ) -> Result<Option<TenantNoticeRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let Some(_) = sqlx::query("SELECT 1 FROM tenant_notices WHERE notice_id = $1 FOR UPDATE")
            .bind(notice_id)
            .fetch_optional(&mut *tx)
            .await?
        else {
            return Ok(None);
        };
        sqlx::query("UPDATE tenant_notices SET active = $1 WHERE notice_id = $2")
            .bind(active)
            .bind(notice_id)
            .execute(&mut *tx)
            .await?;
        let updated = sqlx::query("SELECT * FROM tenant_notices WHERE notice_id = $1")
            .bind(notice_id)
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Some(row_to_pg_notice(&updated)?))
    }

    pub(super) async fn list_effective_notices_for_tenant_impl(
        &self,
        tenant_id: &str,
        is_suspended: bool,
        is_low_balance: bool,
        now: OffsetDateTime,
    ) -> Result<Vec<TenantNoticeRecord>, StateError> {
        let tid = TenantId::new(tenant_id)?;
        let mut tx = self.begin_tenant_tx(tid.as_str()).await?;
        let now_str = fmt_ts(now)?;
        let rows = sqlx::query(
            "SELECT n.* FROM tenant_notices n
             WHERE n.active = TRUE
               AND (n.expires_at IS NULL OR n.expires_at > $1)
               AND NOT EXISTS (
                   SELECT 1 FROM tenant_notice_dismissals d
                   WHERE d.notice_id = n.notice_id AND d.tenant_id = $2
               )
               AND (
                   n.target_scope = 'all'
                   OR (n.target_scope = 'tenant' AND n.target_tenant_id = $2)
                   OR (n.target_scope = 'suspended' AND $3 = TRUE)
                   OR (n.target_scope = 'low_balance' AND $4 = TRUE)
               )
             ORDER BY n.created_at DESC",
        )
        .bind(now_str)
        .bind(tenant_id)
        .bind(is_suspended)
        .bind(is_low_balance)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        rows.iter().map(row_to_pg_notice).collect()
    }

    pub(super) async fn dismiss_tenant_notice_impl(
        &self,
        notice_id: &str,
        tenant_id: &str,
        now: OffsetDateTime,
    ) -> Result<bool, StateError> {
        let tid = TenantId::new(tenant_id)?;
        let mut tx = self.begin_tenant_tx(tid.as_str()).await?;
        let exists = sqlx::query("SELECT 1 FROM tenant_notices WHERE notice_id = $1")
            .bind(notice_id)
            .fetch_optional(&mut *tx)
            .await?;
        if exists.is_none() {
            return Ok(false);
        }
        sqlx::query(
            "INSERT INTO tenant_notice_dismissals (notice_id, tenant_id, dismissed_at)
             VALUES ($1,$2,$3)
             ON CONFLICT(notice_id, tenant_id) DO NOTHING",
        )
        .bind(notice_id)
        .bind(tenant_id)
        .bind(fmt_ts(now)?)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    pub(super) async fn get_admin_anomalies_impl(
        &self,
        window_hours: u64,
        now: OffsetDateTime,
    ) -> Result<AdminAnomaliesSnapshot, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let since = fmt_ts(now - TimeDuration::hours(window_hours.clamp(1, 720) as i64))?;

        let spend_rows = sqlx::query(
            "SELECT tenant_id, SUM(ABS(amount_nano_usd))::BIGINT AS total
             FROM tenant_credit_ledger
             WHERE amount_nano_usd < 0 AND created_at >= $1
             GROUP BY tenant_id ORDER BY total DESC LIMIT 10",
        )
        .bind(&since)
        .fetch_all(&mut *tx)
        .await?;
        let top_spending_tenants = spend_rows
            .iter()
            .filter_map(|r| {
                Some((
                    r.try_get::<String, _>("tenant_id").ok()?,
                    r.try_get::<i64, _>("total").ok()?,
                ))
            })
            .collect();

        let err_rows = sqlx::query(
            "SELECT tenant_id, COUNT(*)::BIGINT AS cnt
             FROM platform_error_samples
             WHERE tenant_id IS NOT NULL AND occurred_at >= $1
             GROUP BY tenant_id ORDER BY cnt DESC LIMIT 10",
        )
        .bind(&since)
        .fetch_all(&mut *tx)
        .await?;
        let top_erroring_tenants = err_rows
            .iter()
            .filter_map(|r| {
                Some((
                    r.try_get::<String, _>("tenant_id").ok()?,
                    r.try_get::<i64, _>("cnt").ok()?,
                ))
            })
            .collect();

        let rl_rows = sqlx::query(
            "SELECT tenant_id, COUNT(*)::BIGINT AS cnt
             FROM rate_limit_events
             WHERE tenant_id IS NOT NULL AND occurred_at >= $1
             GROUP BY tenant_id ORDER BY cnt DESC LIMIT 10",
        )
        .bind(&since)
        .fetch_all(&mut *tx)
        .await?;
        let top_rate_limited_tenants = rl_rows
            .iter()
            .filter_map(|r| {
                Some((
                    r.try_get::<String, _>("tenant_id").ok()?,
                    r.try_get::<i64, _>("cnt").ok()?,
                ))
            })
            .collect();

        let stuck_tasks_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::BIGINT FROM tasks WHERE status IN ('queued','running','paused')",
        )
        .fetch_one(&mut *tx)
        .await?;
        let conflicted_tasks_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*)::BIGINT FROM tasks WHERE status = 'conflicted'")
                .fetch_one(&mut *tx)
                .await?;
        let quarantined_tasks_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*)::BIGINT FROM tasks WHERE status = 'quarantined'")
                .fetch_one(&mut *tx)
                .await?;
        let open_regression_errors_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::BIGINT FROM platform_error_groups WHERE status = 'regression'",
        )
        .fetch_one(&mut *tx)
        .await?;
        let open_support_tickets_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::BIGINT FROM support_tickets WHERE status IN ('open','investigating')",
        )
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;

        Ok(AdminAnomaliesSnapshot {
            top_spending_tenants,
            top_erroring_tenants,
            top_rate_limited_tenants,
            stuck_tasks_count: stuck_tasks_count.max(0) as u64,
            conflicted_tasks_count: conflicted_tasks_count.max(0) as u64,
            quarantined_tasks_count: quarantined_tasks_count.max(0) as u64,
            open_regression_errors_count: open_regression_errors_count.max(0) as u64,
            open_support_tickets_count: open_support_tickets_count.max(0) as u64,
        })
    }
}
