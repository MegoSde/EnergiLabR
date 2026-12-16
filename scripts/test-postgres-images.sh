#!/usr/bin/env bash
set -u

images=(
    docker.io/library/postgres:19.0-trixie
    docker.io/library/postgres:18.7-trixie
    cgr.dev/chainguard/postgres:latest
    dhi.io/postgres:18.7-alpine3.23
)

for tool in podman trivy; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        printf 'Required command missing: %s\n' "$tool" >&2
        exit 1
    fi
done

podman info >/dev/null || exit 1
trivy image --download-db-only || exit 1

scan_dir=$(mktemp -d) || exit 1
trap 'rm -rf -- "$scan_dir"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
archive="$scan_dir/image.tar"

smoke_test() (
    local image=$1 container attempt
    local password=energilabr-local-smoke-test
    container=$(podman run --pull=never -d \
        -e POSTGRES_USER=postgres -e "POSTGRES_PASSWORD=$password" \
        "$image") || return 1
    trap 'podman rm -fv "$container" >/dev/null' EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM

    for ((attempt = 0; attempt < 30; attempt++)); do
        if podman exec "$container" pg_isready -h 127.0.0.1 -U postgres >/dev/null 2>&1; then
            if podman exec -e "PGPASSWORD=$password" "$container" \
                psql -h 127.0.0.1 -U postgres -d postgres -v ON_ERROR_STOP=1 \
                -c 'SHOW server_version;' \
                -c 'CREATE EXTENSION unaccent;' \
                -c "DO \$\$ BEGIN IF unaccent('café') <> 'cafe' THEN RAISE EXCEPTION 'Unexpected unaccent result'; END IF; END \$\$;"; then
                return 0
            fi
            break
        fi
        sleep 2
    done

    podman logs "$container" >&2
    return 1
)

results=()
status=0
for image in "${images[@]}"; do
    printf '\n=== %s ===\n' "$image"
    if ! podman pull "$image"; then
        results+=("$image | pull failed")
        status=1
        continue
    fi

    if ! digest=$(podman image inspect --format '{{index .RepoDigests 0}}' "$image"); then
        results+=("$image | digest lookup failed")
        status=1
        continue
    fi
    printf 'Digest: %s\n' "$digest"

    if podman save --format docker-archive --output "$archive" "$digest"; then
        # Use a distinct exit code to distinguish findings from scanner errors.
        trivy image --input "$archive" --skip-db-update \
            --scanners vuln --severity HIGH,CRITICAL --exit-code 10
        case $? in
            0) scan='no HIGH or CRITICAL findings' ;;
            10) scan='HIGH or CRITICAL findings'; status=1 ;;
            *) scan='scan failed'; status=1 ;;
        esac
    else
        scan='image export failed'
        status=1
    fi
    rm -f -- "$archive"

    if smoke_test "$digest"; then
        smoke='passed'
    else
        smoke='failed'
        status=1
    fi
    results+=("$image | $scan | PostgreSQL smoke test: $smoke")
done

printf '\n=== Summary ===\n'
printf '%s\n' "${results[@]}"
exit "$status"
