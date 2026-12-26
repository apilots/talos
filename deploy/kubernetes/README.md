# Kubernetes deployment

This deployment runs one authenticated Talos Server in namespace `talos` with
a persistent Home. The `talos-server` ClusterIP Service exposes HTTP port `8080`.
When connected to `talos-connections` (`connections.base_url`, default
`https://connections.talos.love`), `talos-server` initiates an outbound WSS
connection (`/talos/product/connect`) without exposing any inbound node port.

For local k3d access, forward the Server HTTP Service to the workstation
loopback as shown below. For public access, reuse the cluster's existing ingress
with the routing described in the
[Cloud deployment guide](../TALOS_CLOUD_DEPLOY.md#network-boundary).

## Quick start with local k3d

Use a disposable single-node k3d cluster to try this deployment locally.
Install Docker, [k3d](https://k3d.io/v5.6.3/#installation), and [kubectl
compatible with Kubernetes 1.28](https://kubernetes.io/releases/version-skew-policy/#kubectl). Run from the repository root in a dedicated
terminal and choose a cluster name that is unused in `k3d cluster list`. The
image below matches the local acceptance environment.

```bash
export K3D_CLUSTER=talos-local
export KUBE_CONTEXT="k3d-$K3D_CLUSTER"
k3d cluster create "$K3D_CLUSTER" --servers 1 --agents 0 \
  --image rancher/k3s:v1.28.8-k3s1 --api-port 127.0.0.1:6550 --no-lb \
  --k3s-arg '--disable=traefik@server:0' \
  --kubeconfig-update-default=false --kubeconfig-switch-context=false
```

After the cluster is created successfully, save a dedicated kubeconfig and
create the `talos` namespace for the Server.

```bash
export KUBECONFIG="$(mktemp "${TMPDIR:-/tmp}/talos-kubeconfig.XXXXXX")"
k3d kubeconfig get "$K3D_CLUSTER" > "$KUBECONFIG"
kubectl --context "$KUBE_CONTEXT" wait --for=condition=Ready nodes --all --timeout=120s
kubectl --context "$KUBE_CONTEXT" apply -f deploy/kubernetes/namespace.yaml
```

The dedicated kubeconfig keeps your existing default context intact. If
`6550` is in use, choose another loopback port for the Kubernetes API. The
Talos HTTP endpoint remains `127.0.0.1:8080`.
Follow the [node preparation steps](#cluster-preparation) for the seccomp
profile, then [deploy Server](#deploy-server). Forward the Server HTTP Service
to `127.0.0.1:8080` for Web and Electron as shown in the deployment steps.

When the cluster's data is disposable, run `k3d cluster delete "$K3D_CLUSTER"`
in the same terminal with the dedicated kubeconfig still set. Then remove
that kubeconfig.

## Cluster preparation

Use a cluster with filesystem storage writable by UID/GID 10001. Deploy Talos
into a dedicated namespace.

On every node eligible to run Talos, render the Chromium seccomp profile for
that node's architecture and kernel. The renderer translates the existing
Docker profile to OCI format for workloads that drop all capabilities.
Chromium can use `chroot` inside its private user namespace, where the
kernel applies its capability check.

```bash
deploy/kubernetes/render-chromium-seccomp.sh > chromium-seccomp.json
sudo install -D -m 0644 chromium-seccomp.json /var/lib/kubelet/seccomp/talos/chromium-seccomp.json
```

Use the actual kubelet root if it differs from `/var/lib/kubelet`. If rendering
off-node, pass the node architecture and kernel version as arguments.
Linux AMD64 and ARM64 are supported.

## Deploy Server

1. Copy [server.talos.yaml.example](server.talos.yaml.example) to a private
   working directory as `talos.yaml`. Add deployment-specific Cloud settings
   as required.
2. Create the namespace and operator-owned config resources. Set an explicit
   kubectl context and the private input directory. Run from the repository root.

   ```bash
   kube=(kubectl --context "$KUBE_CONTEXT" --namespace talos)
   "${kube[@]}" apply -f deploy/kubernetes/namespace.yaml
   "${kube[@]}" create configmap talos-server-bootstrap --from-file=talos.yaml="$INPUT_DIR/talos.yaml" \
     --dry-run=client -o yaml | "${kube[@]}" apply -f -
   ```

3. Build the standard Server OCI image from the same version or select a
   published version. Create an operator Kustomize overlay that references
   [the base](base/kustomization.yaml) and sets an immutable Server image.

   ```yaml
   apiVersion: kustomize.config.k8s.io/v1beta1
   kind: Kustomization
   resources:
     - ../base
   images:
     - name: ghcr.io/apilots/talos-server
       digest: sha256:<server-image-digest>
   ```

   Place this overlay next to `base` or adjust its relative reference.
   Set the Server Home StorageClass and capacity in the overlay if needed.
   Apply it with `"${kube[@]}" apply -k "$OVERLAY"`.

4. Wait for rollout and forward HTTP locally.

   ```bash
   "${kube[@]}" rollout status deployment/talos-server --timeout=180s
   "${kube[@]}" port-forward --address 127.0.0.1 service/talos-server 8080:8080
   ```

   Check `http://127.0.0.1:8080/health` and open the Web UI or start native
   Desktop with `TALOS_DESKTOP_SERVER_URL=http://127.0.0.1:8080`. HTTP health
   establishes Server liveness; when connecting to `talos-connections`, also
   verify outbound registration and Relay availability.

The Server init container copies `talos.yaml` into its Home once. Subsequent
changes belong to the persistent config. Keep Provider credentials in the
existing private runtime environment or in operator-managed Secrets; avoid
putting keys in the bootstrap ConfigMap.

## Disposable k3d profile

The [k3d overlay](overlays/k3d/kustomization.yaml) uses `local-path` for the
disposable Server Home. For local builds, import the exact image into the node
and use the resulting digest reference in the Server overlay.

```bash
deploy/kubernetes/overlays/k3d/import-image.sh "$K3D_CLUSTER" "$SERVER_IMAGE" server
```

## Cleanup

```bash
"${kube[@]}" delete deployment talos-server --ignore-not-found
"${kube[@]}" delete service talos-server --ignore-not-found
"${kube[@]}" delete configmap talos-server-bootstrap --ignore-not-found
```

Delete the named Home PVC only when its persisted data is intentionally
disposable. Keep the namespace and other workloads.

[Kubernetes seccomp profiles](https://kubernetes.io/docs/reference/node/seccomp/)
