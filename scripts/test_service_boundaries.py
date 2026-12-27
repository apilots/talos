"""Regression cases for the source and Cargo rules in just deps-check."""

import unittest
from unittest.mock import patch

import check_product_dependencies as graph
from check_service_boundaries import violations


class Boundaries(unittest.TestCase):
    def test_private_edges(self):
        for layer, source in (
            ("relay_host", "if let RelayToHost /* product */ :: RequestHead { head } = frame {}"),
            ("desktop_host", "self.execution.browser() /* bypass */ .operate(user, operation)"),
            ("desktop_host", "runtime.service.account.clone()"),
            ("relay_host", "router . oneshot (request).await"),
            ("relay_host", "pub fn desktop_media_handler(gateway: Gateway) {}"),
            ("store", "async fn fork_session_history(&self, prepare: impl std::future::Future<Output = Result<()>>) {}"),
            ("store", "fn fork<F>(f: F) where F: /* native */ FnOnce() -> () {}"),
            ("store", "fn fork<F>(cb: F) -> Result<i64> where F: Future<Output=()> {}"),
            ("store", "fn finish_fork(f: BoxFuture<'_, ()>) {}"),
            ("domain", "service.turns() /* nested /* a */ b */ .\n core.harness()"),
            ("domain", "let owner = self.turns(); owner . queue . dispatch()"),
            ("domain", "use crate::turns :: { Run, invocation::Harness as Client };"),
            ("domain", "use crate::turns :: queue::Service;"),
            ("timeline_access", "self.turns.execution().subscribe_queue_changes()"),
            ("domain", "use talos_harness::{InstanceHarnesses, ExecutionCore};"),
            ("timeline", "use crate /* boundary */ :: automation :: {Loop, Goal};"),
            ("timeline", "use crate::{Actor,\n automation::SessionAutomation};"),
            ("timeline", "super::super::automation::read_metadata()"),
            ("timeline", "service.turns.queue"),
            ("turns", "service.session_automation.as_ref()?.store.query()"),
            ("turns", "use talos_store :: {session, automation::jobs};"),
            ("transport", "use talos_service /* bypass */ ::Actor;"),
            ("transport", "self.runtime\n.service.start_turn()"),
            ("transport", "events.\npublish_committed(batch)"),
        ):
            with self.subTest(source=source):
                self.assertTrue(list(violations(source, layer)))

    def test_timeline_reads_store_without_an_environment(self):
        for layer in ("timeline", "timeline_access"):
            for source in (
                "use agent_protocol::{NodeEnvironment as Environment, AgentFuture};",
                "let context = agent_protocol /* local */ :: EnvironmentContext { user_id };",
                "fn read(env: &dyn NodeEnvironment) {}",
                "let env = self.access.local_environment(actor)?;",
                "self.access /* inferred */ .desktop_environment(actor)?;",
                "self.sessions.local_environment(actor)?;",
                "self.sessions.ensure_local_environment_available(actor)?;",
                "crate::access::environment_context(actor)",
                "self.local_execution_environment /* route */ (actor).await?",
                "service.agent_management_environment(actor).await?",
                "let env = capabilities.environment();",
                "self.access.new_route_environment(actor).await?",
            ):
                with self.subTest(layer=layer, source=source):
                    self.assertTrue(list(violations(source, layer)))
            self.assertFalse(list(violations("""
                use talos_store::SqliteExecutionStore;
                #[cfg(test)] use agent_protocol::EnvironmentContext;
                // NodeEnvironment is unnecessary.
                let label = "EnvironmentContext";
                let display_environment = metadata.local_environment_label();
                render(display_environment);
                #[cfg(test)] fn helper() { service.agent_management_environment(actor); }
            """, layer)))
        self.assertFalse(list(violations("use crate::automation::SessionAutomation;", "timeline_access")))

    def test_timeline_projections_and_wiring(self):
        source = """
        use talos_store::automation::Projection;
        use talos_types::AutomationChangedNotification;
        #[cfg(test)] use crate::automation::SessionAutomation;
        """
        self.assertFalse(list(violations(source, "timeline")))
        self.assertFalse(list(violations("use crate::automation::SessionAutomation;", "domain")))

    def test_test_only_scope_and_literals(self):
        source = '''
        // svc.turns.core
        /* service.core /* fake.queue */ */
        let text = r##"svc.core { "raw" }"##;
        let other = "svc.queue";
        #[cfg(test)] mod tests { fn fixture() { service.turns.core.run() } }
        #[cfg(any(test, feature = "test-support"))]
        pub fn seed<'a>(x: &'a Service) { x.turns.queue.send() }
        #[cfg(test)] use crate::turns::invocation;
        self.turns().queue_command();
        let owner = self.turns();
        let owner = reply;
        owner.queue.messages();
        response.queue.messages;
        provider.core();
        scheduler.queue.start();

        '''
        self.assertFalse(list(violations(source, "domain")))
        self.assertFalse(list(violations("use talos_harness::InstanceHarnesses;", "domain")))
        self.assertFalse(list(violations("self.execution.browser().reset_account(user);", "desktop_host")))
        self.assertFalse(list(violations("relay.dispatch(frame).await; gateway::desktop_media_handler(gateway);", "relay_host")))
        self.assertFalse(list(violations("use talos_agent_api::AgentEvent; gateway.browser(actor, req).await", "transport")))
        self.assertFalse(list(violations("fn fork_record(&self) -> impl Future<Output=()> {}", "store")))
        self.assertFalse(list(violations("async fn fork_session_history(&self, plan: ForkPlan) { store.write().await; }", "store")))
        self.assertFalse(list(violations("#[cfg(test)] fn fork_fake(f: impl Future<Output=()>) {}", "store")))
        self.assertFalse(list(violations("client.gateway().open_timeline_subscription(); profile.service.name;", "transport")))
        self.assertEqual(len(list(violations(source + "service.turns.core", "domain"))), 1)
        self.assertTrue(list(violations('#[cfg(not(test))] fn live(){x.turns.core.run()}', "domain")))

    def test_direct_dependencies(self):
        for package, dependency in (
            ("talos-app-server", "talos-service"),
            ("talos-gateway-http", "agent-protocol"),
            ("talos-sdk-embedded", "talos-store"),
            ("talos-gateway", "talos-agent"),
            ("talos-gateway", "talos-harness"),
            ("talos-agent", "talos-harness"),
            ("talos-harness", "talos-service"),
            ("talos-harness", "talos-agent-provider-kernel"),
            ("talos-harness", "sqlx"),
            ("talos-store", "talos-harness"),
            ("talos-agent-provider-acp", "talos-service"),
            ("talos-store", "talos-gateway"),
            ("talos-store", "talos-base"),
            ("talos-store", "talos-llm-provider"),
            ("talos-store", "talos-llm-openai"),
            ("talos-agent-api", "talos-agent"),
            ("agent-protocol", "talos-service"),
            ("talos-types", "talos-store"),
            ("talos-types", "talos-llm-provider"),
            ("talos-llm-provider", "talos-store"),
            ("talos-llm-anthropic", "talos-agent-provider-kernel"),
        ):
            with self.subTest(package=package, dependency=dependency):
                def edges(name, *options):
                    self.assertEqual(options, ("--depth", "1", "--all-features"))
                    return {dependency} if name == package else set()

                with patch.object(graph, "dependencies", edges), self.assertRaisesRegex(SystemExit, package):
                    graph.check_direct_boundaries()
        with self.assertRaisesRegex(SystemExit, "talos-channel"):
            graph.check_no_retired("talos-base", {"talos-channel"})
        self.assertNotIn("talos-store", graph.DIRECT_FORBIDDEN["talos-harness"])
        self.assertNotIn("talos-agent", graph.DIRECT_FORBIDDEN["talos-harness"])
        self.assertNotIn("talos-service", graph.DIRECT_FORBIDDEN["talos-gateway"])
        self.assertNotIn("talos-agent-api", graph.DIRECT_FORBIDDEN["talos-store"])
        self.assertNotIn("talos-types", graph.DIRECT_FORBIDDEN["talos-llm-provider"])
        self.assertNotIn("talos-llm-provider", graph.DIRECT_FORBIDDEN["talos-agent-provider-kernel"])
        self.assertNotIn("talos-gateway", graph.DIRECT_FORBIDDEN["talos-sdk-embedded"])


if __name__ == "__main__":
    unittest.main()
