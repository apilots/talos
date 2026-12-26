# Hosted Connections

Use one instance and its own persistent home. The image seeds
[the service template](../../../conf/talos-connections.yaml) into
`/home/talos/.talos/conf/talos-connections.yaml` once. Review existing settings
on upgrades. The service requires authentication. The effective introspection
cache lifetime is at most 120 seconds and ends earlier at token expiry.
Keep extra browser origins empty unless explicitly reviewed.

1. Copy `.env.example` to `.env` beside `compose.yaml` and `check.sh`.
   Set `TALOS_CONNECTIONS_DIGEST` from the published release manifest’s `images.connections.digest`
   multi-platform digest. Clear conflicting shell overrides. Run `bash check.sh`
   and compare the rendered image with the recorded candidate. This only renders
   Compose. Inspect the manifest for both Linux AMD64 and ARM64 platforms.
2. After explicit deployment approval, ensure the initial project volume is
   fresh and reserved for this service. Keep the image user. Run
   `docker compose pull` and `docker compose up -d --wait`. Verify the running
   digest and architecture. Check `curl -fsS http://127.0.0.1:18080/health |
   jq -e '.service == "talos-connections" and .auth_enabled == true'`.
3. Follow the [proxy, cutover and acceptance runbook](../../TALOS_CLOUD_DEPLOY.md#hosted-connections-cutover).
   Record HTTPS, WSS, login, Web UI, registration, owner-directed execution,
   preview, OAuth, desktop and recovery evidence in the deployment record.

Stop the sole writer before backing up the complete volume including
`data/talos-connections.db`, WAL and configuration. Restrict backup access.
Verify recovery with the matching image digest in an isolated volume.
Retain the prior snapshot offline. Monitor certificate expiry, auth errors,
lease renewals, reconnects, stream interruption, disk and SQLite health.
Keep credentials and request contents out of operational records.
