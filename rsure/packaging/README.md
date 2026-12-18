# Linux packaging preview

For disposable test installations only. Startup prepares the schema and runs
pending migrations. Automatic backups and the pre-migration backup are still
pending. Never point this preview at a live Sure database or an existing volume.

## Build on Linux

Run from the rsure workspace in a clean checkout. Use a native x86_64 or
aarch64 runner with stable Rust, musl-tools, binutils, GNU coreutils and tar.
The UI build downloads its pinned Tailwind executable unless TAILWINDCSS_BIN
points to a local copy. No database or application secrets are needed.

~~~sh
target=$(uname -m)-unknown-linux-musl
rustup target add "$target"
packaging/build-linux
stage=$(mktemp -d)
tar -C "$stage" -xzf "${CARGO_TARGET_DIR:-target}/rsure-$target.tar.gz"
podman build -t localhost/rsure:local -f packaging/Containerfile "$stage"
packaging/smoke
~~~

Use only the extracted archive as the image context. The binary embeds web
assets, the baseline and migrations. Keep the matching locales directory.
The smoke test creates a private Podman pod, checks the PostgreSQL 18 clients,
health endpoint, login translations, fingerprinted CSS and graceful shutdown,
then removes the pod and its temporary database.

## Compose

Use a Compose provider with --wait and health-based dependencies. Start a new
project and generate three independent values with a password manager. Export
POSTGRES_PASSWORD for the database administrator, RSURE_DB_PASSWORD for the
application role (use 64 hex characters for URL safety), and SECRET_KEY_BASE
for signing and encryption. Retain the same values across restarts. Store
them outside the repository. Container inspectors can read environment values.

~~~sh
podman compose -p rsure-preview -f packaging/compose.yml up -d --wait
curl --fail http://127.0.0.1:3000/up
podman compose -p rsure-preview -f packaging/compose.yml down
~~~

Only the web port is published on loopback. PostgreSQL runs init.sql once on an
empty volume. Changing the password variable does not rotate an existing role.
Stopping with down retains both volumes. Keep PostgreSQL on major version 18
until a dump and restore into a fresh volume have been tested.

## systemd alternative

Use an existing PostgreSQL 18 server with a fresh database owned by a dedicated
login allowed to install pgcrypto. Install the matching PostgreSQL 18 client
tools. Copy the extracted rsure executable and locales tree to /opt/rsure,
owned by root and readable by the service. Install rsure.service in
/etc/systemd/system. On a host with systemd 247 or newer, LoadCredential reads
/etc/rsure/rsure.toml (root-owned, mode 0600) with these TOML keys:

~~~toml
database_url = "postgres://rsure:REPLACE_WITH_HEX_PASSWORD@127.0.0.1/rsure"
secret_key_base = "REPLACE_WITH_A_RANDOM_PERSISTENT_SECRET"
~~~

Replace both placeholders. The unit binds to loopback, keeps state under
/var/lib/rsure and gets a private copy of the config. Run systemctl daemon-reload,
then systemctl start rsure and check http://127.0.0.1:3000/up. Use journalctl
-u rsure for startup diagnostics and systemctl stop rsure to stop it.
