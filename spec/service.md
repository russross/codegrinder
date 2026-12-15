Service and protocol
====================

The TA manages courses, assignments, canonical workspaces, grades, and LMS integration. One local daycare in the same server process runs untrusted submissions. There is no remote host selection or registration. The clients communicate with the coordinator through [the protobuf service](../protocol/codegrinder.proto). Native gRPC and browser gRPC-Web share the Caddy front end. Caddy serves the public assets and proxies dynamic requests to the cleartext backend.

A signed [LTI launch](lti.md) establishes an assignment and authenticates the client. The TA supplies [scoped workspaces](assignments.md), coordinates [execution](execution.md), and records grades. Canvas delivery runs separately after the grade commits. An [author publication](authoring.md) uses the same daycare but publishes only after validation of the entire draft.


Protocol boundaries
-------------------

Workspace saves carry assignment, problem, step, note and editable files. Internal commits remain server-side. Grading and author validation return `GradeResult` with report, score, transcript and files. Workspace responses omit grading weights. Type listings omit file contents and paths. Fetch one type for its files. Successful problem type, type file and set saves return empty acknowledgments.


Startup and request transactions
--------------------------------

1. Load configuration and open the existing SQLite database. Run full `ANALYZE` with no analysis limit on every startup, refreshing persisted planner statistics including STAT4 before accepting requests; failure aborts startup. Always enable TA bookkeeping and one local daycare in the same process. There are no server-mode flags; configuration requires the LMS and session secrets, positive capacity, and a nonempty supported problem-type list. `hostname` is the public host used for LTI. The production database/schema must already be provisioned.
2. Bind cleartext HTTP/h2c on `localhost:1400` by default. Caddy terminates public TLS, serves static assets, and supplies trusted forwarding information. Public HTTPS and certificates do not belong to the Rust process.
3. Serve LTI, the JSON `/version` route, administrative RPCs, and server-coordinated execution RPCs on the same listener. TA requests perform authentication and short database work; daycare requests can run for the duration of student execution without occupying a TA transaction.
4. Delete expired sessions and schedule recovery of eligible pending/failed LMS passbacks on startup. Recovery must not block normal request handling on external services. There is no daycare registration task or registration HTTP endpoint.

Each database job opens its own connection on a blocking worker. Reads use `BEGIN`; potential writers use `BEGIN IMMEDIATE` before reading their mutation snapshot. A successful operation commits, and an error rolls back. Foreign keys, WAL, and full synchronous writes are enabled. gRPC deadlines cover connection setup, lock waits, SQL progress, and awaiting the worker.

Authentication can have a separate transaction from the requested operation. Execution spans separate transactions: a pre-execution save can succeed even if daycare or final persistence later fails. No transaction may span Docker execution, an LMS HTTP request, a client round trip, or a retry delay. A lost response is not proof that its transaction did not commit.

Configuration is JSON. Require the public hostname, LTI and session secrets, positive capacity, and distinct nonblank supported problem types. Unknown configuration fields fail startup. Resolve a relative database path against the configuration directory, defaulting to `db/codegrinder.db`. The container engine defaults to Docker. The IP whitelist accepts IPv4 and IPv6 hosts and CIDR ranges.


Protocol conventions
--------------------

*   Use `Get` for single-item reads, `List` for plural reads, and `Search` for query-style discovery.
*   Use `Prepare...` for TA requests that validate/package/sign artifacts without persisting anything.
*   Use `Save...` for final persistence when create/update share one endpoint.

The public version response and Hello expose the server version and required and recommended grind versions. Authenticate protected RPCs with a raw session key in bearer metadata. Preserve RPCs, fields, and wire behavior for supported clients. Client messages express workspace and operation requirements independently of the SQLite layout.


Operational logging
-------------------

Operational records use stderr. Lifecycle records carry severity, a stable event name, and named fields on one line; the system logger supplies the timestamp and service prefix. Daycare identity comes from authenticated preparation. The actor user, assignment owner/course/problem set, problem, step, action, and a process-local run number identify each accepted run. The run number is not a protocol field or a durable identifier across restarts. Logs never intentionally include session keys, workspace contents, or routine student stdout/stderr.

An accepted daycare run logs a completion summary with total duration (including queueing and cleanup), grading outcome, and any execution error. Ordinary command exits also produce one resource report combining container state and cgroup usage; routine admission, staging, command exit, and successful cleanup produce no separate records. Replacement of an active same-user run records both run numbers. Container creation, workspace upload, command execution, report retrieval, artifact download, stream closure, and cleanup failures retain their causes. A failed student report is an ordinary execution outcome, not by itself an infrastructure error. Output/transcript truncation records discarded counts while preserving existing capture limits.

After ordinary command exit and before stopping, bounded Docker inspection records container state, container exit code, and OOM status separately from the student command exit code. Cgroup v2 sampling reads CPU counters in microseconds, peak memory in bytes, peak process count, and memory event counters. Urgent cancellation and execution timeout stop work without waiting for these diagnostics. Unavailable counters and inspection failures are explicit and cannot prevent cleanup. Removal errors distinguish confirmed absence from failure to establish absence; unresolved failures produce quarantine records and retain capacity. Diagnostic collection does not change the one-container-per-user policy or introduce workspace mounts.

Unsupported local execution requests log the requested problem types. Workspace saves, including pre-daycare and graded persistence, produce no routine records. LMS passbacks log one final success or failure after retries, with attempt count; scheduling, intermediate retry failures, and locked/no-target/pending bookkeeping produce no routine records. Unexpected passback preparation or status-persistence failures remain explicit. Unexpected gRPC errors are logged at status conversion, with operation/actor context for grade submission and persistence. Database transactions taking at least 500 milliseconds log the operation closure name, time acquiring the initial transaction lock, and subsequent transaction time; failed begin and rollback operations are explicit. Deferred read transactions can acquire later locks during SQL execution, so the initial lock duration does not measure all possible SQLite waiting.
