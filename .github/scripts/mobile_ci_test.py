"""Exercise mobile CI with absent, partial and integrated app trees."""

from pathlib import Path
import tempfile
import unittest

from mobile_ci import PROJECTS, select, violations


class MobileChecks(unittest.TestCase):
    def test_app_selection(self):
        both = set(PROJECTS.values())
        self.assertEqual(list(select({"mobile/android/README.md"}, None)), [])
        self.assertEqual(list(select(both, ["docs/example.md"])), [])
        self.assertEqual(list(select(both, ["mobile/ios/Talos/App.swift"])), ["ios"])
        self.assertEqual(list(select(both, ["mobile/android/gradlew"])), ["android"])
        for paths in (None, ["sdk/kotlin/build.gradle.kts"], ["sdk/swift/Package.swift"],
                      ["sdk/contracts/inventory.json"], ["mobile/shared/agent-avatar/Package.swift"]):
            self.assertEqual(set(select(both, paths)), set(PROJECTS))
        with self.assertRaises(SystemExit):
            list(select({"mobile/android/app/src/main/App.kt"}, None))

    def test_app_transport_boundaries(self):
        with tempfile.TemporaryDirectory() as tmp:
            for forbidden, name, source in (
                (True, "Talos/App.swift", 'URLSession.shared.data(for: request)'),
                (True, "Sources/View.swift", 'client.send("session/get")'),
                (True, "app/src/main/App.kt", 'import okhttp3.OkHttpClient'),
                (True, "feature/src/debug/View.kt", 'val path = "/v1/computers/$id"'),
                (True, "app/src/main/App.java", 'url.openConnection();'),
                (False, "TalosTests/Mock.swift", 'class Fake: GatewayTransport {}'),
                (False, "app/src/androidTest/Test.kt", 'import okhttp3.OkHttpClient'),
                (False, "app/src/test/Test.kt", 'transport.call("session/get")'),
                (False, "Sources/App.swift", '// URLSession belongs in SDK\ntry await api.session(id)'),
                (False, "app/src/main/View.kt", 'gateway.uploadAttachment(filename, data, projectId)'),
            ):
                path = Path(tmp, name)
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(source)
                self.assertEqual(bool(list(violations([path]))), forbidden, name)
