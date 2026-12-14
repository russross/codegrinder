Engineering history
===================

Go comparison and regression audit record
-----------------------------------------

The comparison baseline is Git commit `1c100ae5ced464ec7a603b28a8db28d36281041f`, the parent of `b12eeb6` (Go deletion on February 21, 2026). The last daycare change is `8afabe0` on February 9, 2026, which added `cmd.WaitDelay = time.Second` to Docker copy and execution commands. Relevant source paths at that commit are `server/daycare.go`, `server/rpc.go`, `server/xunit.go`, `cli/helpers.go`, and `cli/grade.go`.

| Behavior                    | Final Go implementation                                         | Rust behavior at the audit                                                        |
|-----------------------------|-----------------------------------------------------------------|-------------------------------------------------------------------------|
| Request cancellation        | Passed `stream.Context()` through the worker to Docker commands. | Deadline, stream loss, and replacement interrupt daycare work.          |
| Queue cancellation          | Capacity-channel send did not select on context cancellation.    | Abandoned queued requests exit without waiting for a slot.               |
| Client daycare deadline     | CLI used `context.Background()` without a daycare deadline.      | Fixed timeout with native CLI override; no metadata round trip required. |
| Pipe completion             | Copy/exec used one-second `WaitDelay`.                           | All pipe work is owned and bounded by the command future and deadline.  |
| Same-user replacement       | Removed a conflicting name after acquiring capacity.            | Signal the old worker and preempt before capacity admission.             |
| Live output                 | `eventWriter` forwarded writes and captured transcript data.    | Chunked live events remain independent of transcript retention.          |
| Grade presentation          | CLI ignored live events and replayed transcript on failure.     | Preserve that behavior in CLI and exam.                                 |
| Grade delivery and cleanup  | Sent signed result before deferred shutdown.                    | Preserve early delivery and independent cleanup.                        |
| Artifact copy-out           | Cached the first copied workspace in the nanny.                 | Cache the first successful validated workspace map per container.       |
| xUnit status                | Checked testcase status as well as failure children.            | `notrun` and other non-run statuses cannot pass.                         |
| Elapsed summary             | Included time since nanny startup in report summary text.       | Include student-command duration in summary and report duration field.  |
| Override whitespace         | Trimmed keys/values and skipped malformed options.              | Keep exact Rust parsing and reject malformed recognized values.        |

The Rust port previously detached the execution worker from transport cancellation, buffered stdout/stderr until command exit, lost captured output on timeout, omitted testcase status and elapsed summaries, recopied the workspace for each extraction, and calculated native daycare timeouts from defaults while ignoring overrides. These are the regression paths the current invariants and tests are intended to protect. Go is evidence for intended behavior, not an instruction to restore its uncancellable capacity wait or missing client deadline.

`DaycareRequest.args` had no effect in the final Go implementation: the RPC passed it into `NewNanny`, whose body ignored it, and the CLI sent an empty list. Before `d1aa297` on May 8, 2024, interactive sessions used arguments to supply `COLUMNS`, `LINES`, and `TERM` environment values. Interactive TTY support was removed because it did not work reliably for the target clients. Do not restore terminal input, idle-session limits, or arbitrary command arguments as part of output streaming.


Standalone RISC-V footprint
---------------------------

With Rust 1.99.1 and Zig 0.16.0, matching abort-profile RISC-V runners measured 378,944 bytes dynamically linked and 394,976 bytes statically linked. Both guests already supplied musl, so dynamic linkage saved 16,032 bytes per guest.
