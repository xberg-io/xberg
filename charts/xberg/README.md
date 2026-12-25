# Xberg Helm chart

Deploy the [Xberg](https://github.com/xberg-io/xberg) document-intelligence server
(HTTP API + MCP) on Kubernetes. Extract text, tables, metadata, and structured data
from PDFs, Office documents, images, and 116 formats, with optional OCR.

The chart is published as an OCI artifact to GHCR.

## Install

The server listens on all interfaces and refuses to start without authentication, so create a Secret
holding a bearer token first and name it in the install command:

```bash
kubectl create secret generic xberg-api-token --from-literal=token="$(openssl rand -hex 32)"
helm install xberg oci://ghcr.io/xberg-io/charts/xberg --version 2.0.0 \
  --set xberg.apiTokenSecret.name=xberg-api-token
```

The chart fails to render without a token or an opt-out. To run an open API, for example behind a trusted
proxy, set `xberg.allowUnauthenticated=true` instead. A token or opt-out passed through `extraEnv`
(`XBERG_API_TOKEN` or `XBERG_ALLOW_UNAUTHENTICATED`) also satisfies the check. So does a non-empty
`envFrom`, whose keys the chart cannot read: the referenced Secret or ConfigMap must then provide one of the two
variables, or the server exits at startup.

Override values inline or with a file:

```bash
helm install xberg oci://ghcr.io/xberg-io/charts/xberg \
  --version 2.0.0 \
  --set xberg.apiTokenSecret.name=xberg-api-token \
  --set service.type=LoadBalancer \
  --set cache.size=5Gi
```

## Configuration

Values are validated against `values.schema.json`, which rejects unknown keys. Common keys:

| Key                  | Default            | Description                                              |
| -------------------- | ------------------ | ------------------------------------------------------- |
| `replicaCount`       | `1`                | Replicas. More than 1 needs a ReadWriteMany cache or `cache.enabled=false`. |
| `image.repository`   | `xberg-io/xberg`   | Image repository (`ghcr.io` registry).                  |
| `image.tag`          | `""`               | Defaults to the chart `appVersion`.                     |
| `service.type`       | `ClusterIP`        | Service type.                                            |
| `service.port`       | `80`               | Service port.                                            |
| `ingress.enabled`     | `false`            | Enable Ingress.                                          |
| `ingress.extraLabels` | `{}`               | Extra labels on the Ingress resource.                    |
| `ingress.annotations` | `{}`               | Annotations on the Ingress resource.                     |
| `resources`          | 512Mi/500m → 2Gi/2 | Container requests and limits.                           |
| `autoscaling.enabled`| `false`            | Enable a HorizontalPodAutoscaler. Needs `strategy.type=RollingUpdate` and the cache rule above. |
| `xberg.logLevel`     | `info`             | Log level: trace, debug, info, warn, error.             |
| `xberg.ocrLanguage`  | `eng`              | Default OCR language.                                    |
| `xberg.tessdataPrefix` | `""`             | `TESSDATA_PREFIX`; empty leaves it unset. Must be empty with best models. |
| `ocr.tesseractModelSet` | `fast`          | Tesseract models: `fast` or `best` (`XBERG_OCR_TESSDATA_MODEL`). |
| `ocr.tesseractModelSource` | `image`      | With `best`: `image` runs the `-best` image tag, `download` fetches models into the cache. |
| `xberg.apiTokenSecret.name` | `""`        | Existing Secret with the API bearer token (`XBERG_API_TOKEN`); required unless `allowUnauthenticated` is true. |
| `xberg.apiTokenSecret.key`  | `token`     | Key in that Secret.                                      |
| `xberg.allowUnauthenticated` | `false`    | Start without a token (`XBERG_ALLOW_UNAUTHENTICATED`).   |
| `xberg.warm` | `""` | Model families to build before the pod is ready (`XBERG_WARM`: `layout`, `embeddings`); the readiness probe hits `GET /ready`, which answers 503 until done. `embeddings` needs startup `chunking.embedding` config (see below). |
| `xberg.config` | `""` | Config file contents (TOML), mounted and passed to `serve --config`. |
| `xberg.existingConfigMap.name` | `""` | Existing ConfigMap with the config file, instead of `xberg.config`. |
| `xberg.existingConfigMap.key` | `xberg.toml` | Key in that ConfigMap. |
| `extraEnv` | `[]` | Extra environment variables. |
| `envFrom` | `[]` | ConfigMaps and Secrets loaded as environment variables; one must supply the token or opt-out when nothing else does. |
| `extraArgs` | `[]` | Arguments appended to `xberg serve`. |
| `extraVolumes` | `[]` | Extra pod volumes. |
| `extraVolumeMounts` | `[]` | Extra mounts on the server container. |
| `cache.enabled`      | `true`             | Persist downloaded models on a PVC (90 MB–1.2 GB each). |
| `cache.size`         | `2Gi`              | Cache PVC size.                                          |

See [`values.yaml`](values.yaml) for the full, commented list.

## Startup warming

`xberg.warm` sets `XBERG_WARM`: the server builds the listed model sessions at startup and `GET /ready`
returns 503 until they are done (`/health` stays 200). `layout` needs no extra configuration.

`embeddings` warms the model named by the startup extraction config's `chunking.embedding`. The stock
config has no `chunking`, and then `serve` exits at startup with a validation error instead of staying at
503. `XBERG_CHUNKING_*` variables do not select an embedding model, so set it in a config file:

```yaml
xberg:
  warm: embeddings
  config: |
    [chunking.embedding.model]
    type = "preset"
    name = "balanced"
```

The setting also applies to requests: an extraction that does not override `chunking` is chunked and embedded.

## Config file

`xberg.config` takes the contents of a TOML config file. The chart renders it into a ConfigMap, mounts it
read-only at `/etc/xberg`, passes `--config /etc/xberg/xberg.toml` to `xberg serve`, and rolls the pods when the
contents change. `XBERG_*` variables set by the chart or `extraEnv` override the file.

The chart always sets `XBERG_OCR_LANGUAGE` and `XBERG_OCR_TESSDATA_MODEL`, so the OCR language and Tesseract model
set in the file have no effect. Set them through `xberg.ocrLanguage` and `ocr.tesseractModelSet`.

The file may hold only extraction settings: a `[server]` table or a root-level server key makes `serve` exit with
an unknown field error. Set server settings through `XBERG_*` variables in `extraEnv`, for example
`XBERG_CORS_ORIGINS`.

To manage the ConfigMap yourself, set `xberg.existingConfigMap.name`, and `xberg.existingConfigMap.key` when the
key is not `xberg.toml` (it must end in `.toml`, `.yaml`, `.yml` or `.json`). The chart adds no checksum for it,
so restart the deployment after editing it. Setting both `xberg.config` and `xberg.existingConfigMap.name` fails
the render.

## Runtime user

Every xberg image and the chart run as UID and GID `10001` (`podSecurityContext`). A cache volume written by an
earlier release is owned by another UID: `cache.initChown` (on by default) changes its ownership before the server
starts. With `cache.initChown: false`, and for volumes the chart does not manage, run `chown -R 10001:10001` on the
volume once if your storage does not apply `fsGroup`.

## Tesseract models

`ocr.tesseractModelSet: best` switches OCR to `tessdata_best`: more accurate, several times
slower per page, and more memory per OCR request than the default `tessdata_fast`, so review
`resources.limits.memory` before turning it on. With `ocr.tesseractModelSource: image` (the
default) the chart runs the `-best` twin of the image tag, which ships the best models for the
image's OCR languages: an empty tag becomes `<appVersion>-best`, `latest` becomes `latest-best`
and `core` becomes `core-best`. With `download` the tag is kept and each best model is downloaded
into the cache volume on first use, which needs egress to `raw.githubusercontent.com`.

`xberg.tessdataPrefix` sets `TESSDATA_PREFIX`, which xberg uses as given for every model set, so
the chart rejects it with `best`. It defaults to empty: xberg finds the image's tessdata without
it, so the default `fast` deployment uses the same `tessdata_fast` models as before.

## Cache

Embedding, OCR, and layout models range from 90 MB to 1.2 GB. Those the image does not ship
are re-downloaded on every pod restart without a persistent cache. `cache.enabled=true` (the
default) mounts a PVC to keep them across restarts. With `ReadWriteOnce` storage, keep
`replicaCount: 1` and `strategy.type: Recreate` to avoid Multi-Attach errors.

The chart fails to render when `replicaCount` is above 1 or autoscaling is on while the cache is enabled
without `ReadWriteMany` in `cache.accessModes`, and when autoscaling is combined with
`strategy.type: Recreate`. For autoscaling, set `strategy.type: RollingUpdate` and either use
`ReadWriteMany` storage or set `cache.enabled: false`.

The full image keeps its pre-downloaded PaddleOCR and default layout models, and its
Tesseract language data (`tessdata_fast`), in the read-only store `/usr/share/xberg/models`
(`XBERG_MODEL_PATH`), which the cache volume does not hide. Every pod on a node reads the same
copy and no init container copies models into the cache volume; `/app/.xberg` only holds the
writable cache.

## Documentation

Full deployment guide: <https://docs.xberg.io/guides/kubernetes/>

## License

MIT — see the [Xberg repository](https://github.com/xberg-io/xberg).
