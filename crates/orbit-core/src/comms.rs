//! Pure typed agent mailboxes, pub-sub topic validation, message lifecycle FSM,
//! DLQ routing, sliding-window rate limits, and workflow subtree supervision (`orbit-core`, zero I/O).

use core::fmt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::{Duration as TimeDuration, OffsetDateTime};

use crate::error::CoreError;
use crate::ids::{IdempotencyKey, MessageId, TaskId, WorkflowId};
use crate::tool::TaintState;

/// Delivery lifecycle state of an agent mailbox / pub-sub message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageStatus {
    Pending,
    Delivered,
    Acked,
    DeadLettered,
    Expired,
}

impl MessageStatus {
    /// Canonical lowercase wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Delivered => "delivered",
            Self::Acked => "acked",
            Self::DeadLettered => "dead_lettered",
            Self::Expired => "expired",
        }
    }

    /// Returns `true` if the message can no longer be delivered or acknowledged.
    #[must_use]
    pub const fn is_terminal_for_delivery(self) -> bool {
        matches!(self, Self::Acked | Self::DeadLettered | Self::Expired)
    }
}

impl fmt::Display for MessageStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Distinguishes point-to-point mailbox delivery from pub-sub topic fan-out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageDeliveryKind {
    Direct,
    Topic,
}

/// Pure, durable envelope metadata for a typed inter-agent message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageEnvelope {
    pub message_id: MessageId,
    pub workflow_id: WorkflowId,
    pub sender_task_id: TaskId,
    pub recipient_mailbox: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    pub message_type: String,
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_schema_json: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<IdempotencyKey>,
    pub taint_state: TaintState,
    pub delivery_attempts: u32,
    pub max_deliveries: u32,
    pub status: MessageStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dlq_reason: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub expires_at: Option<OffsetDateTime>,
}

impl MessageEnvelope {
    /// Checks whether `expires_at <= now` and moves non-terminal messages to `Expired` (DLQ).
    /// Returns `true` if the transition to `Expired` occurred on this check.
    pub fn expire_if_due(&mut self, now: OffsetDateTime) -> bool {
        if self.status.is_terminal_for_delivery() {
            return false;
        }
        if let Some(exp) = self.expires_at {
            if exp <= now {
                self.status = MessageStatus::Expired;
                self.dlq_reason = Some("ttl_expired".to_string());
                return true;
            }
        }
        false
    }

    /// Transitions a `Pending` message to `Delivered`, incrementing `delivery_attempts`.
    /// Rejects terminal/expired messages with [`CoreError::MessageNotDeliverable`].
    pub fn mark_delivered(&mut self, now: OffsetDateTime) -> Result<(), CoreError> {
        if self.expire_if_due(now) {
            return Err(CoreError::MessageNotDeliverable {
                message_id: self.message_id,
                status: self.status.as_str().to_string(),
            });
        }
        if self.status != MessageStatus::Pending {
            return Err(CoreError::MessageNotDeliverable {
                message_id: self.message_id,
                status: self.status.as_str().to_string(),
            });
        }
        if self.delivery_attempts >= self.max_deliveries {
            self.status = MessageStatus::DeadLettered;
            self.dlq_reason = Some("max_deliveries_exceeded".to_string());
            return Err(CoreError::MessageNotDeliverable {
                message_id: self.message_id,
                status: self.status.as_str().to_string(),
            });
        }
        self.delivery_attempts = self.delivery_attempts.saturating_add(1);
        self.status = MessageStatus::Delivered;
        Ok(())
    }

    /// Acknowledges successful processing of a message (`Delivered | Pending -> Acked`).
    pub fn ack(&mut self, now: OffsetDateTime) -> Result<(), CoreError> {
        if self.expire_if_due(now) {
            return Err(CoreError::MessageNotDeliverable {
                message_id: self.message_id,
                status: self.status.as_str().to_string(),
            });
        }
        if self.status.is_terminal_for_delivery() {
            return Err(CoreError::MessageNotDeliverable {
                message_id: self.message_id,
                status: self.status.as_str().to_string(),
            });
        }
        self.status = MessageStatus::Acked;
        Ok(())
    }

    /// Negatively acknowledges delivery. Exhausting `max_deliveries` routes directly to
    /// `DeadLettered` (`dlq_reason = "max_deliveries_exceeded"`); otherwise returns to `Pending`.
    pub fn nack(&mut self, _reason: &str, now: OffsetDateTime) -> Result<MessageStatus, CoreError> {
        if self.expire_if_due(now) {
            return Ok(self.status);
        }
        if self.status.is_terminal_for_delivery() {
            return Err(CoreError::MessageNotDeliverable {
                message_id: self.message_id,
                status: self.status.as_str().to_string(),
            });
        }
        if self.delivery_attempts >= self.max_deliveries {
            self.status = MessageStatus::DeadLettered;
            self.dlq_reason = Some("max_deliveries_exceeded".to_string());
        } else {
            self.status = MessageStatus::Pending;
        }
        Ok(self.status)
    }
}

/// Validates a mailbox identifier or pub-sub topic name (non-empty, bounded, no traversal/control chars).
pub fn validate_mailbox_or_topic_name(raw: &str, kind: &str) -> Result<(), CoreError> {
    if raw.is_empty() || raw.len() > 128 {
        return Err(CoreError::InvalidTopicOrMailbox {
            name: raw.to_string(),
            reason: format!("{kind} name must be 1..=128 bytes"),
        });
    }
    if raw.contains('\0')
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
        || raw.contains('/')
        || raw.contains('\\')
        || raw.contains("..")
        || raw.contains('*')
        || raw.starts_with('.')
        || raw.ends_with('.')
    {
        return Err(CoreError::InvalidTopicOrMailbox {
            name: raw.to_string(),
            reason: format!(
                "{kind} name contains illegal whitespace, wildcard, or path characters"
            ),
        });
    }
    Ok(())
}

/// Validates a JSON message payload against an optional JSON Schema subset (`type`, `required`, `properties`).
pub fn validate_payload_against_schema(
    payload: &Value,
    schema_json: Option<&Value>,
) -> Result<(), CoreError> {
    let Some(schema) = schema_json else {
        return Ok(());
    };
    validate_schema_node(payload, schema, "$")
}

fn validate_schema_node(val: &Value, schema: &Value, path: &str) -> Result<(), CoreError> {
    let Some(schema_obj) = schema.as_object() else {
        return Err(CoreError::MessageSchemaInvalid {
            reason: format!("schema at '{path}' must be a JSON object"),
        });
    };

    if let Some(expected_type) = schema_obj.get("type").and_then(Value::as_str) {
        let type_ok = match expected_type {
            "object" => val.is_object(),
            "array" => val.is_array(),
            "string" => val.is_string(),
            "number" => val.is_number(),
            "integer" => val.as_i64().is_some() || val.as_u64().is_some(),
            "boolean" => val.is_boolean(),
            "null" => val.is_null(),
            other => {
                return Err(CoreError::MessageSchemaInvalid {
                    reason: format!("unsupported schema type '{other}' at '{path}'"),
                });
            }
        };
        if !type_ok {
            return Err(CoreError::MessageSchemaInvalid {
                reason: format!("expected JSON type '{expected_type}' at '{path}'"),
            });
        }
    }

    if let Some(obj) = val.as_object() {
        if let Some(req_arr) = schema_obj.get("required").and_then(Value::as_array) {
            for item in req_arr {
                if let Some(req_key) = item.as_str() {
                    if !obj.contains_key(req_key) {
                        return Err(CoreError::MessageSchemaInvalid {
                            reason: format!("missing required field '{req_key}' at '{path}'"),
                        });
                    }
                }
            }
        }
        if let Some(props) = schema_obj.get("properties").and_then(Value::as_object) {
            for (k, prop_schema) in props {
                if let Some(child_val) = obj.get(k) {
                    validate_schema_node(child_val, prop_schema, &format!("{path}.{k}"))?;
                }
            }
        }
    }

    Ok(())
}

/// Pure sliding-window per-mailbox rate limiter.
///
/// Rejects sends when the number of messages recorded in `(now - window_secs, now]` is already
/// `>= max_messages_per_window`.
pub fn check_mailbox_rate_limit(
    mailbox: &str,
    recent_timestamps: &[OffsetDateTime],
    max_messages_per_window: usize,
    window_secs: i64,
    now: OffsetDateTime,
) -> Result<(), CoreError> {
    if max_messages_per_window == 0 || window_secs <= 0 {
        return Ok(());
    }
    let window_start = now - TimeDuration::seconds(window_secs);
    let in_window = recent_timestamps
        .iter()
        .filter(|&&ts| ts > window_start && ts <= now)
        .count();
    if in_window >= max_messages_per_window {
        return Err(CoreError::MailboxRateLimited {
            mailbox: mailbox.to_string(),
            limit: max_messages_per_window,
            window_secs,
        });
    }
    Ok(())
}

/// Workflow-level supervision strategy triggered upon task failure (`REQ-REC-*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SupervisionPolicy {
    /// Fail/cancel only the failed task's subtree; unrelated branches continue.
    #[default]
    IsolateFailedBranch,
    /// Terminate all remaining non-terminal tasks and fail the entire workflow.
    FailWorkflow,
    /// Restart the failed task/subtree up to `max_restarts`, subject to `INV-05`.
    RestartSubtree { max_restarts: u32 },
}

/// Pure supervision decision produced by [`evaluate_supervision`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum SupervisionDecision {
    /// Hard safety rule (`INV-05`): task holds an `OUTCOME_UNKNOWN` effect and MUST pause.
    EscalatePaused { task_id: TaskId, reason: String },
    /// Re-queue task(s) with incremented `supervision_restarts`.
    RestartTasks {
        task_ids: Vec<TaskId>,
        next_restart_count: u32,
    },
    /// Restart limit exhausted; fail the task and isolate its subtree.
    EscalateFailed {
        task_id: TaskId,
        cancel_subtree_ids: Vec<TaskId>,
        reason: String,
    },
    /// Fail only the failed task and cancel non-terminal descendants in its subtree.
    IsolateFailedBranch {
        failed_task_id: TaskId,
        cancel_subtree_ids: Vec<TaskId>,
    },
    /// Fail the task and cancel all non-terminal siblings/tasks across the workflow.
    FailWorkflow {
        failed_task_id: TaskId,
        cancel_task_ids: Vec<TaskId>,
    },
}

/// Pure workflow/subtree failure supervision evaluator enforcing `INV-05`.
#[must_use]
pub fn evaluate_supervision(
    policy: SupervisionPolicy,
    failed_task_id: TaskId,
    has_outcome_unknown_effect: bool,
    current_restarts: u32,
    subtree_task_ids: &[TaskId],
    workflow_non_terminal_ids: &[TaskId],
) -> SupervisionDecision {
    // INV-05 (No Blind Retry): NEVER auto-restart a task with an OUTCOME_UNKNOWN external side effect.
    if has_outcome_unknown_effect {
        return SupervisionDecision::EscalatePaused {
            task_id: failed_task_id,
            reason: "task holds unresolved OUTCOME_UNKNOWN external side effect (INV-05)"
                .to_string(),
        };
    }

    let cancel_subtree: Vec<TaskId> = subtree_task_ids
        .iter()
        .copied()
        .filter(|&id| id != failed_task_id)
        .collect();

    match policy {
        SupervisionPolicy::IsolateFailedBranch => SupervisionDecision::IsolateFailedBranch {
            failed_task_id,
            cancel_subtree_ids: cancel_subtree,
        },
        SupervisionPolicy::FailWorkflow => {
            let cancel_all: Vec<TaskId> = workflow_non_terminal_ids
                .iter()
                .copied()
                .filter(|&id| id != failed_task_id)
                .collect();
            SupervisionDecision::FailWorkflow {
                failed_task_id,
                cancel_task_ids: cancel_all,
            }
        }
        SupervisionPolicy::RestartSubtree { max_restarts } => {
            if current_restarts < max_restarts {
                let mut task_ids = vec![failed_task_id];
                for &tid in &cancel_subtree {
                    if !task_ids.contains(&tid) {
                        task_ids.push(tid);
                    }
                }
                SupervisionDecision::RestartTasks {
                    task_ids,
                    next_restart_count: current_restarts.saturating_add(1),
                }
            } else {
                SupervisionDecision::EscalateFailed {
                    task_id: failed_task_id,
                    cancel_subtree_ids: cancel_subtree,
                    reason: "max_supervision_restarts_exceeded".to_string(),
                }
            }
        }
    }
}
