//! Cloud entry composition: cloud products are local, personal products relay.
use std::sync::Arc;
#[cfg(test)]
use talos_error::TalosResult;
use talos_error::{ErrorCode, TalosError};
use talos_gateway_http::{ProductRequestRouter, ProductRoute, ProductRouteFuture};
#[cfg(test)]
use talos_service::McpPersonalCallback;
use talos_service::{ProductNodeAccess, TalosService};
use talos_types::NodeType;

#[cfg(test)]
struct TestRelayAttachment {
    directory: Arc<talos_connections::ConnectionsDirectory>,
    relay: talos_relay_server::RelayServer,
    service: Arc<TalosService>,
    callbacks: Arc<dyn McpPersonalCallback>,
}

pub(crate) struct ServerProductRouter {
    nodes: ProductNodeAccess,
    #[cfg(test)]
    test_relay: Option<TestRelayAttachment>,
}
impl ServerProductRouter {
    #[cfg(test)]
    pub(crate) fn with_relay(
        nodes: ProductNodeAccess,
        service: Arc<TalosService>,
        directory: Arc<talos_connections::ConnectionsDirectory>,
        relay: talos_relay_server::RelayServer,
    ) -> Self {
        let callbacks: Arc<dyn McpPersonalCallback> = Arc::new(PersonalCallback {
            relay: relay.clone(),
        });
        Self {
            nodes,
            test_relay: Some(TestRelayAttachment {
                directory,
                relay,
                service,
                callbacks,
            }),
        }
    }
    pub(crate) fn assemble(
        server: talos_gateway_http::HttpServer,
        nodes: ProductNodeAccess,
        service: Arc<TalosService>,
        shutdown: tokio_util::sync::CancellationToken,
    ) -> talos_gateway_http::HttpServer {
        let _ = (shutdown, service);
        let routing = Self {
            nodes,
            #[cfg(test)]
            test_relay: None,
        };
        server.with_product_router(Arc::new(routing))
    }
}
impl ProductRequestRouter for ServerProductRouter {
    fn preview<'a>(
        &'a self,
        computer_id: String,
        request: axum::extract::Request,
    ) -> ProductRouteFuture<'a> {
        Box::pin(async move {
            #[cfg(test)]
            if let Some(attachment) = &self.test_relay {
                return Ok(ProductRoute::Remote(
                    attachment
                        .relay
                        .forward_preview(&computer_id, request)
                        .await?,
                ));
            }
            let _ = (computer_id, request);
            Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Personal preview relay is not assembled.",
            ))
        })
    }
    fn route<'a>(
        &'a self,
        actor: talos_auth::Actor,
        computer_id: String,
        request: axum::extract::Request,
    ) -> ProductRouteFuture<'a> {
        Box::pin(async move {
            #[cfg(test)]
            if let Some(attachment) = &self.test_relay {
                if attachment
                    .directory
                    .get_computer(&actor, &computer_id)
                    .await
                    .is_ok()
                {
                    let mut request = request;
                    request.extensions_mut().insert(
                        talos_app_protocol::relay::RelayCallbackOrigin(
                            attachment.service.mcp_callback_origin().to_owned(),
                        ),
                    );
                    let mut response = attachment
                        .relay
                        .forward(&actor, &computer_id, request)
                        .await?;
                    // Only the authenticated Host's typed MCP start handler emits this marker.
                    // Both REST and generic application dispatch share that handler behavior.
                    let operation = response.headers_mut().remove("x-talos-product-operation");
                    if response.status().is_success()
                        && operation.as_ref().is_some_and(|value| {
                            value == "mcp-authentication-start" || value == "file-preview-prepare"
                        })
                    {
                        let (mut parts, body) = response.into_parts();
                        let bytes =
                            axum::body::to_bytes(body, 64 * 1024)
                                .await
                                .map_err(|error| {
                                    TalosError::internal_with_source(
                                        "Read bounded product preparation response.",
                                        error,
                                    )
                                })?;
                        let bytes = if operation
                            .as_ref()
                            .is_some_and(|value| value == "mcp-authentication-start")
                        {
                            let envelope: talos_types::ApiResponse<
                                talos_types::McpAuthenticationStartResponse,
                            > = serde_json::from_slice(&bytes).map_err(|error| {
                                TalosError::internal_with_source(
                                    "Decode MCP authorization response.",
                                    error,
                                )
                            })?;
                            if let talos_types::ApiResponse::Success { data } = envelope {
                                attachment.service.remember_personal_mcp_callback(
                                    &actor,
                                    computer_id,
                                    &data,
                                    &attachment.callbacks,
                                )?;
                            }
                            bytes
                        } else {
                            let mut envelope: talos_types::ApiResponse<
                                talos_types::FilePreviewDescriptor,
                            > = serde_json::from_slice(&bytes).map_err(|error| {
                                TalosError::internal_with_source(
                                    "Decode personal preview descriptor.",
                                    error,
                                )
                            })?;
                            if let talos_types::ApiResponse::Success { data } = &mut envelope {
                                if let Some(base) = attachment.service.file_preview_origin() {
                                    let mut origin = url::Url::parse(base).map_err(|error| {
                                        TalosError::internal_with_source(
                                            "Resolve personal preview origin.",
                                            error,
                                        )
                                    })?;
                                    let host = origin.host_str().ok_or_else(|| {
                                        TalosError::internal("Preview origin has no host.")
                                    })?;
                                    origin
                                        .set_host(Some(&format!(
                                            "{}.{}",
                                            talos_gateway_http::PersonalPreviewRoute::new(
                                                &computer_id,
                                                &data.preview_id
                                            )?
                                            .host_label(),
                                            host
                                        )))
                                        .map_err(|error| {
                                            TalosError::internal_with_source(
                                                "Resolve isolated personal preview host.",
                                                error,
                                            )
                                        })?;
                                    origin.set_path("/");
                                    data.resource_base_url = Some(origin.to_string());
                                } else {
                                    data.resource_base_url = None;
                                }
                            }
                            parts.headers.remove("content-length");
                            parts.headers.remove("etag");
                            serde_json::to_vec(&envelope)
                                .map_err(|error| {
                                    TalosError::internal_with_source(
                                        "Encode personal preview descriptor.",
                                        error,
                                    )
                                })?
                                .into()
                        };
                        response =
                            axum::http::Response::from_parts(parts, axum::body::Body::from(bytes));
                    }
                    return Ok(ProductRoute::Remote(response));
                }
            }
            match self.nodes.node_type(&actor, &computer_id).await? {
                Some(NodeType::Managed) => {
                    let mut request = request;
                    request
                        .extensions_mut()
                        .insert(talos_gateway_http::SelectedComputer {
                            computer_id,
                            requested_alias: None,
                        });
                    Ok(ProductRoute::Local(request))
                }
                Some(NodeType::Personal) => {
                    let _ = request;
                    Err(TalosError::new(
                        ErrorCode::ServiceUnavailable,
                        "Personal Computer relay is not assembled in this Server",
                    ))
                }
                None => Err(TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "Computer must register its product ownership before remote access",
                )),
            }
        })
    }
}
#[cfg(test)]
struct PersonalCallback {
    relay: talos_relay_server::RelayServer,
}
#[cfg(test)]
#[async_trait::async_trait]
impl McpPersonalCallback for PersonalCallback {
    async fn complete(
        &self,
        actor: &talos_auth::Actor,
        computer_id: &str,
        state: String,
        issuer: Option<String>,
        outcome: agent_protocol::McpOAuthCallbackOutcome,
    ) -> TalosResult<()> {
        let query = {
            let mut query = url::form_urlencoded::Serializer::new(String::new());
            query.append_pair("state", &state);
            if let Some(issuer) = issuer {
                query.append_pair("iss", &issuer);
            }
            match outcome {
                agent_protocol::McpOAuthCallbackOutcome::AuthorizationCode(value) => {
                    query.append_pair("code", &value);
                }
                agent_protocol::McpOAuthCallbackOutcome::ProviderErrorCode(value) => {
                    query.append_pair("error", &value);
                }
            }
            query.finish()
        };
        let request = axum::http::Request::builder()
            .uri(format!("/v1/mcp/oauth/callback?{query}"))
            .body(axum::body::Body::empty())
            .map_err(|error| {
                TalosError::internal_with_source("Build personal MCP callback.", error)
            })?;
        let response = self.relay.forward(actor, computer_id, request).await?;
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .map_err(|error| {
                TalosError::internal_with_source("Read bounded personal MCP callback.", error)
            })?;
        if status.is_success() {
            return Ok(());
        }
        let envelope: talos_types::ApiResponse<()> =
            serde_json::from_slice(&body).map_err(|error| {
                TalosError::internal_with_source("Decode personal MCP callback error.", error)
            })?;
        match envelope {
            talos_types::ApiResponse::Error { error } => Err(error.into()),
            talos_types::ApiResponse::Success { .. } => Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Personal MCP callback response is invalid.",
            )),
        }
    }
}
