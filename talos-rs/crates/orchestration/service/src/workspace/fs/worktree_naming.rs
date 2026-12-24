//! Ephemeral model suggestions; only the allocator's final choice enters the receipt.
use super::{placement::target::valid_slug, WorktreeService};
use futures_util::future::BoxFuture;
use std::sync::Arc;
use std::time::Duration;
use talos_error::TalosResult;
use talos_types::{GitPlacement, WorktreeCommand, WorktreeRequest};

const INPUT_CHARS: usize = 512;
const TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) type Generator = dyn Fn(String) -> BoxFuture<'static, Option<String>> + Send + Sync;

impl WorktreeService {
    pub(crate) fn with_branch_name_generator(mut self, generator: Arc<Generator>) -> Self {
        self.naming = Some(generator);
        self
    }

    pub(super) async fn suggest_branch(
        &self,
        user: &str,
        request: &mut WorktreeRequest,
    ) -> TalosResult<Option<String>> {
        let blocks = std::mem::take(&mut request.turn_text);
        let WorktreeCommand::Place {
            placement:
                GitPlacement::CreateWorktree {
                    branch_name: None, ..
                },
        } = &request.command
        else {
            return Ok(None);
        };
        let Some(generate) = &self.naming else {
            return Ok(None);
        };
        let Some(input) = blocks
            .iter()
            .map(|text| text.trim())
            .find(|text| !text.is_empty())
        else {
            return Ok(None);
        };
        if request.operation_id.trim().is_empty() {
            return Ok(None);
        }
        self.authorize(user, request).await?;
        if self
            .store
            .worktree_operation(user, request)
            .await?
            .is_some()
        {
            return Ok(None);
        }
        Ok(propose(generate.as_ref(), input, TIMEOUT).await)
    }
}

async fn propose(generate: &Generator, input: &str, timeout: Duration) -> Option<String> {
    let response =
        tokio::time::timeout(timeout, generate(input.chars().take(INPUT_CHARS).collect()))
            .await
            .ok()??;
    let name = response.trim();
    (name != input && valid_slug(name)).then(|| name.to_owned())
}

#[cfg(test)]
#[path = "worktree_naming_tests.rs"]
mod tests;
