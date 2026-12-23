//! Typed product selectors and transfer lanes shared by every transport.
use super::ClientRequestParams;

macro_rules! is_file_lane {
    (file) => {
        true
    };
    (normal) => {
        false
    };
}

macro_rules! read_target {
    ($req:expr, req_computer_id) => {
        Some($req.computer_id.as_str())
    };
    ($req:expr, req_node_id) => {
        Some($req.node_id.as_str())
    };
    ($req:expr, agent_ref_node_id) => {
        Some($req.agent_ref.node_id.as_str())
    };
    ($req:expr, opt_node_id) => {
        $req.node_id.as_deref()
    };
    ($req:expr, preview_source) => {
        match &$req.source {
            talos_types::FilePreviewSource::File { node_id, .. } => node_id.as_deref(),
            talos_types::FilePreviewSource::SessionPath { .. } => None,
        }
    };
    ($req:expr, none) => {{
        let _ = $req;
        None
    }};
}

macro_rules! bind_target {
    ($req:expr, $target_val:expr, $alias:expr, req_computer_id) => {
        bind_required_target(&mut $req.computer_id, $target_val, $alias)
    };
    ($req:expr, $target_val:expr, $alias:expr, req_node_id) => {
        bind_required_target(&mut $req.node_id, $target_val, $alias)
    };
    ($req:expr, $target_val:expr, $alias:expr, agent_ref_node_id) => {
        bind_required_target(&mut $req.agent_ref.node_id, $target_val, $alias)
    };
    ($req:expr, $target_val:expr, $alias:expr, opt_node_id) => {
        bind_optional_target(&mut $req.node_id, $target_val, $alias)
    };
    ($req:expr, $target_val:expr, $alias:expr, preview_source) => {
        match &mut $req.source {
            talos_types::FilePreviewSource::File { node_id, .. } => {
                bind_optional_target(node_id, $target_val, $alias)
            }
            talos_types::FilePreviewSource::SessionPath { .. } => Ok(()),
        }
    };
    ($req:expr, $target_val:expr, $alias:expr, none) => {{
        let _ = $req;
        Ok(())
    }};
}

macro_rules! impl_request_routing {
    ($(
        (
            $variant:ident,
            $wire:literal,
            $fn:ident,
            $req:ty,
            $resp:ty,
            [ $(#[$attr:meta])* ],
            $param_def:ident,
            $transfer:ident,
            $target:ident
        );
    )*) => {
        impl ClientRequestParams {
            /// Bulk data may use the lower-priority file lane without changing API semantics.
            pub fn is_file_transfer(&self) -> bool {
                match self {
                    $(Self::$variant(_) => is_file_lane!($transfer),)*
                }
            }

            /// Explicit product selector. Session-only operations retain their immutable
            /// persisted binding and are never rebound from a transport header.
            pub fn computer_target(&self) -> Option<&str> {
                match self {
                    $(Self::$variant(request) => read_target!(request, $target),)*
                }
            }

            /// Bind a typed request to the authenticated product scope. Explicit conflicting
            /// selectors are rejected before any business owner is invoked.
            pub fn bind_computer_target(&mut self, target: &str) -> talos_error::TalosResult<()> {
                self.bind_computer_target_from_alias(target, None)
            }

            /// Only a Server-authorized alias resolution may rewrite an explicit selector.
            pub fn bind_computer_target_from_alias(
                &mut self,
                target: &str,
                alias: Option<&str>,
            ) -> talos_error::TalosResult<()> {
                match self {
                    $(Self::$variant(request) => bind_target!(request, target, alias, $target),)*
                }
            }
        }
    };
}

gateway_api_manifest!(impl_request_routing);

fn bind_optional_target(
    value: &mut Option<String>,
    target: &str,
    alias: Option<&str>,
) -> talos_error::TalosResult<()> {
    if value.as_deref().is_some_and(|value| {
        value != target && value != talos_types::LOCAL_COMPUTER_ID && Some(value) != alias
    }) {
        return Err(talos_error::TalosError::authorization_denied());
    }
    *value = Some(target.into());
    Ok(())
}

fn bind_required_target(
    value: &mut String,
    target: &str,
    alias: Option<&str>,
) -> talos_error::TalosResult<()> {
    if value != target && value != talos_types::LOCAL_COMPUTER_ID && Some(value.as_str()) != alias {
        return Err(talos_error::TalosError::authorization_denied());
    }
    *value = target.into();
    Ok(())
}
