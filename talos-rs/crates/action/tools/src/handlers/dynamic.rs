use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;
use talos_error::TalosResult;

use crate::handlers::ToolHandler;
use crate::invocation::{ToolCallPayload, ToolDispatchContext, ToolInvocation};
use crate::output::{ToolDispatchOutcome, ToolOutputPayload};
use crate::spec::ToolSource;

pub type DynamicToolFn = Arc<
    dyn Fn(
            Value,
            ToolDispatchContext,
        ) -> Pin<Box<dyn Future<Output = TalosResult<ToolOutputPayload>> + Send>>
        + Send
        + Sync,
>;

/// Wraps an async callback as a dynamically-registered tool handler.
///
/// Use this for tools whose implementation lives outside the static type system,
/// such as skill bridges or A2A gateway callbacks.
pub struct DynamicToolHandler {
    source: ToolSource,
    backend: DynamicToolBackend,
}

enum DynamicToolBackend {
    Inline(DynamicToolFn),
    External,
}

impl DynamicToolHandler {
    pub fn new(source: ToolSource, func: DynamicToolFn) -> Self {
        Self {
            source,
            backend: DynamicToolBackend::Inline(func),
        }
    }

    pub fn external(source: ToolSource) -> Self {
        Self {
            source,
            backend: DynamicToolBackend::External,
        }
    }
}

#[async_trait]
impl ToolHandler for DynamicToolHandler {
    fn kind(&self) -> ToolSource {
        self.source
    }

    fn matches(&self, invocation: &ToolInvocation) -> bool {
        matches!(invocation.payload, ToolCallPayload::Function { .. })
    }

    async fn handle(
        &self,
        invocation: ToolInvocation,
        context: ToolDispatchContext,
    ) -> TalosResult<ToolDispatchOutcome> {
        let tool_name = invocation.tool_name.clone();
        let arguments = invocation.into_function_arguments("Dynamic tool")?;
        match &self.backend {
            DynamicToolBackend::Inline(func) => {
                let payload = (func)(arguments, context).await?;
                Ok(ToolDispatchOutcome::executed(payload))
            }
            DynamicToolBackend::External => {
                Ok(ToolDispatchOutcome::pending_dynamic(tool_name, arguments))
            }
        }
    }
}
