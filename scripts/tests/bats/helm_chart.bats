#!/usr/bin/env bats

setup() {
	bats_load_library xberg-bats
	xberg_setup
	REPOSITORY_ROOT="$(cd "$BATS_TEST_DIRNAME/../../.." && pwd -P)"
	CHART="$REPOSITORY_ROOT/charts/xberg"
	APP_VERSION="$(awk -F'"' '/^appVersion:/ {print $2}' "$CHART/Chart.yaml")"
	[ -n "$APP_VERSION" ]
	command -v helm >/dev/null || {
		printf '%s\n' 'helm is required: run through `mise exec -- bats` or put the mise helm on PATH' >&2
		return 1
	}
}

render_deployment() {
	render_bare --set xberg.apiTokenSecret.name=xberg-token "$@"
}

# Render the deployment from the chart's own defaults, with no token supplied.
render_bare() {
	run helm template release "$CHART" --show-only templates/deployment.yaml "$@"
}

AUTH_ERROR='no API authentication is configured and the server refuses to start without it: create a Secret with '\''kubectl create secret generic xberg-api-token --from-literal=token="$(openssl rand -hex 32)"'\'' and set xberg.apiTokenSecret.name=xberg-api-token, or set xberg.allowUnauthenticated=true to run an open API'

# Print the value of one container env entry; status 1 when the entry is absent.
env_value() {
	printf '%s\n' "$output" | awk -v name="$1" '
		$0 ~ "- name: " name "$" { found = 1; next }
		found && /value:/ { sub(/.*value: /, ""); gsub(/"/, ""); print; hit = 1; exit }
		END { exit hit ? 0 : 1 }
	'
}

# Assert the server container runs exactly this image.
assert_images() {
	images="$(printf '%s\n' "$output" | awk '/^ *image: ghcr/ {print $2}' | sort -u)"
	[ "$images" = "ghcr.io/xberg-io/xberg:$1" ] || xberg__fail_compare "images" "ghcr.io/xberg-io/xberg:$1" "$images"
	[ "$(printf '%s\n' "$output" | grep -c '^ *image: ghcr')" -eq 1 ]
}

@test "chart should default to fast models without TESSDATA_PREFIX" {
	render_deployment
	xberg_assert_status 0
	assert_images "$APP_VERSION"
	[ "$(env_value XBERG_OCR_TESSDATA_MODEL)" = fast ]
	run env_value TESSDATA_PREFIX
	xberg_assert_status 1
}

@test "chart should pass an explicit TESSDATA_PREFIX through for fast models" {
	render_deployment --set xberg.tessdataPrefix=/opt/tessdata
	xberg_assert_status 0
	[ "$(env_value TESSDATA_PREFIX)" = /opt/tessdata ]
}

@test "chart should select the best twin of each image tag" {
	for pair in ":$APP_VERSION-best" "latest:latest-best" "core:core-best" "1.2.3-core:1.2.3-core-best" "core-best:core-best" "latest-best:latest-best"; do
		render_deployment --set ocr.tesseractModelSet=best --set "image.tag=${pair%%:*}"
		xberg_assert_status 0
		assert_images "${pair#*:}"
		[ "$(env_value XBERG_OCR_TESSDATA_MODEL)" = best ]
	done
}

@test "chart should keep the tag and download best models with the download source" {
	render_deployment --set ocr.tesseractModelSet=best --set ocr.tesseractModelSource=download --set image.tag=core
	xberg_assert_status 0
	assert_images core
	[ "$(env_value XBERG_OCR_TESSDATA_MODEL)" = best ]
}

@test "chart should ignore the model source for fast models" {
	render_deployment --set ocr.tesseractModelSource=image --set image.tag=latest
	xberg_assert_status 0
	assert_images latest
}

@test "chart should reject TESSDATA_PREFIX with best models" {
	render_deployment --set ocr.tesseractModelSet=best --set xberg.tessdataPrefix=/opt/tessdata
	xberg_assert_status 1
	xberg_assert_output_contains 'xberg.tessdataPrefix must be empty with ocr.tesseractModelSet=best'
}

@test "chart should reject an unknown model set or source" {
	render_deployment --set ocr.tesseractModelSet=medium
	xberg_assert_status 1
	xberg_assert_output_contains "/ocr/tesseractModelSet"
	render_deployment --set ocr.tesseractModelSource=registry
	xberg_assert_status 1
	xberg_assert_output_contains "/ocr/tesseractModelSource"
}

@test "chart should not seed the cache volume from the image" {
	render_deployment
	xberg_assert_status 0
	case "$output" in *'- name: seed-cache'*) return 1 ;; esac
	case "$output" in *'mountPath: /seed'*) return 1 ;; esac
	xberg_assert_output_contains '- name: init-cache'
}

@test "chart should mount an emptyDir cache without copying models when the PVC is off" {
	render_deployment --set cache.enabled=false
	xberg_assert_status 0
	xberg_assert_output_contains 'emptyDir: {}'
	case "$output" in *'- name: seed-cache'*) return 1 ;; esac
	case "$output" in *'- name: init-cache'*) return 1 ;; esac
}

@test "chart should render no init containers with chown off" {
	render_deployment --set cache.initChown=false
	xberg_assert_status 0
	case "$output" in *initContainers*) return 1 ;; esac
}

@test "chart should refuse to render without a token or an opt-out" {
	render_bare
	xberg_assert_status 1
	xberg_assert_output_contains "$AUTH_ERROR"
}

@test "chart should read the API token from the named Secret" {
	render_bare --set xberg.apiTokenSecret.name=my-secret --set xberg.apiTokenSecret.key=my-key
	xberg_assert_status 0
	xberg_assert_output_contains '- name: XBERG_API_TOKEN
              valueFrom:
                secretKeyRef:
                  name: "my-secret"
                  key: "my-key"'
}

@test "chart should render the unauthenticated opt-out" {
	render_bare --set xberg.allowUnauthenticated=true
	xberg_assert_status 0
	[ "$(env_value XBERG_ALLOW_UNAUTHENTICATED)" = true ]
}

@test "chart should accept a token or opt-out supplied through extraEnv" {
	render_bare --set 'extraEnv[0].name=XBERG_API_TOKEN' --set 'extraEnv[0].value=abc123'
	xberg_assert_status 0
	[ "$(env_value XBERG_API_TOKEN)" = abc123 ]
	render_bare --set 'extraEnv[0].name=XBERG_API_TOKEN' --set 'extraEnv[0].valueFrom.secretKeyRef.name=other'
	xberg_assert_status 0
	render_bare --set 'extraEnv[0].name=XBERG_ALLOW_UNAUTHENTICATED' --set-string 'extraEnv[0].value=Yes'
	xberg_assert_status 0
}

@test "chart should not count a blank token or a false opt-out from extraEnv" {
	render_bare --set 'extraEnv[0].name=XBERG_API_TOKEN' --set-string 'extraEnv[0].value=  '
	xberg_assert_status 1
	xberg_assert_output_contains "$AUTH_ERROR"
	render_bare --set 'extraEnv[0].name=XBERG_ALLOW_UNAUTHENTICATED' --set-string 'extraEnv[0].value=false'
	xberg_assert_status 1
	xberg_assert_output_contains "$AUTH_ERROR"
}

@test "chart notes should name the token Secret or warn about an open API" {
	run helm install release "$CHART" --dry-run=client --set xberg.apiTokenSecret.name=my-secret
	xberg_assert_status 0
	xberg_assert_output_contains 'The API token is read from key "token" of Secret "my-secret".'
	xberg_assert_output_contains 'port-forward svc/release-xberg 8000:80'
	case "$output" in *'WARNING: xberg.allowUnauthenticated=true'*) return 1 ;; esac
	run helm install release "$CHART" --dry-run=client --set xberg.allowUnauthenticated=true
	xberg_assert_status 0
	xberg_assert_output_contains 'WARNING: xberg.allowUnauthenticated=true'
	xberg_assert_output_contains 'Unless a token is also supplied through extraEnv or envFrom, anyone who can'
}

@test "chart notes should warn when only extraEnv opts out of authentication" {
	warning='WARNING: extraEnv sets XBERG_ALLOW_UNAUTHENTICATED.'
	opt_out=(--set 'extraEnv[0].name=XBERG_ALLOW_UNAUTHENTICATED' --set-string 'extraEnv[0].value=true')
	run helm install release "$CHART" --dry-run=client "${opt_out[@]}"
	xberg_assert_status 0
	xberg_assert_output_contains "$warning"
	run helm install release "$CHART" --dry-run=client "${opt_out[@]}" \
		--set 'extraEnv[1].name=XBERG_API_TOKEN' --set 'extraEnv[1].value=abc123'
	xberg_assert_status 0
	case "$output" in *"$warning"*) return 1 ;; esac
	xberg_assert_output_contains 'Authentication comes from your own environment settings'
}

@test "publish workflow should render the chart with a token Secret" {
	workflow="$REPOSITORY_ROOT/.github/workflows/publish-helm.yaml"
	[ "$(grep -cF 'helm template charts/xberg/ --set xberg.apiTokenSecret.name=xberg-api-token' "$workflow")" -eq 1 ]
	[ "$(grep -cE '^ +helm (template|lint) ' "$workflow")" -eq 2 ]
	[ "$(grep -cE '^ +helm (template|lint) .*--set xberg.apiTokenSecret.name=' "$workflow")" -eq 2 ]
}

CACHE_REPLICA_ERROR='cache.enabled=true without ReadWriteMany in cache.accessModes cannot serve more than one replica: set replicaCount=1 and autoscaling.enabled=false, use ReadWriteMany storage in cache.accessModes, or set cache.enabled=false'

@test "chart should reject several replicas on a ReadWriteOnce cache" {
	render_deployment --set replicaCount=2
	xberg_assert_status 1
	xberg_assert_output_contains "$CACHE_REPLICA_ERROR"
}

@test "chart should reject autoscaling on a ReadWriteOnce cache" {
	render_deployment --set autoscaling.enabled=true --set strategy.type=RollingUpdate
	xberg_assert_status 1
	xberg_assert_output_contains "$CACHE_REPLICA_ERROR"
}

@test "chart should reject autoscaling with the Recreate strategy" {
	render_deployment --set autoscaling.enabled=true --set cache.enabled=false
	xberg_assert_status 1
	xberg_assert_output_contains 'autoscaling.enabled=true cannot be used with strategy.type=Recreate, which takes every replica down on each rollout: set strategy.type=RollingUpdate'
}

@test "chart should allow several replicas on a ReadWriteMany cache" {
	render_deployment --set replicaCount=2 --set 'cache.accessModes={ReadWriteMany}'
	xberg_assert_status 0
	xberg_assert_output_contains 'replicas: 2'
}

@test "chart should allow autoscaling with the cache off and a rolling update" {
	run helm template release "$CHART" --set xberg.apiTokenSecret.name=xberg-token \
		--set autoscaling.enabled=true --set cache.enabled=false --set strategy.type=RollingUpdate
	xberg_assert_status 0
	xberg_assert_output_contains 'kind: HorizontalPodAutoscaler'
}

# Render the whole chart with a token; needed for templates that are empty by default.
render_chart() {
	run helm template release "$CHART" --set xberg.apiTokenSecret.name=xberg-token "$@"
}

@test "chart should render no ConfigMap or --config by default" {
	render_chart
	xberg_assert_status 0
	xberg_assert_output_contains 'args: ["serve","--host","0.0.0.0","--port","8000"]'
	case "$output" in *'kind: ConfigMap'* | *'/etc/xberg'* | *'checksum/config'*) return 1 ;; esac
}

@test "chart should mount xberg.config and pass it to serve" {
	printf 'xberg:\n  config: |\n    [chunking]\n    max_size = 500\n' >"$BATS_TEST_TMPDIR/values.yaml"
	render_chart --show-only templates/configmap.yaml -f "$BATS_TEST_TMPDIR/values.yaml"
	xberg_assert_status 0
	xberg_assert_output_contains 'name: release-xberg-config'
	xberg_assert_output_contains '  xberg.toml: |
    [chunking]
    max_size = 500'
	render_deployment -f "$BATS_TEST_TMPDIR/values.yaml"
	xberg_assert_status 0
	xberg_assert_output_contains 'args: ["serve","--host","0.0.0.0","--port","8000","--config","/etc/xberg/xberg.toml"]'
	xberg_assert_output_contains '- name: config
              mountPath: /etc/xberg
              readOnly: true'
	xberg_assert_output_contains '- name: config
          configMap:
            name: "release-xberg-config"'
}

@test "chart should change the config checksum with the config and keep pod annotations" {
	checksum() {
		printf '%s\n' "$output" | awk '$1 == "checksum/config:" {print $2}'
	}
	render_deployment --set xberg.config=one --set podAnnotations.team=docs
	xberg_assert_status 0
	xberg_assert_output_contains 'team: docs'
	[ "$(printf '%s\n' "$output" | grep -c '^      annotations:$')" -eq 1 ]
	first="$(checksum)"
	[ "${#first}" -eq 64 ]
	render_deployment --set xberg.config=two
	xberg_assert_status 0
	second="$(checksum)"
	[ "${#second}" -eq 64 ]
	[ "$first" != "$second" ]
}

@test "chart should mount an existing ConfigMap under its key" {
	render_deployment --set xberg.existingConfigMap.name=my-config --set xberg.existingConfigMap.key=server.yaml
	xberg_assert_status 0
	xberg_assert_output_contains '"--config","/etc/xberg/server.yaml"]'
	xberg_assert_output_contains 'name: "my-config"'
	case "$output" in *'checksum/config'*) return 1 ;; esac
}

@test "chart should reject both config sources and an unsupported config key" {
	render_deployment --set xberg.config=x --set xberg.existingConfigMap.name=my-config
	xberg_assert_status 1
	xberg_assert_output_contains 'set only one of xberg.config and xberg.existingConfigMap.name'
	render_deployment --set xberg.existingConfigMap.name=my-config --set xberg.existingConfigMap.key=server.ini
	xberg_assert_status 1
	xberg_assert_output_contains 'xberg.existingConfigMap.key must end in .toml, .yaml, .yml or .json'
}

@test "chart should pass extra args, volumes, mounts and envFrom through" {
	render_deployment --set 'extraArgs={--warm,layout}' \
		--set 'extraVolumes[0].name=extra' --set 'extraVolumes[0].secret.secretName=extra-secret' \
		--set 'extraVolumeMounts[0].name=extra' --set 'extraVolumeMounts[0].mountPath=/extra' \
		--set 'envFrom[0].secretRef.name=xberg-env'
	xberg_assert_status 0
	xberg_assert_output_contains 'args: ["serve","--host","0.0.0.0","--port","8000","--warm","layout"]'
	xberg_assert_output_contains '- name: extra
          secret:
            secretName: extra-secret'
	xberg_assert_output_contains '- mountPath: /extra
              name: extra'
	xberg_assert_output_contains 'envFrom:
            - secretRef:
                name: xberg-env'
}

@test "chart should accept envFrom as the token source" {
	render_bare --set 'envFrom[0].secretRef.name=xberg-env'
	xberg_assert_status 0
	xberg_assert_output_contains 'name: xberg-env'
}

@test "chart should reject unknown values keys" {
	render_deployment --set xberg.apiTokenSecrets.name=x
	xberg_assert_status 1
	xberg_assert_output_contains 'apiTokenSecrets'
	xberg_assert_output_contains '/xberg'
	render_deployment --set cache.storageclass=fast
	xberg_assert_status 1
	xberg_assert_output_contains 'storageclass'
	xberg_assert_output_contains '/cache'
	render_deployment --set replicas=2
	xberg_assert_status 1
	xberg_assert_output_contains 'replicas'
}

@test "chart should accept rolling update settings and the global key" {
	render_deployment --set strategy.type=RollingUpdate --set strategy.rollingUpdate.maxSurge=1
	xberg_assert_status 0
	xberg_assert_output_contains 'maxSurge: 1'
	render_deployment --set global.foo=1
	xberg_assert_status 0
}

@test "chart should pass strict lint with the stock values" {
	run helm lint --strict "$CHART" --set xberg.apiTokenSecret.name=xberg-token
	xberg_assert_status 0
	run helm lint "$CHART"
	xberg_assert_status 0
}

@test "chart schema should describe every top-level values key" {
	keys="$(awk -F: '/^[A-Za-z]/ {print $1}' "$CHART/values.yaml" | sort)"
	[ "$(printf '%s\n' "$keys" | wc -l)" -eq 27 ]
	missing="$(comm -23 <(printf '%s\n' "$keys") <(jq -r '.properties | keys[]' "$CHART/values.schema.json" | sort))"
	[ -z "$missing" ]
}

@test "chart should run and chown the cache as the image UID and GID" {
	render_deployment
	xberg_assert_status 0
	xberg_assert_output_contains 'runAsUser: 10001'
	xberg_assert_output_contains 'runAsGroup: 10001'
	xberg_assert_output_contains 'fsGroup: 10001'
	xberg_assert_output_contains 'chown -R 10001:10001 /app/.xberg'
	xberg_assert_output_contains 'add: ["CHOWN", "DAC_OVERRIDE"]'
}

@test "chart should chown the cache as an overridden pod user and group" {
	render_deployment --set podSecurityContext.runAsUser=2000 --set podSecurityContext.runAsGroup=3000
	xberg_assert_status 0
	xberg_assert_output_contains 'chown -R 2000:3000 /app/.xberg'
}

@test "kubernetes guide should quote the chart's version and chart examples only known env names" {
	guide="$REPOSITORY_ROOT/docs-site/src/content/docs/guides/kubernetes.md"
	versions="$(grep -oE '(--version |charts/xberg:)[0-9][0-9A-Za-z.+-]*' "$guide" | grep -oE '[0-9].*' | sort -u)"
	[ "$versions" = "$APP_VERSION" ]
	grep -qF '#  - name: XBERG_MAX_REQUEST_BODY_BYTES' "$CHART/values.yaml"
	run grep -F XBERG_MAX_UPLOAD_SIZE_MB "$CHART/values.yaml"
	xberg_assert_status 1
}
