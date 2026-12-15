# Deploying Xberg Temporal on Kubernetes

This guide walks through deploying **Xberg Temporal** on Kubernetes using the Helm chart in [`charts/xberg/`](../charts/xberg/), including separate **API**, **MCP HTTP**, and **multi-queue Temporal Worker** pools (`cpu`, `ocr`, `llm`, `embed`), server-wide `xberg.toml` defaults, and keyless **AWS EKS IRSA** / **GCP GKE Workload Identity** / **GCP External WIF** authentication for cloud OCR.

---

## 1. Architecture in Kubernetes

| Component | Command | Scaling Profile | Purpose |
|---|---|---|---|
| **API Deployment** (`xberg`) | `xberg serve --config /etc/xberg/xberg.toml` | Stateless horizontal (HPA) | REST API (`/extract`, `/extract-s3`, `/extract-async`, `/jobs/{id}`, `/cache/*`). Stages uploads to S3/MinIO and starts/queries Temporal workflows. |
| **MCP Deployment** (`xberg-mcp`, optional) | `xberg mcp --transport http` | Stateless horizontal | HTTP MCP endpoint for AI agents. |
| **Worker: `cpu`** (`xberg-worker-cpu`) | `xberg worker --queues cpu` | Fast, medium RAM (`512Mi–2Gi`) | **Required.** Hosts all Temporal workflows + native parsing (PDF text, Office, HTML, code, archives, URL crawling, PII redaction, chunking). |
| **Worker: `ocr`** (`xberg-worker-ocr`) | `xberg worker --queues ocr` | Heavy CPU/RAM (`2Gi–6Gi`) or lightweight if using cloud OCR only | Runs Tesseract, PaddleOCR, Sceptre, Candle VLM, layout detection, transcription, **and** cloud OCR (`aws-textract`, `gcp-documentai`, `deepseek-api`, `vlm`). |
| **Worker: `llm`** (`xberg-worker-llm`) | `xberg worker --queues llm` | Lightweight (`256Mi–1Gi`) | Network I/O-bound `liter-llm` structured JSON extraction with isolated rate-limit retries. |
| **Worker: `embed`** (`xberg-worker-embed`) | `xberg worker --queues embed` | Medium/High RAM (`1Gi–4Gi`) | ONNX/API embeddings and cross-encoder reranking. |

### External Prerequisites
- **Temporal Server** reachable from the cluster (self-hosted Temporal Helm chart or Temporal Cloud).
- **S3 or MinIO bucket** already created (e.g., `xberg`).
  - *Recommended S3/MinIO Lifecycle Rule:* auto-expire `runs/` after 1–7 days (intermediate workflow snapshots and offloaded images). Keep `cache/v1/` (optional 30-day expiry) and `results/` according to your retention policy.

---

## 2. Build & Push Container Image

Choose between:
- **`docker/Dockerfile.full`** — Full `--features all` + pre-warmed PaddleOCR & layout detection models (~1.2 GB compressed; best when running local OCR/layout models).
- **`docker/Dockerfile.core`** — Full `--features all` **without** pre-downloaded ML weights (~240 MB compressed; ideal when using cloud OCR like `aws-textract`, `gcp-documentai`, or `deepseek-api`).

```bash
export IMAGE=ghcr.io/your-org/xberg-temporal:1.6.0
export BUILD_ID=$(git rev-parse --short HEAD)

docker build -f docker/Dockerfile.core \
  --build-arg XBERG_BUILD_ID="${BUILD_ID}" \
  -t "${IMAGE}" .

docker push "${IMAGE}"
```

---

## 3. Create Required Secrets

```bash
kubectl create namespace xberg

# 1. API bearer token (required unless xberg.allowUnauthenticated=true behind a trusted proxy)
kubectl -n xberg create secret generic xberg-api-token \
  --from-literal=token="$(openssl rand -hex 32)"

# 2. S3 / MinIO credentials (SKIP this on AWS EKS if using IRSA for S3)
kubectl -n xberg create secret generic xberg-s3-creds \
  --from-literal=access-key-id="minioadmin" \
  --from-literal=secret-access-key="minioadmin"

# 3. Optional: Temporal Cloud API key (only if using Temporal Cloud)
# kubectl -n xberg create secret generic xberg-temporal-key \
#   --from-literal=api-key="your-temporal-cloud-key"

# 4. Optional: DeepSeek OCR API key (only if using backend = "deepseek-api")
# kubectl -n xberg create secret generic xberg-deepseek-key \
#   --from-literal=api-key="sk-..."
```

---

## 4. Deployment Recipes (`values.yaml`)

### Recipe A: Self-Hosted Kubernetes + MinIO + Temporal + DeepSeek OCR API
```yaml
# values-minio-deepseek.yaml
image:
  registry: ghcr.io
  repository: your-org/xberg-temporal
  tag: "1.6.0"

cache:
  enabled: false          # not needed when using Dockerfile.core + cloud OCR
  seedFromImage: false

temporal:
  address: "http://temporal-frontend.temporal.svc.cluster.local:7233"
  namespace: "default"
  tlsEnabled: false

storage:
  endpoint: "http://minio.minio.svc.cluster.local:9000"
  bucket: "xberg"
  region: "us-east-1"
  allowHttp: true
  credentialsSecret:
    name: "xberg-s3-creds"

xberg:
  logLevel: "info"
  apiTokenSecret:
    name: "xberg-api-token"
  # Server-wide default config mounted at /etc/xberg/xberg.toml:
  configToml: |
    output_format = "markdown"
    ocr_strategy = "auto"

    [ocr]
    backend = "deepseek-api"
    language = ["eng"]

    [ocr.backend_options]
    purpose = "rich_layout_recognition"

cloudOcr:
  deepseek:
    baseUrl: "https://api.deepseek.com"
    # endpointUrl: ""  # optional exact verbatim URL override (DEEPSEEK_OCR_URL)
    apiKeySecret:
      name: "xberg-deepseek-key"
      key: "api-key"

mcp:
  enabled: true
  replicaCount: 1

workers:
  cpu:
    enabled: true
    replicaCount: 2
    autoscaling:
      enabled: true
      minReplicas: 2
      maxReplicas: 10
  ocr:
    enabled: true
    replicaCount: 2
    # Lightweight resources when OCR is offloaded to DeepSeek API / Textract / Document AI:
    resources:
      requests: { cpu: "250m", memory: "512Mi" }
      limits:   { cpu: "1000m", memory: "1Gi" }
  llm:
    enabled: true
    replicaCount: 1
  embed:
    enabled: true
    replicaCount: 1
```

---

### Recipe B: AWS EKS + S3 + AWS Textract with IRSA (**Zero Static Keys**)

1. Create an IAM Role (`xberg-temporal-role`) with a trust policy for your EKS OIDC provider and ServiceAccount `system:serviceaccount:xberg:xberg` granting:
   - S3 permissions (`s3:GetObject`, `s3:PutObject`, `s3:DeleteObject`, `s3:ListBucket`) on your bucket
   - Textract permissions (`textract:DetectDocumentText`, `textract:AnalyzeDocument`)
2. Annotate the Helm ServiceAccount with `eks.amazonaws.com/role-arn`. EKS automatically injects `AWS_WEB_IDENTITY_TOKEN_FILE` and `AWS_ROLE_ARN`, and `aws-textract` exchanges them via STS `AssumeRoleWithWebIdentity` automatically!

```yaml
# values-eks-textract.yaml
image:
  registry: 123456789012.dkr.ecr.ap-southeast-2.amazonaws.com
  repository: xberg-temporal
  tag: "1.6.0"

serviceAccount:
  create: true
  annotations:
    eks.amazonaws.com/role-arn: "arn:aws:iam::123456789012:role/xberg-temporal-role"

cache:
  enabled: false
  seedFromImage: false

temporal:
  address: "http://temporal-frontend.temporal.svc.cluster.local:7233"
  namespace: "default"

storage:
  # Leave endpoint empty for native AWS S3; leave credentialsSecret empty for IRSA
  bucket: "my-company-xberg-prod"
  region: "ap-southeast-2"
  allowHttp: false

xberg:
  apiTokenSecret:
    name: "xberg-api-token"
  configToml: |
    output_format = "markdown"
    ocr_strategy = "auto"

    [ocr]
    backend = "aws-textract"
    language = ["eng"]

    [ocr.backend_options]
    operation = "analyze_document"
    feature_types = ["TABLES", "FORMS"]

cloudOcr:
  awsTextract:
    # Change region anytime without rebuilding the image:
    region: "ap-southeast-2"
    # credentialsSecret left empty -> uses EKS IRSA automatically!

workers:
  cpu: { enabled: true, replicaCount: 2 }
  ocr:
    enabled: true
    replicaCount: 2
    resources:
      requests: { cpu: "250m", memory: "512Mi" }
      limits:   { cpu: "1000m", memory: "1Gi" }
  llm: { enabled: true, replicaCount: 1 }
  embed: { enabled: true, replicaCount: 1 }
```

---

### Recipe C: GCP GKE + GCP Document AI with GKE Workload Identity (**Zero Static Keys**)

1. Create a Document AI Processor (serverless, $0 idle cost) in GCP Console (`us`, `eu`, or `asia`) and note its `projectId`, `location`, and `processorId`.
2. Create a Google Service Account (`xberg-docai@my-gcp-project.iam.gserviceaccount.com`) with role **`roles/documentai.apiUser`** and bind it to KSA `xberg/xberg` via `roles/iam.workloadIdentityUser`.
3. Annotate `serviceAccount.annotations` with `iam.gke.io/gcp-service-account`. `gcp-documentai` fetches short-lived OAuth2 tokens directly from the GKE Metadata Server!

```yaml
# values-gke-docai.yaml
image:
  registry: us-docker.pkg.dev
  repository: my-gcp-project/xberg/xberg-temporal
  tag: "1.6.0"

serviceAccount:
  create: true
  annotations:
    iam.gke.io/gcp-service-account: "xberg-docai@my-gcp-project.iam.gserviceaccount.com"

cache:
  enabled: false
  seedFromImage: false

temporal:
  address: "http://temporal-frontend.temporal.svc.cluster.local:7233"
  namespace: "default"

storage:
  endpoint: "https://storage.googleapis.com"   # GCS S3-compatible HMAC endpoint (or MinIO)
  bucket: "my-xberg-bucket"
  region: "us-central1"
  allowHttp: false
  credentialsSecret:
    name: "xberg-s3-creds"

xberg:
  apiTokenSecret:
    name: "xberg-api-token"
  configToml: |
    output_format = "markdown"
    ocr_strategy = "auto"

    [ocr]
    backend = "gcp-documentai"
    language = ["eng"]

    [ocr.backend_options]
    skip_human_review = true

cloudOcr:
  gcpDocumentAi:
    projectId: "my-gcp-project"
    location: "us"
    processorId: "1234567890abcdef"
    # credentialsSecret left empty -> uses GKE Workload Identity Metadata Server ADC!
```

---

### Recipe D: Non-GKE Kubernetes (EKS / Self-Hosted K8s) → GCP Document AI via WIF (`external_account`)

To authenticate to GCP Document AI from a **non-GKE** Kubernetes cluster with **zero static GCP service-account keys**:

1. Generate a Google WIF `external_account` credential config JSON pointing `credential_source.file` at `/var/run/secrets/tokens/gcp-ksa`:
   ```bash
   gcloud iam workload-identity-pools create-cred-config \
     projects/<PROJECT_NUMBER>/locations/global/workloadIdentityPools/<POOL>/providers/<PROVIDER> \
     --service-account=xberg-docai@my-gcp-project.iam.gserviceaccount.com \
     --credential-source-file=/var/run/secrets/tokens/gcp-ksa \
     --output-file=gcp-wif-config.json
   ```
2. Store that non-secret config JSON in a Kubernetes Secret:
   ```bash
   kubectl -n xberg create secret generic xberg-gcp-wif \
     --from-file=credentials.json=gcp-wif-config.json
   ```
3. Mount a projected Kubernetes ServiceAccount OIDC token volume alongside `cloudOcr.gcpDocumentAi.credentialsSecret`:
   ```yaml
   cloudOcr:
     gcpDocumentAi:
       projectId: "my-gcp-project"
       location: "us"
       processorId: "1234567890abcdef"
       credentialsSecret:
         name: "xberg-gcp-wif"
         key: "credentials.json"

   extraVolumes:
     - name: gcp-ksa-token
       projected:
         sources:
           - serviceAccountToken:
               path: gcp-ksa
               expirationSeconds: 3600
               audience: "https://iam.googleapis.com/projects/<PROJECT_NUMBER>/locations/global/workloadIdentityPools/<POOL>/providers/<PROVIDER>"

   extraVolumeMounts:
     - name: gcp-ksa-token
       mountPath: /var/run/secrets/tokens
       readOnly: true
   ```
   `gcp-documentai` reads `/var/run/secrets/tokens/gcp-ksa`, exchanges it at `https://sts.googleapis.com/v1/token`, impersonates the GSA, and caches the resulting short-lived access token automatically.

---

## 5. Install, Upgrade & Verify

```bash
# Dry-run template check
helm lint ./charts/xberg -f values-eks-textract.yaml
helm template xberg ./charts/xberg -n xberg -f values-eks-textract.yaml > /dev/null

# Install / upgrade
helm upgrade --install xberg ./charts/xberg \
  --namespace xberg \
  --create-namespace \
  -f values-eks-textract.yaml

# Watch pods come up (API + workers)
kubectl -n xberg get pods -w
```

### Smoke Test
```bash
kubectl -n xberg port-forward svc/xberg 8000:80 &
export TOKEN=$(kubectl -n xberg get secret xberg-api-token -o jsonpath='{.data.token}' | base64 -d)

# 1. Health check
curl -fsS http://127.0.0.1:8000/health

# 2. Extract a file (uses server-wide xberg.toml defaults automatically!)
curl -X POST http://127.0.0.1:8000/extract \
  -H "Authorization: Bearer ${TOKEN}" \
  -F "files=@sample.pdf"

# 3. Extract directly from S3/MinIO asynchronously
curl -X POST http://127.0.0.1:8000/extract-s3 \
  -H "Authorization: Bearer ${TOKEN}" \
  -H "Content-Type: application/json" \
  -d '{"s3_uri":"s3://xberg/inputs/sample.pdf","async_mode":true}'
```

---

## 6. Operational Tips

- **Local OCR vs. Cloud OCR Sizing:**
  - If you run local **PaddleOCR / Candle VLM / Layout Detection** inside `worker-ocr`, use `Dockerfile.full`, set `cache.seedFromImage: true`, and give `workers.ocr` at least `2–4 CPU` and `4–6 GiB` RAM.
  - If you offload OCR to **AWS Textract / GCP Document AI / DeepSeek API**, use `Dockerfile.core`, set `cache.enabled: false` and `cache.seedFromImage: false`, and run lightweight `worker-ocr` pods (`250m CPU / 512Mi RAM`) with higher replica counts.
- **API Pod Scaling:** When `cache.enabled: false`, switch `strategy.type: RollingUpdate` and enable `autoscaling.enabled: true` on the API Deployment for zero-downtime rollouts and multi-replica HA.
- **Changing Regions or OCR Backends Live:** Update `cloudOcr.awsTextract.region` or `xberg.configToml` in `values.yaml` and run `helm upgrade` — the `checksum/xberg-config` pod annotation rolls API/MCP pods cleanly with zero image rebuild.
