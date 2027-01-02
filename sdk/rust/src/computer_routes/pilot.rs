//! Restricted v1 reads use a session-specific grant. Decoding, timeline recovery
//! and SSE handling remain in AppServerClient for every transport.

mod product;

pub(crate) use product::{ProductPayload, ProductScope};

use reqwest::Url;
use talos_app_protocol::requests::ClientRequestParams;
use talos_types::computer_routes::{RouteFailureKind, RouteOperation};

use super::transport::RouteError;

pub(crate) struct SessionRead<'a> {
    pub operation: RouteOperation,
    pub session_id: &'a str,
}

impl<'a> SessionRead<'a> {
    fn new(session_id: &'a str, operation: RouteOperation) -> Result<Self, RouteError> {
        if session_id.is_empty()
            || session_id.len() > 128
            || matches!(session_id, "." | "..")
            || !session_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return Err(RouteError::new(
                RouteFailureKind::OperationNotAllowed,
                "Invalid session ID for remote route.",
            ));
        }
        Ok(Self {
            operation,
            session_id,
        })
    }

    pub(crate) fn events(session_id: &'a str) -> Result<Self, RouteError> {
        Self::new(session_id, RouteOperation::SessionEventsSubscribe)
    }

    pub(crate) fn for_request(
        origin: &Url,
        params: &'a ClientRequestParams,
    ) -> Result<Option<(Self, Url)>, RouteError> {
        use ClientRequestParams as P;
        use RouteOperation as Op;
        let (id, operation, suffix) = match params {
            P::SessionGet(r) => (&r.session_id, Op::SessionDetailRead, ""),
            P::SessionActiveTurn(r) => (&r.session_id, Op::SessionActiveTurnRead, "/active-turn"),
            P::MessageQueueList(r) => (&r.session_id, Op::SessionQueueRead, "/message-queue"),
            P::SessionHistory(r) => (&r.session_id, Op::SessionHistoryRead, "/history"),
            P::TimelineRecover(r) => (
                &r.session_id,
                Op::SessionTimelineRecoveryRead,
                "/timeline/recovery",
            ),
            _ => return Ok(None),
        };
        let read = Self::new(id, operation)?;
        let mut url = origin.clone();
        url.set_path(&format!("/v1/sessions/{id}{suffix}"));
        {
            let mut query = url.query_pairs_mut();
            match params {
                P::SessionGet(r) if r.passive => {
                    query.append_pair("passive", "true");
                }
                P::SessionHistory(r) => {
                    if r.passive {
                        query.append_pair("passive", "true");
                    }
                    if let Some(sort) = r.sort {
                        query.append_pair(
                            "sort",
                            match sort {
                                talos_types::SessionHistorySort::Asc => "asc",
                                talos_types::SessionHistorySort::Desc => "desc",
                            },
                        );
                    }
                    if let Some(cursor) = &r.cursor {
                        query.append_pair("cursor", cursor);
                    }
                    if let Some(limit) = r.limit {
                        query.append_pair("limit", &limit.to_string());
                    }
                }
                P::TimelineRecover(r) => {
                    if let Some(cursor) = &r.after_event_id {
                        query.append_pair("after_event_id", cursor);
                    }
                    if let Some(limit) = r.replay_limit {
                        query.append_pair("limit", &limit.to_string());
                    }
                }
                _ => {}
            }
        }
        if url.query().is_some_and(str::is_empty) {
            url.set_query(None);
        }
        Ok(Some((read, url)))
    }
}
