use super::*;

#[test]
fn session_identity_query_requires_explicit_opt_in() {
    for (uri, expected) in [
        ("/", false),
        ("/?includeAgentIdentity=false", false),
        ("/?includeAgentIdentity=true", true),
    ] {
        let Query(query) = Query::<SessionGetQuery>::try_from_uri(&uri.parse().unwrap()).unwrap();
        assert_eq!(query.include_agent_identity, expected);
    }
}

#[test]
fn history_query_accepts_sort_and_preserves_legacy_defaults() {
    let uri = "/?cursor=history_desc_100_50&limit=20&sort=desc"
        .parse()
        .unwrap();
    let Query(query) = Query::<SessionHistoryQuery>::try_from_uri(&uri).unwrap();
    assert_eq!(
        (query.sort, query.cursor, query.limit),
        (
            Some(talos_types::SessionHistorySort::Desc),
            Some("history_desc_100_50".into()),
            Some(20)
        )
    );
    let Query(query) = Query::<SessionHistoryQuery>::try_from_uri(&"/".parse().unwrap()).unwrap();
    assert_eq!((query.sort, query.cursor, query.limit), (None, None, None));
}
