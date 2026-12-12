//! Generated Agent gRPC messages and service APIs.
//!
//! The protobuf files in this crate are the wire contract. Domain conversion,
//! authentication, persistence, and connection lifecycle belong to other crates.

include!(concat!(env!("OUT_DIR"), "/talos.agent.v1.rs"));

pub const FILE_DESCRIPTOR_SET: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/agent_pb_descriptor.bin"));

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PbFieldNotFound {
    pub message: &'static str,
    pub field: &'static str,
}

impl std::fmt::Display for PbFieldNotFound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "missing required protobuf field {}.{}",
            self.message, self.field
        )
    }
}

impl std::error::Error for PbFieldNotFound {}

include!(concat!(env!("OUT_DIR"), "/pb_helpers.rs"));

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message;
    use prost_types::FileDescriptorSet;
    use std::collections::BTreeSet;

    #[test]
    fn descriptor_set_contains_all_expected_protos_and_valid_conventions() {
        let fds = FileDescriptorSet::decode(FILE_DESCRIPTOR_SET).expect("decode descriptor set");
        let actual = fds
            .file
            .iter()
            .map(|file| file.name())
            .collect::<BTreeSet<_>>();
        let expected = PROTO_SOURCES.iter().copied().collect::<BTreeSet<_>>();
        assert_eq!(actual, expected, "descriptors must match the build inputs");
        const DOMAIN_PROTOS: &[&str] = &[
            "skills.proto",
            "browser.proto",
            "plugins.proto",
            "config.proto",
            "memory.proto",
            "fs.proto",
            "desktop.proto",
            "automation.proto",
            "resources.proto",
            "environment_agents.proto",
        ];
        let mut message_names = BTreeSet::new();
        let mut enum_names = BTreeSet::new();
        for file in &fds.file {
            let file_name = file.name();
            if file_name.starts_with("common/") {
                for dep in &file.dependency {
                    assert!(
                        dep.starts_with("common/"),
                        "common proto {file_name} must only import common/*, found {dep}"
                    );
                }
            }
            if DOMAIN_PROTOS.contains(&file_name) {
                for dep in &file.dependency {
                    assert!(
                        dep.starts_with("common/"),
                        "domain proto {file_name} must only import common/*, found {dep}"
                    );
                }
            }
            for msg in &file.message_type {
                assert!(
                    message_names.insert(msg.name().to_string()),
                    "duplicate message name {} in {file_name}",
                    msg.name()
                );
            }
            assert_eq!(
                file.package.as_deref(),
                Some("talos.agent.v1"),
                "unexpected package in {}",
                file.name()
            );
            assert_eq!(
                file.syntax.as_deref(),
                Some("proto3"),
                "expected proto3 in {}",
                file.name()
            );
            for en in &file.enum_type {
                assert!(
                    enum_names.insert(en.name().to_string()),
                    "duplicate enum name {} in {file_name}",
                    en.name()
                );
                assert!(
                    !en.value.is_empty(),
                    "enum {}.{} must not be empty",
                    file.name(),
                    en.name()
                );
                let mut numbers = BTreeSet::new();
                for v in &en.value {
                    assert!(
                        numbers.insert(v.number()),
                        "duplicate enum tag in {}.{}: {}",
                        file.name(),
                        en.name(),
                        v.name()
                    );
                }
            }
        }
    }

    #[test]
    fn pb_helpers_extract_fields_and_boxed_oneofs() {
        let missing = ConnectNodeRequest::default();
        let err = missing.get_auth().expect_err("missing auth");
        assert_eq!(err.message, "talos.agent.v1.ConnectNodeRequest");
        assert_eq!(err.field, "auth");

        let req = ConnectNodeRequest {
            auth: Some(NodeAuth {
                node_id: "node-1".to_string(),
                token: "secret".to_string(),
            }),
            params: Some(Empty {}),
            stream_heartbeat: true,
            capabilities: vec!["harness".to_string()],
        };
        assert_eq!(req.get_auth().unwrap().node_id, "node-1");
        assert_eq!(req.clone().take_auth().unwrap().token, "secret");

        let call = WorkerRpcCall {
            call_id: 7,
            sequence: 1,
            requests_closed: true,
            timeout_ms: 0,
            response_window: 1,
            request: Some(worker_rpc_call::Request::Talos(Box::new(TalosRequest {
                header: Some(RequestHeader {
                    auth: None,
                    environment: None,
                }),
                payload: Some(talos_request::Payload::Skill(SkillCommand {
                    command: Some(skill_command::Command::List(SkillsListParams {
                        include_disabled: true,
                    })),
                })),
            }))),
        };
        assert!(matches!(
            call.get_request().unwrap(),
            worker_rpc_call::Request::Talos(_)
        ));
        assert!(matches!(
            call.take_request().unwrap(),
            worker_rpc_call::Request::Talos(_)
        ));
    }
}
