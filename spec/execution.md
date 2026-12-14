Action execution and grading
============================

Server-coordinated execution
----------------------------

`RunAssignmentAction` accepts authenticated assignment/problem/step identity, action, note, and student files. It constructs its own timestamps and actor identity. Its first write transaction enforces commit-policy views, restricted access, the student-file whitelist, and step sequencing; saves owner files only; and hydrates canonical system files, action command, parser, limits, and problem options. Invalid action/type/path resolution rolls back the files-only save. Non-owner instructor inspection retains the assignment owner and remains non-mutating.

After that transaction commits, the coordinator passes the typed runtime snapshot directly to local daycare. `ExecutionUpdate` carries output events and a completed in-process runtime value.

For `grade`, completion starts a new write transaction that rechecks current commit access, ownership, whitelist, and step sequencing and persists the server-held result. Only a saved owner grade initiates passback bookkeeping and asynchronous LMS posting after transactions close. The final stream result carries the grade, save status, and the server's lock decision. A non-grade action instead returns an explicit completion with its initial save status and performs no result save or LMS post. A missing completion or stream error is failure. Execution success is distinct from durable grading success.

One client/server execution deadline covers preparation, queueing, all execution steps, and final persistence; it defaults to 120 seconds. Disconnect or expiry drops the coordinator's execution stream, causing the daycare worker to cancel supervised work while retaining lifecycle ownership and capacity until cleanup completes. The initial assignment files-only save survives interruption. A final save may commit even when its acknowledgement is lost; do not automatically replay the request. A completed result can be persisted and delivered while container removal finishes.


Daycare admission, execution, and cleanup
-----------------------------------------

Execution requires local support for the requested problem types. The runtime semaphore enforces container capacity.

1. Resolve command arguments and effective resource limits once before admission, including checking file-limit conversion for overflow.
2. Mark the new run active for its user-derived container name and immediately signal the preceding worker to stop. Acquire the shared per-user lifecycle lock, then a capacity permit; both waits observe deadline, disconnect, and replacement. The predecessor retains lifecycle ownership through reconciliation. A weak-reference registry preserves the same lock while any worker owns or waits for it, even if a newer queued request disconnects. No registry mutex spans Docker operations.
3. Recover an existing labeled daycare container with the same name by listing its full ID and removing that ID. Verify the image is installed. Use `docker create --pull=never` with networking disabled, capabilities dropped, no new privileges, an unprivileged user, and memory/process/CPU/file/descriptor limits. A random process-instance identifier plus run number labels the creation. After creation returns its ID, recheck cancellation through the request scope, start that ID, and copy a validated tar into the running container's `/home/student/`. Student workspace directories are never host mounts.
4. Execute the canonical command within its CPU-derived wall-clock allowance. Concurrent owned futures supervise execution and forward live stdout/stderr into a bounded transcript and client stream. Command exit, execution timeout, and infrastructure failure are distinct internal outcomes. Stop and confirm the container is no longer running before extracting reports or downloads, including when descendants outlive the command. The first successful copy-out is cached for all report reads and downloads. Copy-out accepts regular validated files and does not follow arbitrary guest links onto the host.
5. Fill the report, elapsed command duration, transcript, score, and result timestamp. Deliver an in-process completed runtime before final container removal. The coordinator handles persistence and completion. Remove the container by ID and release capacity and lifecycle ownership only after successful removal or confirmed absence. Clear active-run bookkeeping only for the matching run. A newer request does not invalidate a delivered result.

Clients receive output and downloaded artifacts as stream events. Container image availability, disk space, and a functioning container command are deployment dependencies.


Daycare goals and cancellation boundaries
-----------------------------------------

The primary operational goal is to keep a small shared server responsive when a whole class submits at once. An early browser interface appeared unresponsive during grading, so students repeatedly clicked Submit and accumulated execution work. Cancellation, replacement, capacity admission, and visible action progress are resource-management requirements grounded in that failure mode. They are not mechanisms for exactly-once grading or preventing students from grading repeatedly.

The two concurrency rules solve different problems. `capacity` bounds the total number of execution containers across users through one shared semaphore. The user-derived Docker name and per-user lifecycle lock prevent overlapping containers and conflicting Docker mutations for one user. A new request signals its predecessor before waiting for ownership or capacity so the old worker can stop, clean up, and release its slot. A disconnected or superseded queued request must leave the queue without ever acquiring capacity. Do not replace user-derived names with unique session names to avoid contention.

Each accepted run has a process-local run ID, a replacement signal, an absolute request deadline, and an output channel whose receiver belongs to the RPC response body. Deadline expiry, detected client disconnect, or a newer run interrupts queueing, startup, upload, execution, output delivery, and result extraction. The response stream independently enforces the absolute deadline and drops its receiver when reporting deadline exceeded, even if its worker is reconciling Docker. Losing the response body closes the receiver; helpers must not wait for a later stdout event to detect that closure. Actual network failure is actionable when the transport detects it, which may lag the client's observation; replacement covers that interval.

The worker owns its subprocess and pipe futures; no detached stdout/stderr reader or blocked stdin writer retains request state. Execution and forwarding are polled concurrently, so a connected non-reading client cannot suspend the execution deadline. That deadline covers pipe writes, process completion, pipe reads, and backpressure. Killing a Docker exec CLI does not terminate the student process: container stop and removal remain mandatory. An execution timeout stops the container before trying to deliver a failing report; subprocess transport and startup errors remain infrastructure failures rather than failed grades. Report retrieval retains its separate convention: unavailable report data is logged and parsed as an invalid report, producing a failing grade. A missing report after an unsuccessful command is logged at INFO; a missing report after a successful command, oversized reports, and retrieval errors remain WARN.

Container creation is deliberately not abandoned when its request expires or is superseded. The owner continues observing the create CLI, holding its user lock and capacity permit; expiration records `daycare_creation_quarantined`. A failed CLI or missing ID is an unresolved creation, since the daemon may still complete it. Recovery lists containers by the unique creation label until it finds and removes the resulting ID. An empty listing alone cannot prove that a failed creation will not finish later. Image availability and effective limits are checked before creation to avoid quarantining ordinary configuration errors where possible.

Cleanup deliberately outlives the cancelled request and does not use its expired deadline or output channel. Stop receives a two-second budget and forced removal receives a separate fresh five-second budget. Subprocess timeout handling allows up to one additional second to kill/reap its CLI child. Failed removals are checked against a successful full-ID listing to distinguish absence from engine failure. A removal or recovery failure retains capacity and lifecycle ownership and retries with delays of one, two, four, and up to thirty seconds, recording quarantine events. This deliberately sacrifices availability when Docker state cannot be established. A failed creation that never produces an identifiable container can remain quarantined until operator intervention; restarting the server loses process-local ownership and is not proof that a daemon operation has ended. There is no destructor-based guarantee after a panic or server exit.

The runtime delivers a successful grade result to the coordinator after stopping the container and extracting a stable workspace, but before final removal. The coordinator can persist the result and return completion while removal continues. Do not move removal ahead of that result merely to align RPC completion with container absence. Do not reject a reliable completed grade merely because a newer run exists. Duplicate completed grade saves or Canvas notifications are acceptable; result invalidation, durable run IDs, and exactly-once passback are not goals. The initial files-only save remains durable whether execution finishes, fails, disconnects, times out, or is replaced.


Daycare time budgets and resource overrides
-------------------------------------------

Every client RPC has a timeout. Native `grind` defaults to ten seconds for ordinary RPCs and connection establishment, and 120 seconds for daycare. `--timeout SECONDS` overrides ordinary RPC timeouts; `--daycare-timeout SECONDS` overrides the daycare timeout. The latter is independent of ordinary bookkeeping calls. Exam browser transports use the same ten-second and 120-second defaults; the exam page aborts its active daycare fetch when leaving the page or starting a replacement daycare call. The minimally maintained web interface has transport deadlines but otherwise retains its existing presentation.

The execution RPCs read the standard `grpc-timeout` metadata and propagate the resulting absolute deadline into the worker. A caller omitting it receives the server's 120-second fallback. The entire request, including queueing and preparation, is subject to that request deadline.

Student resource limits are a separate policy. Start from the problem-type action's limits and apply per-problem options `maxCPU`, `maxFD`, `maxFileSize`, `maxMemory`, and `maxThreads` in order. These options require exact keys and integer values, without whitespace normalization; reject malformed recognized values and nonpositive effective limits. Unknown options remain available for unrelated conventions such as downloads. `maxSession` and `maxTimeout` are obsolete interactive-session concepts, not supported execution limits.

Apply effective memory/swap, process, file-size, descriptor, and CPU limits to the container. `maxCPU` supplies the operating-system CPU limit; it is not an aggregate cgroup CPU-time counter. Student command execution separately receives a wall-clock allowance of `2 * maxCPU + 5` seconds, bounded by the remaining request time. Preparation, upload, report extraction, and cleanup do not consume that CPU-derived allowance. The container's sleep process uses the remaining overall request time plus a small cleanup allowance, rather than starting a CPU-derived clock during setup. Authors needing a run longer than the default request budget must also arrange a longer client daycare timeout.


Daycare output, reports, and artifact snapshots
-----------------------------------------------

Actions exist to show what student code does. Forward stdout and stderr in chunks while the command runs, with bounded channel backpressure. Retention limits must not suppress subsequent live output: an infinite output loop should remain visible until interrupted or timed out. The command helper can bound its retained diagnostic buffers independently. Capture event order as chunks arrive; do not collect complete stdout and then complete stderr before constructing the transcript. Bytes produced before a command timeout remain in the transcript available for a failing grade.

The saved transcript retains at most 100,000 stream-data bytes and 500 events; adjacent stream events of the same kind may merge. Continue draining and transmitting output after the saved transcript fills. Truncation counters belong in operational logs. These limits protect database storage, not the number of bytes a live client is permitted to receive. Artifact events are separate byte maps and follow the workspace-copy limits and regular-file/path validation. An execution timeout also emits an error event, so actions display the reason for stopping and failing grades retain the diagnostic alongside preceding output. Infrastructure failures use the stream's terminal error response.

Both CLI and exam grading consumers suppress live output, wait for the grade verdict after the coordinated result save, and replay the saved transcript only on failure. Successful grading should stay quiet apart from its verdict/progression messages. Non-grade actions display live output, require an explicit completion result, and perform no final grade save. The `legacyweb` interface displays grading output directly.

After command completion, stop the container and confirm `State.Running` is false before report or download extraction. The first read copies `/home/student/.` from the stopped container and validates the tar into an immutable path-to-bytes map. Later reads reuse that map, including an empty successful snapshot; a failed copy is not cached as an empty success. Workspace extraction permits at most 100,000,000 content bytes, 20,000 archive entries, and 4,096 bytes per regular-file path. XML reports are limited to 5,000,000 bytes before parsing. These limits bound host-side processing and do not provide an aggregate container disk quota. Do not automatically replace submitted commit files with copied-out artifacts.

Download patterns are parsed once per selection into byte-oriented literals, stars, single-byte wildcards, and character classes. Matching uses two dynamic-programming rows without recursive backtracking. Preserve stars crossing directory boundaries, byte rather than Unicode-character matching, negated/ranged classes, and literal unmatched opening brackets. Exact paths use direct map lookup.

For xUnit, a testcase passes only when its status is absent, empty, or `run`, and it has no failure, error, skipped, or disabled child. In particular `status="notrun"` is failing. Preserve failing command exit status even if the XML reports passing tests. Check XML interprets `success` as passed and every other result as failed. Empty or malformed reports fail. Summaries include elapsed student-command time, and the report carries that duration explicitly. A passing grade requires both `report_card.passed` and score `1.0`.


JUnit partial credit
--------------------

Daycare averages equally weighted testcase scores. Passed cases earn one point. Failed cases earn zero unless their optional `credit` attribute supplies a fraction in [0, 1). Invalid values fall back to zero. Only the commit score incorporates partial credit. Report outcomes, counts and advancement still require whole-case success.

The author coordinator uses the same runtime and deadline. The [publication contract](authoring.md) defines its preparation and final save. Stepper’s [transcript credit rules](transcripts.md#transcript-credit) determine the optional fraction on its own JUnit cases.


Commands and results
--------------------

The problem type supplies the canonical action command and parser. With no parser, command status determines success. For xUnit and Check, read `test_detail.xml` from the stopped workspace. A crash status above 127 fails without parsing. A nonzero command status prevents a passing report even if all XML cases passed. Comma-separated selections in `download=...` options produce artifact events from the same snapshot.
