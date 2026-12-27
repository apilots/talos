use ratatui::text::Line;
use talos_error::TalosResult;
use talos_sdk::{RecoverTimelineResponse, SessionHistoryResponse, SessionInfo};

pub(crate) struct ShutdownUpdate {
    pub(crate) close: TalosResult<()>,
    pub(crate) shutdown: TalosResult<()>,
}

// ── Suggestions ──────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub(crate) struct CommandSuggestion {
    pub(crate) name: String,
    pub(crate) insert_text: String,
    pub(crate) display_text: String,
    pub(crate) description: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum NativeCommand {
    Local,
    AgentSettings,
    Passthrough,
}

struct CommandSpec {
    name: &'static str,
    alias: Option<&'static str>,
    args: &'static str,
    description: &'static str,
    native: NativeCommand,
}

impl CommandSpec {
    const fn new(name: &'static str, description: &'static str, native: NativeCommand) -> Self {
        Self {
            name,
            alias: None,
            args: "",
            description,
            native,
        }
    }
}

const COMMANDS: &[CommandSpec] = {
    use NativeCommand::*;
    &[
        CommandSpec::new("help", "Show help and available commands", Local),
        CommandSpec {
            args: " [provider:id]",
            ..CommandSpec::new(
                "model",
                "Switch model (no args: show picker)",
                AgentSettings,
            )
        },
        CommandSpec {
            alias: Some("modes"),
            ..CommandSpec::new("models", "List all available models", AgentSettings)
        },
        CommandSpec::new(
            "permissions",
            "Choose what Talos is allowed to do",
            AgentSettings,
        ),
        CommandSpec {
            alias: Some("s"),
            args: " [1-9]",
            ..CommandSpec::new(
                "sessions",
                "Quick session switch (supports digit shortcuts)",
                Local,
            )
        },
        CommandSpec::new("status", "Show connection status", Local),
        CommandSpec::new("compact", "Compact current session history", Passthrough),
        CommandSpec::new("clear", "Clear current session context", Local),
        CommandSpec::new("quit", "Exit application", Local),
        CommandSpec::new(
            "automation",
            "List existing Session tasks; optional Computer for Jobs",
            Local,
        ),
        CommandSpec::new(
            "jobs",
            "Manage owner-scoped Jobs: /jobs <computer> list|pause|resume|run-once [id]",
            Local,
        ),
        CommandSpec {
            args: " [objective]",
            ..CommandSpec::new("swarm", "Preview a coordinated plan", Passthrough)
        },
        CommandSpec {
            args: " [task ID]",
            ..CommandSpec::new("swarms", "List tasks or review one plan", Local)
        },
    ]
};

pub(crate) fn resolve_command(name: &str) -> Option<(&'static str, NativeCommand)> {
    if let Some(spec) = COMMANDS
        .iter()
        .find(|spec| spec.name == name || spec.alias == Some(name))
    {
        return Some((spec.name, spec.native));
    }
    talos_sdk::automation_command_catalog()
        .into_iter()
        .find(|entry| entry.mode.skill_name() == name)
        .map(|entry| (entry.mode.skill_name(), NativeCommand::Local))
}

impl CommandSuggestion {
    pub(crate) fn all(native: bool) -> Vec<Self> {
        let mut commands = COMMANDS
            .iter()
            .filter(|spec| !native || spec.native == NativeCommand::Local)
            .map(|spec| Self {
                name: spec.name.into(),
                insert_text: format!("/{}", spec.name),
                display_text: format!("/{}{}", spec.name, spec.args),
                description: spec.description.into(),
            })
            .collect::<Vec<_>>();
        commands.extend(
            talos_sdk::automation_command_catalog()
                .into_iter()
                .map(|entry| CommandSuggestion {
                    name: entry.mode.skill_name().into(),
                    insert_text: entry.command.clone(),
                    display_text: format!("{} [prompt]", entry.command),
                    description: entry.description,
                }),
        );
        commands
    }

    pub(crate) fn filter(query: &str, native: bool) -> Vec<CommandSuggestion> {
        let normalized = query.trim_start_matches('/');
        Self::all(native)
            .into_iter()
            .filter(|cmd| {
                cmd.name.starts_with(normalized)
                    || cmd
                        .insert_text
                        .trim_start_matches('/')
                        .starts_with(normalized)
                    || cmd
                        .display_text
                        .trim_start_matches('/')
                        .starts_with(normalized)
            })
            .collect()
    }
}

// ── Chat types ───────────────────────────────────────────────────────────────

// ── Render types ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub(crate) struct RenderedChatLine {
    pub(crate) display: Line<'static>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChatRenderCacheKey {
    pub(crate) content_width: u16,
    pub(crate) viewport_height: u16,
    pub(crate) block_count: usize,
    pub(crate) blocks_fingerprint: u64,
    pub(crate) in_flight: bool,
    pub(crate) spinner_index: Option<usize>,
}

#[derive(PartialEq)]
pub(crate) struct ComposerDraft {
    pub(crate) text: String,
    pub(crate) blocks: Vec<PastedTextBlock>,
    pub(crate) images: Vec<PastedImageAttachment>,
    pub(crate) skills: Vec<talos_sdk::SkillSuggestion>,
}

// ── Input types ──────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct PastedTextBlock {
    pub(crate) marker: String,
    pub(crate) text: String,
}

impl PastedTextBlock {
    pub(crate) fn new(marker: String, text: String) -> Self {
        Self { marker, text }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct PastedImageAttachment {
    pub(crate) marker: String,
    pub(crate) filename: String,
    pub(crate) state: PastedImageState,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum PastedImageState {
    Pending { png_bytes: bytes::Bytes },
    Uploaded { file_id: String },
}

pub(crate) struct SessionHistoryLoad {
    pub(crate) history: SessionHistoryResponse,
    pub(crate) catalog: Option<TalosResult<talos_sdk::ModelListResponse>>,
    pub(crate) live_recovery: Option<TalosResult<RecoverTimelineResponse>>,
}

pub(crate) struct StatusLoad {
    pub(crate) session: Option<SessionInfo>,
    pub(crate) auth: talos_sdk::AuthSessionReadResponse,
}

pub(crate) struct SessionUsageRefresh {
    pub(crate) session_id: String,
    pub(crate) result: TalosResult<SessionInfo>,
}

// ── Command update ───────────────────────────────────────────────────────────

pub(crate) enum CommandUpdate {
    ModelsLoaded(TalosResult<talos_sdk::ModelListResponse>),
    StatusLoaded(Box<TalosResult<StatusLoad>>),
    SessionCompacted(TalosResult<SessionInfo>),
    SessionCleared(TalosResult<SessionInfo>),
    ModelSwitched {
        requested: String,
        result: TalosResult<SessionInfo>,
    },
    HistoryLoaded(TalosResult<Vec<SessionInfo>>),
    ModelPickerSwitched {
        requested: String,
        result: TalosResult<SessionInfo>,
    },
    PermissionModeSwitched(TalosResult<SessionInfo>),
    UserActionSubmitted {
        action_id: String,
        result: TalosResult<talos_sdk::SubmitTurnInputResponse>,
    },
    SessionHistoryLoaded {
        session: SessionInfo,
        result: Box<TalosResult<SessionHistoryLoad>>,
    },
}
