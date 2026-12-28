use clap::{Args, Parser, Subcommand};

/// Command-line interface for Talos terminal command mode.
#[derive(Parser)]
#[command(name = "talos")]
#[command(bin_name = "talos")]
#[command(version)]
#[command(about = "Talos terminal command mode", long_about = None)]
pub(crate) struct Cli {
    /// Select a Gateway instead of the running local host (API commands only).
    #[arg(long, value_name = "URL", requires = "token_stdin")]
    pub(crate) gateway: Option<String>,

    /// Read the access token for --gateway from stdin.
    #[arg(long, requires = "gateway")]
    pub(crate) token_stdin: bool,

    /// Terminal command mode command.
    #[command(subcommand)]
    pub(crate) command: Option<Commands>,
}

/// Terminal command mode commands.
#[derive(Subcommand)]
pub(crate) enum Commands {
    /// Inspect or change the Git worktree bound to a Talos Session.
    #[command(subcommand)]
    Worktree(WorktreeCommand),

    /// Plan and review coordinated work in a Session.
    #[command(subcommand)]
    Swarm(crate::swarm::SwarmCommand),

    /// Launch interactive TUI mode.
    Tui,

    /// Execute one task and stream the result to stdout.
    Exec(ExecCmd),

    /// Session management commands.
    #[command(subcommand)]
    Session(SessionCommands),

    /// Agent messaging commands.
    Agents(AgentsCmd),

    /// Available models.
    Models(ModelsCmd),

    /// Manage Skills and MCP installations through the selected computer's Plugin service.
    Plugin(PluginCmd),

    /// Continue one existing Session toward an objective.
    Goal(GoalCmd),
    /// Follow up in one existing Session.
    Loop(LoopCmd),
    /// Manage Session automation and owner-scoped native Jobs.
    Automation(AutomationCmd),
    /// Publish and list Session artifacts.
    Artifacts(ArtifactsCmd),
    /// Download authorized Files.
    Files(FilesCmd),
    /// Check status on the running Gateway.
    Status,
}

#[derive(Args)]
#[command(
    after_help = "Exit codes: 0 completed, 1 execution failed, 2 invalid arguments, 3 waiting for input, 4 session held by another owner.\n--trajectory stays null while the turn is waiting. Waiting is not a terminal turn, so no partial trajectory is written.\nThe last stdout line is JSON: {\"sessionId\",\"turnId\",\"status\":\"completed\"|\"failed\"|\"waiting\"}."
)]
pub struct ExecCmd {
    /// Session ID to reuse. A new session is created when omitted.
    #[arg(long)]
    pub session: Option<String>,

    /// Provider-qualified model override (`provider:model`).
    #[arg(short, long)]
    pub model: Option<String>,

    /// User ID for the request context.
    #[arg(long)]
    pub user: Option<String>,

    /// Save Full Access for the session. Use only in disposable environments.
    #[arg(long)]
    pub dangerously_skip_permissions: bool,

    /// Write the canonical Turn trajectory response to a new JSON file.
    #[arg(long, value_name = "FILE")]
    pub trajectory: Option<std::path::PathBuf>,

    /// Write canonical message blocks, including tool arguments and results, to a new JSON file.
    #[arg(long, value_name = "FILE", requires = "trajectory")]
    pub transcript: Option<std::path::PathBuf>,

    /// Append canonical lifecycle, completed-block and usage Agent events as JSONL.
    /// Content is opt-in; completed lines remain available if the process is killed.
    #[arg(long, value_name = "FILE")]
    pub events: Option<std::path::PathBuf>,

    /// Idempotency key forwarded as client_request_id. A repeat returns the original turn.
    #[arg(long)]
    pub request_id: Option<String>,

    /// Message to execute.
    #[arg(required = true, trailing_var_arg = true)]
    pub message: Vec<String>,
}

#[derive(Subcommand)]
pub(crate) enum SessionCommands {
    /// List all sessions.
    List {
        /// Number of recent sessions to show.
        #[arg(long, default_value = "10")]
        limit: usize,
    },

    /// Get session details.
    Info {
        /// Session ID to get information for.
        session_id: String,
    },

    /// Update session model.
    SetModel {
        /// Session ID to update.
        session_id: String,
        /// Provider-qualified model (`provider:model`).
        model: String,
    },
}

#[derive(Args)]
pub(crate) struct AgentsCmd {
    /// Target Computer ID. Defaults to the local computer.
    #[arg(long, global = true)]
    pub(crate) node: Option<String>,
    #[command(subcommand)]
    pub(crate) command: AgentCommands,
}

#[derive(Subcommand)]
pub(crate) enum AgentCommands {
    /// Send a message to an Agent's fixed Primary conversation.
    Send {
        /// Target Agent ID.
        agent_id: String,
        /// Message text to send.
        text: String,
        /// Stable client request ID for idempotent replay. Generated when omitted.
        #[arg(long)]
        request_id: Option<String>,
    },
}

#[derive(Args)]
pub(crate) struct ModelsCmd {
    /// Output format. Supported values: table, json.
    #[arg(long, default_value = "table")]
    pub(crate) format: String,
}

#[derive(Args)]
pub(crate) struct PluginCmd {
    /// Target Computer ID. Defaults to the local computer.
    #[arg(long, global = true)]
    pub(crate) node: Option<String>,
    #[command(subcommand)]
    pub(crate) command: PluginCommands,
}

#[derive(Subcommand)]
pub(crate) enum PluginCommands {
    /// Manage Skill plugins by name.
    Skill {
        #[command(subcommand)]
        command: TypedPluginCommand,
    },
    /// Manage MCP plugins by name.
    Mcp {
        #[command(subcommand)]
        command: TypedPluginCommand,
    },
    /// Manage plugin sources.
    Marketplace {
        #[command(subcommand)]
        command: MarketplaceCommand,
    },
    /// List installed plugins, including disabled installations.
    List,
    /// Import and enable one MCP server from an MCP JSON file.
    ImportMcp { file: std::path::PathBuf },
    #[command(flatten)]
    Installation(PluginInstallationCommand),
}

#[derive(Subcommand)]
pub(crate) enum PluginInstallationCommand {
    /// Install a discovered plugin by its Plugin ID.
    Install {
        plugin_id: String,
        /// Require this source commit.
        #[arg(long)]
        commit: Option<String>,
        /// Install without enabling the plugin.
        #[arg(long)]
        disabled: bool,
        /// Replace an existing conflicting installation.
        #[arg(long)]
        replace: bool,
    },
    /// Update an installation from its existing source.
    Update {
        install_id: String,
        /// Require this source commit.
        #[arg(long)]
        commit: Option<String>,
        /// Replace local edits with the source contents.
        #[arg(long)]
        replace_local_changes: bool,
    },
    /// Enable an existing installation.
    Enable { install_id: String },
    /// Disable an existing installation.
    Disable { install_id: String },
    /// Uninstall through the existing Plugin lifecycle.
    Uninstall { install_id: String },
}

#[derive(Subcommand)]
pub(crate) enum TypedPluginCommand {
    /// Install a catalog entry or a local package.
    ///
    /// Supply either a catalog name or --file.
    Add {
        /// Plugin name, optionally qualified as name@marketplace.
        #[arg(required_unless_present = "file", conflicts_with = "file")]
        name: Option<String>,
        /// Package on the selected computer. Skills use ZIP. MCP uses ZIP or standalone mcp.json.
        #[arg(long)]
        file: Option<std::path::PathBuf>,
        /// Replace an installation with the same name. Local packages retain its enabled state.
        #[arg(long)]
        replace: bool,
    },
    /// List installations of this type.
    List,
    /// Remove an installation by name.
    Remove { name: String },
    /// Enable an installation by name.
    Enable { name: String },
    /// Disable an installation by name.
    Disable { name: String },
    /// Update an installation from its marketplace by name.
    ///
    /// For local packages, use add --file <path> --replace.
    Update { name: String },
}

#[derive(Subcommand)]
pub(crate) enum MarketplaceCommand {
    /// Add a Git repository or a directory on the selected computer.
    Add {
        /// An https://, git@, or file:// Git URL, or a directory on the selected computer.
        location: String,
        /// Git branch, tag, or commit. Defaults to main.
        #[arg(long)]
        reference: Option<String>,
    },
    /// List configured marketplace sources.
    List,
    /// Refresh a marketplace by name or source ID.
    Refresh { marketplace: String },
    /// Remove a marketplace by name or source ID.
    Remove { marketplace: String },
}

#[derive(Args)]
pub(crate) struct GoalCmd {
    /// Existing Session. Automation never creates a cross-Session scheduler.
    #[arg(long)]
    pub session: String,
    #[command(subcommand)]
    pub(crate) command: Option<GoalCommands>,
}
#[derive(Subcommand)]
pub(crate) enum GoalCommands {
    Show,
    /// Start this Goal on the host and observe it until it pauses or ends.
    Start {
        #[arg(required = true, trailing_var_arg = true)]
        prompt: Vec<String>,
        #[arg(long)]
        token_budget: Option<u64>,
    },
    Edit {
        #[arg(required = true, trailing_var_arg = true)]
        prompt: Vec<String>,
    },
    Pause,
    /// Resume and observe the existing Goal in the foreground.
    Resume,
    Clear {
        #[arg(long)]
        id: Option<String>,
    },
}
#[derive(Args)]
pub(crate) struct LoopCmd {
    #[arg(long)]
    pub session: String,
    #[command(subcommand)]
    pub(crate) command: Option<LoopCommands>,
}
#[derive(Subcommand)]
pub(crate) enum LoopCommands {
    List,
    /// Start this Loop on the host and observe it until it stops.
    Start {
        /// Integer minutes, validated by the shared LoopSchedule contract.
        #[arg(long, conflicts_with = "dynamic")]
        every: Option<u32>,
        #[arg(long)]
        dynamic: bool,
        #[arg(required = true, trailing_var_arg = true)]
        prompt: Vec<String>,
    },
    Edit {
        id: String,
        #[arg(long, conflicts_with = "dynamic")]
        every: Option<u32>,
        #[arg(long)]
        dynamic: bool,
        #[arg(trailing_var_arg = true)]
        prompt: Vec<String>,
    },
    Stop {
        id: String,
    },
    Clear {
        id: String,
    },
}
#[derive(Args)]
pub(crate) struct AutomationCmd {
    #[command(subcommand)]
    pub(crate) command: AutomationCommands,
}
#[derive(Subcommand)]
pub(crate) enum AutomationCommands {
    /// Caller-owned Session tasks; pass the returned cursor for another page.
    List {
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        ended: bool,
        #[arg(long)]
        cursor: Option<String>,
    },
    /// Native maintenance callbacks belonging to this actual Computer/instance.
    Jobs {
        #[arg(long)]
        computer: String,
        #[command(subcommand)]
        command: Option<JobCommands>,
    },
}
#[derive(Subcommand)]
pub(crate) enum JobCommands {
    List,
    Pause { id: String },
    Resume { id: String },
    RunOnce { id: String },
}

#[derive(Args)]
pub(crate) struct ArtifactsCmd {
    #[command(subcommand)]
    pub(crate) command: ArtifactsCommands,
}

#[derive(Subcommand)]
pub(crate) enum ArtifactsCommands {
    /// Publish one local regular file as an immutable Session artifact revision.
    Publish(ArtifactPublishCmd),
    /// List authorized Session artifacts or the caller's saved artifact library.
    List(ArtifactListCmd),
}

#[derive(Args)]
pub(crate) struct ArtifactPublishCmd {
    /// Target Talos Session ID.
    #[arg(
        long,
        conflicts_with = "acp_session",
        required_unless_present = "acp_session"
    )]
    pub(crate) session: Option<String>,

    /// Target exact ACP native Session ID.
    #[arg(long, conflicts_with = "session", required_unless_present = "session")]
    pub(crate) acp_session: Option<String>,

    /// Optional ACP provider ID qualifying --acp-session.
    #[arg(long, requires = "acp_session")]
    pub(crate) provider: Option<String>,

    /// Optional plain text title (up to 160 characters).
    #[arg(long)]
    pub(crate) title: Option<String>,

    /// Optional opaque delivery group label.
    #[arg(long)]
    pub(crate) group: Option<String>,

    /// Optional stable request ID reused across retries.
    #[arg(long)]
    pub(crate) request_id: Option<String>,

    /// Local regular file to publish.
    pub(crate) path: std::path::PathBuf,
}

#[derive(Args)]
pub(crate) struct ArtifactListCmd {
    /// Restrict results to one Talos Session.
    #[arg(long)]
    pub(crate) session: Option<String>,

    /// Restrict results to one authorized Project.
    #[arg(long, conflicts_with = "without_project")]
    pub(crate) project: Option<String>,

    /// Restrict results to artifacts without a producing Project.
    #[arg(long, conflicts_with = "project")]
    pub(crate) without_project: bool,

    /// Pagination cursor returned by a previous list call.
    #[arg(long)]
    pub(crate) cursor: Option<String>,

    /// Maximum number of rows to return.
    #[arg(long)]
    pub(crate) limit: Option<u32>,

    /// Output JSON instead of a human-readable list.
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Args)]
pub(crate) struct FilesCmd {
    #[command(subcommand)]
    pub(crate) command: FilesCommands,
}

#[derive(Subcommand)]
pub(crate) enum FilesCommands {
    /// Download authorized File bytes into a new local file.
    Download(FileDownloadCmd),
}

#[derive(Args)]
pub(crate) struct FileDownloadCmd {
    /// File ID to download.
    pub(crate) file_id: String,

    /// Destination path for the new local file.
    #[arg(long, value_name = "PATH")]
    pub(crate) output: std::path::PathBuf,
}

#[derive(Args)]
pub(crate) struct WorktreeSession {
    /// Talos Session ID, including for external Agents.
    #[arg(long, value_parser = parse_session_id)]
    session: String,
}

fn parse_session_id(value: &str) -> Result<String, String> {
    if value.trim().is_empty() {
        return Err("--session must not be empty".into());
    }
    Ok(value.to_owned())
}

fn parse_checkout(value: &str) -> Result<std::path::PathBuf, String> {
    let path = std::path::PathBuf::from(value);
    if !path.is_absolute() {
        return Err("--checkout must be an absolute path on the execution Computer".into());
    }
    Ok(path)
}

#[derive(clap::Args)]
pub(crate) struct SwitchOptions {
    #[command(flatten)]
    target: WorktreeSession,
    /// Schedule the switch after the active Turn succeeds.
    #[arg(long)]
    defer: bool,
    /// Resume the remaining user task once in the verified destination.
    #[arg(long = "continue", requires = "defer")]
    continue_task: bool,
}

impl SwitchOptions {
    fn request(self, change: talos_types::WorktreeSwitch) -> talos_types::GitWorktreeRequest {
        use talos_types::{GitWorktreeRequest as Request, WorktreeSwitch as Change};
        let session_id = self.target.session;
        if self.defer {
            return Request::Defer {
                session_id,
                client_request_id: uuid::Uuid::new_v4().to_string(),
                continue_task: self.continue_task,
                change,
            };
        }
        match change {
            Change::Create {
                branch_name,
                base_ref,
            } => Request::Create {
                session_id,
                branch_name,
                base_ref,
            },
            Change::Bind { checkout } => Request::Rebind {
                session_id,
                checkout,
            },
            Change::Unbind => Request::Unbind { session_id },
        }
    }
}

#[derive(Subcommand)]
pub(crate) enum WorktreeCommand {
    /// Show the saved binding, including an unavailable checkout.
    Status {
        #[command(flatten)]
        target: WorktreeSession,
        /// Read a specific deferred operation instead of the most recent one.
        #[arg(long)]
        operation: Option<String>,
    },
    /// List the repository's worktrees and branches.
    List(WorktreeSession),
    /// Create a linked checkout and bind it to the Session.
    Create {
        #[command(flatten)]
        target: SwitchOptions,
        /// Short kebab-case task name. Talos allocates the final branch.
        #[arg(long)]
        name: Option<String>,
        /// Local or remote-tracking branch. Defaults to HEAD.
        #[arg(long)]
        base: Option<String>,
    },
    /// Request owner approval to remove a released checkout, retaining its branch.
    Remove {
        #[command(flatten)]
        target: WorktreeSession,
        #[arg(long, value_parser = parse_checkout)]
        checkout: std::path::PathBuf,
        /// Fully qualified integration branch, e.g. refs/heads/main.
        #[arg(long)]
        merged_into: String,
    },
    /// Bind the Session to an existing linked worktree.
    Bind {
        #[command(flatten)]
        target: SwitchOptions,
        /// Absolute checkout path on the execution Computer.
        #[arg(long, value_parser = parse_checkout)]
        checkout: std::path::PathBuf,
    },
    /// Return the Session to its original directory and keep the files.
    Unbind(SwitchOptions),
}

impl From<WorktreeCommand> for talos_sdk::GitWorktreeRequest {
    fn from(command: WorktreeCommand) -> Self {
        match command {
            WorktreeCommand::Create { target, name, base } => {
                target.request(talos_types::WorktreeSwitch::Create {
                    branch_name: name,
                    base_ref: base,
                })
            }
            WorktreeCommand::Remove {
                target,
                checkout,
                merged_into,
            } => Self::Remove {
                session_id: target.session,
                checkout,
                merged_into,
            },
            WorktreeCommand::Status {
                target,
                operation: Some(operation_id),
            } => Self::SwitchStatus {
                session_id: target.session,
                operation_id,
            },
            WorktreeCommand::Status {
                target,
                operation: None,
            } => Self::Status {
                session_id: target.session,
            },
            WorktreeCommand::List(target) => Self::List {
                session_id: target.session,
            },
            WorktreeCommand::Bind { target, checkout } => {
                target.request(talos_types::WorktreeSwitch::Bind { checkout })
            }
            WorktreeCommand::Unbind(target) => target.request(talos_types::WorktreeSwitch::Unbind),
        }
    }
}
