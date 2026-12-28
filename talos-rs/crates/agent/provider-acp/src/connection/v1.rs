//! ACP V1 differences at the SDK boundary. The shared Provider owns the
//! routes, bindings, permission continuations, output and Turn lifecycle.
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use agent_client_protocol::{
    schema::ProtocolVersion,
    v1::{self, schema as api, ConnectionTo},
    v2::schema,
    Agent, ConnectTo, Error,
};
use talos_agent::AgentResult;
use talos_error::{ErrorCode, TalosError};

use crate::connection::{
    self, register, route, serve_peer, ClientSetup, Incoming, NativeSession, Routes,
};
use crate::interaction::{form, Interaction, PermissionResponder};
use crate::sdk_error;

pub(super) struct Client(pub(super) ClientSetup);

impl ConnectTo<Agent> for Client {
    async fn connect_to(
        self,
        agent: impl ConnectTo<agent_client_protocol::Client>,
    ) -> Result<(), Error> {
        let ClientSetup {
            routes,
            ready,
            v1_concurrent_prompt,
        } = self.0;
        let permissions = routes.clone();
        let forms = routes.clone();
        agent_client_protocol::Client
            .v1()
            .name("talos")
            .on_receive_notification(
                async move |event: api::SessionNotification, _: ConnectionTo<Agent>| {
                    let id = schema::SessionId::from(event.session_id.0);
                    if let Some(update) = update(event.update)? {
                        route(&routes, &id, Incoming::Update(Box::new(update))).await?;
                    }
                    Ok(())
                },
                agent_client_protocol::on_receive_notification!(),
            )
            .on_receive_request(
                async move |request: api::RequestPermissionRequest,
                            responder: v1::Responder<api::RequestPermissionResponse>,
                            _: ConnectionTo<Agent>| {
                    let id = schema::SessionId::from(request.session_id.0);
                    let tool = tool_update(request.tool_call)?;
                    let title = tool
                        .title
                        .value()
                        .cloned()
                        .unwrap_or_else(|| tool.tool_call_id.to_string());
                    let permission = schema::RequestPermissionRequest::new(
                        id.clone(),
                        title,
                        shared(request.options)?,
                    )
                    .description(permission_diff(&tool))
                    .subject(schema::RequestPermissionSubject::ToolCall(Box::new(
                        schema::ToolCallPermissionSubject::new(tool),
                    )));
                    let interaction = Interaction::Permission {
                        request: Box::new(permission),
                        responder: PermissionResponder::V1(responder),
                    };
                    route(
                        &permissions,
                        &id,
                        Incoming::Interaction(Box::new(interaction)),
                    )
                    .await
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: api::CreateElicitationRequest,
                            responder: v1::Responder<api::CreateElicitationResponse>,
                            _: ConnectionTo<Agent>| {
                    let api::ElicitationScope::Session(scope) = request.scope() else {
                        return responder.respond_with_error(
                            Error::invalid_params().data("Expected a Session for ACP elicitation"),
                        );
                    };
                    let form_interaction = match form::from_v1(&request) {
                        Ok(parsed) => parsed,
                        Err(error) => return responder.respond_with_error(error),
                    };
                    let id = schema::SessionId::from(scope.session_id.0.clone());
                    let interaction = Interaction::Form {
                        interaction: Box::new(form_interaction),
                        call_id: scope.tool_call_id.as_ref().map(ToString::to_string),
                        responder: form::FormResponder::V1(responder),
                    };
                    route(&forms, &id, Incoming::Interaction(Box::new(interaction))).await
                },
                agent_client_protocol::on_receive_request!(),
            )
            .connect_with(agent, async move |connection| {
                let init = connection
                    .send_request(
                        api::InitializeRequest::new(ProtocolVersion::V1)
                            .client_capabilities(
                                api::ClientCapabilities::new()
                                    .session(
                                        api::ClientSessionCapabilities::new()
                                            .cursors(api::SessionCursorsCapabilities::new())
                                            .compaction(api::CompactionCapabilities::new()),
                                    )
                                    .elicitation(
                                        api::ElicitationCapabilities::new()
                                            .form(api::ElicitationFormCapabilities::new()),
                                    ),
                            )
                            .client_info(api::Implementation::new(
                                "talos",
                                env!("CARGO_PKG_VERSION"),
                            )),
                    )
                    .block_task()
                    .await?;
                let peer = Peer {
                    connection: connection.clone(),
                    info: init.agent_info,
                    capabilities: Arc::new(init.agent_capabilities),
                    concurrent_prompt: v1_concurrent_prompt,
                };
                serve_peer(ready, connection::Peer::V1(peer), connection.terminated()).await
            })
            .await
    }
}

// Only fields with the same serialized schema use this conversion. Method
// dispatch, version negotiation and envelope validation belong to the SDK.
pub(crate) fn shared<T: serde::de::DeserializeOwned>(
    value: impl serde::Serialize,
) -> Result<T, Error> {
    serde_json::to_value(value)
        .and_then(serde_json::from_value)
        .map_err(Error::into_internal_error)
}

fn chunk(chunk: api::ContentChunk) -> Result<schema::ContentChunk, Error> {
    // V1 permits anonymous chunks. TurnOutput already scopes by Turn and role.
    let id = chunk
        .message_id
        .map(|id| id.to_string())
        .unwrap_or_default();
    Ok(schema::ContentChunk::new(
        shared::<schema::ContentBlock>(chunk.content)?,
        id,
    ))
}

fn tool_update(mut call: api::ToolCallUpdate) -> Result<schema::ToolCallUpdate, Error> {
    // V2 skips unrecognized items when decoding a collection. Convert V1
    // snapshots individually so a path/oldText/newText diff cannot disappear.
    let content = call.fields.content.take();
    let mut update: schema::ToolCallUpdate = shared(call)?;
    if let Some(items) = content {
        let mut blocks = Vec::with_capacity(items.len());
        for item in items {
            let api::ToolCallContent::Diff(diff) = item else {
                blocks.push(shared(item)?);
                continue;
            };
            let path = diff.path.to_string_lossy();
            let old = diff.old_text.as_deref();
            let before = old.map_or("/dev/null", |_| path.as_ref());
            let mut patch = similar::TextDiff::configure()
                .timeout(Duration::from_millis(50))
                .diff_lines(old.unwrap_or_default(), &diff.new_text)
                .unified_diff()
                .header(before, &path)
                .to_string();
            // An empty new file has no hunks. Keep its path in the approval.
            if patch.is_empty() {
                patch = format!("--- {before}\n+++ {path}\n");
            }
            let change = if old.is_some() {
                schema::DiffChange::modify(diff.path)
            } else {
                schema::DiffChange::add(diff.path)
            };
            blocks.push(schema::Diff::patch(patch, vec![change]).into());
        }
        update = update.content(blocks);
    }
    Ok(update)
}

fn permission_diff(tool: &schema::ToolCallUpdate) -> Option<String> {
    let mut description = String::new();
    for item in tool.content.value()? {
        if let schema::ToolCallContent::Diff(diff) = item {
            if let Some(patch) = &diff.patch {
                description.push_str(&patch.text);
            }
        }
    }
    (!description.is_empty()).then_some(description)
}

fn update(update: api::SessionUpdate) -> Result<Option<schema::SessionUpdate>, Error> {
    use api::SessionUpdate as From;
    use schema::SessionUpdate as To;
    Ok(Some(match update {
        From::AgentMessageChunk(c) => To::AgentMessageChunk(chunk(c)?),
        From::AgentThoughtChunk(c) => To::AgentThoughtChunk(chunk(c)?),
        From::UserMessageChunk(c) => To::UserMessageChunk(chunk(c)?),
        From::SessionInfoUpdate(info) => {
            To::SessionInfoUpdate(schema::SessionInfoUpdate::new().title(info.title))
        }
        From::CursorUpdate(cursor) => To::CursorUpdate(shared(cursor)?),
        From::ToolCall(call) if call.content.is_empty() => To::ToolCallUpdate(shared(call)?),
        From::ToolCall(call) => To::ToolCallUpdate(tool_update(call.into())?),
        From::ToolCallUpdate(call) => To::ToolCallUpdate(tool_update(call)?),
        From::ConfigOptionUpdate(c) => {
            To::ConfigOptionUpdate(schema::ConfigOptionUpdate::new(options(c.config_options)?))
        }
        From::UsageUpdate(usage) => To::UsageUpdate(
            schema::UsageUpdate::new()
                .used(usage.used)
                .size(usage.size)
                .cost(shared::<Option<schema::Cost>>(usage.cost)?),
        ),
        From::CompactionUpdate(compaction) => {
            let status = match compaction.status {
                api::CompactionStatus::InProgress => schema::CompactionStatus::InProgress,
                api::CompactionStatus::Completed => schema::CompactionStatus::Completed,
                api::CompactionStatus::Failed => schema::CompactionStatus::Failed,
                api::CompactionStatus::Cancelled => schema::CompactionStatus::Cancelled,
                api::CompactionStatus::Other(other) => schema::CompactionStatus::Other(other),
                _ => schema::CompactionStatus::InProgress,
            };
            let mut mapped = schema::CompactionUpdate::new(compaction.compaction_id.0)
                .status(status)
                .error(compaction.error)
                .meta(compaction.meta);
            mapped.summary = shared(compaction.summary)?;
            To::CompactionUpdate(mapped)
        }
        From::CompactionSummaryChunk(chunk) => To::CompactionSummaryChunk(
            schema::CompactionSummaryChunk::new(chunk.compaction_id.0, shared(chunk.content)?)
                .meta(chunk.meta),
        ),
        From::AvailableCommandsUpdate(commands) => {
            let mapped = commands
                .available_commands
                .into_iter()
                .map(|command| {
                    let mut out =
                        schema::Command::new(command.name, command.description).meta(command.meta);
                    if let Some(api::AvailableCommandInput::Unstructured(input)) = command.input {
                        out = out.input(schema::AvailableCommandInput::Text(
                            schema::TextCommandInput::new(input.hint).meta(input.meta),
                        ));
                    }
                    schema::AvailableCommand::Command(out)
                })
                .collect();
            To::AvailableCommandsUpdate(schema::AvailableCommandsUpdate::new(mapped))
        }
        _ => return Ok(None),
    }))
}

#[derive(Clone)]
pub(super) struct Peer {
    pub(super) connection: ConnectionTo<Agent>,
    pub(super) info: Option<api::Implementation>,
    pub(super) capabilities: Arc<api::AgentCapabilities>,
    pub(super) concurrent_prompt: bool,
}

#[derive(Clone)]
pub(super) struct Session {
    pub(super) id: schema::SessionId,
    peer: Peer,
    routes: Routes,
}

fn system_prompt(text: String) -> api::SystemPrompt {
    api::SystemPrompt::new(vec![api::ContentBlock::from(text)])
}

impl Peer {
    pub(super) fn prompt_capabilities(&self) -> schema::PromptCapabilities {
        let source = &self.capabilities.prompt_capabilities;
        let mut result = schema::PromptCapabilities::new();
        result.image = source.image.then(Default::default);
        result.audio = source.audio.then(Default::default);
        result.embedded_context = source.embedded_context.then(Default::default);
        result
    }

    pub(super) async fn probe(&self, cwd: &Path) -> AgentResult<Vec<schema::SessionConfigOption>> {
        let (tx, ready) = tokio::sync::oneshot::channel();
        let peer = self.clone();
        // A cancelled cache fill must still close a session created by a late reply.
        self.connection
            .send_request(api::NewSessionRequest::new(cwd.to_owned()))
            .on_receiving_result(async move |result| {
                let response = match result {
                    Ok(response) => response,
                    Err(error) => {
                        let _ = tx.send(Err(error));
                        return Ok(());
                    }
                };
                let close = api::CloseSessionRequest::new(response.session_id);
                peer.connection
                    .send_request(close)
                    .on_receiving_result(async move |closed| {
                        let _ = tx
                            .send(closed.and_then(|_| {
                                options(response.config_options.unwrap_or_default())
                            }));
                        Ok(())
                    })
            })
            .map_err(sdk_error)?;
        connection::await_ready(ready).await
    }

    pub(super) async fn discover(
        &self,
        cwd: &Path,
    ) -> AgentResult<Vec<schema::SessionConfigOption>> {
        let response = self
            .connection
            .send_request(api::SessionOptionsRequest::new(cwd))
            .block_task()
            .await
            .map_err(sdk_error)?;
        options(response.config_options.unwrap_or_default()).map_err(sdk_error)
    }

    pub(super) async fn create(
        &self,
        routes: &Routes,
        cwd: &Path,
        instructions: Option<String>,
    ) -> AgentResult<NativeSession> {
        let (ready_tx, ready) = tokio::sync::oneshot::channel();
        let routes = routes.clone();
        let peer = self.clone();
        self.connection
            .send_request(
                api::NewSessionRequest::new(cwd.to_owned())
                    .system_prompt(instructions.map(system_prompt)),
            )
            .on_receiving_result(async move |result| {
                let result = result.and_then(|response| {
                    let id = schema::SessionId::from(response.session_id.0);
                    let config = options(response.config_options.unwrap_or_default())?;
                    // pi-acp echoes this session/new metadata as an anonymous
                    // message. It can arrive after the first prompt has started.
                    let startup = response
                        .meta
                        .as_ref()
                        .and_then(|meta| meta.get("piAcp"))
                        .and_then(|pi| pi.get("startupInfo"))
                        .and_then(|value| value.as_str())
                        .filter(|text| !text.is_empty())
                        .map(Arc::from);
                    let (incoming, config_options, guard) =
                        register(&routes, &id, config, None, startup)?;
                    Ok(NativeSession {
                        incoming,
                        config_options,
                        available_commands: Vec::new(),
                        initial_usage: None,
                        _route: guard,
                        session: connection::Session::v1(Session {
                            id,
                            peer,
                            routes: routes.clone(),
                        }),
                    })
                });
                if let Err(Ok(native)) = ready_tx.send(result) {
                    native.session.close_detached();
                }
                Ok(())
            })
            .map_err(sdk_error)?;
        ready
            .await
            .map_err(|_| connection::disconnected())?
            .map_err(sdk_error)
    }

    pub(super) async fn fork(
        &self,
        source: &str,
        cwd: &Path,
        cursor: schema::CursorId,
    ) -> AgentResult<String> {
        let response = self
            .connection
            .send_request(
                api::ForkSessionRequest::new(source.to_owned(), cwd)
                    .cursor_id(api::CursorId::new(cursor.0)),
            )
            .block_task()
            .await
            .map_err(sdk_error)?;
        let id = response.session_id.to_string();
        self.close(&id).await.map_err(sdk_error)?;
        Ok(id)
    }

    pub(super) fn resume(
        &self,
        routes: &Routes,
        cwd: &Path,
        id: schema::SessionId,
        replay: bool,
        instructions: Option<String>,
    ) -> AgentResult<v1::SentRequest<(connection::Session, Vec<schema::SessionConfigOption>)>> {
        let request = if !replay && self.capabilities.session_capabilities.resume.is_some() {
            self.connection
                .send_request(
                    api::ResumeSessionRequest::new(id.0.clone(), cwd.to_owned())
                        .system_prompt(instructions.map(system_prompt)),
                )
                .map(|response| Ok(response.config_options))
        } else if self.capabilities.load_session {
            self.connection
                .send_request(
                    api::LoadSessionRequest::new(id.0.clone(), cwd.to_owned())
                        .system_prompt(instructions.map(system_prompt)),
                )
                .map(|response| Ok(response.config_options))
        } else {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "This Agent cannot reload the bound Session",
            ));
        };
        let session = connection::Session::v1(Session {
            id,
            peer: self.clone(),
            routes: routes.clone(),
        });
        Ok(request.map(move |config| Ok((session, options(config.unwrap_or_default())?))))
    }

    pub(super) fn can_close(&self) -> bool {
        self.capabilities.session_capabilities.close.is_some()
    }

    fn close_request(&self, id: &str) -> Option<v1::SentRequest<()>> {
        self.can_close().then(|| {
            self.connection
                .send_request(api::CloseSessionRequest::new(id.to_owned()))
                .map(|_| Ok(()))
        })
    }

    async fn close(&self, id: &str) -> Result<(), Error> {
        if let Some(request) = self.close_request(id) {
            request.block_task().await?;
        }
        Ok(())
    }
}

impl Session {
    pub(super) fn close_request(&self) -> Option<v1::SentRequest<()>> {
        self.peer.close_request(&self.id.0)
    }

    pub(super) fn cancel(&self) -> Result<(), Error> {
        self.peer
            .connection
            .send_notification(api::CancelNotification::new(self.id.0.clone()))
    }

    pub(super) async fn close(&self) -> Result<(), Error> {
        self.peer.close(&self.id.0).await
    }

    pub(super) fn submit(&self, prompt: Vec<schema::ContentBlock>) -> Result<(), Error> {
        let request = api::PromptRequest::new(self.id.0.clone(), shared(prompt)?);
        let reply = super::routing::reserve_reply(&self.routes, &self.id)?;
        // The callback runs in wire order, after the last streamed chunk.
        self.peer
            .connection
            .send_request(request)
            .on_receiving_result(async move |result| {
                reply.send(Incoming::V1End(Box::new(result.and_then(end))));
                Ok(())
            })
    }

    pub(super) fn set_option(
        &self,
        request: schema::SetSessionConfigOptionRequest,
    ) -> Result<v1::SentRequest<Vec<schema::SessionConfigOption>>, Error> {
        Ok(self
            .peer
            .connection
            .send_request(api::SetSessionConfigOptionRequest::new(
                self.id.0.clone(),
                request.config_id.0,
                shared::<api::SessionConfigOptionValue>(request.value)?,
            ))
            .map(|response| options(response.config_options)))
    }
}

fn options(
    input: Vec<api::SessionConfigOption>,
) -> Result<Vec<schema::SessionConfigOption>, Error> {
    let mut result = Vec::new();
    for o in input {
        let option = match o.kind {
            api::SessionConfigKind::Boolean(b) => {
                schema::SessionConfigOption::boolean(o.id.0, o.name, b.current_value)
            }
            api::SessionConfigKind::Select(s) => {
                let choices = match s.options {
                    api::SessionConfigSelectOptions::Ungrouped(items) => {
                        schema::SessionConfigSelectOptions::Ungrouped(shared(items)?)
                    }
                    api::SessionConfigSelectOptions::Grouped(groups) => {
                        schema::SessionConfigSelectOptions::Grouped(
                            groups
                                .into_iter()
                                .map(|g| {
                                    Ok(schema::SessionConfigSelectGroup::new(
                                        g.group.0,
                                        g.name,
                                        shared(g.options)?,
                                    ))
                                })
                                .collect::<Result<_, Error>>()?,
                        )
                    }
                    _ => continue,
                };
                schema::SessionConfigOption::select(o.id.0, o.name, s.current_value.0, choices)
            }
            _ => continue,
        };
        result.push(option.description(o.description).category(shared::<
            Option<schema::SessionConfigOptionCategory>,
        >(o.category)?));
    }
    Ok(result)
}

fn end(response: api::PromptResponse) -> Result<schema::IdleStateUpdate, Error> {
    let mut idle = schema::IdleStateUpdate::new();
    idle.stop_reason = Some(match response.stop_reason {
        api::StopReason::EndTurn => schema::StopReason::EndTurn,
        api::StopReason::Refusal => schema::StopReason::Refusal,
        api::StopReason::MaxTokens => schema::StopReason::MaxTokens,
        api::StopReason::MaxTurnRequests => schema::StopReason::MaxTurnRequests,
        api::StopReason::Cancelled => schema::StopReason::Cancelled,
        _ => return Err(Error::invalid_request().data("Unsupported ACP stop reason")),
    });
    idle.usage = shared(response.usage)?;
    Ok(idle)
}

#[cfg(test)]
#[path = "v1_tests.rs"]
mod tests;
