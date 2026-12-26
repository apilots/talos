"""Build isolated Connections configuration for E2E processes."""
from pathlib import Path

import yaml


def connections_config(product, *, port, base_url, preview_base_url=None, host='127.0.0.1'):
    return {
        'gateway': {'host': host, 'port': port, 'auth': True},
        'timezone': product.get('timezone', 'UTC'),
        'logging': product.get('logging', {}),
        'cloud': {key: product['cloud'][key] for key in ('api_base_url', 'web_base_url')},
        'connections': {'base_url': base_url, 'preview_base_url': preview_base_url,
                        'allowed_origins': [], 'trust_forwarded_proto': False},
    }


def write_connections_config(home, product, *, port, base_url, preview_base_url=None, host='127.0.0.1'):
    path = Path(home) / 'conf/talos-connections.yaml'
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(yaml.safe_dump(connections_config(product, port=port, base_url=base_url,
        preview_base_url=preview_base_url, host=host), sort_keys=False))
    return path


def registration(base_url, node_id, credential_file):
    return {'issuer': base_url, 'node_id': node_id, 'credential_file': str(credential_file)}
