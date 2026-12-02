use clap::{ArgGroup, Args, Subcommand, ValueEnum};
use std::path::PathBuf;

#[derive(Args)]
pub(crate) struct NativeSessionCmd {
    /// Authorized Talos anchor; New, Fork and Open require an empty destination.
    #[arg(long, global = true)]
    pub(super) session: Option<String>,
    #[command(subcommand)]
    pub(super) command: NativeCommands,
}

#[derive(Subcommand)]
pub(super) enum NativeCommands {
    /// Create an empty Talos Session without starting a Turn.
    CreateDestination(DestinationArgs),
    #[command(flatten)]
    Manage(ManagementCommands),
}

#[derive(Args)]
pub(super) struct DestinationArgs {
    /// Explicit ID; a fresh UUID is generated when omitted.
    #[arg(long)]
    pub(super) session_id: Option<String>,
    #[arg(long)]
    pub(super) node: Option<String>,
    /// Provider-qualified model from the selected Computer's catalog.
    #[arg(long)]
    pub(super) model: Option<String>,
    #[arg(long)]
    pub(super) project: Option<String>,
    #[arg(long)]
    pub(super) current_directory: Option<PathBuf>,
}

#[derive(Subcommand)]
pub(super) enum ManagementCommands {
    Capabilities,
    Providers,
    /// Read authentication metadata without logging in or out.
    AuthStatus,
    Cursors,
    DisableProvider {
        #[arg(long)]
        provider_id: String,
    },
    /// Configure routing using explicit input; no Talos credentials are copied.
    SetProvider {
        #[arg(long)]
        provider_id: String,
        #[arg(long, value_enum)]
        api_type: LlmProtocol,
        #[arg(long)]
        base_url: String,
        /// Repeat --header NAME VALUE. Values must be supplied explicitly.
        #[arg(long, num_args = 2, value_names = ["NAME", "VALUE"], action = clap::ArgAction::Append)]
        header: Vec<String>,
    },
    New(InitialConfigArgs),
    List {
        #[arg(long)]
        cursor: Option<String>,
        #[arg(long, value_enum, default_value = "exclude")]
        archived: ArchiveFilter,
    },
    Status(TargetArgs),
    Options {
        #[command(flatten)]
        target: TargetArgs,
        /// Resolve defaults for a new native session without creating one.
        #[arg(long, conflicts_with = "target_id")]
        defaults: bool,
    },
    SetConfig {
        #[arg(long)]
        config_id: String,
        #[command(flatten)]
        value: ConfigValueArgs,
    },
    SetTitle {
        #[command(flatten)]
        target: TargetArgs,
        #[arg(long)]
        title: String,
    },
    Fork {
        #[command(flatten)]
        target: TargetArgs,
        /// Announced source cursor; omission requests the provider default.
        #[arg(long)]
        cursor_id: Option<String>,
        #[command(flatten)]
        setup: InitialConfigArgs,
    },
    Open {
        #[command(flatten)]
        target: TargetArgs,
        #[command(flatten)]
        setup: InitialConfigArgs,
    },
    Archive(TargetArgs),
    Unarchive(TargetArgs),
    Delete(TargetArgs),
    Close(TargetArgs),
}

#[derive(Args)]
#[command(group(ArgGroup::new("target_page").args(["page_cursor", "first_page"]).multiple(false)))]
pub(super) struct TargetArgs {
    /// Omit for Current; list entries require the exact page and filter proof.
    #[arg(long, requires_all = ["target_page", "archived"])]
    pub(super) target_id: Option<String>,
    /// Empty-string page cursors remain valid tokens.
    #[arg(long, requires = "target_id")]
    pub(super) page_cursor: Option<String>,
    #[arg(long, requires = "target_id")]
    pub(super) first_page: bool,
    #[arg(long, value_enum, requires = "target_id")]
    pub(super) archived: Option<ArchiveFilter>,
}

#[derive(Args)]
#[group(required = true, multiple = false)]
pub(super) struct ConfigValueArgs {
    #[arg(long)]
    pub(super) value_id: Option<String>,
    #[arg(long, action = clap::ArgAction::Set)]
    pub(super) boolean: Option<bool>,
}

#[derive(Args)]
#[command(group(ArgGroup::new("setup_value").args(["value_id", "boolean"]).multiple(false)))]
pub(super) struct InitialConfigArgs {
    /// One optional setup override; use the typed SDK for multiple overrides.
    #[arg(long, requires = "setup_value")]
    pub(super) config_id: Option<String>,
    #[arg(long, requires = "config_id")]
    pub(super) value_id: Option<String>,
    #[arg(long, requires = "config_id", action = clap::ArgAction::Set)]
    pub(super) boolean: Option<bool>,
}

#[derive(Clone, Copy, ValueEnum)]
pub(super) enum ArchiveFilter {
    Exclude,
    Include,
    Only,
}

#[derive(Clone, Copy, ValueEnum)]
pub(super) enum LlmProtocol {
    Anthropic,
    OpenAi,
    Azure,
    Vertex,
    Bedrock,
}
