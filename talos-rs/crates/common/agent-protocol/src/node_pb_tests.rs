use super::*;

#[test]
fn registration_rejects_unspecified_or_unknown_node_type() {
    for node_type in [0, 3] {
        let error = decode_register(Some(pb::RegisterParams {
            r#type: node_type,
            ..Default::default()
        }))
        .unwrap_err();
        assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
    }
}
