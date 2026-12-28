{{/*
Expand the name of the chart.
*/}}
{{- define "xberg.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" }}
{{- end }}

{{/*
Create a default fully qualified app name.
*/}}
{{- define "xberg.fullname" -}}
{{- if .Values.fullnameOverride }}
{{- .Values.fullnameOverride | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- $name := default .Chart.Name .Values.nameOverride }}
{{- if contains $name .Release.Name }}
{{- .Release.Name | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- printf "%s-%s" .Release.Name $name | trunc 63 | trimSuffix "-" }}
{{- end }}
{{- end }}
{{- end }}

{{/*
Create chart name and version as used by the chart label.
*/}}
{{- define "xberg.chart" -}}
{{- printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" }}
{{- end }}

{{/*
Common labels.
*/}}
{{- define "xberg.labels" -}}
helm.sh/chart: {{ include "xberg.chart" . }}
{{ include "xberg.selectorLabels" . }}
{{- if .Chart.AppVersion }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
{{- end }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
{{- end }}

{{/*
Selector labels.
*/}}
{{- define "xberg.selectorLabels" -}}
app.kubernetes.io/name: {{ include "xberg.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end }}

{{/*
ServiceAccount name.
*/}}
{{- define "xberg.serviceAccountName" -}}
{{- if .Values.serviceAccount.create }}
{{- default (include "xberg.fullname" .) .Values.serviceAccount.name }}
{{- else }}
{{- default "default" .Values.serviceAccount.name }}
{{- end }}
{{- end }}

{{/*
Container image tag. ocr.tesseractModelSet=best with ocr.tesseractModelSource=image selects the
tessdata_best twin of the chosen tag: "" -> <appVersion>-best, latest -> latest-best,
core -> core-best, <version>-core -> <version>-core-best. A tag already ending in -best is kept.
*/}}
{{- define "xberg.imageTag" -}}
{{- $tag := .Values.image.tag | default .Chart.AppVersion }}
{{- if and (eq .Values.ocr.tesseractModelSet "best") (eq .Values.ocr.tesseractModelSource "image") (not (hasSuffix "-best" $tag)) }}
{{- $tag = printf "%s-best" $tag }}
{{- end }}
{{- $tag }}
{{- end }}

{{/*
Container image reference.
*/}}
{{- define "xberg.image" -}}
{{- printf "%s/%s:%s" .Values.image.registry .Values.image.repository (include "xberg.imageTag" .) }}
{{- end }}

{{/*
Image reference from a {repository, tag, digest} map.
*/}}
{{- define "xberg.helperImage" -}}
{{- .repository }}
{{- with .tag }}:{{ . }}{{- end }}
{{- with .digest }}@{{ . }}{{- end }}
{{- end }}

{{/*
Container env entries for the xberg.limits keys that are set. 0 is a value, so presence is tested
with hasKey rather than truthiness; int64 keeps large byte counts out of exponent notation.
A variable that extraEnv also sets is left to extraEnv: server-side apply rejects a repeated env name.
*/}}
{{- define "xberg.limitsEnv" -}}
{{- $limits := .Values.xberg.limits | default dict }}
{{- $extraNames := list }}
{{- range .Values.extraEnv }}
{{- $extraNames = append $extraNames .name }}
{{- end }}
{{- range $pair := list
  (list "requestTimeoutSecs" "XBERG_REQUEST_TIMEOUT_SECS")
  (list "maxInputsPerRequest" "XBERG_MAX_INPUTS_PER_REQUEST")
  (list "maxConcurrentRequests" "XBERG_MAX_CONCURRENT_REQUESTS")
  (list "maxQueuedJobBytes" "XBERG_MAX_QUEUED_JOB_BYTES")
  (list "maxRequestBodyBytes" "XBERG_MAX_REQUEST_BODY_BYTES")
  (list "maxMultipartFieldBytes" "XBERG_MAX_MULTIPART_FIELD_BYTES")
  (list "jobTimeoutSecs" "XBERG_JOB_TIMEOUT_SECS")
}}
{{- $key := index $pair 0 }}
{{- if and (hasKey $limits $key) (not (has (index $pair 1) $extraNames)) }}
- name: {{ index $pair 1 }}
  value: {{ get $limits $key | int64 | quote }}
{{- end }}
{{- end }}
{{- end }}

{{/*
"true" for the values the server reads as an enabled flag; otherwise empty.
*/}}
{{- define "xberg.truthy" -}}
{{- if has (lower (trim (toString (. | default "")))) (list "1" "true" "yes" "on") }}true{{- end }}
{{- end }}

{{/*
"true" when the values give the server a token or the unauthenticated opt-out; otherwise empty.
The server binds 0.0.0.0 and exits at startup with neither.
*/}}
{{- define "xberg.authConfigured" -}}
{{- /* The keys behind envFrom cannot be read at render time, so a non-empty list is trusted. */}}
{{- $configured := or (.Values.xberg.apiTokenSecret).name .Values.xberg.allowUnauthenticated (not (empty .Values.envFrom)) }}
{{- range .Values.extraEnv }}
{{- $value := .value | default "" | toString | trim }}
{{- if eq .name "XBERG_API_TOKEN" }}
{{- if or .valueFrom $value }}
{{- $configured = true }}
{{- end }}
{{- else if eq .name "XBERG_ALLOW_UNAUTHENTICATED" }}
{{- if or .valueFrom (include "xberg.truthy" $value) }}
{{- $configured = true }}
{{- end }}
{{- end }}
{{- end }}
{{- if $configured }}true{{- end }}
{{- end }}

{{/*
Name of the config file inside the mounted ConfigMap.
*/}}
{{- define "xberg.configKey" -}}
{{- if .Values.xberg.config -}}
xberg.toml
{{- else -}}
{{- (.Values.xberg.existingConfigMap).key | default "xberg.toml" }}
{{- end }}
{{- end }}

{{/*
Reject values that cannot work together.
*/}}
{{- define "xberg.validate" -}}
{{- if and (eq .Values.ocr.tesseractModelSet "fast") (hasSuffix "-best" (include "xberg.imageTag" .)) }}
{{- fail "a -best image tag needs ocr.tesseractModelSet=best: XBERG_OCR_TESSDATA_MODEL overrides the image's model set, and the -best images lack some fast models" }}
{{- end }}
{{- if and (eq .Values.ocr.tesseractModelSet "best") .Values.xberg.tessdataPrefix }}
{{- fail "xberg.tessdataPrefix must be empty with ocr.tesseractModelSet=best: TESSDATA_PREFIX is used as given for every model set, so it would replace the best models" }}
{{- end }}
{{- if and .Values.xberg.config (.Values.xberg.existingConfigMap).name }}
{{- fail "set only one of xberg.config and xberg.existingConfigMap.name" }}
{{- end }}
{{- if (.Values.xberg.existingConfigMap).name }}
{{- if not (regexMatch "\\.(toml|yaml|yml|json)$" (lower (include "xberg.configKey" .))) }}
{{- fail "xberg.existingConfigMap.key must end in .toml, .yaml, .yml or .json: the server picks the config format from it" }}
{{- end }}
{{- end }}
{{- if not (include "xberg.authConfigured" .) }}
{{- fail `no API authentication is configured and the server refuses to start without it: create a Secret with 'kubectl create secret generic xberg-api-token --from-literal=token="$(openssl rand -hex 32)"' and set xberg.apiTokenSecret.name=xberg-api-token, or set xberg.allowUnauthenticated=true to run an open API` }}
{{- end }}
{{- $sharedCache := has "ReadWriteMany" .Values.cache.accessModes }}
{{- $manyReplicas := or (gt (int .Values.replicaCount) 1) .Values.autoscaling.enabled }}
{{- if and .Values.cache.enabled (not $sharedCache) $manyReplicas }}
{{- fail "cache.enabled=true without ReadWriteMany in cache.accessModes cannot serve more than one replica: set replicaCount=1 and autoscaling.enabled=false, use ReadWriteMany storage in cache.accessModes, or set cache.enabled=false" }}
{{- end }}
{{- if and .Values.autoscaling.enabled (eq ((.Values.strategy).type | default "") "Recreate") }}
{{- fail "autoscaling.enabled=true cannot be used with strategy.type=Recreate, which takes every replica down on each rollout: set strategy.type=RollingUpdate" }}
{{- end }}
{{- end }}
