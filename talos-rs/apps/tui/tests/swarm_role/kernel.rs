//! Exercise Kernel's checked tool dispatch without a model, shell or user approval.
use super::*;
use serde_json::{json, Value};
use std::sync::Arc;
use talos_error::{TalosError, TalosResult};
use talos_tools::{
    decode_tool_input, spec::ToolBehaviorFlags, Tool, ToolContext, ToolOutputPayload, ToolRegistry,
};
use talos_tools_policy::ToolPolicy;
use talos_types::{swarm::BoardRequest, AgentProviderKind};

struct BoardTool {
    scope: RoleScope,
    turn: SwarmTurn,
}

#[async_trait::async_trait]
impl Tool for BoardTool {
    fn name(&self) -> &str {
        "RoleBoard"
    }

    fn description(&self) -> &str {
        "Read or post to the current role's board."
    }

    fn behavior_flags(&self) -> ToolBehaviorFlags {
        ToolBehaviorFlags::mutating()
    }

    fn check_permissions(&self, _: &Value, context: &ToolContext) -> TalosResult<()> {
        if context.provider_kind() != Some(&AgentProviderKind::Kernel)
            || context.session_id() != self.scope.session_id
            || context.turn_id() != Some(self.scope.turn_id.as_str())
            || context.user_id() != self.scope.account_id
        {
            return Err(TalosError::authorization_denied());
        }
        Ok(())
    }

    async fn execute_payload(
        &self,
        input: Value,
        _: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        let post = match decode_tool_input(input, self.name())? {
            BoardRequest::Post(post) => Some(post),
            BoardRequest::Read(read) if read == Default::default() => None,
            BoardRequest::Read(_) => return Err(TalosError::authorization_denied()),
        };
        let result = invoke(&self.turn, post.as_ref()).await;
        ToolOutputPayload::success_json(&page(result), "Board page")
    }
}

#[tokio::test]
async fn kernel_tool_posts_and_reads_only_in_its_bound_turn() {
    let scope = coordinator_scope();
    let directory = tempfile::tempdir().unwrap();
    let service = board_service(directory.path(), &scope, None).await;
    let context = ToolContext::new(&scope.session_id, &scope.account_id)
        .with_turn_id(&scope.turn_id)
        .with_provider_kind(AgentProviderKind::Kernel);
    let turn = service.admit(scope.clone()).await.unwrap();
    let post = json!({"post":{"clientRequestId":"update","expectedRevision":scope.revision,"body":"Ready"}});
    let registry = ToolRegistry::new_with_policy(ToolPolicy::allow_list(vec!["RoleBoard"]));
    registry.register(Arc::new(BoardTool { scope, turn }));
    assert!(registry
        .build_function_invocation("shell", "Bash", json!({}))
        .is_err());
    let call = |id: &str, args| {
        registry
            .build_function_invocation(id, "RoleBoard", args)
            .unwrap()
    };
    assert!(registry
        .execute_invocation_with_context(
            call("stale", post.clone()),
            context.clone().with_turn_id("other")
        )
        .await
        .is_err());
    for invocation in [call("write", post), call("read", json!({"read":{}}))] {
        let outcome = registry
            .execute_invocation_with_context(invocation, context.clone())
            .await
            .unwrap();
        assert!(outcome.pending().is_none());
        assert!(!outcome.is_error());
        assert_eq!(
            outcome.envelope().structured_content,
            Some(json!({
                "posts":[{"seq":1,"sender":"coordinator","body":"Ready"}],
                "latestSeq":1,"hasMore":false
            }))
        );
    }
}
