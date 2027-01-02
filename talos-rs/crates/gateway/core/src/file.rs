use base64::Engine;
use talos_error::TalosResult;
use talos_service::{Actor, FileByteStream};
use talos_types::{
    FileDeleteRequest, FileDeleteResponse, FileListRequest, FileListResponse, FileReadRequest,
    FileReadResponse, FileUpdateRequest, FileUpdateResponse, FileUploadRequest, FileUploadResponse,
};

use crate::Gateway;

impl Gateway {
    pub fn max_upload_bytes(&self) -> u64 {
        self.service.files.limits().max_upload_bytes
    }

    pub async fn download_file(
        &self,
        actor: &Actor,
        request: FileReadRequest,
    ) -> TalosResult<talos_service::FileContent> {
        self.service.files.read_content(actor, request).await
    }

    pub async fn upload_file(
        &self,
        actor: &Actor,
        request: FileUploadRequest,
        body: FileByteStream,
    ) -> TalosResult<FileUploadResponse> {
        self.service.files.upload(actor, request, body).await
    }

    pub async fn list_files(
        &self,
        actor: &Actor,
        request: FileListRequest,
    ) -> TalosResult<FileListResponse> {
        self.service.files.list(actor, request).await
    }

    pub async fn read_file(
        &self,
        actor: &Actor,
        request: FileReadRequest,
    ) -> TalosResult<FileReadResponse> {
        self.service.files.read(actor, request).await
    }

    pub async fn read_file_content(
        &self,
        actor: &Actor,
        request: FileReadRequest,
    ) -> TalosResult<talos_types::FileContentResponse> {
        let content = self.download_file(actor, request).await?;
        Ok(talos_types::FileContentResponse {
            file: content.file,
            data_base64: base64::engine::general_purpose::STANDARD.encode(content.bytes),
        })
    }

    pub async fn update_file(
        &self,
        actor: &Actor,
        request: FileUpdateRequest,
    ) -> TalosResult<FileUpdateResponse> {
        self.service.files.update(actor, request).await
    }

    pub async fn delete_file(
        &self,
        actor: &Actor,
        request: FileDeleteRequest,
    ) -> TalosResult<FileDeleteResponse> {
        self.service.files.delete(actor, request).await
    }
}

impl Gateway {
    pub async fn read_file_preview(
        &self,
        actor: &Actor,
        request: talos_types::FilePreviewReadRequest,
    ) -> TalosResult<talos_types::FilePreviewContent> {
        self.read_file_preview_scoped(actor, request, None).await
    }

    pub async fn read_file_preview_scoped(
        &self,
        actor: &Actor,
        request: talos_types::FilePreviewReadRequest,
        scope: Option<[u8; 32]>,
    ) -> TalosResult<talos_types::FilePreviewContent> {
        let content = self
            .service
            .read_file_preview_scoped(actor, request, scope)
            .await?;
        Ok(talos_types::FilePreviewContent {
            metadata: content.metadata,
            offset: content.offset,
            data_base64: base64::engine::general_purpose::STANDARD.encode(content.data),
        })
    }
}
