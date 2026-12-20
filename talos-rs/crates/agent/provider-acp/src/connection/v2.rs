use std::sync::Arc;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v2::{schema, ConnectionTo, Responder};
use agent_client_protocol::{Agent, Client, ConnectTo, Error};

use crate::interaction::{form, Interaction};

use super::{route, serve_peer, ClientSetup, Incoming, Peer};

pub(super) struct V2Client(
    pub(super) ClientSetup,
    pub(super) super::account::AuthUpdates,
);

impl ConnectTo<Agent> for V2Client {
    async fn connect_to(self, agent: impl ConnectTo<Client>) -> Result<(), Error> {
        let Self(setup, auth_updates) = self;
        let update_routes = setup.routes.clone();
        let permission_routes = setup.routes.clone();
        let form_routes = setup.routes.clone();
        let client = Client
            .v2()
            .name("talos")
            .on_receive_notification(
                async move |update: super::account::AuthUpdate, _: ConnectionTo<Agent>| {
                    // Invalid or cleared extension data must replace the prior identity.
                    auth_updates.send_replace(
                        update
                            .status
                            .and_then(|value| serde_json::from_value(value).ok()),
                    );
                    Ok(())
                },
                agent_client_protocol::on_receive_notification!(),
            )
            .on_receive_notification(
                async move |update: schema::UpdateSessionNotification, _: ConnectionTo<Agent>| {
                    route(
                        &update_routes,
                        &update.session_id,
                        Incoming::Update(Box::new(update.update)),
                    )
                    .await
                },
                agent_client_protocol::on_receive_notification!(),
            )
            .on_receive_request(
                async move |request: schema::RequestPermissionRequest,
                            responder: Responder<schema::RequestPermissionResponse>,
                            _: ConnectionTo<Agent>| {
                    let id = request.session_id.clone();
                    let permission = Interaction::Permission {
                        request: Box::new(request),
                        responder: crate::interaction::PermissionResponder::V2(responder),
                    };
                    route(
                        &permission_routes,
                        &id,
                        Incoming::Interaction(Box::new(permission)),
                    )
                    .await
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: schema::CreateElicitationRequest,
                            responder: Responder<schema::CreateElicitationResponse>,
                            _: ConnectionTo<Agent>| {
                    let schema::ElicitationScope::Session(scope) = request.scope() else {
                        return responder.respond_with_error(
                            Error::invalid_params().data("Expected a Session for ACP elicitation"),
                        );
                    };
                    let form_interaction = match form::from_v2(&request) {
                        Ok(parsed) => parsed,
                        Err(error) => return responder.respond_with_error(error),
                    };
                    let interaction = Interaction::Form {
                        interaction: Box::new(form_interaction),
                        call_id: scope.tool_call_id.as_ref().map(ToString::to_string),
                        responder: form::FormResponder::V2(responder),
                    };
                    route(
                        &form_routes,
                        &scope.session_id,
                        Incoming::Interaction(Box::new(interaction)),
                    )
                    .await
                },
                agent_client_protocol::on_receive_request!(),
            );
        client
            .connect_with(agent, async move |connection| {
                let request = schema::InitializeRequest::new(
                    ProtocolVersion::V2,
                    schema::Implementation::new("talos", env!("CARGO_PKG_VERSION")),
                )
                .capabilities(
                    schema::ClientCapabilities::new().elicitation(
                        schema::ElicitationCapabilities::new()
                            .form(schema::ElicitationFormCapabilities::new()),
                    ),
                );
                let initialize = connection.send_request(request).block_task().await?;
                if initialize.capabilities.session.is_none() {
                    return Err(
                        Error::method_not_found().data("Agent does not advertise ACP V2 Sessions")
                    );
                }
                serve_peer(
                    setup.ready,
                    Peer::V2(connection.clone(), Arc::new(initialize)),
                    connection.terminated(),
                )
                .await
            })
            .await
    }
}
