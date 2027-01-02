//! Local execution resource details, history, timeline and recovery.

use std::path::Path;

use agent_protocol::{AgentSessionContext, AgentSessionEventCursor};
use serde::{de::DeserializeOwned, Serialize};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{Sqlite, SqlitePool, Transaction};
use talos_error::{ErrorCode, TalosError, TalosResult};

mod artifact;
pub use artifact::PublicationStart;
mod automation;
mod command_replay;
mod profile;
pub use automation::SqliteExecutionAutomationStore;
mod binding;
mod catalog;
mod dream;
mod history;
mod native_bindings;
pub use native_bindings::NativeBindingKey;
mod read;
mod recovery;
mod schema;
use catalog::session_list;
mod session_send;
mod session_title;
mod swarm;
pub use session_list::{
    PrimarySessionEntry, PrimarySessionPage, PrimarySessionState, SessionHistoryState,
    SessionListQuery, SessionPageCursor, SessionScope,
};
pub use swarm::SwarmDispatch;
pub(crate) mod supplement_merge;
pub mod timeline;
pub use command_replay::CommandReplay;
pub use profile::ProfileRetention;
mod tree;
pub use tree::ChildFilter;
mod turn;
mod usage;
pub mod work;
mod worktree;
mod worktree_switch;
pub use worktree_switch::PendingWorktreeSwitch;
mod steering;
mod write;
pub use history::ExecutionHistoryMessages;
pub use read::CancelledDispatchBoundary;
pub use session_title::ExecutionTitleText;
pub use turn::{PreparedSessionFork, RecordRange, SessionFork, TurnLog};
pub use worktree::{WorktreeBindingRow, WorktreeOperationRecord, WorktreeRemoval};

fn complete_identity(scope: &AgentSessionContext) -> bool {
    !scope.session_id.trim().is_empty()
        && !scope.workspace.user_id.trim().is_empty()
        && !scope.workspace.workspace_id.trim().is_empty()
        && scope
            .bound_agent_id
            .as_deref()
            .is_none_or(|id| !id.trim().is_empty())
}

pub const EXECUTION_ACTIVATION: &str = "PRAGMA user_version = 11;";
pub const EXECUTION_SCHEMA: &str = concat!(
    include_str!("../../../../../../conf/migrations/sqlite/0001_init.sql"),
    include_str!("../../../../../../conf/migrations/sqlite/0002_session_artifacts.sql"),
    include_str!("../../../../../../conf/migrations/sqlite/0003_swarm.sql"),
    include_str!("../../../../../../conf/migrations/sqlite/0004_session_kind.sql"),
    include_str!("../../../../../../conf/migrations/sqlite/0005_agent_teams.sql"),
    include_str!("../../../../../../conf/migrations/sqlite/0006_worktree_receipts.sql"),
    include_str!("../../../../../../conf/migrations/sqlite/0007_agent_definitions.sql"),
    include_str!("../../../../../../conf/migrations/sqlite/0008_steering.sql"),
    include_str!("../../../../../../conf/migrations/sqlite/0009_agent_avatar_material.sql"),
    include_str!("../../../../../../conf/migrations/sqlite/0010_side_chats.sql"),
    include_str!("../../../../../../conf/migrations/sqlite/0011_side_title_and_fork_context.sql"),
);

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenMode {
    ExclusiveInitializer,
    SharedJoin,
}

/// Durable execution facts shared by all local ingress adapters.
/// The control plane and execution journal share a file, never tables.
#[derive(Clone)]
pub struct SqliteExecutionStore {
    open_mode: OpenMode,
    pool: SqlitePool,
    storage: talos_storage::SqliteStorage,
    turn_log: turn::TurnLog,
    worktree_lock: std::path::PathBuf,
    cancellations: tree::Cancellations,
    terminals: tokio::sync::broadcast::Sender<talos_agent_api::AgentTurnRef>,
    session_gates: turn::events::SessionGates,
    profile_timezone: std::sync::Arc<std::sync::RwLock<String>>,
    runtime_lease: Option<std::sync::Arc<dyn Send + Sync>>,
}

fn missing_session() -> TalosError {
    TalosError::new(
        ErrorCode::SessionNotFound,
        "Execution Session does not exist.",
    )
}

#[derive(Clone, Copy)]
enum BindingCheck {
    Exact,
    History,
}
impl BindingCheck {
    fn matches(self, saved: &AgentSessionContext, requested: &AgentSessionContext) -> bool {
        match self {
            Self::Exact => saved == requested,
            Self::History => {
                saved.session_id == requested.session_id
                    && saved.session_kind == requested.session_kind
                    && saved.provider_kind == requested.provider_kind
                    && saved.bound_agent_id == requested.bound_agent_id
                    && saved.workspace.workspace_id == requested.workspace.workspace_id
                    && saved.workspace.user_id == requested.workspace.user_id
            }
        }
    }
}

impl SqliteExecutionStore {
    /// Read active Agent routes, including disabled Agents with existing Sessions.
    pub async fn agent_definitions(
        &self,
    ) -> TalosResult<Vec<(agent_protocol::AgentDefinitionCreateParams, String)>> {
        let rows = sqlx::query_as::<_, (String, String, bool, String, String, String)>(
            "SELECT agent_id,name,enabled,description,provider_kind,conversation_session_id
             FROM agents WHERE retired=0 AND system=0 AND conversation_session_id IS NOT NULL
             ORDER BY rowid",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|error| TalosError::internal_with_source("Load Agent definitions.", error))?;
        rows.into_iter()
            .map(
                |(agent_id, name, enabled, description, provider, session)| {
                    Ok((
                        agent_protocol::AgentDefinitionCreateParams {
                            agent_id,
                            name,
                            enabled,
                            description,
                            provider_kind: talos_types::AgentProviderKind::parse(&provider)?,
                        },
                        session,
                    ))
                },
            )
            .collect()
    }

    /// Retain the runtime's namespace locks across store clones and detached Turn tasks.
    pub fn with_runtime_lease(mut self, lease: std::sync::Arc<dyn Send + Sync>) -> Self {
        // Once published, even the original initializer is a runtime writer;
        // another process can now join it. Whole-store repair is no longer safe.
        self.open_mode = OpenMode::SharedJoin;
        self.runtime_lease = Some(lease);
        self
    }

    pub fn set_profile_timezone(&self, timezone: &str) -> TalosResult<()> {
        timezone.parse::<chrono_tz::Tz>().map_err(|error| {
            TalosError::internal_with_source("Invalid execution usage timezone.", error)
        })?;
        *self
            .profile_timezone
            .write()
            .expect("Execution usage timezone") = timezone.into();
        Ok(())
    }

    pub fn profile_store(&self) -> crate::profile::SqliteProfileStore {
        crate::profile::SqliteProfileStore::new(&self.storage)
    }

    fn from_pool(path: &Path, pool: SqlitePool, open_mode: OpenMode) -> Self {
        Self {
            open_mode,
            storage: talos_storage::SqliteStorage::from_pool(pool.clone()),
            pool,
            turn_log: turn::TurnLog::new(path),
            worktree_lock: path.with_added_extension("worktrees.lock"),
            cancellations: Default::default(),
            terminals: tokio::sync::broadcast::channel(256).0,
            session_gates: Default::default(),
            profile_timezone: std::sync::Arc::new(std::sync::RwLock::new("UTC".into())),
            runtime_lease: None,
        }
    }

    /// Resolve the canonical binding without needing the Agent definition.
    pub async fn saved_session(
        &self,
        session: &AgentSessionContext,
    ) -> TalosResult<Option<AgentSessionContext>> {
        let saved = self.session_scope(&session.session_id).await?;
        if saved
            .as_ref()
            .is_some_and(|saved| !BindingCheck::History.matches(saved, session))
        {
            return Err(TalosError::authorization_denied());
        }
        Ok(saved)
    }

    async fn binding(
        tx: &mut Transaction<'_, Sqlite>,
        session: &AgentSessionContext,
    ) -> TalosResult<(u64, Option<String>)> {
        Self::binding_snapshot(tx, session, BindingCheck::Exact)
            .await?
            .ok_or_else(missing_session)
    }

    async fn binding_snapshot(
        tx: &mut Transaction<'_, Sqlite>,
        session: &AgentSessionContext,
        check: BindingCheck,
    ) -> TalosResult<Option<(u64, Option<String>)>> {
        let row: Option<(String, String, i64, Option<String>)> = sqlx::query_as(
            "SELECT kind, binding_json, generation, active_turn_id FROM sessions WHERE session_key = ? AND binding_json IS NOT NULL",
        )
        .bind(&session.session_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(database_error)?;
        let Some((kind, binding, generation, active)) = row else {
            return Ok(None);
        };
        if talos_types::SessionKind::parse(&kind)? != session.session_kind
            || !check.matches(&decode(&binding)?, session)
        {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Execution Session binding does not match the authorized scope.",
            ));
        }
        Ok(Some((generation as u64, active)))
    }

    async fn reserve_writer_binding(
        tx: &mut Transaction<'_, Sqlite>,
        session: &AgentSessionContext,
    ) -> TalosResult<(u64, Option<String>)> {
        sqlx::query("UPDATE sessions SET generation = generation WHERE session_key = ?")
            .bind(&session.session_id)
            .execute(&mut **tx)
            .await
            .map_err(database_error)?;
        Self::binding(tx, session).await
    }
}

fn encode<T: Serialize>(value: &T) -> TalosResult<String> {
    crate::sqlite_helpers::encode_json(value, "Execution state")
}
fn decode<T: DeserializeOwned>(value: &str) -> TalosResult<T> {
    crate::sqlite_helpers::decode_json(value, "Execution state")
}

fn connection_options(path: &Path) -> SqliteConnectOptions {
    SqliteConnectOptions::new()
        .filename(path)
        .foreign_keys(true)
        .busy_timeout(std::time::Duration::from_secs(10))
}

async fn connect(options: SqliteConnectOptions) -> TalosResult<SqlitePool> {
    SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(options)
        .await
        .map_err(database_error)
}

fn database_error(error: sqlx::Error) -> TalosError {
    TalosError::internal_with_source("Access execution storage.", error)
}
fn cursor(session: &AgentSessionContext, generation: u64, offset: i64) -> AgentSessionEventCursor {
    AgentSessionEventCursor {
        session_id: session.session_id.clone(),
        generation,
        offset,
    }
}
fn conflict() -> TalosError {
    TalosError::new(
        ErrorCode::Conflict,
        "Execution state changed before this operation.",
    )
}

#[cfg(any(test, feature = "test-support"))]
pub mod test_fixtures;

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

#[derive(serde::Serialize)]
#[serde(tag = "type")]
enum ExecutionCommandKey<'a> {
    Product {
        command: talos_types::IdempotentCommand,
        key: &'a str,
    },
    Input {
        message_id: &'a str,
    },
    Compaction {
        turn_id: &'a str,
    },
}
fn command_key(command: &agent_protocol::AgentExecutionCommand) -> TalosResult<String> {
    use agent_protocol::AgentExecutionCommand;
    let (identity, input) = match command {
        AgentExecutionCommand::Run { params } => {
            (params.command.as_ref(), &params.input.message_id)
        }
        AgentExecutionCommand::Input { params } => {
            (params.command.as_ref(), &params.input.message_id)
        }
        AgentExecutionCommand::Compaction { context } => {
            return encode(&ExecutionCommandKey::Compaction {
                turn_id: &context.turn_id,
            });
        }
    };
    match identity {
        Some(identity) => encode(&ExecutionCommandKey::Product {
            command: identity.command,
            key: &identity.idempotency_key,
        }),
        None => encode(&ExecutionCommandKey::Input { message_id: input }),
    }
}

fn command_metadata(
    command: &agent_protocol::AgentExecutionCommand,
    event: &talos_agent_api::AgentEvent,
) -> (
    Option<agent_protocol::AgentCommandIdentity>,
    Option<talos_types::AutomationInputOrigin>,
    Option<talos_types::ModelRef>,
) {
    let (message_id, identity, origin, model) = match command {
        agent_protocol::AgentExecutionCommand::Run { params } => (
            &params.input.message_id,
            params.command.clone(),
            params
                .automation_origin
                .clone()
                .map(|origin| talos_types::AutomationInputOrigin {
                    message_id: params.input.message_id.clone(),
                    origin,
                }),
            (!params.context.model_selection.model_ref.id.is_empty())
                .then(|| params.context.model_selection.model_ref.clone()),
        ),
        agent_protocol::AgentExecutionCommand::Input { params } => {
            (&params.input.message_id, params.command.clone(), None, None)
        }
        agent_protocol::AgentExecutionCommand::Compaction { context } => {
            return (
                None,
                None,
                (matches!(
                    event.payload,
                    talos_agent_api::AgentEventPayload::TurnStarted(_)
                        | talos_agent_api::AgentEventPayload::TurnCompleted(_)
                        | talos_agent_api::AgentEventPayload::TurnFailed(_)
                ) && !context.model_selection.model_ref.id.is_empty())
                .then(|| context.model_selection.model_ref.clone()),
            );
        }
    };
    if matches!(&event.payload, talos_agent_api::AgentEventPayload::MessageCompleted(message) if &message.message_id == message_id)
    {
        (identity, origin, model)
    } else if event.payload.is_terminal()
        || matches!(
            event.payload,
            talos_agent_api::AgentEventPayload::WaitingForInput(_)
        )
    {
        (None, None, model)
    } else {
        (None, None, None)
    }
}

fn command_purpose(
    command: &agent_protocol::AgentExecutionCommand,
) -> agent_protocol::AgentExecutionPurpose {
    match command {
        agent_protocol::AgentExecutionCommand::Compaction { .. } => {
            agent_protocol::AgentExecutionPurpose::Compaction
        }
        _ => agent_protocol::AgentExecutionPurpose::Turn,
    }
}

#[cfg(test)]
mod compaction_tests {
    use super::*;

    fn compaction_command(model_id: &str) -> agent_protocol::AgentExecutionCommand {
        agent_protocol::AgentExecutionCommand::Compaction {
            context: Box::new(agent_protocol::AgentContext {
                tree_identity: talos_types::SessionTreeIdentity::Primary,
                history_cursor: None,
                session: test_fixtures::session(),
                turn_id: "turn".into(),
                project_id: None,
                working_directory: None,
                environment: None,
                model: None,
                model_selection: talos_types::ModelSelection {
                    model_ref: talos_types::ModelRef {
                        provider: "acp".into(),
                        id: model_id.into(),
                    },
                    reasoning_effort: None,
                    agent_options: None,
                },
                permission_mode: None,
            }),
        }
    }

    #[test]
    fn compaction_command_metadata_omits_empty_model_id_matching_run() {
        let started = test_fixtures::event(
            1,
            talos_agent_api::AgentEventPayload::TurnStarted(talos_agent_api::AgentTurnStarted {}),
        );
        let (_, _, empty_model) = command_metadata(&compaction_command(""), &started);
        assert_eq!(empty_model, None);

        let (_, _, explicit_model) = command_metadata(&compaction_command("sonnet"), &started);
        assert_eq!(
            explicit_model,
            Some(talos_types::ModelRef {
                provider: "acp".into(),
                id: "sonnet".into(),
            })
        );
    }

    #[tokio::test]
    async fn compaction_usage_is_owned_by_execution_and_requires_an_execution_model() {
        use crate::profile::ProfileStore;
        use talos_agent_api::{
            AgentEventPayload, AgentStopReason, AgentTurnCompleted, AgentTurnStarted,
        };
        use test_fixtures::{checkpoint, event, session};
        for model_id in ["", "sonnet"] {
            let directory = tempfile::tempdir().unwrap();
            let journal = SqliteExecutionStore::open(&directory.path().join("execution.sqlite"))
                .await
                .unwrap();
            journal
                .admit(
                    &session(),
                    &compaction_command(model_id),
                    vec![event(
                        1,
                        AgentEventPayload::TurnStarted(AgentTurnStarted {}),
                    )],
                    &checkpoint(1),
                )
                .await
                .unwrap();
            let metrics = talos_agent_api::AgentRunMetrics {
                usage: talos_types::TokenUsage {
                    input_tokens: 4,
                    output_tokens: 2,
                    total_tokens: 6,
                    ..Default::default()
                },
                ..Default::default()
            };
            journal
                .append(
                    &session(),
                    vec![event(
                        2,
                        AgentEventPayload::TurnCompleted(AgentTurnCompleted {
                            stop_reason: AgentStopReason::EndTurn,
                        }),
                    )],
                    &checkpoint(2),
                    Some(agent_protocol::AgentExecutionSettlement::Finished {
                        metrics,
                        missing_registration: None,
                        memory_usage: vec![],
                    }),
                )
                .await
                .unwrap();
            let usage = journal
                .profile_store()
                .model_usage("alice", 10)
                .await
                .unwrap();
            if model_id.is_empty() {
                assert!(
                    usage.is_empty(),
                    "Compaction without an execution model has no Profile attribution"
                );
            } else {
                assert_eq!(usage.len(), 1);
                assert_eq!(usage[0].model_ref.provider, "acp");
                assert_eq!(usage[0].model_ref.id, "sonnet");
                assert_eq!(usage[0].usage.total_tokens, 6);
            }
        }
    }
}
