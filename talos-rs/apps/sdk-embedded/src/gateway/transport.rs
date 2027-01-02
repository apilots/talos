//! Embedded-only request, authentication, byte-stream and shutdown adaptation.
use super::*;

impl EmbeddedServerClient {
    pub(super) fn select_optional_computer(
        &mut self,
        node_id: &mut Option<String>,
    ) -> TalosResult<()> {
        if let Some(target) = node_id.as_deref() {
            self.select_computer(target)?;
            if self.remote.is_none() {
                *node_id = Some(talos_types::LOCAL_COMPUTER_ID.into());
            }
        }
        Ok(())
    }

    pub(super) fn gateway(&self) -> &talos_gateway::Gateway {
        self.runtime.gateway.as_ref()
    }

    pub(super) async fn refresh_embedded_login(
        &mut self,
        request: CloudLoginStatusRequest,
    ) -> TalosResult<CloudLoginStatusResponse> {
        let response = self
            .account
            .run(
                self.runtime
                    .gateway
                    .cloud_login_status(&self.account.actor, request),
            )
            .await?;
        if let CloudLoginStatusResponse::Authenticated { access_token, .. } = &response {
            self.retire_account()?;
            let actor = authenticated_actor_from_access_token(&self.runtime, access_token).await?;
            self.account = self.runtime.new_account(actor);
            if self.account.check().is_ok() {
                self.runtime.resume_account_host(&self.account.actor);
            }
        }
        Ok(response)
    }

    pub(super) async fn start_embedded_turn(
        &mut self,
        request: StartTurnRequest,
    ) -> TalosResult<StartTurnResponse> {
        let (request, source) = prepare_embedded_start_turn(request)?;
        let idempotency_key = request.client_request_id.clone();
        self.runtime
            .gateway
            .start_turn(&self.account.actor, source, request, idempotency_key)
            .await
    }

    pub(super) async fn upload_embedded_file(
        &mut self,
        request: FileUploadRequest,
        data: Bytes,
    ) -> TalosResult<FileUploadResponse> {
        self.runtime
            .gateway
            .upload_file(
                &self.account.actor,
                request,
                Box::pin(futures_util::stream::iter([Ok(data)])),
            )
            .await
    }

    pub(super) async fn read_embedded_file_content(
        &mut self,
        request: FileReadRequest,
    ) -> TalosResult<talos_sdk::FileDownloadResponse> {
        let content = self
            .runtime
            .gateway
            .download_file(&self.account.actor, request)
            .await?;
        Ok(talos_sdk::FileDownloadResponse {
            file: content.file,
            data: content.bytes,
        })
    }

    pub(super) async fn publish_embedded_artifact(
        &mut self,
        request: talos_types::ArtifactPublishRequest,
        data: Bytes,
    ) -> TalosResult<talos_types::ArtifactPublishResponse> {
        self.runtime
            .gateway
            .publish_artifact(
                &self.account.actor,
                request,
                Box::pin(futures_util::stream::iter([Ok(data)])),
            )
            .await
    }

    pub(super) async fn shutdown_embedded_runtime(&mut self) -> TalosResult<()> {
        self.remote = None;
        self.shutdown_result
            .get_or_init(|| async {
                self.runtime.teardown_accounts();
                self.runtime.shutdown().await
            })
            .await
            .clone()
    }
}
