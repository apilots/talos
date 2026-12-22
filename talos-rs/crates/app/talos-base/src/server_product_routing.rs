//! Cloud entry composition: cloud products are local, personal products relay.
use std::sync::Arc;
use talos_error::{ErrorCode, TalosError};
use talos_gateway_http::{ProductRequestRouter, ProductRoute, ProductRouteFuture};
use talos_service::{ProductNodeAccess, TalosService};
use talos_types::NodeType;

pub(crate) struct ServerProductRouter {
    nodes: ProductNodeAccess,
}

impl ServerProductRouter {
    #[cfg(test)]
    pub(crate) fn new(nodes: ProductNodeAccess) -> Self {
        Self { nodes }
    }

    pub(crate) fn assemble(
        server: talos_gateway_http::HttpServer,
        nodes: ProductNodeAccess,
        service: Arc<TalosService>,
        shutdown: tokio_util::sync::CancellationToken,
    ) -> talos_gateway_http::HttpServer {
        let _ = (shutdown, service);
        server.with_product_router(Arc::new(Self { nodes }))
    }
}

impl ProductRequestRouter for ServerProductRouter {
    fn preview<'a>(
        &'a self,
        computer_id: String,
        request: axum::extract::Request,
    ) -> ProductRouteFuture<'a> {
        Box::pin(async move {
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
