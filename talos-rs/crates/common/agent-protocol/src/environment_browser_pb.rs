//! Typed Browser projection; caller/node identity stays in the existing envelope.
use crate::environment_pb::invalid;
use crate::generated_pb_codecs as gen;
use agent_pb as pb;
use talos_error::TalosResult;
use talos_types::*;

pub fn encode_browser_params(value: BrowserRequest) -> TalosResult<pb::BrowserParams> {
    Ok(gen::encode_browser_operation_infallible(value.operation))
}
pub fn decode_browser_params(value: Option<pb::BrowserParams>) -> TalosResult<BrowserRequest> {
    Ok(BrowserRequest {
        node_id: None,
        operation: gen::decode_browser_operation(value.ok_or_else(invalid)?)?,
    })
}
pub(crate) fn checked(value: u64) -> TalosResult<u64> {
    if value > 9_007_199_254_740_991 {
        Err(invalid())
    } else {
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn browser_wire_preserves_capabilities_control_and_typed_unavailability() {
        let snapshot = BrowserSnapshot {
            enabled: true,
            host: BrowserHostKind::Desktop,
            selected_target_id: Some("managed".into()),
            targets: vec![BrowserTarget {
                target_id: "managed".into(),
                display_name: "Talos browser".into(),
                kind: BrowserTargetKind::Managed,
                readiness: BrowserReadiness::Unavailable {
                    error: talos_error::ApiError::with_message(
                        talos_error::ErrorCode::ServiceUnavailable,
                        "Browser host is disconnected.",
                    ),
                },
                local_open: BrowserLocalOpenCapability::DesktopOwned,
            }],
            display: BrowserDisplayCapability::Unavailable {
                reason: BrowserDisplayUnavailableReason::NativeHost,
            },
            control: BrowserControlState {
                generation: "generation".into(),
                revision: 3,
                epoch: 2,
                owner: BrowserControlOwner::Suspended {
                    reason: BrowserSuspensionReason::WorkerRestarted,
                },
            },
        };
        assert_eq!(
            gen::decode_browser_snapshot(gen::encode_browser_snapshot(snapshot.clone()).unwrap())
                .unwrap(),
            snapshot
        );
        for invalid_kind in [0, i32::MAX] {
            assert!(gen::decode_browser_host_kind(invalid_kind, invalid).is_err());
            assert!(gen::decode_browser_target_kind(invalid_kind, invalid).is_err());
        }
        for operation in [
            BrowserOperation::Read,
            BrowserOperation::SelectTarget {
                target_id: "connected".into(),
                expected_revision: 3,
            },
            BrowserOperation::Pause {
                expected_revision: 3,
            },
            BrowserOperation::TakeControl {
                expected_revision: 3,
            },
            BrowserOperation::ReleaseControl {
                controller_id: "controller".into(),
                expected_revision: 3,
            },
            BrowserOperation::OpenLocal,
        ] {
            let request = BrowserRequest {
                node_id: None,
                operation,
            };
            assert_eq!(
                decode_browser_params(Some(encode_browser_params(request.clone()).unwrap()))
                    .unwrap(),
                request
            );
        }
        assert!(decode_browser_params(None).is_err());
        assert!(decode_browser_params(Some(pb::BrowserParams {
            operation: Some(pb::browser_params::Operation::Pause(
                pb::BrowserExpectedRevision {
                    expected_revision: u64::MAX
                }
            ))
        }))
        .is_err());
    }
}
