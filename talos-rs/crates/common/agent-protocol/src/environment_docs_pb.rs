//! Wire projections preserve the existing document/version contract.
use super::environment_pb::invalid;
use agent_pb as pb;
use talos_error::TalosResult;
use talos_types::*;

pub fn encode_list_workspace_docs_params(
    value: WorkspaceDocListRequest,
) -> TalosResult<pb::WorkspaceDocListParams> {
    Ok(pb::WorkspaceDocListParams {
        agent_id: value.agent_id,
    })
}
pub fn decode_list_workspace_docs_params(
    value: Option<pb::WorkspaceDocListParams>,
) -> TalosResult<WorkspaceDocListRequest> {
    Ok(WorkspaceDocListRequest {
        node_id: None,
        agent_id: value.ok_or_else(invalid)?.agent_id,
    })
}
