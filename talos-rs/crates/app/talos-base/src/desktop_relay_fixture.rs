use crate::desktop_relay::DesktopRelay;
use agent_protocol::{AgentFuture, EnvironmentContext, NodeEnvironment};
use std::{path::Path, sync::Arc};
use talos_browser::{
    BrowserAction, BrowserBackend, BrowserDispatch, BrowserFuture, BrowserRuntime,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{BrowserHostKind, BrowserReadiness, BrowserTargetKind, McpCallToolResponse};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
};

struct DesktopTcpBackend {
    desktop_addr: std::net::SocketAddr,
}

impl BrowserBackend for DesktopTcpBackend {
    fn desktop_available(&self) -> bool {
        true
    }

    fn desktop(&self) -> BrowserFuture<'_, tokio::net::TcpStream> {
        let addr = self.desktop_addr;
        Box::pin(async move {
            tokio::net::TcpStream::connect(addr).await.map_err(|error| {
                TalosError::internal_with_source("Connect test desktop TCP peer.", error)
            })
        })
    }

    fn readiness(&self, _: BrowserTargetKind) -> BrowserReadiness {
        BrowserReadiness::Ready
    }

    fn execute(
        &self,
        _: BrowserAction,
        _: BrowserDispatch,
    ) -> BrowserFuture<'_, McpCallToolResponse> {
        Box::pin(async {
            Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Not used in desktop relay test.",
            ))
        })
    }

    fn connect(&self, _: String) -> BrowserFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn disconnect(&self, _: String) -> BrowserFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn open_local(&self, _: String) -> BrowserFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn release_inputs(&self) -> BrowserFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn shutdown(&self) -> BrowserFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

struct DesktopNodeEnv(Arc<BrowserRuntime>);

macro_rules! desktop_env_rpc {
    (browser, ($params:ty), $result:ty, ($reserve:expr)) => {
        fn browser(
            &self,
            context: EnvironmentContext,
            params: $params,
        ) -> AgentFuture<'_, TalosResult<$result>> {
            Box::pin(async move { self.0.operate(context.user_id, params.operation).await })
        }
    };
    (desktop_open, ($params:ty), $result:ty, ($reserve:expr)) => {
        fn desktop_open(
            &self,
            context: EnvironmentContext,
            params: $params,
        ) -> AgentFuture<'_, TalosResult<$result>> {
            Box::pin(async move { self.0.open_desktop(context.user_id, params).await })
        }
    };
    ($method:ident, ($($params:ty)?), $result:ty, ($reserve:expr)) => {
        fn $method(
            &self,
            _: EnvironmentContext,
            $(_: $params,)?
        ) -> AgentFuture<'_, TalosResult<$result>> {
            Box::pin(async {
                Err(TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "Unused in desktop relay test.",
                ))
            })
        }
    };
}
macro_rules! expand_desktop_env_method {
    ($(($method:ident, ($($params:ty)?), $result:ty, ($reserve:expr)))*) => {
        $(desktop_env_rpc!($method, ($($params)?), $result, ($reserve));)*
    };
}

impl NodeEnvironment for DesktopNodeEnv {
    fn read_session_events(
        &self,
        _: agent_protocol::AgentSessionEventsParams,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::AgentSessionEventsResult>> {
        Box::pin(async { Err(TalosError::internal("unused")) })
    }
    fn read_execution_payload(
        &self,
        _: agent_protocol::AgentExecutionPayloadParams,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::AgentExecutionPayloadResult>> {
        Box::pin(async { Err(TalosError::internal("unused")) })
    }
    fn history_generation(
        &self,
        _: agent_protocol::AgentSessionContext,
    ) -> AgentFuture<'_, TalosResult<Option<u64>>> {
        Box::pin(async { Err(TalosError::internal("unused")) })
    }
    agent_protocol::for_each_environment_method!(expand_desktop_env_method);
    fn upload_file_stream(
        &self,
        _: EnvironmentContext,
        _: talos_types::FileUploadRequest,
        _: agent_protocol::managed_files::FileByteStream,
    ) -> AgentFuture<'_, TalosResult<talos_types::FileUploadResponse>> {
        Box::pin(async { Err(TalosError::internal("unused")) })
    }
    fn read_file_content(
        &self,
        _: EnvironmentContext,
        _: talos_types::FileReadRequest,
        _: u64,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::managed_files::FileContent>> {
        Box::pin(async { Err(TalosError::internal("unused")) })
    }
    fn worktree(
        &self,
        _: EnvironmentContext,
        _: talos_types::WorktreeRequest,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::WorktreeUpdateStream>> {
        Box::pin(async { Err(TalosError::internal("unused")) })
    }
}

pub(crate) struct DesktopFixture {
    pub(crate) env: Arc<dyn NodeEnvironment>,
    pub(crate) generation: String,
    pub(crate) peer: JoinHandle<()>,
}

pub(crate) async fn desktop_fixture(
    home: &Path,
    media: &DesktopRelay,
    stop: tokio_util::sync::CancellationToken,
    handshake: &'static [u8],
) -> DesktopFixture {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let desktop_addr = listener.local_addr().unwrap();
    let peer = tokio::spawn(async move {
        let mut clients = tokio::task::JoinSet::new();
        loop {
            let (mut stream, _) = tokio::select! {
                _ = stop.cancelled() => break,
                result = listener.accept() => result.unwrap(),
            };
            clients.spawn(async move {
                let mut buf = vec![0; handshake.len()];
                if stream.read_exact(&mut buf).await.is_ok() && buf == handshake {
                    let _ = stream.write_all(b"desktop:RFB-OK").await;
                }
                let _ = tokio::io::copy(&mut stream, &mut tokio::io::sink()).await;
            });
        }
    });
    let browser = BrowserRuntime::new(
        home.to_path_buf(),
        BrowserHostKind::Docker,
        Arc::new(|| Ok(true)),
    )
    .unwrap();
    browser
        .set_backend(Arc::new(DesktopTcpBackend { desktop_addr }))
        .unwrap();
    let media_connector = media.clone();
    browser
        .set_desktop_connector(Arc::new(move |request| {
            let local = media_connector.clone();
            Box::pin(async move { local.attach_local_session(request).await })
        }))
        .unwrap();
    let generation = browser.snapshot().unwrap().control.generation;

    let env: Arc<dyn NodeEnvironment> = Arc::new(DesktopNodeEnv(browser));
    DesktopFixture {
        env,
        generation,
        peer,
    }
}
