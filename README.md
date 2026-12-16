# EnergiLab

## Setup

### 1. Clone the Repository

```bash
git clone https://github.com/MegoSde/EnergiLabR.git
cd EnergiLabR
```

### 2. Start Docker Containers

```bash
podman login dhi.io
podman compose up -d --build
```

Docker users can run the equivalent commands with `docker`. Compose starts
Docker Hardened PostgreSQL 18.7 with the `postgres18-data` volume. The
`db-init` service loads the schema on a fresh database before the web service
starts. To start and check just the database and schema initialization, run:

```bash
podman compose up -d --build db-init
podman compose logs db-init
podman compose exec db psql -U energilab -d energidata -c 'SELECT count(*) FROM public.test_sessions;'
```

### 3. Set up Devices

Go to [http://localhost:3000/setup](http://localhost:3000/setup) and set up your devices.

### 4. Create a Test

Go to [http://localhost:3000/tests](http://localhost:3000/tests) and create a test.

### 5. (Optional) Create a Plan

If you want to run multiple tests, create a plan at [http://localhost:3000/plans](http://localhost:3000/plans).

See [SDLC](SDLC.md) for security checks and container image selection.
Use the [scan workspace setup](SDLC.md#scan-workspace) if `/tmp` has a small quota.
