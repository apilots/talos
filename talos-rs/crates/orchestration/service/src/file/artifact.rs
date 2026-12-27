use crate::{access::environment_context, Actor, FileByteStream, TalosService};
use agent_protocol::managed_files::ArtifactSubmission;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{
    ArtifactListRequest, ArtifactListResponse, ArtifactPublishRequest, ArtifactPublishResponse,
    ArtifactTarget, RuntimePolicy, LOCAL_COMPUTER_ID,
};

pub enum Publisher<'a> {
    User(&'a Actor),
    LocalServer(&'a str),
}

fn valid(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 512 && !value.chars().any(char::is_control)
}

fn validate(request: &ArtifactPublishRequest) -> TalosResult<()> {
    let target_ok = match &request.target {
        ArtifactTarget::Talos { session_id } => valid(session_id),
        ArtifactTarget::Acp {
            native_session_id,
            provider_id,
        } => valid(native_session_id) && provider_id.as_deref().is_none_or(valid),
    };
    if !target_ok
        || !valid(&request.client_request_id)
        || request
            .title
            .as_deref()
            .is_some_and(|t| !valid(t) || t.chars().count() > 160)
        || request.delivery_group.as_deref().is_some_and(|g| !valid(g))
    {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Invalid Artifact publication metadata.",
        ));
    }
    Ok(())
}

impl TalosService {
    pub async fn publish_artifact(
        &self,
        publisher: Publisher<'_>,
        request: ArtifactPublishRequest,
        body: FileByteStream,
    ) -> TalosResult<ArtifactPublishResponse> {
        validate(&request)?;
        let caller = match publisher {
            Publisher::User(actor) if actor.matches_selected_computer(LOCAL_COMPUTER_ID) => {
                format!("user:{}", actor.user_id)
            }
            Publisher::LocalServer(id)
                if self.runtime_policy == RuntimePolicy::SharedServer && !id.is_empty() =>
            {
                format!("server:{id}")
            }
            _ => return Err(TalosError::authorization_denied()),
        };
        let store = self.sessions.execution_store.as_ref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Session storage unavailable.",
            )
        })?;
        let destination = store.artifact_destination(&caller, &request).await?;
        let owner;
        let actor = match publisher {
            Publisher::User(actor) => actor,
            Publisher::LocalServer(_) => {
                owner = Actor::regular(&destination.owner);
                &owner
            }
        };
        let id = &destination.session_id;
        self.access.load_history_session(actor, id).await?;
        self.sessions.ensure_execution_supported(id).await?;
        if let Some(project) = &destination.project_id {
            self.access.ensure_project_access(actor, project).await?;
        }
        let env = self
            .access
            .local_environment(actor, LOCAL_COMPUTER_ID)
            .await?;
        env.publish_artifact(
            environment_context(actor),
            ArtifactSubmission {
                caller,
                destination,
                request,
            },
            body,
        )
        .await
    }

    pub async fn list_artifacts(
        &self,
        actor: &Actor,
        request: ArtifactListRequest,
    ) -> TalosResult<ArtifactListResponse> {
        if !actor.matches_selected_computer(LOCAL_COMPUTER_ID) {
            return Err(TalosError::authorization_denied());
        }
        if let Some(id) = &request.session_id {
            self.access.load_history_session(actor, id).await?;
        }
        if let Some(project) = &request.project_id {
            self.access.ensure_project_access(actor, project).await?;
        }
        self.access
            .local_environment(actor, LOCAL_COMPUTER_ID)
            .await?
            .list_artifacts(environment_context(actor), request)
            .await
    }
}
