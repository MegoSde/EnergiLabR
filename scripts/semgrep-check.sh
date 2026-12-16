#!/usr/bin/env bash
set -euo pipefail

default_semgrep="$HOME/.venvs/semgrep/bin/semgrep"
if [[ -x "$HOME/.venvs/semgrep-rust/bin/semgrep" ]]; then
    default_semgrep="$HOME/.venvs/semgrep-rust/bin/semgrep"
fi
SEMGREP="${SEMGREP:-$default_semgrep}"

if ! command -v "$SEMGREP" >/dev/null 2>&1; then
    echo "ERROR: Semgrep is not installed or executable." >&2
    echo "Expected: $SEMGREP (set SEMGREP to override)" >&2
    exit 1
fi

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
echo "Running Semgrep security scan for Rust..."

"$SEMGREP" scan \
    --config p/rust \
    --config p/security-audit \
    --include '*.rs' \
    --metrics off \
    --error \
    build.rs src/ wasm/livedata/build.rs wasm/livedata/src/
