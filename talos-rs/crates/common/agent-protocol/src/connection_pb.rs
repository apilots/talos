//! Authentication projection for the existing closed Worker request oneof.
use agent_pb as pb;

/// Worker ingress reads the original typed request credential and validates
/// it against the current registration lease before dispatch.
pub use crate::generated_pb_codecs::connection_auth as auth;

/// Whether this call uses control-plane priority admission headroom on Connect streams.
pub fn is_control_call(request: &pb::worker_rpc_call::Request) -> bool {
    crate::generated_is_control_call(request)
}

/// The direct and reverse transports use the same deadline for a given operation.
pub fn submit_request_timeout(request: &pb::TalosRequest) -> std::time::Duration {
    use pb::environment_command::Command as Env;
    use pb::plugin_command::Command::*;
    let command = match &request.payload {
        // Sidebar reads must fail promptly even when a stalled Worker still has a lease.
        Some(pb::talos_request::Payload::Environment(env)) => {
            let read = match env.command.as_ref() {
                Some(
                    Env::ListProjectDetails(_)
                    | Env::ReadProject(_)
                    | Env::ListSessionDisplays(_)
                    | Env::SessionTimeline(_)
                    | Env::CommandReplay(_)
                    | Env::ReadProfile(_)
                    | Env::ListAgentCatalog(_)
                    | Env::ReadAgentDefinition(_)
                    | Env::ListAgentDefinitions(_),
                ) => true,
                Some(Env::SessionDisplay(query)) => {
                    query.pinned.is_none()
                        && query.settings.is_none()
                        && query.expected_settings.is_none()
                        && query.initial_statistics.is_none()
                }
                _ => false,
            };
            return std::time::Duration::from_secs(if read { 3 } else { 10 });
        }
        Some(pb::talos_request::Payload::Plugins(plugins)) => plugins.command.as_ref(),
        _ => None,
    };
    std::time::Duration::from_secs(match command {
        Some(PreparePluginChange(_)) => 600,
        Some(InstallPlugin(_) | UpdatePlugin(_)) => 300,
        Some(
            AddPluginSource(_)
            | RefreshPluginSource(_)
            | SearchPlugins(_)
            | StartMcpAuthentication(_)
            | CompleteMcpAuthentication(_),
        ) => 60,
        _ => 10,
    })
}

#[test]
fn session_display_writes_keep_the_mutation_deadline() {
    let deadline = |pinned| {
        submit_request_timeout(&pb::TalosRequest {
            payload: Some(pb::talos_request::Payload::Environment(
                pb::EnvironmentCommand {
                    command: Some(pb::environment_command::Command::SessionDisplay(Box::new(
                        pb::SessionDisplayRequest {
                            pinned,
                            ..Default::default()
                        },
                    ))),
                },
            )),
            ..Default::default()
        })
        .as_secs()
    };
    assert_eq!(deadline(None), 3);
    assert_eq!(deadline(Some(false)), 10);
}
