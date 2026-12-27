//! Controlled role-channel exercise. Production boards require a Store transaction.
use talos_error::{ErrorCode, TalosError, TalosResult};
pub use talos_swarm::{Role, RoleGrant, RoleScope, TurnGrant};
use talos_types::swarm::{
    BoardPage, BoardPageRequest, BoardPost, BoardPostRequest, BoardReply, BoardRequest, Revision,
    MAX_PAGE_SIZE,
};

struct Entry {
    role: Role,
    request: BoardPostRequest,
    post: BoardPost,
}

/// One task revision. The host provides the current execution independently on every call.
pub struct Board {
    account: String,
    computer: String,
    task: String,
    revision: Revision,
    entries: Vec<Entry>,
}

impl Board {
    pub fn new(scope: &RoleScope) -> Self {
        Self {
            account: scope.account_id.clone(),
            computer: scope.computer_id.clone(),
            task: scope.task_id.clone(),
            revision: scope.revision.clone(),
            entries: Vec::new(),
        }
    }

    pub fn handle(
        &mut self,
        grant: &RoleGrant,
        live: Option<&RoleScope>,
        request: BoardRequest,
    ) -> BoardReply {
        let result = grant.commit(live, request, |scope, request| {
            if self.account != scope.account_id
                || self.computer != scope.computer_id
                || self.task != scope.task_id
                || self.revision != scope.revision
            {
                return Err(TalosError::authorization_denied());
            }
            match request {
                BoardRequest::Read(page) => Ok(self.page(page)),
                BoardRequest::Post(post) => self.post(&scope.role, post),
            }
        });
        match result {
            Ok(page) => BoardReply::Success(page),
            Err(error) => BoardReply::Error(error.to_api_error()),
        }
    }

    fn page(&self, page: BoardPageRequest) -> BoardPage {
        let limit = page.limit.unwrap_or(MAX_PAGE_SIZE) as usize;
        let entries = &self.entries;
        let (start, end, has_more) = if let Some(after) = page.after_seq {
            let start = entries.partition_point(|entry| entry.post.seq <= after);
            let end = (start + limit).min(entries.len());
            (start, end, end < entries.len())
        } else {
            let end = entries.partition_point(|entry| {
                page.before_seq.is_none_or(|before| entry.post.seq < before)
            });
            let start = end.saturating_sub(limit);
            (start, end, start > 0)
        };
        BoardPage {
            posts: entries[start..end]
                .iter()
                .map(|entry| entry.post.clone())
                .collect(),
            latest_seq: entries.len() as u64,
            has_more,
        }
    }

    fn post(&mut self, role: &Role, request: BoardPostRequest) -> TalosResult<BoardPage> {
        let receipt = |post: &BoardPost| BoardPage {
            posts: vec![post.clone()],
            latest_seq: post.seq,
            has_more: false,
        };
        if let Some(entry) = self.entries.iter().find(|entry| {
            &entry.role == role && entry.request.client_request_id == request.client_request_id
        }) {
            if entry.request != request {
                return Err(TalosError::new(
                    ErrorCode::IdempotencyConflict,
                    "The board request ID already identifies a different post.",
                ));
            }
            return Ok(receipt(&entry.post));
        }
        let post = BoardPost {
            seq: self.entries.len() as u64 + 1,
            sender: match role {
                Role::Coordinator => "coordinator".to_owned(),
                Role::Member { member_id, .. } => format!("member/{member_id}"),
            },
            body: request.body.clone(),
        };
        let page = receipt(&post);
        self.entries.push(Entry {
            role: role.clone(),
            request,
            post,
        });
        Ok(page)
    }
}

#[cfg(test)]
#[path = "swarm_tests.rs"]
mod tests;
