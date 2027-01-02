//! HTTP handlers for Feature 2 Phase F2.1: Compiled, content-addressed Worker Cards.

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::{Extension, Json};
use orbit_core::{
    authorize_action, compile_worker_card, export_a2a_agent_card, AuthAction, AuthPrincipal,
    CoreError, WorkerCardId, WorkerCardManifest, WorkerCardStatus,
};
use orbit_protocol::{
    ListWorkerCardsResponse, RegisterWorkerCardRequest, RevokeWorkerCardRequest,
    ValidateWorkerCardRequest, ValidateWorkerCardResponse, WorkerCardResponse,
};
use orbit_state::{RegisterWorkerCardParams, StateError, StoredWorkerCard};
use serde::Deserialize;
use time::OffsetDateTime;
use uuid::Uuid;

use super::*;

#[derive(Debug, Default, Deserialize)]
pub struct ListWorkerCardsQuery {
    pub slug: Option<String>,
    pub status: Option<String>,
    pub limit: Option<u32>,
}

fn stored_to_response(card: StoredWorkerCard) -> WorkerCardResponse {
    WorkerCardResponse {
        card_id: card.card_id,
        tenant_id: card.tenant_id,
        slug: card.slug,
        version_seq: card.version_seq,
        card_digest: card.card_digest,
        schema_version: card.schema_version,
        harness_kind: card.harness_kind,
        model_pin: card.model_pin,
        schedule_eligible: card.schedule_eligible,
        status: card.status,
        manifest: card.manifest,
        compiled_capabilities: card.compiled_policy.capabilities,
        max_budget_nano_usd: card.compiled_policy.budget_cap_nano_usd,
        max_allowed_trust_tier_by_risk: card.compiled_policy.max_allowed_trust_tier_by_risk,
        trust_states_by_risk: card.trust_states,
        created_by: card.created_by,
        created_at: card.created_at,
        revoked_at: card.revoked_at,
        revocation_reason: card.revocation_reason,
    }
}

fn parse_manifest_input(
    manifest: Option<WorkerCardManifest>,
    manifest_yaml: Option<String>,
    rid: Option<Uuid>,
) -> Result<WorkerCardManifest, ApiError> {
    match (manifest, manifest_yaml) {
        (Some(m), None) => Ok(m),
        (None, Some(yaml)) => parse_worker_card_yaml(&yaml).map_err(|e| {
            ApiError::from_state(
                StateError::Core(CoreError::WorkerCardInvalid { reason: e }),
                rid,
            )
        }),
        (Some(_), Some(_)) => Err(ApiError::from_state(
            StateError::Core(CoreError::WorkerCardInvalid {
                reason: "provide either 'manifest' or 'manifest_yaml', not both".to_string(),
            }),
            rid,
        )),
        (None, None) => Err(ApiError::from_state(
            StateError::Core(CoreError::WorkerCardInvalid {
                reason: "either 'manifest' or 'manifest_yaml' is required".to_string(),
            }),
            rid,
        )),
    }
}

/// Minimal zero-dependency YAML subset parser for Git-versioned Worker Card manifests.
/// Accepts either full JSON strings or standard indented YAML (mappings, sequences, scalars,
/// quoted strings, comments, booleans, integers, and inline JSON arrays/objects).
fn parse_worker_card_yaml(input: &str) -> Result<WorkerCardManifest, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("manifest_yaml is empty".to_string());
    }
    if trimmed.starts_with('{') {
        return serde_json::from_str(trimmed).map_err(|e| format!("invalid JSON manifest: {e}"));
    }

    let mut lines: Vec<(usize, &str)> = Vec::new();
    for raw_line in trimmed.lines() {
        let stripped = strip_yaml_comment(raw_line);
        if stripped.trim().is_empty() || stripped.trim() == "---" {
            continue;
        }
        let indent = raw_line.chars().take_while(|c| *c == ' ').count();
        lines.push((indent, stripped.trim_end()));
    }
    let mut pos = 0usize;
    let value = parse_yaml_block(&lines, &mut pos, 0)?;
    serde_json::from_value(value).map_err(|e| format!("invalid worker card YAML schema: {e}"))
}

fn strip_yaml_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    for (idx, ch) in line.char_indices() {
        match ch {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '#' if !in_single && !in_double => return &line[..idx],
            _ => {}
        }
    }
    line
}

fn parse_yaml_block(
    lines: &[(usize, &str)],
    pos: &mut usize,
    base_indent: usize,
) -> Result<serde_json::Value, String> {
    if *pos >= lines.len() {
        return Ok(serde_json::Value::Null);
    }
    let (indent, first) = lines[*pos];
    if indent < base_indent {
        return Ok(serde_json::Value::Null);
    }
    if first.trim_start().starts_with("- ") || first.trim() == "-" {
        parse_yaml_seq(lines, pos, indent)
    } else {
        parse_yaml_map(lines, pos, indent)
    }
}

fn parse_yaml_seq(
    lines: &[(usize, &str)],
    pos: &mut usize,
    seq_indent: usize,
) -> Result<serde_json::Value, String> {
    let mut arr = Vec::new();
    while *pos < lines.len() {
        let (indent, raw) = lines[*pos];
        if indent < seq_indent {
            break;
        }
        if indent > seq_indent {
            return Err(format!("unexpected indentation near '{raw}'"));
        }
        let content = raw.trim_start();
        if !content.starts_with('-') {
            break;
        }
        let after = content[1..].trim_start();
        *pos += 1;
        if after.is_empty() {
            let item = if *pos < lines.len() && lines[*pos].0 > seq_indent {
                let child_indent = lines[*pos].0;
                parse_yaml_block(lines, pos, child_indent)?
            } else {
                serde_json::Value::Null
            };
            arr.push(item);
        } else if let Some((k, v)) = split_yaml_kv(after) {
            let mut map = serde_json::Map::new();
            let val = if v.is_empty() {
                if *pos < lines.len() && lines[*pos].0 > seq_indent {
                    let child_indent = lines[*pos].0;
                    parse_yaml_block(lines, pos, child_indent)?
                } else {
                    serde_json::Value::Null
                }
            } else {
                parse_yaml_scalar(v)?
            };
            map.insert(k.to_string(), val);
            // Collect remaining sibling keys indented deeper than the '- ' marker
            while *pos < lines.len() && lines[*pos].0 > seq_indent {
                let sub_indent = lines[*pos].0;
                let sub_raw = lines[*pos].1.trim_start();
                if sub_raw.starts_with('-') {
                    break;
                }
                let (sk, sv) = split_yaml_kv(sub_raw)
                    .ok_or_else(|| format!("expected key: value near '{sub_raw}'"))?;
                *pos += 1;
                let sval = if sv.is_empty() {
                    if *pos < lines.len() && lines[*pos].0 > sub_indent {
                        let next_indent = lines[*pos].0;
                        parse_yaml_block(lines, pos, next_indent)?
                    } else {
                        serde_json::Value::Null
                    }
                } else {
                    parse_yaml_scalar(sv)?
                };
                if map.contains_key(sk) {
                    return Err(format!("duplicate YAML key '{sk}'"));
                }
                map.insert(sk.to_string(), sval);
            }
            arr.push(serde_json::Value::Object(map));
        } else {
            arr.push(parse_yaml_scalar(after)?);
        }
    }
    Ok(serde_json::Value::Array(arr))
}

fn parse_yaml_map(
    lines: &[(usize, &str)],
    pos: &mut usize,
    map_indent: usize,
) -> Result<serde_json::Value, String> {
    let mut map = serde_json::Map::new();
    while *pos < lines.len() {
        let (indent, raw) = lines[*pos];
        if indent < map_indent {
            break;
        }
        if indent > map_indent {
            return Err(format!("unexpected indentation near '{raw}'"));
        }
        let content = raw.trim_start();
        let (key, rest) = split_yaml_kv(content)
            .ok_or_else(|| format!("expected key: value near '{content}'"))?;
        *pos += 1;
        let value = if rest.is_empty() {
            if *pos < lines.len() && lines[*pos].0 > map_indent {
                let child_indent = lines[*pos].0;
                parse_yaml_block(lines, pos, child_indent)?
            } else {
                serde_json::Value::Null
            }
        } else {
            parse_yaml_scalar(rest)?
        };
        if map.contains_key(key) {
            return Err(format!("duplicate YAML key '{key}'"));
        }
        map.insert(key.to_string(), value);
    }
    Ok(serde_json::Value::Object(map))
}

fn split_yaml_kv(s: &str) -> Option<(&str, &str)> {
    let mut in_single = false;
    let mut in_double = false;
    for (idx, ch) in s.char_indices() {
        match ch {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            ':' if !in_single && !in_double => {
                let after = &s[idx + 1..];
                if after.is_empty() || after.starts_with(' ') || after.starts_with('\t') {
                    let key = s[..idx].trim().trim_matches('"').trim_matches('\'');
                    return Some((key, after.trim()));
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_yaml_scalar(raw: &str) -> Result<serde_json::Value, String> {
    let s = raw.trim();
    if s.starts_with('&') || s.starts_with('*') || s.starts_with("<<") {
        return Err(format!("unsupported YAML anchor/alias syntax near '{s}'"));
    }
    if s.is_empty() || s == "null" || s == "~" {
        return Ok(serde_json::Value::Null);
    }
    if s == "true" {
        return Ok(serde_json::Value::Bool(true));
    }
    if s == "false" {
        return Ok(serde_json::Value::Bool(false));
    }
    if (s.starts_with('[') && s.ends_with(']')) || (s.starts_with('{') && s.ends_with('}')) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(s) {
            return Ok(v);
        }
    }
    if (s.starts_with('"') && s.ends_with('"') && s.len() >= 2)
        || (s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2)
    {
        return Ok(serde_json::Value::String(s[1..s.len() - 1].to_string()));
    }
    if let Ok(i) = s.parse::<i64>() {
        return Ok(serde_json::Value::Number(i.into()));
    }
    if let Ok(u) = s.parse::<u64>() {
        return Ok(serde_json::Value::Number(u.into()));
    }
    if let Ok(f) = s.parse::<f64>() {
        if let Some(n) = serde_json::Number::from_f64(f) {
            return Ok(serde_json::Value::Number(n));
        }
    }
    Ok(serde_json::Value::String(s.to_string()))
}

/// `POST /v1/worker-cards`
pub async fn register_worker_card(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<RegisterWorkerCardRequest>,
) -> Result<(StatusCode, Json<WorkerCardResponse>), ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ManageAgent)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let manifest = parse_manifest_input(req.manifest, req.manifest_yaml, rid)?;
    let compiled = compile_worker_card(&manifest)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let now = OffsetDateTime::now_utc();
    let (card, created) = state
        .store
        .register_worker_card_atomic(RegisterWorkerCardParams {
            card_id: WorkerCardId::from_uuid(Uuid::new_v4()),
            tenant_id: principal.tenant_id.clone(),
            manifest,
            compiled_policy: compiled,
            created_by: principal.subject,
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(stored_to_response(card))))
}

/// `POST /v1/worker-cards/validate`
pub async fn validate_worker_card_dry_run(
    State(_state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<ValidateWorkerCardRequest>,
) -> Result<(StatusCode, Json<ValidateWorkerCardResponse>), ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let manifest = parse_manifest_input(req.manifest, req.manifest_yaml, rid)?;
    let compiled = compile_worker_card(&manifest)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    Ok((
        StatusCode::OK,
        Json(ValidateWorkerCardResponse {
            valid: true,
            card_digest: compiled.card_digest,
            compiled_capabilities: compiled.capabilities,
            max_budget_nano_usd: compiled.budget_cap_nano_usd,
            max_allowed_trust_tier_by_risk: compiled.max_allowed_trust_tier_by_risk,
        }),
    ))
}

/// `GET /v1/worker-cards`
pub async fn list_worker_cards(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Query(query): Query<ListWorkerCardsQuery>,
) -> Result<(StatusCode, Json<ListWorkerCardsResponse>), ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let status = query
        .status
        .as_deref()
        .map(WorkerCardStatus::parse)
        .transpose()
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let cards = state
        .store
        .list_worker_cards_for_tenant(
            &principal.tenant_id,
            query.slug.as_deref(),
            status,
            query.limit.unwrap_or(100),
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok((
        StatusCode::OK,
        Json(ListWorkerCardsResponse {
            worker_cards: cards.into_iter().map(stored_to_response).collect(),
        }),
    ))
}

/// `GET /v1/worker-cards/{card_id}`
pub async fn get_worker_card(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(raw_card_id): Path<String>,
) -> Result<(StatusCode, Json<WorkerCardResponse>), ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let card_id = parse_worker_card_id(&raw_card_id, rid)?;
    let card = state
        .store
        .get_worker_card_by_id(&principal.tenant_id, card_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::WorkerCardNotFound {
                    card_id: card_id.to_string(),
                }),
                rid,
            )
        })?;
    Ok((StatusCode::OK, Json(stored_to_response(card))))
}

/// `POST /v1/worker-cards/{card_id}/revoke`
pub async fn revoke_worker_card(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(raw_card_id): Path<String>,
    Json(req): Json<RevokeWorkerCardRequest>,
) -> Result<(StatusCode, Json<WorkerCardResponse>), ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ApproveEffect)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let card_id = parse_worker_card_id(&raw_card_id, rid)?;
    let now = OffsetDateTime::now_utc();
    let card = state
        .store
        .revoke_worker_card_atomic(&principal.tenant_id, card_id, &req.reason, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok((StatusCode::OK, Json(stored_to_response(card))))
}

/// `GET /v1/worker-cards/{card_id}/a2a-card`
pub async fn export_worker_card_a2a(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(raw_card_id): Path<String>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let card_id = parse_worker_card_id(&raw_card_id, rid)?;
    let card = state
        .store
        .get_worker_card_by_id(&principal.tenant_id, card_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::WorkerCardNotFound {
                    card_id: card_id.to_string(),
                }),
                rid,
            )
        })?;
    // MED-4: Never reflect raw caller Host header into A2A export URLs.
    let base_url = std::env::var("ORBIT_PUBLIC_BASE_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
        .unwrap_or_else(|| "http://127.0.0.1:8080".to_string());
    let doc = export_a2a_agent_card(&card.card_id, &card.manifest, &card.card_digest, &base_url);
    Ok((StatusCode::OK, Json(doc)))
}
