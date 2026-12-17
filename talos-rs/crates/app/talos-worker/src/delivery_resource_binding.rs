//! Restricted local resource binding for Worker-local Session deliveries.

use std::sync::Arc;

use agent_protocol::{AgentSessionContext, NodeAuth};
use talos_error::{ErrorCode, TalosError, TalosResult};

use crate::resource_binding::ResourceBindings;
use crate::TalosWorkerResources;

impl ResourceBindings {
    pub(crate) fn bind_local_delivery(
        &self,
        auth: &NodeAuth,
        context: &AgentSessionContext,
        expected: &AgentSessionContext,
    ) -> TalosResult<Box<dyn Send>> {
        if context != expected {
            return Err(TalosError::authorization_denied());
        }
        self.insert_bound(auth, context, restricted_local_resources())
    }
}

struct UnavailableProductResources;

fn unavailable_product_capability(message: &'static str) -> TalosError {
    TalosError::new(ErrorCode::ServiceUnavailable, message)
}

impl agent_protocol::AttachmentReader for UnavailableProductResources {
    fn read<'a>(
        &'a self,
        _scope: &'a agent_protocol::TurnFileScope,
        file_ids: &'a [String],
    ) -> talos_agent::AgentFuture<'a, TalosResult<Vec<agent_protocol::ResolvedAttachment>>> {
        Box::pin(async move {
            if file_ids.is_empty() {
                return Ok(Vec::new());
            }
            Err(unavailable_product_capability(
                "Product file attachments are unavailable.",
            ))
        })
    }
}

impl talos_tools::ToolImageStore for UnavailableProductResources {
    fn save<'a>(
        &'a self,
        _user_id: &'a str,
        _images: Vec<talos_llm_provider::Attachment>,
    ) -> futures_util::future::BoxFuture<'a, TalosResult<Vec<talos_types::FileInfo>>> {
        Box::pin(async {
            Err(unavailable_product_capability(
                "Tool file storage is unavailable.",
            ))
        })
    }

    fn read<'a>(
        &'a self,
        _user_id: &'a str,
        _file_ids: &'a [String],
    ) -> futures_util::future::BoxFuture<'a, TalosResult<Vec<talos_llm_provider::Attachment>>> {
        Box::pin(async {
            Err(unavailable_product_capability(
                "Tool file storage is unavailable.",
            ))
        })
    }
}

impl talos_tools::AgentControl for UnavailableProductResources {
    fn spawn(
        &self,
        _request: talos_types::SpawnSubagentRequest,
    ) -> talos_tools::AgentControlFuture<'_, talos_types::SubagentSpawnResult> {
        Box::pin(async {
            Err(unavailable_product_capability(
                "Subagent control is unavailable.",
            ))
        })
    }

    fn send_message(
        &self,
        _request: talos_types::SendSubagentMessageRequest,
    ) -> talos_tools::AgentControlFuture<'_, talos_types::SendMessageResult> {
        Box::pin(async {
            Err(unavailable_product_capability(
                "Subagent control is unavailable.",
            ))
        })
    }

    fn wait(
        &self,
        _request: talos_types::WaitSubagentRequest,
    ) -> talos_tools::AgentControlFuture<'_, talos_types::SubagentSnapshot> {
        Box::pin(async {
            Err(unavailable_product_capability(
                "Subagent control is unavailable.",
            ))
        })
    }

    fn interrupt(
        &self,
        _request: talos_types::InterruptSubagentRequest,
    ) -> talos_tools::AgentControlFuture<'_, talos_types::SubagentSnapshot> {
        Box::pin(async {
            Err(unavailable_product_capability(
                "Subagent control is unavailable.",
            ))
        })
    }

    fn follow_up(
        &self,
        _request: talos_types::FollowUpSubagentRequest,
    ) -> talos_tools::AgentControlFuture<'_, talos_types::SubagentSnapshot> {
        Box::pin(async {
            Err(unavailable_product_capability(
                "Subagent control is unavailable.",
            ))
        })
    }

    fn list(
        &self,
        _request: talos_types::ListSubagentsRequest,
    ) -> talos_tools::AgentControlFuture<'_, talos_types::AgentTreeSnapshot> {
        Box::pin(async {
            Err(unavailable_product_capability(
                "Subagent control is unavailable.",
            ))
        })
    }
}

impl talos_tools::AutomationControl for UnavailableProductResources {
    fn execute(
        &self,
        _request: talos_types::AutomationModelRequest,
    ) -> talos_tools::AutomationControlFuture<'_> {
        Box::pin(async {
            Err(unavailable_product_capability(
                "Automation control is unavailable.",
            ))
        })
    }
}

fn restricted_local_resources() -> TalosWorkerResources {
    let unavailable = Arc::new(UnavailableProductResources);
    TalosWorkerResources {
        attachment_reader: unavailable.clone(),
        tool_image_store: unavailable.clone(),
        agent_control: Some(unavailable.clone()),
        automation_control: Some(unavailable),
    }
}

#[cfg(test)]
#[path = "delivery_resource_binding_tests.rs"]
mod tests;
