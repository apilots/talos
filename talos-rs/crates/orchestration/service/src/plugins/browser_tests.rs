use crate::test_support::service_fixture::{
    configured_test_config, test_application_with_environment, TestAgentExecution,
    TestAgentExecutionMode,
};
use std::sync::{Arc, Mutex, RwLock};
use talos_auth::{Actor, RequestOrigin};
use talos_browser::{
    BrowserAction, BrowserBackend, BrowserDispatch, BrowserFuture, BrowserRuntime,
};
use talos_types::{
    BrowserHostKind, BrowserOperation, BrowserReadiness, BrowserRequest, BrowserTargetKind,
    McpCallToolResponse, RuntimePolicy, LOCAL_COMPUTER_ID,
};

#[derive(Default)]
struct LocalBrowser(Mutex<Vec<String>>);

impl BrowserBackend for LocalBrowser {
    fn readiness(&self, _: BrowserTargetKind) -> BrowserReadiness {
        BrowserReadiness::Ready
    }
    fn execute(
        &self,
        _: BrowserAction,
        _: BrowserDispatch,
    ) -> BrowserFuture<'_, McpCallToolResponse> {
        unreachable!()
    }
    fn connect(&self, _: String) -> BrowserFuture<'_, ()> {
        unreachable!()
    }
    fn disconnect(&self, _: String) -> BrowserFuture<'_, ()> {
        unreachable!()
    }
    fn open_local(&self, user: String) -> BrowserFuture<'_, ()> {
        self.0.lock().unwrap().push(user);
        Box::pin(async { Ok(()) })
    }
    fn release_inputs(&self) -> BrowserFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    fn shutdown(&self) -> BrowserFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn desktop_browser_requires_private_entry_local_alias_and_actor() {
    let home = tempfile::tempdir().unwrap();
    let backend = Arc::new(LocalBrowser::default());
    let browser = BrowserRuntime::new(
        home.path().into(),
        BrowserHostKind::Desktop,
        Arc::new(|| Ok(true)),
    )
    .unwrap();
    browser.set_backend(backend.clone()).unwrap();
    let config = configured_test_config();
    let env = crate::computer::Manager::new(
        Arc::new(RwLock::new(config.clone())),
        Some(home.path().into()),
    )
    .with_browser(browser);
    let (service, _) = test_application_with_environment(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
        config,
        Some(Arc::new(env)),
    )
    .await;
    let actor = Actor::regular("member-user");
    let alias = "registered-laptop";
    let server = service.with_runtime_policy(RuntimePolicy::SharedServer);
    assert!(server
        .open_desktop_browser(&actor, alias, None, Some(alias))
        .await
        .is_err());
    let desktop = server.with_runtime_policy(RuntimePolicy::PersonalDesktop);
    assert!(desktop
        .browser(
            &actor,
            BrowserRequest {
                node_id: Some(LOCAL_COMPUTER_ID.into()),
                operation: BrowserOperation::OpenLocal,
            }
        )
        .await
        .is_err());
    for origin in [RequestOrigin::Remote, RequestOrigin::RelayDelegated] {
        let remote = actor.clone().with_request_origin(origin);
        assert!(desktop
            .open_desktop_browser(&remote, alias, None, Some(alias))
            .await
            .is_err());
    }
    let mut foreign = actor.clone();
    foreign.selected_computer = Some("another".into());
    assert!(desktop
        .open_desktop_browser(&foreign, alias, None, Some(alias))
        .await
        .is_err());
    for (target, node) in [
        (Some("another"), Some(alias)),
        (None, Some(LOCAL_COMPUTER_ID)),
        (None, None),
    ] {
        assert!(desktop
            .open_desktop_browser(&actor, alias, target, node)
            .await
            .is_err());
    }
    assert!(backend.0.lock().unwrap().is_empty());
    let opened = desktop
        .open_desktop_browser(&actor, alias, Some(alias), Some(alias))
        .await;
    #[cfg(unix)]
    {
        assert_eq!(opened.unwrap().host, BrowserHostKind::Desktop);
        assert_eq!(backend.0.lock().unwrap().as_slice(), ["member-user"]);
    }
    #[cfg(not(unix))]
    assert!(opened.is_err());
}
