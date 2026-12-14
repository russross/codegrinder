CodeGrinder
===========

CodeGrinder hosts programming assignments for Canvas courses. The Rust server combines TA bookkeeping with one local daycare for container execution. Students use grind, the web editor, or the VM client. Authors publish problems and problem sets through grind.


Working instructions
--------------------

*   Get explicit permission before committing. Propose a one-line commit message when requesting permission.
*   Treat the specifications below as authoritative. Trace the affected workflow before editing. Update the relevant spec when behavior changes, including the command contract before changing grind. Derive checks from the intended behavior. Identify and resolve discrepancies explicitly. Label accepted but unimplemented designs and open proposals.
*   Preserve supported client wire behavior. Protocol changes require explicit approval. When changing the protocol, remove unused fields, prefer flat messages and keep database layout out of the client contract.
*   Build on the Debian desktop. The SSHFS automount at `mnt/` is the live `ocean:codegrinder` deployment, including the independent problemtypes repository. Keep development tools and caches local. Use SSH to ocean for database queries, logs, Docker and OpenRC. Never open SQLite over SSHFS.
*   Operate the live server through `doas rc-service codegrinder` over SSH. Use [SETUP.md](SETUP.md) for commands and restore procedures. The secondary combined instance is reached through Caddy at `https://dev.russross.com`. Keep Litestream out of OpenRC startup runlevels.
*   Preserve the user-derived container name, active-run replacement, and workspace copy-in/copy-out lifecycle. Changes affecting concurrency or cleanup must satisfy the [execution contract](spec/execution.md).
*   Use component Makefiles and incremental builds. Fix missing dependencies at their source. Keep macos-minimal-sdk synced with upstream without local changes. Use POSIX shell for simple build sequencing and dependency-free executable Python 3 for more complex local build scripts.
*   Use release mode for Rust builds, checks and tests. Component Makefiles select the deployment profiles and targets. Run `make -C COMPONENT check` for formatting and Clippy. Use `make -C COMPONENT test` for checks followed by tests, or `test-only` after successful checks. Select relevant tests with `TEST_ARGS`. Server and grind default to at most four test threads, bounded by CPU count. Reserve workspace and deployed end-to-end checks for changes that cross those boundaries.
*   Use Bun for locked installs, tests and JavaScript tools on Debian and Alpine. Generate browser bindings with system protoc and the Bun-driven TypeScript plugin.
*   Keep schema names natural-join friendly. Reuse column names for shared values, prefer WITHOUT ROWID for keyed tables, and use NATURAL JOIN when the relationship is clear. Express policy in views. Filter file data by keys and metadata before reading potentially large content blobs.


Functional specifications
-------------------------

*   [Service and protocol](spec/service.md) covers startup, configuration, transaction lifetimes, transport and operational logging.
*   [Canvas launches, sessions and passback](spec/lti.md) covers identity, role and date validation, grade delivery, retries and recovery.
*   [Attended quiz admission](spec/quiz.md) covers the assignment picker, Respondus handoff, station checks and scoped sessions.
*   [Assignment access, workspaces and progress](spec/assignments.md) defines storage, visibility, ownership, continuation, scoring and commit sequencing.
*   [Action execution and grading](spec/execution.md) defines admission, replacement, resource limits, Docker cleanup, streams, reports and artifact extraction.
*   [Problem authoring and type administration](spec/authoring.md) defines source configuration, ownership across steps, validation, publication and canonical type maintenance.
*   [Native client sessions and discovery](spec/cli.md) covers installation, login, version policy, list, instructor inspection, catalog search and solutions.
*   [Native workspace commands](spec/cli-workspaces.md) covers download, sync caching and cleanup, Git history, grade, action and reset.
*   [VM workspace and editing](spec/vm-workspace.md) covers assignment entry, ownership, revision tracking, persistence, clipboard and controls.
*   [Guest lifecycle](spec/vm-lifecycle.md) covers VM power, problem switching, console input, reboot and forced recovery.
*   [Web assignments and standalone workspaces](spec/browser-workspaces.md) covers the legacy editor, embedded work, local runtimes and server-backed actions.
*   [Transcript execution and feedback](spec/transcripts.md) defines Stepper invocation, stream matching, process cleanup, diagnostics, JUnit and partial credit.
*   [VM image preparation](spec/vm-images.md) covers guest contents, preparation, versioned runtime assets and publication inventory.
*   [Build, publication and cleanup](spec/delivery.md) covers native and browser releases, deployment boundaries, database backup and retention.

[Engineering history](NOTES.md) preserves the daycare port comparison and Stepper build measurements.
