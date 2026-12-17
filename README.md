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

#### CPU/net-måler

Vælg `sut-cpu-net` under **Tilføj ny enhed**. Du får et navneforslag, som du
kan ændre. Angiv den adresse, EnergiLabR kan nå fra webcontaineren, inklusive
monitorens port, fx `192.168.1.40:3000`. Vælg **Tjek forbindelse og hent
interfaces**, vælg det interface, du vil måle, og gem.

EnergiLabR kontrollerer både `/get_status` og `/get_status/{interface}` ved
gemning. Opdatér Linux-monitoren, hvis det sidste endpoint mangler. Derefter
hentes kun netværkstællere for det valgte interface samt CPU-forbruget for
hele maskinen. Eksisterende målere uden et valg bruger fortsat `/get_status`
under måling, indtil de får valgt et interface.

#### SUT og SSH-login

En SUT (System under test) er den maskine, som kører testens `Execute`-trin
via SSH. Måleenheder oprettes separat. Opret et dedikeret Ed25519-nøglepar uden
adgangsfrase, og installér den offentlige nøgle på SUT'en:

```bash
ssh-keygen -t ed25519 -f ~/.ssh/energilabr-sut -C energilabr-sut -N ''
ssh-copy-id -i ~/.ssh/energilabr-sut.pub bruger@sut
```

Brug en dedikeret SSH-konto med de rettigheder, testkommandoerne behøver.
Gem SUT'ens adresse, SSH-port og brugernavn under **Setup**. Upload derefter
`energilabr-sut` (filen uden `.pub`) under **SSH-forbindelse**, og vælg **Tjek
forbindelse**. Vælg den samme SUT, når du starter en test eller en plan.

Brug HTTPS eller tilgå EnergiLabR over en lokal forbindelse eller betroet tunnel
ved upload. Webappen har endnu ingen brugerlogin, og SSH-klienten verificerer
endnu ikke SUT'ens værtsnøgle. Begræns derfor adgang til installationen.

Compose gemmer de private nøgler i volumet `ssh-keys`. UI'et viser kun
nøglestatus og giver mulighed for at erstatte eller fjerne nøglen. Ved lokal
kørsel uden Compose kan `SSH_KEY_DIR` angive en privat lagringsmappe.
Eksisterende SUT'er skal have uploadet en nøgle, før de kan bruges med SSH.

### 4. Create a Test

Go to [http://localhost:3000/tests](http://localhost:3000/tests) and create a test.

### 5. (Optional) Create a Plan

If you want to run multiple tests, create a plan at [http://localhost:3000/plans](http://localhost:3000/plans).

See [SDLC](SDLC.md) for security checks and container image selection.

## License

EnergiLabR is licensed under the [Mozilla Public License 2.0](LICENSE).
