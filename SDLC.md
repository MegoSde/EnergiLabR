# SDLC

## Rust dependency audit

From the repository root, install [cargo-audit](https://rustsec.org/) and enable the versioned Git hook once per clone.

```bash
cargo install --locked cargo-audit
git config --local core.hooksPath .githooks
```

The pre-commit hook checks the staged versions of `Cargo.lock` and
`wasm/livedata/Cargo.lock` against the RustSec advisory database on every
commit. A failed scan or a known vulnerability reported as an error blocks the
commit. Both lockfiles must be present in the Git index.

To scan the working-tree lockfiles directly, run both commands from the repository root.

```bash
cargo audit --file Cargo.lock
cargo audit --file wasm/livedata/Cargo.lock
```

## Container image scanning

The default build uses a digest-pinned DHI Rust builder and a non-root
Distroless Debian 13 runtime without OpenSSL. In the EnergiLabR repository,
open **Settings → Secrets and variables → Actions** and add `DHI_USERNAME`
(your Docker ID) and `DHI_TOKEN` (a Docker personal access token with Read
permission) as repository secrets for pull access to `dhi.io`. For Dependabot
runs, add the same names under **Settings → Secrets and variables → Dependabot**.

The [Container security workflow](.github/workflows/container-security.yml)
runs on pushes and same-repository pull requests and can also be started manually.
Fork pull requests skip the scan because GitHub withholds the registry secrets.
The workflow builds
and scans the `builder` stage and the final runtime image separately. Trivy
checks the packages it detects in each image against its vulnerability database.
The builder scan fails CI on HIGH or CRITICAL findings with a published fix.
The runtime scan fails CI on any HIGH or CRITICAL finding, including findings
without a published fix. Build and scan errors fail either job. See the job logs
for the affected packages and any available fixed versions.

To run the same checks locally with Docker and the
[Trivy CLI](https://trivy.dev/latest/getting-started/installation/), run these
commands from the repository root.

```bash
docker build --pull -f Containerfile --target builder -t energilabr:builder .
docker build --pull -f Containerfile -t energilabr:runtime .
trivy image --image-src docker --scanners vuln --severity HIGH,CRITICAL --ignore-unfixed --exit-code 1 energilabr:builder
trivy image --image-src docker --scanners vuln --severity HIGH,CRITICAL --exit-code 1 energilabr:runtime
```

With Podman, use the same build commands with `podman build` and scan each image
as an archive.

```bash
podman build --pull -f Containerfile --target builder -t energilabr:builder .
podman build --pull -f Containerfile -t energilabr:runtime .
scan_dir=$(mktemp -d)
podman save -o "$scan_dir/builder.tar" energilabr:builder
podman save -o "$scan_dir/runtime.tar" energilabr:runtime
trivy image --input "$scan_dir/builder.tar" --scanners vuln --severity HIGH,CRITICAL --ignore-unfixed --exit-code 1
trivy image --input "$scan_dir/runtime.tar" --scanners vuln --severity HIGH,CRITICAL --exit-code 1
rm -r "$scan_dir"
```

## Choosing container images

Compare candidates with the same Trivy version and vulnerability database within
each run. The app-image script summarizes all reported findings by severity and
counts HIGH and CRITICAL findings with a published fix. Counts are Trivy report
entries, so one CVE may appear under several targets. The script returns a
failure status if any candidate has a fixable HIGH or CRITICAL finding or if a
check fails. Unfixed findings remain visible in the report. Record the base
image digest and the results for the selected candidate.

### Scan workspace

The scripts export one image at a time as a tar archive. A builder archive can
take several GiB. If `/tmp` has a quota, create a directory on your home
filesystem and set `TMPDIR` in the shell where you run the comparisons.

```bash
mkdir -p "$HOME/.cache/energilabr-scan"
export TMPDIR="$HOME/.cache/energilabr-scan"
```

The scripts remove their temporary archives after scanning. If an earlier
manual scan left archives behind, check that the scan has stopped before
deleting those specific files.

### PostgreSQL

From the repository root, authenticate to `dhi.io` and run the comparison.

```bash
podman login dhi.io
./scripts/test-postgres-images.sh
```

The script compares the official PostgreSQL 19.0 and 18.7 images, Chainguard,
and Docker Hardened PostgreSQL. It scans the exported images and checks server
startup, authentication and `unaccent`. Before adopting a candidate, also verify
that Compose can load the full project schema into a fresh database.

### Builder and runtime

Start by scanning the unmodified base images. This step pulls the published
images and scans them by digest. It does not build EnergiLabR, install project
dependencies or start containers. Log in to `dhi.io` to pull the DHI builder.

```bash
./scripts/test-app-images.sh base
```

Use `base builder` or `base runtime` to scan just one group. Compare the
findings and record the digests of the candidates you want to try. The later
build and runtime scans also include what EnergiLabR adds to those images.

Refresh both lockfiles once before comparing candidates with updated dependencies.
Cargo selects versions compatible with the manifests.

```bash
cargo update
cargo update --manifest-path wasm/livedata/Cargo.toml
./scripts/test-app-images.sh builder
```

Pass a candidate name to build and scan only that builder. To retry DHI and
keep the output in a log:

```bash
./scripts/test-app-images.sh builder dhi 2>&1 | tee dhi-builder.log
```

DHI uses its native toolchain for the backend. The WASM step installs the
matching upstream Rust toolchain with the browser target in a separate directory.

The builder test builds the backend and WASM with the same lockfiles for each
candidate and scans each completed builder image. Pick a successful builder tag
from the summary and pass it to the runtime comparison, for example:

```bash
./scripts/test-app-images.sh runtime localhost/energilabr-builder:trixie
```

The runtime test reuses the selected builder, scans the runtime candidates and
checks the setup page and WASM asset against a temporary PostgreSQL instance.
