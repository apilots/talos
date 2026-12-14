use std::sync::Arc;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v2::{schema, ConnectionTo, Responder};
use agent_client_protocol::{Agent, Client, ConnectTo, Error};

use crate::interaction::Interaction;

use super::{route, ClientSetup, Incoming, Peer};

pub(super) struct V2Client(pub(super) ClientSetup);

impl ConnectTo<Agent> for V2Client {
    async fn connect_to(self, agent: impl ConnectTo<Client>) -> Result<(), Error> {
        let Self(setup) = self;
        let update_routes = setup.routes.clone();
        let permission_routes = setup.routes.clone();
        let form_routes = setup.routes.clone();
        let client = Client
            .v2()
            .name("talos")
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
                    let Some((field, boolean, question)) = crate::interaction::question(&request)
                    else {
                        return responder.respond_with_error(
                            Error::invalid_params()
                                .data("Expected one text, choice or boolean field"),
                        );
                    };
                    let interaction = Interaction::Form {
                        field,
                        boolean,
                        question,
                        call_id: scope.tool_call_id.as_ref().map(ToString::to_string),
                        responder,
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
                setup
                    .ready
                    .send(Peer::V2(connection.clone(), Arc::new(initialize)))
                    .await
                    .map_err(|_| Error::internal_error().data("ACP startup stopped"))?;
                // Return from the client so the SDK can close stdin and drain the
                // adapter. Dropping the connector kills its process group immediately.
                tokio::select! {
                    _ = connection.terminated() => {},
                    _ = setup.ready.closed() => {},
                }
                Ok(())
            })
            .await
    }
}
