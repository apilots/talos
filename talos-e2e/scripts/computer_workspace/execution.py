"""Real model execution and callbacks through outbound Workers, reusing multi-computer scenarios."""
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

scenario_name = sys.argv[1]
multi_computer_scenarios = {'routing': routing, 'reliability': reliability, 'collaboration': collaboration, 'parity': parity}
cluster_type = {'workspace': WorkspaceCluster, 'environment': EnvironmentCluster, 'configuration': EnvironmentCluster, 'plugins': EnvironmentCluster, 'oauth': OAuthCluster}.get(scenario_name, Cluster)
cluster = cluster_type(worker_transport='outbound')
try:
    cluster.start()
    for node in cluster.nodes.values():
        require_loopback_listeners(node['process'].pid)
    print('CASE outbound_workers_only_listen_on_loopback PASS', flush=True)
    if scenario_name in multi_computer_scenarios:
        cluster.start = lambda *args, **kwargs: None
    {**multi_computer_scenarios, 'workspace': workspace, 'environment': environment, 'configuration': configuration, 'plugins': plugins, 'oauth': oauth}[scenario_name](cluster)
finally:
    cluster.close()
