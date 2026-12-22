"""CI composition gate selection, including archive isolation for runtime tests."""
import os
import unittest
from unittest.mock import patch
import ci_run


class ProductFeatureGateTests(unittest.TestCase):
    def test_leaf_packages_do_not_expand_the_runtime_matrix(self):
        with patch.object(ci_run, 'run') as run:
            ci_run.check_product_features(['talos-auth'])
            run.assert_not_called()

    def test_runtime_checks_product_combinations(self):
        with patch.dict(os.environ, {'TALOS_TEST_ARCHIVE': '/archive/default.tar.zst'}):
            with patch.object(ci_run, 'run') as run:
                ci_run.check_product_features(['talos-base'])
        worker = ('just', 'check', '--locked', '-p', 'talos-worker', '--lib')
        self.assertEqual([call.args for call in run.call_args_list[:2]], [
            worker, worker + ('--features', 'acp'),
        ])
        checks = [call.args for call in run.call_args_list[2:7]]
        base = ('just', 'check', '--locked', '-p', 'talos-base', '--no-default-features', '--all-targets')
        self.assertEqual(checks, [
            base, base + ('--features', 'relay-client'), base + ('--features', 'server'),
            base + ('--features', 'server,relay'), base + ('--features', 'server,relay,relay-client'),
        ])
        suites = run.call_args_list[7:]
        self.assertEqual([call.args for call in suites], [
            ('just', 'test', '--locked', '-p', 'talos-base', '--no-default-features'),
            ('just', 'test', '--locked', '-p', 'talos-base', '--no-default-features',
             '--features', 'server'),
            ('just', 'test', '--locked', '-p', 'talos-base', '--no-default-features',
             '--features', 'server,relay,relay-client'),
        ])
        for suite in suites:
            self.assertNotIn('TALOS_TEST_ARCHIVE', suite.kwargs['env'])

    def test_connections_checks_standalone_binary(self):
        with patch.object(ci_run, 'run') as run:
            ci_run.check_product_features(['talos-connections'])
        self.assertEqual([call.args for call in run.call_args_list], [
            ('just', 'check', '--locked', '-p', 'talos-connections-bin', '--bin', 'talos-connections'),
        ])



if __name__ == '__main__':
    unittest.main()
