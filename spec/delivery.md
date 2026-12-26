Build, publication, and cleanup
===============================

Develop and build on the Debian desktop. The SSHFS automount at mnt/ maps the live ocean:codegrinder deployment. Build caches stay local. Only client, web, grind and vms are public static directories. Caddy proxies LTI, quiz and gRPC traffic and the version endpoint. Legacy root download URLs redirect under /grind/. Caddy overwrites X-Real-IP at the proxy boundary. The legacy web runtime requires cross-origin isolation headers. Use [SETUP.md](../SETUP.md) for operating commands.


Native releases
---------------

`make -C server` uses cargo-zigbuild to compile a static `x86_64-unknown-linux-musl` release executable on Debian or Alpine, verifies that it has neither a dynamic interpreter nor shared-library dependencies, and atomically publishes changed bytes from `target/x86_64-unknown-linux-musl/release/codegrinder` to `mnt/server/codegrinder`. Native formatting, Clippy, and tests continue using the host toolchain. A running process retains its existing executable; the next service start uses the published replacement. OpenRC and systemd definitions select this deployment path and retain an explicit configuration path. Caddy serves the public portions of `mnt/` and returns 404 for `/server` and its descendants. `mostlyclean` preserves the published executable; `clean` removes it without touching configuration or database files.

`make grind-dist` publishes platform executables and Brotli siblings under `mnt/grind/`. `make -C grind static-dist` publishes index.html, update-grind and update-risclet independently of executables. Each platform distribution target also publishes them. Grind downloads its platform executable from `/grind/`. RISC-V Make targets accept a matching risclet on PATH, otherwise require curl to fetch and run `https://codegrinder.russross.com/grind/update-risclet` with the pinned version. A missing curl then fails the target. CLI LTI launches target `/grind/`. Caddy redirects old root executable/updater URLs to `/grind/`. `mostlyclean` preserves downloads; `clean-dist` removes this component's deployed assets.

`make -C stepper` and `make -C stepper build` publish `dist/stepper.linux_amd64` and `dist/stepper.linux_riscv64` in both the component directory and the repository's `mnt/server/`. The root `make build` includes both. Cargo tracks source, dependency, and compiler setting changes on every invocation; publication preserves output timestamps when bytes are unchanged. `amd64` and `riscv64` select individual artifacts. Builds require cargo-zigbuild, Zig, and Rust standard libraries for `x86_64-unknown-linux-musl` and `riscv64gc-unknown-linux-musl`.

The workspace's explicit `standalone-linux` release profile uses size optimization (`z`), whole-program LTO, one codegen unit, and stripped symbols. Standalone panics abort to omit unwind machinery; ordinary errors and interruption still return through ownership guards. These settings are selected only by standalone deployment builds. Grind embeds the library under its existing build profiles and rules; the runner dispatch occurs before Tokio or client configuration. Original invocation basename `stepper`, including a symlink, selects the runner; other names select grind.

The amd64 artifact explicitly links the C runtime statically and has no interpreter or shared-library dependencies. The RISC-V artifact explicitly disables `crt-static` and passes `-dynamic` to Zig: disabling Rust's flag alone still produces a static Zig/musl executable. The dynamic runner uses `/lib/ld-musl-riscv64.so.1` and requires only musl (`libc.so`), already supplied by both Alpine guests, with no additional runtime packages.

The amd64 runner supplies grading containers. The C, Prolog and RISC-V container builds install it as /usr/local/bin/stepper. Their stepper-based types invoke it from PATH. Both VM images depend on the local `stepper/dist/stepper.linux_riscv64`, refreshed through `riscv64-local`, and install it at `/usr/local/bin/stepper`. The RISC-V guest supplies its dynamic musl loader.


Build boundaries
----------------

Cargo owns dependency tracking for the workspace, with shared versions, Cargo.lock and target/. Make owns component sequencing and deployment. Root make build publishes the server, Linux AMD64 grind and both standalone Stepper executables. make grind-dist adds Linux ARM64 and both macOS architectures using the upstream minimal SDK. Publish changed binaries atomically and preserve timestamps when bytes match. Regenerate grind Brotli variants when missing, older, or the source changed.

Build with `make -C legacyweb`; sources are synchronized into `build/legacyweb/`, where Bun installs locked dependencies, system protoc generates protobuf-ts bindings using the Bun-driven plugin, and Bun runs TypeScript checks and webpack. Publication copies only static files, bundles, and workers to `mnt/web/`, served at `/web/`. Source files and dependencies remain outside the deployment tree. Generated browser bundles, workers, and emitted assets are ignored by Git and must be built before serving or deploying a fresh checkout. Versioned URLs must keep page modules, runtime adapters, workers, and service-worker selection consistent. Runtime configuration and generated/deployed scripts are required alongside the page; no server request can compensate for missing browser assets.

Browser build tools and tests run under Bun on Debian and Alpine. Dependency installation uses `bun install --frozen-lockfile` in the staged tree; webpack and TypeScript run with `bun run --bun` so package Node shebangs do not require Node. System protoc invokes the TypeScript generator through `protoc-gen-ts.sh`. The webpack bundle format and publication workflow remain unchanged.

The VM client consumes the manifest produced by the independent [VM image build](vm-images.md). The root test target completes formatting and release Clippy for the server, grind and Stepper before running their tests. The end-to-end suite exercises the deployed server, client and configured production problem types without building binaries or managing services.


Cleanup
-------

Component mostlyclean targets clear intermediates and preserve native executables and deployed releases. The client and VM sweep keeps the current page and every asset in its published inventory and prunes stale bundles, drives and runtimes. The inventory survives cache cleanup. Legacy web mostlyclean preserves its deployed assets. Clean additionally removes that component’s deployments. Persistent data, configurations, installed services and backups are outside both cleanup targets. The root targets also clean generated minimal SDK sysroots, downloads and the hello test executable without changing upstream sources.


Database provisioning and recovery
----------------------------------

Provision SQLite explicitly from [the schema](../setup/schema.sql). The setup command requires `--force` to replace a database. The backup command uses SQLite’s online backup operation and xz compression. It hard-links dated snapshots into retention groups, keeping ten daily backups, ten Monday backups, twelve first-of-month backups, and semester snapshots for May 11, August 7 and December 24.

The production snapshot job and Litestream replication to GCS are separate. Litestream starts manually. After a machine restore, compare the restored database to the replica and recover the intended state before starting replication. This prevents an old machine snapshot from replacing newer student work. Use SSH on ocean for database operations.

The end-to-end suite takes a run lock, provisions dedicated test identities and assignments, exercises author publication, native commands, grading and continuation slices, then removes its container and test database rows. A successful run removes its temporary artifacts. A failed run retains diagnostics.
