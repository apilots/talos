//! Observe CLI work and advance explicitly owned TUI automation through the embedded SDK.
use crate::GatewayClient;
use std::sync::Arc;
use std::time::Duration;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_sdk::{
    ActiveTurnState, AutomationObjectRef, AutomationTurnOrigin, GoalStatus, LoopStatus,
    SessionAutomationReadRequest, SessionAutomationSnapshot,
};

/// Observe one exact created object using the existing Session stream and reads.
/// A second management process shares durable state but not this process' event
/// channel, so a low-frequency read also observes its changes. Reads cannot tick,
/// resume, reconstruct or schedule work. Already-admitted running work settles
/// before normal shutdown; pending human input keeps its original exit boundary.
/// The caller retains normal shutdown/SIGINT.
pub async fn wait_for_session_automation(
    client: Arc<dyn GatewayClient>,
    session_id: String,
    object: AutomationObjectRef,
) -> TalosResult<()> {
    // Subscribe before reading; a terminal state before subscription must still
    // be observed by the first snapshot rather than waiting for another event.
    let mut subscription = match async {
        let cut = client.recover_timeline(&session_id, None).await?;
        client
            .subscribe_session_events(&session_id, cut.replay.high_water_mark_event_id)
            .await
    }
    .await
    {
        Ok(subscription) => Some(subscription),
        Err(error) => {
            tracing::warn!(message=%error.to_api_error().message,"Session notifications unavailable; observing saved automation state");
            None
        }
    };
    let mut refresh = tokio::time::interval(Duration::from_secs(2));
    refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    refresh.tick().await;
    loop {
        let state = client
            .session_automation(SessionAutomationReadRequest {
                session_id: session_id.clone(),
            })
            .await?;
        if !is_active(&state, &object) {
            // Pause/Stop only control future work. Shutting this embedded owner
            // down before its admitted Turn settles would cancel that work.
            let admitted = client
                .get_active_turn(&session_id)
                .await?
                .is_some_and(|turn| {
                    turn.state != ActiveTurnState::WaitingForInput
                        && turn.automation_input.is_some_and(|input| {
                            match (&object, input.origin) {
                                (
                                    AutomationObjectRef::Goal { goal_id },
                                    AutomationTurnOrigin::Goal { goal_id: bound, .. },
                                ) => goal_id == &bound,
                                (
                                    AutomationObjectRef::Loop { loop_id },
                                    AutomationTurnOrigin::Loop { loop_id: bound, .. },
                                ) => loop_id == &bound,
                                _ => false,
                            }
                        })
                });
            if !admitted {
                return Ok(());
            }
        }
        tokio::select! {
            _=refresh.tick()=>{},
            live=async {subscription.as_mut().expect("guarded subscription").wait_for_change().await},if subscription.is_some()=>{
                if !live {subscription=None;}
            }
        }
    }
}
fn is_active(state: &SessionAutomationSnapshot, object: &AutomationObjectRef) -> bool {
    match object {
        AutomationObjectRef::Goal { goal_id: id } => state
            .goal
            .as_ref()
            .is_some_and(|goal| &goal.id == id && goal.status == GoalStatus::Active),
        AutomationObjectRef::Loop { loop_id: id } => state
            .loops
            .iter()
            .any(|task| &task.id == id && task.status == LoopStatus::Active),
    }
}

/// Ownership is process-local. Neither a recovered timeline nor a task list can
/// arm it. Only a locally submitted protected Skill and its accepted Turn can.
#[derive(Default)]
pub(crate) struct ForegroundAutomation {
    pub(crate) selected: Option<talos_sdk::AutomationMode>,
    pub(crate) accepted: Option<talos_sdk::AgentTurnRef>,
    queued: std::collections::HashMap<String, (String, talos_sdk::AutomationMode)>,
    targets: Vec<(String, AutomationObjectRef)>,
    pending: Option<tokio::task::JoinHandle<AdvanceResults>>,
    retrying: bool,
    next: Option<std::time::Instant>,
}

// The bounded model view can shorten the snapshot, but always retains these
// typed fields of AutomationControlResult.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreationReceipt {
    effect: talos_sdk::AutomationEffect,
    created_object: AutomationObjectRef,
}

impl Drop for ForegroundAutomation {
    fn drop(&mut self) {
        if let Some(task) = self.pending.take() {
            task.abort();
        }
    }
}

pub(crate) fn selected_mode(
    skills: &[talos_sdk::SkillSuggestion],
) -> Option<talos_sdk::AutomationMode> {
    skills
        .iter()
        .find_map(|skill| match (skill.scope, skill.name.as_str()) {
            (talos_sdk::SkillScope::System, "goal") => Some(talos_sdk::AutomationMode::Goal),
            (talos_sdk::SkillScope::System, "loop") => Some(talos_sdk::AutomationMode::Loop),
            _ => None,
        })
}

impl ForegroundAutomation {
    #[cfg(test)]
    pub(crate) fn pending_round(&self) -> bool {
        self.pending.is_some()
    }
    #[cfg(test)]
    pub(crate) fn retry_now(&mut self) {
        self.next = None;
    }

    pub(crate) fn queue(&mut self, session: String, id: String, mode: talos_sdk::AutomationMode) {
        self.queued.insert(id, (session, mode));
    }

    pub(crate) fn forget_queued(&mut self, id: &str) {
        self.queued.remove(id);
    }

    // Only initial inputs can claim a Turn. Steer, notifications and queue lists cannot.
    pub(crate) fn accept_queued(
        &mut self,
        identity: &talos_sdk::AgentTurnRef,
        message_id: &str,
    ) -> bool {
        if !self
            .queued
            .get(message_id)
            .is_some_and(|(session, _)| session == &identity.session_id)
        {
            return false;
        }
        let (_, mode) = self
            .queued
            .remove(message_id)
            .expect("checked local queue receipt");
        self.selected = Some(mode);
        self.accepted = Some(identity.clone());
        true
    }

    // A fast Turn may settle before the Add response, or before the next UI tick.
    pub(crate) fn settle_queued(&mut self, turn: &talos_sdk::SessionHistoryTurn) {
        use talos_sdk::{
            AgentMessageBlockContent, AgentMessageBlockStatus, AgentMessageRole, AgentRunResult,
        };
        if self.queued.is_empty() {
            return;
        }
        let messages = match &turn.result {
            AgentRunResult::Completed(output) => &output.messages,
            AgentRunResult::Failed(failure) => &failure.messages,
        };
        let Some(input) = messages.iter().find(|m| m.role == AgentMessageRole::User) else {
            return;
        };
        if input.turn_id != turn.identity.turn_id
            || !self.accept_queued(&turn.identity, &input.message_id)
        {
            return;
        }
        for block in messages
            .iter()
            .filter(|message| message.turn_id == turn.identity.turn_id)
            .flat_map(|message| &message.blocks)
        {
            if let (
                AgentMessageBlockStatus::Completed,
                AgentMessageBlockContent::ToolResult(result),
            ) = (block.status, &block.content)
            {
                self.observe_result(&turn.identity, result);
            }
        }
        self.selected = None;
        self.accepted = None;
    }

    pub(crate) fn observe_result(
        &mut self,
        identity: &talos_sdk::AgentTurnRef,
        result: &talos_sdk::AgentToolResult,
    ) {
        use talos_sdk::{AutomationEffect, AutomationMode, TalosContentItem};
        if self.accepted.as_ref() != Some(identity)
            || result.is_error
            || result.tool_name != "automation"
        {
            return;
        }
        let [TalosContentItem::Json { value }] = result.content.as_slice() else {
            return;
        };
        let Ok(CreationReceipt {
            effect: AutomationEffect::Applied,
            created_object,
        }) = serde::Deserialize::deserialize(value.as_inner())
        else {
            return;
        };
        if !matches!(
            (self.selected, &created_object),
            (Some(AutomationMode::Goal), AutomationObjectRef::Goal { .. })
                | (Some(AutomationMode::Loop), AutomationObjectRef::Loop { .. })
        ) {
            return;
        }
        self.selected = None;
        self.accepted = None;
        self.register(identity.session_id.clone(), created_object);
    }

    pub(crate) fn register(&mut self, session: String, object: AutomationObjectRef) {
        let target = (session, object);
        if !self.targets.contains(&target) {
            self.targets.push(target);
        }
    }
}

type AdvanceResults = Vec<(AutomationObjectRef, TalosResult<bool>)>;

async fn run_round(
    client: Arc<dyn GatewayClient>,
    session_id: String,
    targets: Vec<AutomationObjectRef>,
) -> AdvanceResults {
    let state = client
        .session_automation(SessionAutomationReadRequest {
            session_id: session_id.clone(),
        })
        .await
        .and_then(|state| {
            if state.session_id == session_id {
                Ok(state)
            } else {
                Err(TalosError::internal(
                    "Unexpected Session in automation response",
                ))
            }
        });
    let mut results = Vec::new();
    for object in targets {
        let result = match &state {
            Ok(state) if is_active(state, &object) => client
                .advance_foreground_automation(&session_id, &object)
                .await
                .map(|_| true),
            Ok(_) => Ok(false),
            Err(error) => Err(error.clone()),
        };
        results.push((object, result));
    }
    results
}

impl crate::TuiApp {
    pub(crate) async fn advance_foreground_tasks(&mut self) {
        let tasks = &mut self.foreground_automation;
        if self.shutdown_in_progress
            || tasks
                .targets
                .iter()
                .any(|(session, _)| Some(session) != self.session_id.as_ref())
        {
            *tasks = Default::default();
            return;
        }
        let (Some(client), Some(session_id)) = (&self.gateway_client, &self.session_id) else {
            return;
        };
        if tasks.targets.is_empty() || !client.owns_foreground_automation() {
            return;
        }
        if let Some(task) = &mut tasks.pending {
            if !task.is_finished() {
                return;
            }
            let result = task.await;
            tasks.pending = None;
            let mut notices = Vec::new();
            let mut retry = false;
            match result {
                Ok(outcomes) => {
                    for (object, outcome) in outcomes {
                        match outcome {
                            Ok(true) => continue,
                            Err(error)
                                if error.is_code(ErrorCode::SessionHeld)
                                    || error.is_code(ErrorCode::ActiveTurnRunning) =>
                            {
                                continue
                            }
                            Err(error)
                                if error.is_code(ErrorCode::ServiceUnavailable)
                                    || error.is_code(ErrorCode::Timeout) =>
                            {
                                if !tasks.retrying && !retry {
                                    notices.push(format!(
                                        "Retrying foreground automation: {}",
                                        error.to_api_error().message
                                    ));
                                }
                                retry = true;
                                continue;
                            }
                            Err(error) => notices.push(format!(
                                "Foreground automation stopped for {object:?}: {}",
                                error.to_api_error().message
                            )),
                            Ok(false) => {}
                        }
                        tasks.targets.retain(|(_, id)| id != &object);
                    }
                }
                Err(_) => {
                    retry = true;
                    if !tasks.retrying {
                        notices.push("Foreground automation interrupted. Retrying.".into());
                    }
                }
            }
            tasks.retrying = retry;
            tasks.next =
                Some(std::time::Instant::now() + Duration::from_secs(if retry { 5 } else { 1 }));
            for notice in notices {
                self.push_system_notice(notice);
            }
            return;
        }
        if tasks
            .next
            .is_some_and(|deadline| deadline > std::time::Instant::now())
        {
            return;
        }
        let targets = tasks
            .targets
            .iter()
            .map(|(_, object)| object.clone())
            .collect();
        tasks.pending = Some(tokio::spawn(run_round(
            client.clone(),
            session_id.clone(),
            targets,
        )));
    }
}
