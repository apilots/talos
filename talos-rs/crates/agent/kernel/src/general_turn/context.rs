//! The same working conversation drives every invocation of one logical Turn.
use super::*;
use crate::{ActiveTurnInput, ResolvedAttachment, UserInput};
use serde::{Deserialize, Serialize};
use talos_llm_provider::Role;
use talos_tools::state::sha256_hex;
use talos_types::ToolInputFile;

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct TurnContext {
    pub initial: UserInput,
    pub selected: Vec<talos_skills::SkillSelector>,
    pub(super) load_policy: Option<PromptLoadPolicy>,
    pub(super) instructions: String,
    pub(super) entries: Vec<Entry>,
    pub(super) guard: ToolLoopGuardState,
    pub(super) tool_result_log: Vec<ToolResultLog>,
    pub(super) retrieved_memories: Vec<talos_types::MemoryInfo>,
    pub(super) round: u32,
    pub(super) usage: TokenUsage,
    pub(super) last_model_usage: TokenUsage,
    pub(super) tool_call_count: usize,
    pub(super) elapsed_duration_ms: u64,
    pub(super) tool_bindings: BTreeMap<String, ToolBinding>,
}

impl std::fmt::Debug for TurnContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TurnContext")
            .field("round", &self.round)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) enum Entry {
    Model {
        message: ChatMessage,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<String>,
    },
    User {
        input: UserInput,
        // None means the model context was trimmed. The upload group lives on.
        rendered: Option<String>,
        files: Vec<String>,
        #[serde(skip)]
        message: Option<ChatMessage>,
        #[serde(skip)]
        tokens: usize,
        #[serde(skip)]
        uploads: Vec<ToolInputFile>,
    },
}

impl From<ChatMessage> for Entry {
    fn from(message: ChatMessage) -> Self {
        Self::Model {
            message,
            images: vec![],
        }
    }
}

pub(super) fn file_binding(id: &str, name: &str, media: &str, bytes: &[u8]) -> String {
    sha256_hex(&serde_json::to_vec(&(id, name, media, sha256_hex(bytes))).expect("string tuple"))
}

fn files(message: &ChatMessage) -> Vec<String> {
    message
        .attachments
        .iter()
        .flatten()
        .map(|a| {
            file_binding(
                a.file_id.as_deref().unwrap_or_default(),
                &a.filename,
                &a.media_type,
                &a.bytes,
            )
        })
        .collect()
}

pub(super) fn drift() -> TalosError {
    TalosError::new(
        talos_error::ErrorCode::Conflict,
        "Turn input or instructions changed while waiting",
    )
}

impl Entry {
    pub(super) fn live(active: ActiveTurnInput) -> Self {
        Self::User {
            input: active.input,
            rendered: Some(sha256_hex(active.message.content.as_bytes())),
            files: files(&active.message),
            message: Some(active.message),
            tokens: active.attachment_tokens,
            uploads: active.browser_uploads,
        }
    }
    pub(super) fn message(&self) -> Option<&ChatMessage> {
        match self {
            Self::Model { message, .. } => Some(message),
            Self::User { message, .. } => message.as_ref(),
        }
    }
    fn trim(&mut self) -> bool {
        if let Self::User {
            input,
            rendered,
            message,
            tokens,
            ..
        } = self
        {
            if !input.file_ids.is_empty() {
                input.text.clear();
                *rendered = None;
                *message = None;
                *tokens = 0;
                return true;
            }
        }
        false
    }
}

impl TurnContext {
    pub(super) fn messages(&self) -> impl DoubleEndedIterator<Item = &ChatMessage> {
        self.entries.iter().filter_map(Entry::message)
    }

    pub(super) fn trim(&mut self, range: std::ops::Range<usize>) {
        let mut index = 0;
        self.entries.retain_mut(|entry| {
            if entry.message().is_none() {
                return true;
            }
            let drop = range.contains(&index);
            index += 1;
            !drop || entry.trim()
        });
    }

    pub(super) fn attachment_tokens(&self) -> usize {
        self.entries
            .iter()
            .map(|entry| match entry {
                Entry::User { tokens, .. } => *tokens,
                _ => 0,
            })
            .sum()
    }

    pub(super) fn uploads(&self, initial: &[ToolInputFile]) -> Vec<ToolInputFile> {
        let live = self
            .entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::User { uploads, .. } => Some(uploads),
                _ => None,
            })
            .flatten();
        let mut seen = std::collections::HashSet::new();
        initial
            .iter()
            .chain(live)
            .filter(|file| seen.insert(&file.file_id))
            .cloned()
            .collect()
    }

    /// Reacquire only invocation-local data. This never delivers or acknowledges input.
    pub async fn hydrate<F, G>(
        &mut self,
        live: impl Fn(UserInput) -> F,
        read: impl Fn(Vec<String>) -> G,
    ) -> TalosResult<()>
    where
        F: std::future::Future<Output = TalosResult<ActiveTurnInput>>,
        G: std::future::Future<Output = TalosResult<Vec<ResolvedAttachment>>>,
    {
        for entry in &mut self.entries {
            match entry {
                Entry::Model { message, .. } => message.input_origin = Some(RUNTIME_ORIGIN),
                Entry::User {
                    input,
                    rendered: Some(rendered),
                    files: expected,
                    message,
                    tokens,
                    uploads,
                } => {
                    let active = live(input.clone()).await?;
                    if *rendered != sha256_hex(active.message.content.as_bytes())
                        || *expected != files(&active.message)
                    {
                        return Err(drift());
                    }
                    *message = Some(active.message);
                    *tokens = active.attachment_tokens;
                    *uploads = active.browser_uploads;
                }
                Entry::User {
                    input,
                    files,
                    uploads,
                    ..
                } => {
                    let group = read(input.file_ids.clone()).await?;
                    if !group
                        .iter()
                        .map(|a| file_binding(&a.file_id, &a.filename, &a.media_type, &a.bytes))
                        .eq(files.iter().cloned())
                    {
                        return Err(drift());
                    }
                    *uploads = attachments::browser_uploads(&group);
                }
            }
        }
        Ok(())
    }

    pub(super) fn bind_prompt(
        &mut self,
        assembly: &talos_prompt::PromptAssembly,
        automation: Option<&str>,
        files: &[ResolvedAttachment],
        policy: PromptLoadPolicy,
    ) -> TalosResult<()> {
        let skills: Vec<_> = assembly
            .static_prefix_sections
            .iter()
            .chain(&assembly.dynamic_suffix_sections)
            .filter(|s| s.kind == talos_prompt::PromptSectionKind::ActiveSkillInstructions)
            .map(|s| s.payload.as_str())
            .collect();
        let attachments: Vec<_> = files
            .iter()
            .map(|a| file_binding(&a.file_id, &a.filename, &a.media_type, &a.bytes))
            .collect();
        let digest = sha256_hex(
            &serde_json::to_vec(&(&self.initial.text, skills, automation, attachments))
                .expect("prompt strings"),
        );
        if self.load_policy.is_some() && self.instructions != digest {
            return Err(drift());
        }
        self.instructions = digest;
        self.load_policy = Some(policy);
        Ok(())
    }

    /// Completed calls may straddle a wait. Only order the open exchange,
    /// since call IDs are scoped to a single assistant message.
    pub(super) fn order_resumed_results(&mut self) -> TalosResult<()> {
        let start = self
            .entries
            .iter()
            .rposition(|e| e.message().is_some_and(|m| m.role == Role::Assistant))
            .ok_or_else(drift)?;
        let (history, results) = self.entries.split_at_mut(start + 1);
        let calls = history[start]
            .message()
            .and_then(|m| m.tool_calls.as_ref())
            .ok_or_else(drift)?;
        results.sort_by_cached_key(|entry| {
            let id = entry
                .message()
                .and_then(|message| message.tool_call_id.as_deref());
            calls.iter().position(|call| Some(call.id.as_str()) == id)
        });
        Ok(())
    }

    pub(super) fn check_batch(&self, pending: &PendingUserActionRequest) -> TalosResult<()> {
        let mut tail = self.messages().rev().peekable();
        let mut ids = std::collections::HashSet::new();
        while tail.peek().is_some_and(|m| m.role == Role::Tool) {
            let id = tail
                .next()
                .and_then(|m| m.tool_call_id.as_deref())
                .ok_or_else(drift)?;
            if !ids.insert(id) {
                return Err(drift());
            }
        }
        let calls = tail
            .next()
            .filter(|m| m.role == Role::Assistant)
            .and_then(|m| m.tool_calls.as_ref())
            .ok_or_else(drift)?;
        // Only the open assistant exchange owns these IDs. A parallel
        // result may follow a still-waiting call in the original order.
        let mut deferred = pending.deferred_tool_calls.iter();
        let mut waiting = false;
        let mut seen = std::collections::HashSet::new();
        for call in calls {
            if !seen.insert(&call.id) {
                return Err(drift());
            }
            if ids.remove(call.id.as_str()) {
                continue;
            }
            if call.id == pending.call_id && call.name == pending.tool_name {
                waiting = true;
            } else if !deferred
                .next()
                .is_some_and(|next| next.id == call.id && next.name == call.name)
            {
                return Err(drift());
            }
        }
        if !ids.is_empty() || !waiting || deferred.next().is_some() {
            return Err(drift());
        }
        Ok(())
    }
}

// A pending call must stay bound to its source even if the model used it
// without ToolSearch. Only explicit activations restore Session visibility.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct ToolBinding {
    source: Option<String>,
    activated: bool,
}

fn source(selection: &talos_tools::ToolSelection, name: &str) -> TalosResult<Option<String>> {
    let spec = selection
        .active_specs()
        .iter()
        .chain(selection.deferred_specs())
        .chain(selection.always_loaded_specs())
        .find(|spec| spec.matches_name(name));
    spec.map(|spec| {
        let data = serde_json::to_vec(&(
            spec.source,
            &spec.internal_name,
            &spec.definition,
            spec.payload_kind,
            &spec.behavior_flags,
        ))
        .map_err(|e| TalosError::internal_with_source("Bind tool registration", e))?;
        Ok(sha256_hex(&data))
    })
    .transpose()
}

impl TurnContext {
    pub(super) fn bind_tools<'a>(
        &mut self,
        prepared: &PreparedGeneralTurn,
        tools: &dyn ToolExecutorPort,
        pending: impl IntoIterator<Item = &'a str>,
    ) -> TalosResult<()> {
        let active = talos_tools::get_session_tool_state(&prepared.session_id)
            .deferred_tools
            .list();
        let selection = tools.get_tool_selection(&prepared.tool_selection_request);
        let queued = pending.into_iter().map(|name| (name.to_owned(), false));
        for (name, activated) in active.into_iter().map(|name| (name, true)).chain(queued) {
            // A second wait must not silently rebind a previously selected name.
            if let Some(bound) = self.tool_bindings.get_mut(&name) {
                bound.activated |= activated;
            } else {
                let source = source(&selection, &name)?;
                self.tool_bindings
                    .insert(name, ToolBinding { source, activated });
            }
        }
        Ok(())
    }

    pub(super) fn restore_tools(
        &self,
        prepared: &PreparedGeneralTurn,
        tools: &dyn ToolExecutorPort,
    ) -> TalosResult<std::collections::BTreeSet<String>> {
        let selection = tools.get_tool_selection(&prepared.tool_selection_request);
        let mut unavailable = std::collections::BTreeSet::new();
        for (name, binding) in &self.tool_bindings {
            if binding.source.is_none() || binding.source != source(&selection, name)? {
                unavailable.insert(name.clone());
            }
        }
        let state = talos_tools::get_session_tool_state(&prepared.session_id);
        for (name, binding) in &self.tool_bindings {
            if unavailable.contains(name) {
                state.deferred_tools.deactivate(name);
            } else if binding.activated {
                state.deferred_tools.activate(name.clone());
            }
        }
        Ok(unavailable)
    }
}
