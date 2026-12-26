"""Real model execution and callbacks through outbound Computers, reusing multi-computer scenarios."""
import os
from pathlib import Path
import sys
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'multi_computer'))
from fixture import Cluster, require_loopback_listeners
from scenarios import routing, reliability, collaboration, parity
from workspace import WorkspaceCluster, workspace
from environment import EnvironmentCluster, environment
from configuration import configuration
from plugins import plugins
from oauth import OAuthCluster, oauth

if len(sys.argv) != 2:
    raise SystemExit(f'Usage: {sys.argv[0]} <scenario>')
scenario_name = sys.argv[1]
contract_auth = os.environ.get('TALOS_E2E_CONTRACT_AUTH') == '1'
multi_computer_scenarios = {'routing': routing, 'reliability': reliability, 'collaboration': collaboration, 'parity': parity}
all_scenarios = {**multi_computer_scenarios, 'workspace': workspace, 'environment': environment, 'configuration': configuration, 'plugins': plugins, 'oauth': oauth}
if scenario_name not in all_scenarios:
    raise SystemExit(f'Unknown scenario: {scenario_name}')
cluster_type = {'workspace': WorkspaceCluster, 'environment': EnvironmentCluster, 'configuration': EnvironmentCluster, 'plugins': EnvironmentCluster, 'oauth': OAuthCluster}.get(scenario_name, Cluster)
print('DETAIL auth=explicit-contract-fixture' if contract_auth else 'DETAIL auth=real-isolated-cloud', flush=True)
cluster = cluster_type(node_transport='outbound', contract_auth=contract_auth)
try:
    cluster.start()
    for node in cluster.nodes.values():
        require_loopback_listeners(node['process'].pid)
    print('CASE outbound_nodes_only_listen_on_loopback PASS', flush=True)
    if scenario_name in multi_computer_scenarios:
        cluster.start = lambda *args, **kwargs: None
    all_scenarios[scenario_name](cluster)
finally:
    cluster.close()
