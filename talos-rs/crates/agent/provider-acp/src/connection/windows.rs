//! The SDK's Windows process launcher only owns the root. Keep the SDK wire
//! transport and negotiation, but spawn suspended into a kill-on-close Job.

use std::future::Future;
use std::process::Stdio;
use std::time::Duration;

use agent_client_protocol::{
    AcpAgentConfig, Agent, ByteStreams, Channel, Client, ConnectTo, ConnectionDriver, Error,
};
use process_wrap::tokio::{ChildWrapper, CommandWrap, CreationFlags, JobObject, KillOnDrop};
use tokio::process::{ChildStderr, Command};
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

pub(super) struct AcpAgent(AcpAgentConfig);

struct Process {
    child: Box<dyn ChildWrapper>,
    stderr: ChildStderr,
}

impl AcpAgent {
    pub(super) fn new(config: AcpAgentConfig) -> Self {
        Self(config)
    }

    fn spawn(self) -> Result<(impl ConnectTo<Client>, Process), Error> {
        let mut command = Command::new(self.0.command());
        command
            .args(self.0.arguments())
            .envs(self.0.environment())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut command = CommandWrap::from(command);
        command.wrap(CreationFlags(CREATE_NO_WINDOW));
        command.wrap(KillOnDrop);
        command.wrap(JobObject);
        let mut child = command.spawn().map_err(Error::into_internal_error)?;
        let stdin = child.inner_mut().stdin().take().expect("piped stdin");
        let stdout = child.inner_mut().stdout().take().expect("piped stdout");
        let stderr = child.inner_mut().stderr().take().expect("piped stderr");
        Ok((
            ByteStreams::new(stdin.compat_write(), stdout.compat()),
            Process { child, stderr },
        ))
    }
}

impl ConnectTo<Client> for AcpAgent {
    async fn connect_to(self, client: impl ConnectTo<Agent>) -> Result<(), Error> {
        let (transport, process) = self.spawn()?;
        process.run(transport.connect_to(client)).await
    }

    fn into_channel_and_future(self) -> (Channel, Option<ConnectionDriver>) {
        match self.spawn() {
            Ok((transport, process)) => {
                let (channel, driver) = transport.into_channel_and_future();
                // Preserve ByteStreams' finish hook: flush, then close stdin.
                let driver = driver.expect("stdio transport owns a driver");
                (channel, Some(driver.map_future(move |io| process.run(io))))
            }
            Err(error) => {
                let (channel, peer) = Channel::duplex();
                (
                    channel,
                    Some(ConnectionDriver::new(async move {
                        drop(peer);
                        Err(error)
                    })),
                )
            }
        }
    }
}

impl Process {
    async fn run(self, io: impl Future<Output = Result<(), Error>>) -> Result<(), Error> {
        let Self {
            mut child,
            mut stderr,
        } = self;
        let supervise = async {
            // A descendant can retain stdout after the root exits. Observe the
            // root directly and let the Job guard terminate any survivors.
            let (result, status) = tokio::select! {
                result = io => {
                    let status = tokio::time::timeout(Duration::from_secs(1), child.inner_mut().wait()).await;
                    match status {
                        Ok(status) => (result, status),
                        Err(_) => {
                            child.start_kill().map_err(Error::into_internal_error)?;
                            child.inner_mut().wait().await.map_err(Error::into_internal_error)?;
                            return result;
                        }
                    }
                }
                status = child.inner_mut().wait() => (Ok(()), status),
            };
            let status = status.map_err(Error::into_internal_error)?;
            if !status.success() {
                return Err(Error::internal_error().data(format!("ACP agent exited with {status}")));
            }
            result
        };
        tokio::pin!(supervise);
        let mut sink = tokio::io::sink();
        tokio::select! {
            result = &mut supervise => result,
            drained = tokio::io::copy(&mut stderr, &mut sink) => {
                drained.map_err(Error::into_internal_error)?;
                supervise.await
            }
        }
    }
}
