use super::*;

#[test]
fn artifact_list_query_maps_camel_case_filters_into_request() {
    let request = parse_artifact_list_query(Some(
        "sessionId=sess-1&projectId=proj-2&withoutProject=false&cursor=cur-3&limit=25",
    ))
    .expect("valid query should parse");
    assert_eq!(request.session_id.as_deref(), Some("sess-1"));
    assert_eq!(request.project_id.as_deref(), Some("proj-2"));
    assert_eq!(request.cursor.as_deref(), Some("cur-3"));
    assert_eq!(request.limit, Some(25));
}
