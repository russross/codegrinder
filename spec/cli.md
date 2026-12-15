Native client sessions and discovery
====================================

State and command entry
-----------------------

Persistent client state consists of XDG TOML configuration and assignment-local `.grind` TOML metadata. Configuration is `$XDG_CONFIG_HOME/codegrinder/config.toml`, defaulting to `~/.config/codegrinder/config.toml`. It contains the server, raw session key, workspace root, and optional cached role flags. Missing role flags mean false. Legacy dotfiles are not configuration sources.

Before initializing Tokio or reading configuration, the executable checks the basename of the original `argv[0]`. Invocation as `stepper` enters `stepper::main()` and returns its exit status; a symlink named `stepper` therefore runs the transcript runner without client initialization. Every other invocation follows the ordinary grind command path. The path dependency uses grind's existing build profiles and distribution rules.

An assignment key is `(user_id, course_id, problem_set_id)`. `.grind` records that identity and each problem's ID/current step, without exposing the underlying problem's full step count. Workspace commands search the current directory and ancestors for `.grind`. A single-problem assignment uses the assignment root; a multi-problem assignment requires a concrete problem directory. Metadata locates work; it does not authorize access.

Normal help exposes `version`, `upgrade`, `login`, `list`, `sync`, `grade`, `action`, and `reset`. Cached roles additionally expose instructor `student`, author `create`/`type`, instructor-or-author `solve`/`problem`, and admin commands including `problemtype`. Hidden commands remain invokable by name. Hidden `--api` and `--api-dump` affect traffic reporting, not semantics. The server enforces permission on every protected operation.

The hidden `grind get` command reports that it has been replaced and directs users to run `grind sync`. It does not connect to the server or perform a sync, and exits unsuccessfully.

Normalize workspace paths before filesystem access. Server paths must resolve to relative files in the target workspace, and the server independently validates submitted paths. Binary contents remain bytes; text diagnostics must not rewrite contents.


Version and login
-----------------

`grind version` prints `grind {version}` without config reads or network access.

`grind upgrade` takes no arguments and runs `update-grind grind HOSTNAME` using the configured server hostname without contacting the server, regardless of the installed version. Success prints `grind upgraded successfully` and exits with status 0; failure exits unsuccessfully. If no executable updater exists in `PATH`, report manual upgrade guidance.

1. `grind login <hostname> <token>` requires exactly those two arguments; other shapes print login guidance and fail. Exchange the one-time Canvas token through `Hello` at that host.
2. Require an authenticated user and enforce the returned version policy before writing configuration. The session key returned by this exchange becomes the configured authentication source.
3. Create or update XDG TOML. Preserve user-editable settings; initialize and explicitly write the workspace root as `$HOME` when creating the config. Write true cached roles and omit false ones.
4. Print the authenticated user's display name only after successful login/configuration.

Every later command that opens a server session first calls authenticated `Hello` with an empty token and the configured key in `authorization: Bearer SESSION_KEY`. Enforce versions and refresh cached roles if changed; do not replace the key with the empty key normally returned by session validation.

Below the required version, attempt executable `update-grind` from `PATH` when available, then exit and require rerunning the command even after a successful upgrade. Without an updater, fail with upgrade guidance. Below only the recommended version, an updater attempt or warning allows the current command to continue. Updater arguments identify `grind` and the server hostname. Neither path bypasses the required-version gate.

The updater requests Brotli only if curl advertises support. Otherwise downloads use an uncompressed response. Session setup uses a ten-second ordinary deadline including connection establishment. Execution uses its own 120-second default. The global `--timeout SECONDS` and `--daycare-timeout SECONDS` override these independently even when hidden from student help.


`grind list`
------------

*   `grind list [-a|--all] [-v|--verbose]` calls `ListAssignments` without search terms or student context. Hide full scores by default and include them with `-a`. Distinguish an empty list needing a Canvas launch from all assignments being complete.
*   Group by course with an underlined course name and home-abbreviated course path. Align integer completion, local due date, problem set directory and Canvas title across all displayed courses. Sort by ascending due time, undated last, using problem set ID for ties and undated entries. Preserve prerequisite notices.
*   With `-v`, request `PROBLEMS` detail in the listing RPC and render details only for displayed rows. Show available local dates on one indented, comma-separated line in order of Due at, Opens/Opened at, Closes/Closed at. Use past tense at or after each boundary. Append elapsed days late to a past due date only for incomplete assignments, rounding partial 24-hour days up. Omit the line if no dates exist. Show each problem’s percentage, step within the assignment scope, subdirectory (`.` for a singleton) and current step note.
*   The server controls visibility, availability, scores and dates. IP restrictions may hide assignments from students. Course instructors see all assignments in their courses.


Student inspection
------------------

*   `grind student [-v|--verbose] SEARCH...` requires search terms. An empty search fails with guidance.
*   `grind` calls `ListAssignments` with the provided search terms and `include_student_context=True`. Request `SUMMARY` for regular listings and `SAVED_STEPS` for verbose listings.
*   The server owns which student assignments are visible to the instructor and returns the student context needed for presentation.
*   `grind` prints unnumbered matching assignments in student/course blocks headed by the student name, login, and course title. Head each block with `Done`, `Problem Set` and `Last Modified`. Show the percentage, problem set ID with its note in parentheses, and latest save time or `No saved work`. Display timestamps in the CLI's local time zone with the abbreviation for each date. Sort within each course by activity time and order a student's courses by their newest matching assignment. Assignments without saved work sort before dated assignments. If matches cover more than one user, fail and ask for narrower terms.
*   Verbose listings and the selected assignment report share one format. Indent four spaces per level. Show each problem’s weighted percentage and `problem:ID (note)`. Show saved steps and the current step in order with percentage (`---` if ungraded), `step:N/M (note)`, and `created:` and `modified:` timestamps to the minute for saved steps. Use original step numbers for both the step and the last assigned step, including continuation slices. Mark the current step with `-->` in its indentation. Omit empty notes. Align the assignment timestamp and step creation column, and align modification times, leaving at least two spaces between columns.
*   If matches cover exactly one user, download the final listed assignment into a private temporary directory under `/tmp`. Before opening the interactive shell there, repeat the selected assignment with the course header and full detail, marking the steps used for checkout. Print the cleanup message after the shell exits and the checkout is removed.
*   For either listing mode, request `include_saved_steps` on the selected assignment’s existing `GetAssignment` call. Use that response alone for the checkout report and step selection. Preserve `grind sync` download semantics and server-side availability enforcement.
*   `grind student` must not save commits, run daycare, mutate the student's server state, or write into the instructor's configured workspace root.


Solutions and catalog search
----------------------------

`grind solve` takes no arguments, resolves a local assignment problem, and requests `CURRENT` workspace contents with solutions included. The server authorizes authors or instructors of the assignment's course. Fail if no solutions are returned; otherwise write only those solution files locally. Do not persist, execute, or advance the assignment.

`grind problem SEARCH...` requires terms, calls `SearchProblemCatalog`, and prints returned problem-set URLs using the configured server. Search policy and visibility remain server-owned.

Each search term must match the combined set and problem IDs, notes or tags. Authors, instructors and administrators can search the full catalog. The RPC rejects other callers. See [student workspace commands](cli-workspaces.md) and [author and administrator commands](authoring.md).


Installing the native tools
---------------------------

The download page supplies the per-user installer and a copyable `grind login HOST TOKEN` command after a Canvas CLI launch. `update-grind grind HOSTNAME` installs under `$HOME/.local/bin` on AMD64 and ARM64 Linux and macOS. It downloads grind and its updater into temporary files, validates both before replacement, installs the executable files, and creates a relative `stepper -> grind` symlink when that name is unused. The installer handles shell startup PATH configuration without adding the same line repeatedly. Its separate `risclet VERSION` mode reuses a matching installation or downloads and verifies the requested upstream release. Both modes clean up temporary downloads on failure.
