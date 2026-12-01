"""Failure-path checks for the k3d acceptance fixture cleanup."""
import contextlib
import io
import unittest
from unittest.mock import Mock, patch

import managed_talo_kubernetes as scenario


class CleanupTest(unittest.TestCase):
    def test_log_collection_failure_does_not_prevent_instance_pvc_cleanup(self):
        fixture = scenario.Fixture.__new__(scenario.Fixture)
        fixture.created = []
        fixture.instances = ["owned-instance"]
        fixture.items = Mock(side_effect=RuntimeError("pod listing failed"))
        fixture.kube = Mock()
        with contextlib.redirect_stderr(io.StringIO()):
            fixture.cleanup()

        fixture.kube.assert_any_call(
            "delete", "pvc", "-l", f"{scenario.LABEL}=owned-instance",
            "--ignore-not-found", "--timeout=120s",
        )

    def test_case_failure_remains_primary_when_cleanup_also_fails(self):
        fixture = Mock()
        fixture.deploy.side_effect = AssertionError("scenario assertion")
        fixture.cleanup.side_effect = RuntimeError("PVC deletion failed")
        with patch.object(scenario, "Fixture", return_value=fixture):
            with self.assertRaisesRegex(AssertionError, "scenario assertion") as result:
                scenario.run(None, preflight=True)

        self.assertEqual(result.exception.__notes__, ["PVC deletion failed"])
