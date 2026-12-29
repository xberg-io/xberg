#!/usr/bin/env bash
# Run the generated Java E2E suite once with JaCoCo on the managed binding.
set -euo pipefail

cd "$(dirname "$0")/../.."
rm -f -- coverage/java-binding.exec coverage/java-binding.xml
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT

# Reuse the version already pinned by the Java package's JaCoCo plugin.
version="$(python3 - <<'PY'
import xml.etree.ElementTree as ET
root = ET.parse("packages/java/pom.xml").getroot()
print(root.find("{*}properties/{*}jacoco-maven-plugin.version").text)
PY
)"
plugin="org.jacoco:jacoco-maven-plugin:${version}"
mvn -B -ntp -Dstyle.color=never -f packages/java/pom.xml "${plugin}:prepare-agent" \
  "-Djacoco.destFile=$scratch/java.exec" >"$scratch/prepare.log" 2>&1 || {
    cat "$scratch/prepare.log"
    exit 1
  }
agent="$(sed -n 's/^.*argLine set to -javaagent:\([^=]*\)=.*/\1/p' "$scratch/prepare.log" | tail -n 1)"
if [[ -z "$agent" || ! -f "$agent" ]]; then
  cat "$scratch/prepare.log"
  echo "JaCoCo did not provide its runtime agent" >&2
  exit 1
fi

# The generated E2E POM has a fixed Surefire argLine. The JVM-supported
# environment hook carries the agent through the existing Alef test command.
# Exclude the E2E package even though it shares the binding's namespace.
agent_option="-javaagent:$agent=destfile=$scratch/java.exec,append=true,includes=io.xberg.*,excludes=io.xberg.e2e.*"
# This lane measures binding execution. Publication still builds strict Javadocs.
# Alef issue 1335 tracks raw Rust fences in generated Java exception docs.
test_status=0
JAVA_TOOL_OPTIONS="${JAVA_TOOL_OPTIONS:+$JAVA_TOOL_OPTIONS }$agent_option -Dmaven.javadoc.skip=true" \
  mise run java:e2e || test_status=$?
if [[ ! -s "$scratch/java.exec" ]]; then
  echo "Java E2E did not produce JaCoCo execution data" >&2
  if ((test_status != 0)); then
    exit "$test_status"
  fi
  exit 1
fi
# Report against the exact package classes built by the E2E before hook.
mvn -B -ntp -Dstyle.color=never -f packages/java/pom.xml "${plugin}:report" \
  "-Djacoco.dataFile=$scratch/java.exec"
report=packages/java/target/site/jacoco/jacoco.xml
test -s "$report"
report_status=0
python3 - "$report" <<'PY' || report_status=$?
import os
import sys
import xml.etree.ElementTree as ET

root = ET.parse(sys.argv[1]).getroot()
packages = root.findall("package")
line = root.find("./counter[@type='LINE']")
if not packages or any(p.get("name") != "io/xberg" for p in packages) or line is None:
    raise SystemExit("JaCoCo report must contain only the Java binding package")
covered, missed = int(line.get("covered")), int(line.get("missed"))
if covered <= 0 or covered + missed <= 0:
    raise SystemExit("JaCoCo report contains no executed binding lines")
summary = (
    "### Java binding E2E coverage\n\n"
    f"Managed line coverage: **{100 * covered / (covered + missed):.2f}%** "
    f"({covered}/{covered + missed}).\n\n"
    "Scope: the io.xberg Java binding; E2E classes and native Rust code are excluded.\n"
)
print(summary)
if path := os.environ.get("GITHUB_STEP_SUMMARY"):
    with open(path, "a", encoding="utf-8") as output:
        output.write(summary)
PY
if ((report_status == 0)); then
  mkdir -p coverage
  cp "$scratch/java.exec" coverage/java-binding.exec
  cp "$report" coverage/java-binding.xml
elif ((test_status == 0)); then
  exit "$report_status"
fi
exit "$test_status"
