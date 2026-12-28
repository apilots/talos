use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use agent_client_protocol::v2::schema;
use agent_client_protocol::Error;
use talos_agent::AgentResult;
use tokio::sync::{mpsc, oneshot, watch};

use super::{disconnected, Incoming, NativeSession, Session};

const SESSION_EVENT_CAPACITY: usize = 256;
// Always leave room for the overflow signal and native idle acknowledgement.
const CONTROL_SLOTS: usize = 2;

pub(super) type Routes = Arc<Mutex<HashMap<String, Route>>>;
pub(crate) type SessionWork = Arc<Mutex<crate::work::Work>>;
pub(super) type SessionConfigOptions = Arc<Mutex<Vec<schema::SessionConfigOption>>>;

#[derive(Clone)]
pub(super) struct Route {
    startup: Option<Arc<str>>,
    pub(super) work: Option<SessionWork>,
    // Serialize admission across route clones; sending a reserved reply costs no new slot.
    sender: Arc<Mutex<mpsc::Sender<Incoming>>>,
    pub(super) title: Option<watch::Sender<Option<String>>>,
    pub(super) title_checked: bool,
    pub(super) fallback_title: Option<String>,
    pub(super) config_options: SessionConfigOptions,
}

impl Route {
    // Only the first anonymous message chunk may echo session metadata.
    // A mismatch belongs to the model and ends the startup window.
    fn consume_startup(&mut self, update: &schema::SessionUpdate) -> bool {
        use schema::SessionUpdate::*;
        match update {
            AgentMessageChunk(chunk) => {
                let startup = self.startup.take();
                chunk.message_id.0.is_empty()
                    && matches!(&chunk.content, schema::ContentBlock::Text(text)
                        if Some(text.text.as_str()) == startup.as_deref())
            }
            AgentThoughtChunk(_) | ToolCallUpdate(_) => {
                self.startup = None;
                false
            }
            _ => false,
        }
    }
}

// The options Arc identifies this attachment even if the driver cleared the map.
pub(super) struct RouteGuard {
    routes: Routes,
    id: schema::SessionId,
    options: SessionConfigOptions,
    pub(super) release: bool,
}

impl Drop for RouteGuard {
    fn drop(&mut self) {
        if !self.release {
            return;
        }
        let mut routes = self.routes.lock().unwrap();
        let id = self.id.0.as_ref();
        if routes
            .get(id)
            .is_some_and(|route| Arc::ptr_eq(&route.config_options, &self.options))
        {
            routes.remove(id);
        }
    }
}

// Setup owns the route until a live Session takes it or native close finishes.
// Dropping a replay reader (including overflow) cannot cancel either barrier.
pub(super) type AttachmentResult = oneshot::Receiver<Result<Attachment, Error>>;

pub(super) struct Attachment {
    pub(super) session: Session,
    pub(super) available_commands: Vec<schema::AvailableCommand>,
    pub(super) route: Option<RouteGuard>,
}

impl Attachment {
    pub(super) fn into_live(
        mut self,
        incoming: mpsc::Receiver<Incoming>,
        replayed_commands: Option<Vec<schema::AvailableCommand>>,
        initial_usage: Option<schema::UsageUpdate>,
    ) -> NativeSession {
        let route = self.route.take().expect("attached Session");
        NativeSession {
            session: self.session.clone(),
            incoming,
            config_options: route.options.clone(),
            available_commands: replayed_commands
                .unwrap_or_else(|| std::mem::take(&mut self.available_commands)),
            initial_usage,
            _route: route,
        }
    }

    pub(super) fn close(&mut self) -> oneshot::Receiver<Result<(), Error>> {
        let (done, closed) = oneshot::channel();
        let mut route = self.route.take().expect("attached Session");
        // If close fails, leave only this ID reserved until driver shutdown.
        route.release = false;
        let finish = move |result: Result<(), Error>| {
            route.release = result.is_ok();
            drop(route);
            let _ = done.send(result);
            std::future::ready(Ok(()))
        };
        match &self.session.0 {
            super::SessionBackend::V2(session) => {
                let _ = session.close().map(|_| Ok(())).on_receiving_result(finish);
            }
            super::SessionBackend::V1(session) => {
                if let Some(request) = session.close_request() {
                    let _ = request.on_receiving_result(finish);
                } else {
                    // Without native close, the load response itself ends replay.
                    drop(finish(Ok(())));
                }
            }
        }
        closed
    }
}

impl Drop for Attachment {
    fn drop(&mut self) {
        if self.route.is_some() {
            drop(self.close());
        }
    }
}

// Both protocols can replay more updates than the bounded Session queue holds.
pub(super) async fn drain_replay(
    incoming: &mut mpsc::Receiver<Incoming>,
    mut ready: AttachmentResult,
    mut observe: impl FnMut(schema::SessionUpdate),
) -> AgentResult<Attachment> {
    loop {
        tokio::select! {
            biased;
            Some(event) = incoming.recv() => match event {
                Incoming::Update(update) => observe(*update),
                Incoming::Interaction(action) => { let _ = action.cancel(); }
                Incoming::V1End(_) => {}
                Incoming::Overflow => return Err(crate::sdk_error(Error::internal_error().data("ACP replay queue overflow"))),
            },
            result = &mut ready => return result.map_err(|_| disconnected())?.map_err(crate::sdk_error),
        }
    }
}

pub(super) fn register(
    routes: &Routes,
    id: &schema::SessionId,
    options: Vec<schema::SessionConfigOption>,
    work: Option<SessionWork>,
    startup: Option<Arc<str>>,
) -> Result<(mpsc::Receiver<Incoming>, SessionConfigOptions, RouteGuard), Error> {
    let mut entries = routes.lock().unwrap();
    if entries.contains_key(id.0.as_ref()) {
        return Err(Error::invalid_request().data("ACP native Session is already attached"));
    }
    if let Some(work) = &work {
        work.lock().unwrap().attach(id);
    }
    let (sender, receiver) = mpsc::channel(SESSION_EVENT_CAPACITY + CONTROL_SLOTS);
    let config_options = Arc::new(Mutex::new(options));
    entries.insert(
        id.0.to_string(),
        Route {
            startup,
            work,
            sender: Arc::new(Mutex::new(sender)),
            title: None,
            title_checked: false,
            fallback_title: None,
            config_options: config_options.clone(),
        },
    );
    let guard = RouteGuard {
        routes: routes.clone(),
        id: id.clone(),
        options: config_options.clone(),
        release: true,
    };
    Ok((receiver, config_options, guard))
}

// Reserve before sending: every admitted prompt needs its own completion slot,
// even if updates overflow. A late reply stays bound to this attachment.
pub(super) fn reserve_reply(
    routes: &Routes,
    id: &schema::SessionId,
) -> Result<mpsc::OwnedPermit<Incoming>, Error> {
    let entries = routes.lock().unwrap();
    let route = entries
        .get(id.0.as_ref())
        .ok_or_else(|| Error::invalid_request().data("ACP Session is detached"))?;
    let sender = route.sender.lock().unwrap();
    let full = || Error::internal_error().data("ACP Session event queue full");
    let permit = sender
        .clone()
        .try_reserve_owned()
        .map_err(|err| match err {
            mpsc::error::TrySendError::Full(_) => full(),
            mpsc::error::TrySendError::Closed(_) => {
                Error::invalid_request().data("ACP Session event queue closed")
            }
        })?;
    if sender.capacity() < CONTROL_SLOTS {
        return Err(full());
    }
    Ok(permit)
}

pub(super) async fn route(
    routes: &Routes,
    id: &schema::SessionId,
    incoming: Incoming,
) -> Result<(), Error> {
    let route = {
        let mut entries = routes.lock().unwrap();
        let mut route = entries.get_mut(id.0.as_ref());
        if let (Some(route), Incoming::Update(update)) = (route.as_deref_mut(), &incoming) {
            if route.startup.is_some() && route.consume_startup(update) {
                return Ok(());
            }
        }
        route.cloned()
    };
    let Some(route) = route else {
        // Notifications can still arrive after detach.
        if let Incoming::Interaction(interaction) = incoming {
            interaction.cancel()?;
        }
        return Ok(());
    };
    match (&incoming, route.work) {
        (Incoming::Update(update), work) => {
            if let schema::SessionUpdate::SessionInfoUpdate(info) = update.as_ref() {
                if let Some(title) = route.title.filter(|_| !info.title.is_undefined()) {
                    title.send_replace(
                        info.title
                            .value()
                            .and_then(|s| crate::prompt::native_title(s)),
                    );
                }
                return Ok(());
            }
            if let schema::SessionUpdate::ConfigOptionUpdate(options) = update.as_ref() {
                *route.config_options.lock().unwrap() = options.config_options.clone();
                return Ok(());
            }
            if work.is_some_and(|work| work.lock().unwrap().observe(update)) {
                return Ok(());
            }
        }
        (Incoming::Interaction(_), Some(work)) => work.lock().unwrap().permission(),
        _ => {}
    }
    // Ordered SDK callbacks share one reader. Fail a slow consumer without
    // losing its native attachment or the acknowledgement of cancellation.
    // Ordered SDK callbacks share one reader. Give an active consumer multiple
    // cooperative turns to drain bursts (Tokio caps each poll at 128 items)
    // before failing slow consumers with Overflow.
    for _ in 0..4 {
        if route.sender.lock().unwrap().capacity() > CONTROL_SLOTS {
            break;
        }
        tokio::task::yield_now().await;
    }
    let terminal = matches!(&incoming, Incoming::V1End(_))
        || matches!(&incoming, Incoming::Update(update)
            if matches!(update.as_ref(), schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(_))));
    let sender = route.sender.lock().unwrap();
    let capacity = sender.capacity();
    let dropped = if capacity <= CONTROL_SLOTS && !terminal {
        if capacity == CONTROL_SLOTS {
            let _ = sender.try_send(Incoming::Overflow);
        }
        Some(incoming)
    } else {
        sender
            .try_send(incoming)
            .err()
            .map(|error| error.into_inner())
    };
    drop(sender);
    if let Some(Incoming::Interaction(interaction)) = dropped {
        interaction.cancel()?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "routing_tests.rs"]
mod tests;
