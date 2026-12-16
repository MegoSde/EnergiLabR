#!/usr/bin/env bash
set -uo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.." || exit 1

case "${1:-}" in
    base)
        case "${2:-all}" in
            all|builder|runtime) ;;
            *) echo "Unknown base image group: $2 (use builder or runtime)" >&2; exit 2 ;;
        esac
        if [[ $# -gt 2 ]]; then
            echo "Usage: $0 base [builder|runtime]" >&2
            exit 2
        fi
        ;;
    builder)
        case "${2:-all}" in
            all|baseline|trixie|dhi) ;;
            *) echo "Unknown builder: $2 (use baseline, trixie or dhi)" >&2; exit 2 ;;
        esac
        if [[ $# -gt 2 ]]; then
            echo "Usage: $0 builder [baseline|trixie|dhi]" >&2
            exit 2
        fi
        ;;
    runtime)
        if [[ $# != 2 ]]; then
            echo "Usage: $0 runtime localhost/energilabr-builder:<tag>" >&2
            exit 2
        fi
        ;;
    *) echo "Usage: $0 base [builder|runtime] | builder [candidate] | runtime <built-builder-image>" >&2; exit 2 ;;
esac

if ! command -v python3 >/dev/null; then
    echo 'python3 is required to summarize Trivy findings.' >&2
    exit 1
fi
podman info >/dev/null || exit 1
trivy image --download-db-only || exit 1
work=$(mktemp -d) || exit 1
container=
pod=
cleanup() {
    if [[ -n $container ]]; then
        podman rm -f "$container" >/dev/null
    fi
    if [[ -n $pod ]]; then
        podman pod rm -f "$pod" >/dev/null
    fi
    rm -rf -- "$work"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

scan() {
    local image=$1 result archive="$work/image.tar" report="$work/report.json"
    printf '\nScan %s\n' "$image"
    rm -f -- "$archive" "$report"
    if ! podman save --format docker-archive --output "$archive" "$image"; then
        return 2
    fi
    trivy image --input "$archive" --skip-db-update --scanners vuln \
        --severity UNKNOWN,LOW,MEDIUM,HIGH,CRITICAL --format json --output "$report"
    result=$?
    rm -f -- "$archive"
    if [[ $result != 0 ]]; then
        return 2
    fi

    if ! trivy convert --format table --scanners vuln --severity HIGH,CRITICAL "$report"; then
        return 2
    fi

    scan_result=$(python3 - "$report" <<'PYTHON'
import json
import sys
from collections import Counter

with open(sys.argv[1]) as report:
    targets = json.load(report).get("Results") or []
if not targets:
    sys.exit("Trivy reported no scan targets")

findings = [vulnerability for target in targets for vulnerability in target.get("Vulnerabilities", [])]
levels = ("CRITICAL", "HIGH", "MEDIUM", "LOW", "UNKNOWN")
counts = Counter(item["Severity"] for item in findings)
fixable = sum(
    bool(item.get("FixedVersion", "").strip())
    for item in findings
    if item["Severity"] in {"CRITICAL", "HIGH"}
)
breakdown = ", ".join(f"{level} {counts[level]}" for level in levels)
print(f"{len(findings)} findings ({breakdown}); {fixable} HIGH/CRITICAL with a fix")
sys.exit(10 if fixable else 0)
PYTHON
    )
    result=$?
    case "$result" in
        0|10) return "$result" ;;
        *) return 2 ;;
    esac
}

status=0
results=()
record_scan() {
    case "$1" in
        0) ;;
        10) status=1 ;;
        *) scan_result='scan failed'; status=1 ;;
    esac
}

builder_candidates=(
    'baseline docker.io/library/rust:1.90'
    'trixie docker.io/library/rust:1.100.1-trixie'
    'dhi dhi.io/rust:1.100.1-debian13-dev'
)
runtime_candidates=(
    'trixie docker.io/library/debian:trixie-slim'
    'distroless gcr.io/distroless/base-debian13:nonroot'
    'distroless-nossl gcr.io/distroless/base-nossl-debian13:nonroot'
)

if [[ $1 == base ]]; then
    for group in builder runtime; do
        if [[ ${2:-all} != all && ${2:-all} != "$group" ]]; then
            continue
        fi
        if [[ $group == builder ]]; then
            candidates=("${builder_candidates[@]}")
        else
            candidates=('bookworm docker.io/library/debian:bookworm-slim' "${runtime_candidates[@]}")
        fi

        for candidate in "${candidates[@]}"; do
            read -r name base <<< "$candidate"
            printf '\n=== %s base: %s (%s) ===\n' "$group" "$name" "$base"
            if ! podman pull "$base" ||
                ! digest=$(podman image inspect --format '{{index .RepoDigests 0}}' "$base"); then
                results+=("$group | $base | pull or digest lookup failed")
                status=1
                continue
            fi
            printf 'Digest: %s\n' "$digest"
            scan "$digest"
            record_scan "$?"
            results+=("$group | $base | $scan_result | $digest")
        done
    done
elif [[ $1 == builder ]]; then
    for candidate in "${builder_candidates[@]}"; do
        read -r name base <<< "$candidate"
        if [[ ${2:-all} != all && ${2:-all} != "$name" ]]; then
            continue
        fi
        image="localhost/energilabr-builder:$name"
        printf '\n=== %s ===\n' "$base"
        if ! podman pull "$base" ||
            ! podman build --pull=never -f Containerfile --target builder \
                --build-arg "BUILDER_IMAGE=$base" -t "$image" .; then
            results+=("$base | build failed")
            status=1
            continue
        fi
        podman image inspect --format 'Base digests: {{.RepoDigests}}' "$base"
        scan "$image"
        record_scan "$?"
        results+=("$base | build passed | $scan_result | $image")
    done
else
    command -v curl >/dev/null || exit 1
    builder=$2
    podman image exists "$builder" || exit 1

    postgres_image=dhi.io/postgres:18.7-alpine3.23
    pod=$(podman pod create -p 127.0.0.1::3000) || exit 1
    db=$(podman run -d --pod "$pod" --rm \
        -e POSTGRES_USER=energilab -e POSTGRES_PASSWORD=smoke-test-only \
        -e POSTGRES_DB=energidata "$postgres_image") || exit 1
    for ((attempt = 0; attempt < 30; attempt++)); do
        if podman exec "$db" pg_isready -h 127.0.0.1 -U energilab -d energidata >/dev/null 2>&1; then
            break
        fi
        sleep 1
    done
    if ! podman exec -i -e PGPASSWORD=smoke-test-only "$db" \
        psql -h 127.0.0.1 -U energilab -d energidata -v ON_ERROR_STOP=1 \
        --single-transaction < postgres/init/init.sql; then
        podman logs "$db" >&2
        exit 1
    fi
    infra=$(podman pod inspect --format '{{.InfraContainerID}}' "$pod") || exit 1
    address=$(podman port "$infra" 3000/tcp) || exit 1
    [[ -n $address ]] || exit 1

    for candidate in "${runtime_candidates[@]}"; do
        read -r name base <<< "$candidate"
        image="localhost/energilabr-runtime:$name"
        printf '\n=== %s ===\n' "$base"
        {
            printf 'ARG BUILDER_IMAGE\nARG RUNTIME_IMAGE\nFROM ${BUILDER_IMAGE} AS builder\nFROM ${RUNTIME_IMAGE}\n'
            if [[ $name == trixie ]]; then
                printf '%s\n' 'RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*'
                printf '%s\n' 'USER 65532:65532'
            fi
            sed -n '/^WORKDIR \/app$/p; /^ENV LD_LIBRARY_PATH=/p; /^COPY --from=builder /p; /^EXPOSE /p; /^CMD /p' Containerfile | awk '!seen[$0]++'
        } > "$work/Containerfile"

        if ! podman pull "$base" ||
            ! podman build --pull=never -f "$work/Containerfile" \
                --build-arg "BUILDER_IMAGE=$builder" --build-arg "RUNTIME_IMAGE=$base" \
                -t "$image" "$work"; then
            results+=("$base | build failed")
            status=1
            continue
        fi
        podman image inspect --format 'Base digests: {{.RepoDigests}}' "$base"
        scan "$image"
        record_scan "$?"

        smoke='failed'
        if container=$(podman run -d --pull=never --pod "$pod" \
            -e DATABASE_URL=postgres://energilab:smoke-test-only@127.0.0.1:5432/energidata "$image"); then
            for ((attempt = 0; attempt < 30; attempt++)); do
                if curl -fsS --max-time 2 "http://$address/setup" >/dev/null 2>&1 &&
                    curl -fsS --max-time 2 "http://$address/pkg/livedata/wasm_livedata_bg.wasm" >/dev/null 2>&1; then
                    smoke='passed'
                    break
                fi
                sleep 1
            done
            if [[ $smoke == failed ]]; then
                podman logs "$container" >&2
            fi
            podman rm -f "$container" >/dev/null
            container=
        fi
        [[ $smoke == passed ]] || status=1
        results+=("$base | $scan_result | HTTP setup and WASM: $smoke | $image")
    done
fi

printf '\n=== Summary ===\n'
printf '%s\n' "${results[@]}"
exit "$status"
