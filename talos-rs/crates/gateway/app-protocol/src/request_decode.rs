//! Decode app requests through the shared typed parameter contracts.
use super::*;

impl ClientRequest {
    pub fn decode(
        method: &str,
        params: Option<serde_json::Value>,
    ) -> Result<Self, AppServerErrorBody> {
        let method_kind = ClientMethod::from_str(method)?;
        let params_value = params.unwrap_or_else(|| match method_kind {
            ClientMethod::DesktopWorkerIdentity
            | ClientMethod::TrajectoryCapabilities
            | ClientMethod::ComputerLocal => serde_json::Value::Null,
            _ => serde_json::Value::Object(Default::default()),
        });
        let params = match method_kind {
            ClientMethod::AgentProviderList => {
                ClientRequestParams::AgentProviderList(decode(params_value)?)
            }
            ClientMethod::AgentList => ClientRequestParams::AgentList(decode(params_value)?),
            ClientMethod::AgentRead => ClientRequestParams::AgentRead(decode(params_value)?),
            ClientMethod::AgentCreate => ClientRequestParams::AgentCreate(decode(params_value)?),
            ClientMethod::AgentUpdate => ClientRequestParams::AgentUpdate(decode(params_value)?),
            ClientMethod::AgentDelete => ClientRequestParams::AgentDelete(decode(params_value)?),
            ClientMethod::AutomationRead => {
                ClientRequestParams::AutomationRead(decode(params_value)?)
            }
            ClientMethod::AutomationExecute => {
                ClientRequestParams::AutomationExecute(decode(params_value)?)
            }
            ClientMethod::AutomationList => {
                ClientRequestParams::AutomationList(decode(params_value)?)
            }
            ClientMethod::AutomationCommandCatalog => {
                ClientRequestParams::AutomationCommandCatalog(decode(params_value)?)
            }
            ClientMethod::AutomationResolveCommand => {
                ClientRequestParams::AutomationResolveCommand(decode(params_value)?)
            }
            ClientMethod::BuiltinJobList => {
                ClientRequestParams::BuiltinJobList(decode(params_value)?)
            }
            ClientMethod::BuiltinJobControl => {
                ClientRequestParams::BuiltinJobControl(decode(params_value)?)
            }

            ClientMethod::Initialize => ClientRequestParams::Initialize(decode(params_value)?),
            ClientMethod::DesktopStreamOpen => {
                ClientRequestParams::DesktopStreamOpen(decode(params_value)?)
            }
            ClientMethod::DesktopStreamSend => {
                ClientRequestParams::DesktopStreamSend(decode(params_value)?)
            }
            ClientMethod::DesktopStreamClose => {
                ClientRequestParams::DesktopStreamClose(decode(params_value)?)
            }
            ClientMethod::DesktopWorkerIdentity => {
                ClientRequestParams::DesktopWorkerIdentity(decode(params_value)?)
            }
            ClientMethod::DesktopWorkerEnroll => {
                ClientRequestParams::DesktopWorkerEnroll(decode(params_value)?)
            }
            ClientMethod::ComputerLocal => {
                ClientRequestParams::ComputerLocal(decode(params_value)?)
            }
            ClientMethod::ComputerList => ClientRequestParams::ComputerList(decode(params_value)?),
            ClientMethod::ComputerRead => ClientRequestParams::ComputerRead(decode(params_value)?),
            ClientMethod::ComputerCreate => {
                ClientRequestParams::ComputerCreate(decode(params_value)?)
            }
            ClientMethod::ComputerRename => {
                ClientRequestParams::ComputerRename(decode(params_value)?)
            }
            ClientMethod::ComputerDelete => {
                ClientRequestParams::ComputerDelete(decode(params_value)?)
            }
            ClientMethod::ComputerSetStatus => {
                ClientRequestParams::ComputerSetStatus(decode(params_value)?)
            }
            ClientMethod::ComputerRotateCredential => {
                ClientRequestParams::ComputerRotateCredential(decode(params_value)?)
            }
            ClientMethod::ComputerReadManagedWorker => {
                ClientRequestParams::ComputerReadManagedWorker(decode(params_value)?)
            }
            ClientMethod::ComputerCreateManagedWorker => {
                ClientRequestParams::ComputerCreateManagedWorker(decode(params_value)?)
            }
            ClientMethod::ComputerStartManagedWorker => {
                ClientRequestParams::ComputerStartManagedWorker(decode(params_value)?)
            }
            ClientMethod::ComputerStopManagedWorker => {
                ClientRequestParams::ComputerStopManagedWorker(decode(params_value)?)
            }
            ClientMethod::ComputerResetManagedWorker => {
                ClientRequestParams::ComputerResetManagedWorker(decode(params_value)?)
            }
            ClientMethod::ComputerDeleteManagedWorker => {
                ClientRequestParams::ComputerDeleteManagedWorker(decode(params_value)?)
            }
            ClientMethod::ProfileRead => ClientRequestParams::ProfileRead(decode(params_value)?),
            ClientMethod::TrajectoryCapabilities => {
                ClientRequestParams::TrajectoryCapabilities(decode(params_value)?)
            }
            ClientMethod::TrajectoryReadTurn => {
                ClientRequestParams::TrajectoryReadTurn(decode(params_value)?)
            }
            ClientMethod::TrajectoryReadRequest => {
                ClientRequestParams::TrajectoryReadRequest(decode(params_value)?)
            }
            ClientMethod::TrajectoryReadTool => {
                ClientRequestParams::TrajectoryReadTool(decode(params_value)?)
            }
            ClientMethod::TrajectoryReadPayload => {
                ClientRequestParams::TrajectoryReadPayload(decode(params_value)?)
            }
            ClientMethod::SessionList => ClientRequestParams::SessionList(decode(params_value)?),
            ClientMethod::SessionGet => ClientRequestParams::SessionGet(decode(params_value)?),
            ClientMethod::SessionPatch => ClientRequestParams::SessionPatch(decode(params_value)?),
            ClientMethod::SessionDelete => {
                ClientRequestParams::SessionDelete(decode(params_value)?)
            }
            ClientMethod::SessionClose => ClientRequestParams::SessionClose(decode(params_value)?),
            ClientMethod::SessionCompact => {
                ClientRequestParams::SessionCompact(decode(params_value)?)
            }
            ClientMethod::SessionClear => ClientRequestParams::SessionClear(decode(params_value)?),
            ClientMethod::SessionFork => ClientRequestParams::SessionFork(decode(params_value)?),
            ClientMethod::SessionRebuildView => {
                ClientRequestParams::SessionRebuildView(decode(params_value)?)
            }
            ClientMethod::SessionActiveTurn => {
                ClientRequestParams::SessionActiveTurn(decode(params_value)?)
            }
            ClientMethod::SessionActivity => {
                ClientRequestParams::SessionActivity(decode(params_value)?)
            }
            ClientMethod::SessionSubagents => {
                ClientRequestParams::SessionSubagents(decode(params_value)?)
            }
            ClientMethod::SessionHistory => {
                ClientRequestParams::SessionHistory(decode(params_value)?)
            }
            ClientMethod::TimelineRecover => {
                ClientRequestParams::TimelineRecover(decode(params_value)?)
            }
            ClientMethod::ProjectCreate => {
                ClientRequestParams::ProjectCreate(decode(params_value)?)
            }
            ClientMethod::ProjectList => ClientRequestParams::ProjectList(decode(params_value)?),
            ClientMethod::ProjectRead => ClientRequestParams::ProjectRead(decode(params_value)?),
            ClientMethod::ProjectPatch => ClientRequestParams::ProjectPatch(decode(params_value)?),
            ClientMethod::ProjectDelete => {
                ClientRequestParams::ProjectDelete(decode(params_value)?)
            }
            ClientMethod::GitCheckoutRead => {
                ClientRequestParams::GitCheckoutRead(decode(params_value)?)
            }
            ClientMethod::FsDirectoryRead => {
                ClientRequestParams::FsDirectoryRead(decode(params_value)?)
            }
            ClientMethod::FsDirectoryCreate => {
                ClientRequestParams::FsDirectoryCreate(decode(params_value)?)
            }
            ClientMethod::TurnStart => ClientRequestParams::TurnStart(decode(params_value)?),
            ClientMethod::TurnInterrupt => {
                ClientRequestParams::TurnInterrupt(decode(params_value)?)
            }
            ClientMethod::TurnInput => ClientRequestParams::TurnInput(decode(params_value)?),
            ClientMethod::TurnRetry => ClientRequestParams::TurnRetry(decode(params_value)?),
            ClientMethod::MessageQueueAdd => {
                ClientRequestParams::MessageQueueAdd(decode(params_value)?)
            }
            ClientMethod::MessageQueueList => {
                ClientRequestParams::MessageQueueList(decode(params_value)?)
            }
            ClientMethod::MessageQueueUpdate => {
                ClientRequestParams::MessageQueueUpdate(decode(params_value)?)
            }
            ClientMethod::MessageQueueDelete => {
                ClientRequestParams::MessageQueueDelete(decode(params_value)?)
            }
            ClientMethod::MessageQueueReorder => {
                ClientRequestParams::MessageQueueReorder(decode(params_value)?)
            }
            ClientMethod::MessageQueueStart => {
                ClientRequestParams::MessageQueueStart(decode(params_value)?)
            }
            ClientMethod::EventSubscribe => {
                ClientRequestParams::EventSubscribe(decode(params_value)?)
            }
            ClientMethod::EventUnsubscribe => {
                ClientRequestParams::EventUnsubscribe(decode(params_value)?)
            }
            ClientMethod::ModelList => ClientRequestParams::ModelList(decode(params_value)?),
            ClientMethod::ConfigGet => ClientRequestParams::ConfigGet(decode(params_value)?),
            ClientMethod::ConfigUpdate => ClientRequestParams::ConfigUpdate(decode(params_value)?),
            ClientMethod::ConfigDelete => ClientRequestParams::ConfigDelete(decode(params_value)?),
            ClientMethod::ConfigReload => ClientRequestParams::ConfigReload(decode(params_value)?),
            ClientMethod::FileUpload => ClientRequestParams::FileUpload(decode(params_value)?),
            ClientMethod::FileList => ClientRequestParams::FileList(decode(params_value)?),
            ClientMethod::FileRead => ClientRequestParams::FileRead(decode(params_value)?),
            ClientMethod::FileContent => ClientRequestParams::FileContent(decode(params_value)?),
            ClientMethod::FilePreviewPrepare => {
                ClientRequestParams::FilePreviewPrepare(decode(params_value)?)
            }
            ClientMethod::FilePreviewRead => {
                ClientRequestParams::FilePreviewRead(decode(params_value)?)
            }
            ClientMethod::FilePreviewClose => {
                ClientRequestParams::FilePreviewClose(decode(params_value)?)
            }

            ClientMethod::FileUpdate => ClientRequestParams::FileUpdate(decode(params_value)?),
            ClientMethod::FileDelete => ClientRequestParams::FileDelete(decode(params_value)?),
            ClientMethod::MemoryFileList => {
                ClientRequestParams::MemoryFileList(decode(params_value)?)
            }
            ClientMethod::MemoryFileRead => {
                ClientRequestParams::MemoryFileRead(decode(params_value)?)
            }
            ClientMethod::MemoryFileWrite => {
                ClientRequestParams::MemoryFileWrite(decode(params_value)?)
            }
            ClientMethod::WorkspaceInfo => {
                ClientRequestParams::WorkspaceInfo(decode(params_value)?)
            }
            ClientMethod::WorkspaceDocList => {
                ClientRequestParams::WorkspaceDocList(decode(params_value)?)
            }
            ClientMethod::WorkspaceDocRead => {
                ClientRequestParams::WorkspaceDocRead(decode(params_value)?)
            }
            ClientMethod::WorkspaceDocWrite => {
                ClientRequestParams::WorkspaceDocWrite(decode(params_value)?)
            }
            ClientMethod::SkillsList => ClientRequestParams::SkillsList(decode(params_value)?),
            ClientMethod::SkillsRefresh => {
                ClientRequestParams::SkillsRefresh(decode(params_value)?)
            }
            ClientMethod::SkillsSuggest => {
                ClientRequestParams::SkillsSuggest(decode(params_value)?)
            }
            ClientMethod::SkillsRead => ClientRequestParams::SkillsRead(decode(params_value)?),
            ClientMethod::SkillsResolve => {
                ClientRequestParams::SkillsResolve(decode(params_value)?)
            }
            ClientMethod::PluginSourceList => {
                ClientRequestParams::PluginSourceList(decode(params_value)?)
            }
            ClientMethod::PluginSourceAdd => {
                ClientRequestParams::PluginSourceAdd(decode(params_value)?)
            }
            ClientMethod::PluginSourceRefresh => {
                ClientRequestParams::PluginSourceRefresh(decode(params_value)?)
            }
            ClientMethod::PluginSourceRemove => {
                ClientRequestParams::PluginSourceRemove(decode(params_value)?)
            }
            ClientMethod::PluginSearch => ClientRequestParams::PluginSearch(decode(params_value)?),
            ClientMethod::McpServerImport => {
                ClientRequestParams::McpServerImport(decode(params_value)?)
            }
            ClientMethod::McpAuthenticationStart => {
                ClientRequestParams::McpAuthenticationStart(decode(params_value)?)
            }
            ClientMethod::McpAuthenticationRead => {
                ClientRequestParams::McpAuthenticationRead(decode(params_value)?)
            }
            ClientMethod::McpCredentialsUpdate => {
                ClientRequestParams::McpCredentialsUpdate(decode(params_value)?)
            }
            ClientMethod::DesktopOpen => ClientRequestParams::DesktopOpen(decode(params_value)?),
            ClientMethod::Browser => ClientRequestParams::Browser(decode(params_value)?),
            ClientMethod::McpServerList => {
                ClientRequestParams::McpServerList(decode(params_value)?)
            }
            ClientMethod::PluginList => ClientRequestParams::PluginList(decode(params_value)?),
            ClientMethod::PluginRead => ClientRequestParams::PluginRead(decode(params_value)?),
            ClientMethod::PluginInstall => {
                ClientRequestParams::PluginInstall(decode(params_value)?)
            }
            ClientMethod::PluginUpdate => ClientRequestParams::PluginUpdate(decode(params_value)?),
            ClientMethod::PluginUninstall => {
                ClientRequestParams::PluginUninstall(decode(params_value)?)
            }
            ClientMethod::PluginEnable => ClientRequestParams::PluginEnable(decode(params_value)?),
            ClientMethod::PluginDisable => {
                ClientRequestParams::PluginDisable(decode(params_value)?)
            }
            ClientMethod::AuthLogout => ClientRequestParams::AuthLogout(decode(params_value)?),
            ClientMethod::AuthLoginStart => {
                ClientRequestParams::AuthLoginStart(decode(params_value)?)
            }
            ClientMethod::AuthLoginStatus => {
                ClientRequestParams::AuthLoginStatus(decode(params_value)?)
            }
            ClientMethod::AuthLoginCancel => {
                ClientRequestParams::AuthLoginCancel(decode(params_value)?)
            }
            ClientMethod::AuthSessionRead => {
                ClientRequestParams::AuthSessionRead(decode(params_value)?)
            }
            ClientMethod::AuthSessionClear => {
                ClientRequestParams::AuthSessionClear(decode(params_value)?)
            }
            ClientMethod::UserCurrent => ClientRequestParams::UserCurrent(decode(params_value)?),
            ClientMethod::MemorySearch => ClientRequestParams::MemorySearch(decode(params_value)?),
            ClientMethod::MemoryGet => ClientRequestParams::MemoryGet(decode(params_value)?),
        };
        Ok(Self {
            computer_id: None,
            method: method_kind,
            params,
        })
    }
}

fn decode<T: for<'de> Deserialize<'de>>(value: serde_json::Value) -> Result<T, AppServerErrorBody> {
    serde_json::from_value(value)
        .map_err(|error| AppServerErrorBody::invalid_params(error.to_string()))
}
