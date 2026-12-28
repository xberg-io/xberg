---
title: "Kubernetes Deployment"
description: "Deploy the Xberg extraction server on Kubernetes with the official Helm chart."
---

Deploy the Xberg REST API server (`xberg serve`) on Kubernetes with the official Helm chart. The chart is a single-service deployment — one stateless workload plus an optional cache, ingress, and autoscaler. For a distributed, governed platform with team support, see [Xberg Enterprise](https://pro.xberg.io/start/pro-helm/).

## Install

The chart is published as an OCI artifact to GitHub Container Registry:

The server listens on all interfaces and refuses to start without authentication, so create a Secret holding a bearer token first and name it in the install command:

```bash title="Terminal"
kubectl create secret generic xberg-api-token --from-literal=token="$(openssl rand -hex 32)"
helm install xberg oci://ghcr.io/xberg-io/charts/xberg --version 2.0.0-rc.1 \
  --set xberg.apiTokenSecret.name=xberg-api-token
```

The chart fails to render without a token or an opt-out. To run an open API, for example behind a trusted proxy, set `xberg.allowUnauthenticated=true` instead.

This runs the full image (`ghcr.io/xberg-io/xberg`) in API-server mode on port 8000, exposed through a ClusterIP `Service` on port 80.

The chart is also listed on [Artifact Hub](https://artifacthub.io/packages/helm/xberg-core/xberg), where you can browse every version, its values, and the generated values schema.

## Verify the chart

Every published chart is signed with [cosign](https://docs.sigstore.dev/) using keyless signing (Sigstore OIDC + the Rekor transparency log). Verify a release before installing:

```bash title="Terminal"
cosign verify \
  ghcr.io/xberg-io/charts/xberg:2.0.0-rc.1 \
  --certificate-identity-regexp '^https://github.com/xberg-io/xberg/.github/workflows/publish-helm.yaml@.*$' \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

The identity certificate ties each signature to the `publish-helm.yaml` workflow in this repository, so a successful verification proves the chart was built and pushed by Xberg's release pipeline.

## Verify the image

The published container images are signed the same way, by digest, from the `publish-docker.yaml` workflow. Signatures start with the first release published after signing was added. Get the digest of the tag you run, then verify it:

```bash title="Terminal"
docker buildx imagetools inspect ghcr.io/xberg-io/xberg:<tag> --format '{{.Manifest.Digest}}'
cosign verify ghcr.io/xberg-io/xberg@<digest> \
  --certificate-identity-regexp '^https://github.com/xberg-io/xberg/.github/workflows/publish-docker.yaml@.*$' \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

## Configure

Override defaults with a `values.yaml` file:

```yaml title="values.yaml"
image:
  # Empty tag defaults to the chart appVersion. Use "core" for the minimal
  # image (no pre-downloaded models) or "latest" for the full image.
  tag: ""

xberg:
  logLevel: "info"
  ocrLanguage: "eng"
  apiTokenSecret:
    name: xberg-api-token

resources:
  requests:
    memory: "1Gi"
    cpu: "1000m"
  limits:
    memory: "4Gi"
    cpu: "2000m"

ingress:
  enabled: true
  className: "nginx"
  hosts:
    - host: xberg.example.com
      paths:
        - path: /
          pathType: Prefix
  tls:
    - secretName: xberg-tls
      hosts:
        - xberg.example.com

# Autoscaling needs a RollingUpdate strategy and no ReadWriteOnce cache volume.
strategy:
  type: RollingUpdate

cache:
  enabled: false

autoscaling:
  enabled: true
  minReplicas: 1
  maxReplicas: 10
  targetCPUUtilizationPercentage: 80
```

```bash title="Terminal"
helm install xberg oci://ghcr.io/xberg-io/charts/xberg \
  --version 2.0.0-rc.1 \
  -f values.yaml
```

## Admin routes

The cache routes (`/admin/cache/*`), `/admin/metrics` and the MCP `cache_clear` and `cache_warm` tools over HTTP need
the admin token, which the chart reads from `xberg.adminTokenSecret`. Until it is set they are refused.

```bash title="Terminal"
kubectl create secret generic xberg-admin-token --from-literal=token="$(openssl rand -hex 32)"
helm upgrade xberg oci://ghcr.io/xberg-io/charts/xberg --version 2.0.0-rc.1 \
  --reuse-values --set xberg.adminTokenSecret.name=xberg-admin-token
```

A Prometheus scrape job reads the token from a mounted copy of the Secret:

```yaml title="prometheus.yml"
metrics_path: /admin/metrics
authorization:
  credentials_file: /etc/prometheus/secrets/xberg-admin-token/token
```

## Config file and extra settings

`xberg.config` takes the contents of a TOML config file, which the chart mounts at `/etc/xberg` and passes to `xberg serve --config`. A change to the contents rolls the pods. `XBERG_*` variables override the file, but only set values in sections the config has; they never create one.

The chart always sets `XBERG_OCR_LANGUAGE` and `XBERG_OCR_TESSDATA_MODEL`. The Tesseract model always applies, so set it through `ocr.tesseractModelSet`. The language applies only when the file has an `[ocr]` table, and then replaces the file's `ocr.language`, so set it through `xberg.ocrLanguage`. Without the table OCR reads English, and three things are off, on a default install too: images embedded in documents are not OCR'd, a PDF goes to the OCR fallback only when it has no native text at all, and layout detection does not guide the OCR of image files. To restore them, add the table to `xberg.config`:

```toml title="xberg.toml"
[ocr]
backend = "tesseract"
```

The file holds extraction settings and may also hold a `[server]` table for server settings, such as `cors_origins`. A root-level server key makes `serve` exit with an unknown field error. `XBERG_*` variables in `extraEnv`, for example `XBERG_CORS_ORIGINS`, override the table, and the chart's `--host` and `--port` flags override its `host` and `port`.

```yaml title="values.yaml"
xberg:
  warm: embeddings
  config: |
    [chunking.embedding.model]
    type = "preset"
    name = "balanced"
```

To use a ConfigMap you manage, set `xberg.existingConfigMap.name` and `xberg.existingConfigMap.key` instead, and restart the deployment after editing it.

`extraArgs`, `extraVolumes`, `extraVolumeMounts` and `envFrom` are passed through to the server container and pod. A non-empty `envFrom` satisfies the chart's authentication check, so one of the referenced objects must provide `XBERG_API_TOKEN` or `XBERG_ALLOW_UNAUTHENTICATED` unless you set the token another way.

## Server limits, shutdown and network policy

Set server limits under `xberg.limits`. Each key that is set renders one environment variable, and an unset key leaves the server's default:

```yaml title="values.yaml"
xberg:
  limits:
    requestTimeoutSecs: 120 # XBERG_REQUEST_TIMEOUT_SECS
    maxInputsPerRequest: 16 # XBERG_MAX_INPUTS_PER_REQUEST
    maxConcurrentRequests: 8 # XBERG_MAX_CONCURRENT_REQUESTS
    maxQueuedJobBytes: 536870912 # XBERG_MAX_QUEUED_JOB_BYTES
    maxRequestBodyBytes: 209715200 # XBERG_MAX_REQUEST_BODY_BYTES
    maxMultipartFieldBytes: 209715200 # XBERG_MAX_MULTIPART_FIELD_BYTES
    jobTimeoutSecs: 900 # XBERG_JOB_TIMEOUT_SECS
```

`terminationGracePeriodSeconds` (default `45`) is the time Kubernetes gives the pod after SIGTERM. Keep it above the server's 30 second shutdown drain.

To restrict traffic to the server pods, enable the NetworkPolicy. It admits the HTTP port only, from the sources in `ingressFrom` (any source when empty), and leaves egress unrestricted unless you list `egress` rules:

```yaml title="values.yaml"
networkPolicy:
  enabled: true
  ingressFrom:
    - namespaceSelector:
        matchLabels:
          kubernetes.io/metadata.name: ingress-nginx
```

For registries that mirror images, `initImage` and `testImage` (each `repository`, `tag`, `digest`) replace the `busybox` images used by the cache init container and `helm test`.

## Tesseract models

The chart runs OCR with `tessdata_fast` by default. Set `ocr.tesseractModelSet: best` for `tessdata_best`, which is more accurate but several times slower and needs more memory per OCR request:

```yaml title="values.yaml"
ocr:
  tesseractModelSet: best
  # image: run the -best image tag, which ships the models ("" -> <appVersion>-best,
  # latest -> latest-best, core -> core-best). download: keep the tag and download each
  # model into the cache volume on first use.
  tesseractModelSource: image
```

`xberg.tessdataPrefix` (empty by default) sets `TESSDATA_PREFIX`, which is used as given for every model set; the chart refuses to render it together with `best`.

## Cache and replicas

Embedding and OCR models range from ~90 MB to 1.2 GB and, apart from those the image ships, are re-downloaded on every pod restart without a cache. The chart enables a `ReadWriteOnce` PVC (`cache.enabled: true`) mounted at `/app/.xberg` (with `HF_HOME` under it) to persist them.

The full image keeps its pre-downloaded PaddleOCR and default layout models, and its Tesseract language data (`tessdata_fast`), in the read-only store `/usr/share/xberg/models` (`XBERG_MODEL_PATH`), which the cache volume does not hide, so the pods on a node read one copy and no init container copies models into the cache volume. `/app/.xberg` only holds the writable cache.

:::caution
A `ReadWriteOnce` volume can only attach to one node, so the chart defaults to `replicaCount: 1` with a `Recreate` strategy. To run multiple replicas, either switch the cache to `ReadWriteMany` storage or set `cache.enabled: false` (each pod then downloads the models the image does not ship into an ephemeral volume). Autoscaling also needs `strategy.type: RollingUpdate`. The chart fails to render the combinations that cannot work.
:::

## Upgrade and uninstall

```bash title="Terminal"
helm upgrade xberg oci://ghcr.io/xberg-io/charts/xberg --version 2.0.0-rc.1 -f values.yaml
helm uninstall xberg
```

The cache PVC carries `helm.sh/resource-policy: keep`, so it survives an uninstall — delete it manually if you no longer need the cached models.

The server runs as UID and GID `10001`. A cache volume written by an earlier release is owned by another UID: the chart's init container (`cache.initChown`, on by default) changes its ownership before the server starts. If you turn it off and your storage does not apply `fsGroup`, run `chown -R 10001:10001` on the volume once.

## What's included

| Resource                | Description                                                                             | Conditional                   |
| ----------------------- | --------------------------------------------------------------------------------------- | ----------------------------- |
| Deployment              | API server with health probes and a hardened, non-root, read-only-root security context | Always                        |
| Service                 | ClusterIP on port 80 → container 8000                                                   | Always                        |
| ServiceAccount          | Dedicated service account                                                               | `serviceAccount.create`       |
| PersistentVolumeClaim   | Cache for models and downloaded assets                                                  | `cache.enabled`               |
| ConfigMap               | Config file for `xberg serve`                                                           | `xberg.config`                |
| Ingress                 | HTTP(S) ingress with optional TLS                                                       | `ingress.enabled`             |
| NetworkPolicy           | Restricts traffic to the server pods                                                    | `networkPolicy.enabled`       |
| HorizontalPodAutoscaler | CPU/memory-based autoscaling                                                            | `autoscaling.enabled`         |
| PodDisruptionBudget     | Availability during voluntary disruptions                                               | `podDisruptionBudget.enabled` |

All values are documented in the chart's [`values.yaml`](https://github.com/xberg-io/xberg/blob/main/charts/xberg/values.yaml) and validated on install against the bundled [`values.schema.json`](https://github.com/xberg-io/xberg/blob/main/charts/xberg/values.schema.json), so a malformed override or a misspelt key fails fast with a clear error.

## Next steps

- [Docker Deployment](/guides/docker/) — image variants and execution modes
- [API Server](/guides/api-server/) — endpoint reference
- [OCR](/guides/ocr/) — backends and language configuration
