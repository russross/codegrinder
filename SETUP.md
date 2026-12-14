Building and deployment
=======================

Native builds
-------------

The Rust workspace uses the host toolchain for normal development:

    cargo build --locked
    make -C server test
    make -C grind test

`make server` builds `codegrinder` for Alpine x86_64 with cargo-zigbuild and atomically publishes it to `mnt/server/codegrinder`.
`make build` publishes the server, stepper runners, and Linux AMD64 grind downloads to production.

Use `make -C grind test TEST_ARGS=filter` or the equivalent server target for
focused tests. Component tests run formatting checks and Clippy before tests.
Run only checks for the code and boundaries changed; a CLI edit does not require
server tests. `make test` checks both Rust components when both are affected.

Normal development uses incremental builds. Do not precede builds or tests with
`clean` or `mostlyclean`; missing dependencies must be fixed in the build rules.
Cargo tracks Rust dependencies, while Make tracks generated browser and SDK
assets, including source additions, removals, and deleted outputs. GNU Make
4.3 or newer is required for grouped protobuf outputs.
Validate build rules with `make -C tests build-check`; these tests use temporary
checkouts and substituted external tools, leaving the live deployment intact.

Every build component has `mostlyclean` and `clean`. `mostlyclean` removes
intermediate assets and dependencies but preserves runnable native binaries,
downloadable clients, and current browser files. It prunes stale client and VM assets. Rust components share one intermediate cache.
`clean` also deletes deployment outputs. Neither target changes configuration,
databases, backups, or installed services. Cleanup is an explicit maintenance
operation; the next build recreates any removed intermediates.


Client distribution builds
--------------------------

The distributable `grind` binaries use Rust target standard libraries,
Zig, and `cargo-zigbuild`. Install the four Rust targets with rustup:

    rustup target add x86_64-unknown-linux-musl
    rustup target add aarch64-unknown-linux-musl
    rustup target add x86_64-apple-darwin
    rustup target add aarch64-apple-darwin

`make grind` publishes the Linux AMD64 client, download page, and updater.
Build individual clients with `make grind-linux-amd64`,
`make grind-linux-arm64`, `make grind-macos-amd64`, or
`make grind-macos-arm64`. `make grind-dist` builds all four and copies
them into `mnt/grind/` using the names expected by the download site.

Linux outputs are static musl executables, and the build rejects a
Linux output containing an ELF interpreter. macOS does not support
fully static executables; those outputs link only to operating-system
libraries and do not require third-party shared libraries. A macOS SDK
is required when building the macOS targets from Linux. The Makefile builds
the bundled minimal SDK using `make -C macos-minimal-sdk`; override
`MACOS_AMD64_SDKROOT` or `MACOS_ARM64_SDKROOT` to use a different SDK.
Cross builds retain their Cargo caches instead of cleaning after publication.


Server configuration
--------------------

The server requires an explicit configuration path:

    codegrinder --config /etc/codegrinder/config.json

The server runs TA bookkeeping and local container execution. `hostname` is the public host used for LTI. `problemTypes` lists the locally supported types, and `capacity` limits concurrent containers. LMS and session secrets are required. Before starting an upgraded server, remove `daycareSecret` from its JSON configuration. The server rejects unknown configuration fields. Clients must support `RunAssignmentAction` for grading and actions and `RunAuthorProblem` for authoring.

`CODEGRINDER_CONFIG` may select the path instead. The server never
searches a user's home directory for configuration or data. Relative
`sqlite3Path` values are resolved from the directory containing the config
file. Absolute paths are appropriate for system installations. Start from
`setup/config.example.json`, generate each
secret independently with `head -c 32 /dev/urandom | base64`, and keep
the populated config outside the repository.

Ocean deployment
----------------

Build on the desktop. The systemd automount maps `mnt/` to the full production directory on ocean. The /etc/fstab entry follows Marmot with source `ocean:codegrinder`, target `/home/russ/codegrinder/mnt` and SSH wrapper `/usr/local/libexec/codegrinder-sshfs-ssh` running as russ. The underlying directory belongs to root with mode 0555. The unit `home-russ-codegrinder-mnt.automount` expires idle mounts after 30 minutes. Check the mount before publishing. Both `clean` and `mostlyclean` can delete live assets.

    ls mnt/server
    findmnt -M "$PWD/mnt" -t fuse.sshfs
    make server
    ssh ocean doas rc-service codegrinder restart
    ssh ocean doas rc-service codegrinder status
    curl -fsS https://codegrinder.russross.com/version

OpenRC runs `/home/russ/codegrinder/server/codegrinder` with `~/codegrinder/config.json`. Run SQLite on ocean to preserve local locking. Use the separate problemtypes checkout for Docker builds.

    ssh ocean doas tail -n 50 /var/log/codegrinder.log
    ssh ocean doas tail -n 50 /var/log/caddy/codegrinder-access.log
    ssh -t ocean sqlite3 -readonly codegrinder/db/codegrinder.db
    ssh ocean make -C codegrinder/problemtypes/containers c
    ssh ocean doas rc-service litestream status

Litestream reads ~/litestream.yml and replicates db/codegrinder.db to GCS. The separate 05:06 cron job runs the snapshot script before syncing to GCS with rclone. It requires setup/backup-codegrinder-database under the deployment root and /usr/bin/xz on ocean.

Litestream starts manually by design. Keep it out of OpenRC startup runlevels. A restored DigitalOcean snapshot may contain a stale database that could overwrite newer backups. After a restore, verify the local database against the GCS replica and recover the intended state before starting replication.

Check replica activity with the service credentials on ocean.

    ssh ocean 'doas sh -c ". /etc/conf.d/litestream && litestream generations -config /home/russ/litestream.yml /home/russ/codegrinder/db/codegrinder.db"'

The checked-in OpenRC, systemd, and Caddy files are generic installation
assets. Copy them into the system configuration and customize the installed
copies for the deployment root, account, hostname, and paths. Do not put
machine-specific values into the repository templates. OpenRC settings can
be overridden in `/etc/conf.d/codegrinder`:

    codegrinder_user="codegrinder"
    codegrinder_group="codegrinder"
    codegrinder_config="/etc/codegrinder/config.json"

Caddy owns public TLS and reverse-proxies to the server's default
`localhost:1400` cleartext listener. Configure the installed Caddyfile to
serve only client, grind, vms and web from the deployment root. Keep the catch-all 404 to protect private files. Validate and reload with `ssh ocean doas rc-service caddy checkconfig` and `ssh ocean doas rc-service caddy reload`. The server requires curl for Canvas grade passback.

With this layout, build the VM client with `make -C client`, the legacy web client with `make -C legacyweb`, downloadable clients with `make grind-dist`, and the Rust server with `make server`. Restart the CodeGrinder service when the new server build should become active.
Caddy blocks `/server` and `/server/*` so the native server executable is never served. The updater and download page are authored in `grind/` and published beside the downloadable clients in `mnt/grind/`. Old root download URLs redirect to `/grind/`.

Caddy reads static content from the deployment root immediately and does not need a
copy or synchronization step. Docker runtime images and problem type data
remain explicit manual build and installation steps.


Database setup and backup
-------------------------

Database creation is deliberately destructive and requires `--force`:

    ./setup/setup-database.sh --force --database /var/lib/codegrinder/codegrinder.db

Without `--database`, it operates only on `db/codegrinder.db` beside
this checkout. It does not inspect `$HOME` or alter `.sqliterc`.

The backup script has the same checkout-local defaults. Production
jobs should select both paths explicitly:

    ./setup/backup-codegrinder-database \
        --database /var/lib/codegrinder/codegrinder.db \
        --backup-dir /var/backups/codegrinder
