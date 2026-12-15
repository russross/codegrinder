Native workspace synchronization and submission
===============================================

Student work lives under the configured workspace root. Sync accepts no assignment selector or directory override. An initial download publishes all files together. Later syncs refresh official files, persist changed student bytes, and remove extra files. Server [access and step scope](assignments.md) apply to every fetch and save.


Download
--------

1. `grind sync [-a] [-v]` lists assignments through ListAssignments. Select only the authenticated user's available assignments; do not recompute time policy. Warn and skip prerequisite-blocked assignments.
2. Target `$workspace_root/$course_directory/$problem_set_id`. For selected sets, fetch `GetAssignment` to validate the summary and obtain current per-problem steps. Existing matching `.grind` identity and progress mean the download is already present. An existing mismatched, incomplete, or unmanaged directory is reported and left in place, not overwritten or silently accepted as complete.
3. Create a temporary sibling of the final assignment directory. For every problem fetch `GetWorkspace(CURRENT)` with contents, without solutions, and write both owned file maps into the single-problem root or multi-problem subdirectory.
4. Write complete `.grind` metadata into staging only after gathering the assignment. Rename staging to the final target after all files and metadata succeed. Recheck target existence before publication.
5. On failure, discard staging rather than leave a partial final assignment. Downloads do not save commits, execute daycare, or alter the workspace-root configuration.

The server rechecks availability for workspace reads. `unlock_at` and prerequisites can prevent download; `lock_at` cannot. The client must use server slice bounds and progress instead of inferring completion from directory names or total underlying steps.


Automatic Git history
---------------------

*   `automatic_git` accepts `course`, `problem_set` (persisted default), `problem` or `none`. Only new student downloads during sync can initialize repositories. Reuse enclosing worktrees. Exclude .grind in new repositories and never add it. Disable all Git mutations with `none` while retaining workspace reports.
*   Commit per problem from explicit canonical paths, including ignored files and deletions made by sync or step advancement. Preserve unrelated staged changes. Use configured identity with per-command fallback to the display name and a synthetic email.
*   Record initial downloads, grade results and step starts even with identical content. Record changed syncs and actions, and resets that rewrote files. Skip solve and temporary instructor downloads. Warn and skip unsafe Git operations without blocking assignment work. Prefix each Git action report with the repository directory. Skip detached HEAD, unresolved merges and in-progress Git operations.


Gathering a submission
----------------------

Sync visits each problem in the configured workspace selected by the [sync rules](#sync). Grade and action resolve one problem from the working directory. For each selected problem, fetch its `CURRENT` workspace at the local metadata step. Refresh system-owned files on disk. Build the commit only from official student paths, reading current local bytes rather than uploading the whole tree. Unknown local artifacts never become submitted student files.

Grade and action require every expected student file to exist and report missing paths before submission. Sync instead uses the current server bytes for missing student files, then restores those files locally after any required save. This distinction prevents sync from silently deleting missing official work while keeping execution inputs explicit.

Workspace commits carry the assignment key, problem, step, files and note. Execution requests carry assignment identity and editable files; actor identity and timestamps come from the server. Preserve the assignment owner during instructor inspection; never turn inspection into an owner save.


Sync
----

*   `grind sync [-a|--all] [-v|--verbose]` checks all visible owner assignments. Always download new available sets and fully sync available sets containing the current directory. `--all` forces a full check for every available set. `--verbose` reports unchanged and skipped assignments too. Workspace and Git checks still cover all listed sets.
*   Skip per-assignment RPCs only when the optional owner ListAssignments sync revision and a local fingerprint both match the last successful sync in .grind. Record the server revision observed before syncing. A save can require one extra full check on the next invocation. Missing cache data, older servers and uncertain scans require a full check. Fingerprint assignment identity, steps and sorted tree metadata (paths, kinds, file sizes and modification times), excluding .git trees and managed .grind. Never follow links during scans.

1. `grind sync` downloads missing sets, visits every problem in selected sets and only for changed student bytes calls `SaveWorkspaceCommit` with note `grind sync`.
2. Receive the save status; do not route sync through runtime preparation. The TA saves owner files and metadata and ignores supplied grading fields.
3. Even without a save, restore missing student files from the gathered fallback and remove files outside the official system/student path set. Prune empty directories while preserving `.git` directories and their contents.

Sync skips linked assignment and problem directories, rejects links on official file paths, and removes extra links without traversing their targets. Warnings about skipped assignments go to stderr.

After sync, report unexpected immediate entries in course and multi-problem set directories without removing them. Use all listed owner assignments including unavailable sets. Ignore `.git` and `.gitignore` at both levels and the managed `.grind` file in problem set roots.

Check local Git status only at course, problem set and multi-problem child roots with a `.git` directory. Report `PATH: LEVEL has uncommitted changes` for staged, unstaged or untracked files. A singleton counts once as a problem set. Skip missing Git and ignore upstream status.

Locked owner assignments still save and retain both system/student files during cleanup. All owner saves remain subject to server step sequencing.

*   Print `PATH: downloaded new problem set` after publication. For each changed problem print its directory and semicolon-separated applicable fields `saved to server`, `updated FILES` (system), `restored FILES` (missing student files from CURRENT), `deleted extra files`. Unchanged problems are silent by default.


Grade
-----

1. `grind grade` takes no arguments. Gather student work and send `RunAssignmentAction` with assignment/problem/step identity, student files, action `grade`, and note `grind grade` using normal bearer authentication.
2. Consume the output stream without applying intermediate file events. The server coordinates files-only save, execution, final grade persistence, and eligible LMS passback. A stream error or missing completion fails the command.
3. Require the final completion's grade. This result arrives after persistence and passback scheduling decisions. The earlier files-only save remains durable if execution or final persistence fails.
4. Interpret pass as both `report_card.passed` and score `1.0`. On pass, report completion at the last in-scope step; otherwise fetch the next scoped workspace, update its official local files, and then write the new `.grind` step. On failure, retain the step and display the report note and transcript.
5. Use the final result's authoritative LMS lock decision. When locked and the final save status is `SAVED`, the final output line states that the grade was not posted to the LMS because the assignment is locked. No separate assignment lookup or client-clock comparison is needed.

Local grade output suppresses live events and replays the retained transcript on failure. The CLI follows a passing result for local advancement even for a non-owner inspection; the server's non-owner save result still prevents changes to the student's assignment. Local progress and server persistence must not be conflated. A failed local next-step update does not roll back a grade already saved at the TA.

After a saved owner pass on the last step, read GetAssignment and use its availability and owner revision directly without another list search. If every scoped problem is complete, announce assignment completion and fully sync that assignment in its local directory, including cleanup and Git reporting. A sync failure warns without changing the grade result. Keep the LMS lock notice last.


Other daycare actions
---------------------

`grind action [action]` accepts at most one action. Reject `grade` with guidance to use `grind grade`. A missing or unavailable name lists the workspace's non-grade actions and fails.

Gather the same official submission and send `RunAssignmentAction` with the selected action and note `grind action {action}`. Print terminal events and write normalized returned file events under the action directory. These artifacts can include paths beyond the student whitelist; a later submission still sends only official student paths. Require an explicit completion result; ordinary stream closure without a result fails.

The server performs no result save for this flow. Pre-action files may already have been saved, including after the lock date. Action output does not advance `.grind`, post a grade, or become saved simply because it was downloaded locally.


`grind reset [file ...]`
------------------------

Fetch the current problem's `STEP_START` workspace with contents and without solutions. Refresh system files from that response. With no arguments, restore missing student files and report modified student files without overwriting them. With file arguments, require each argument to match at least one student path by normalized exact path or basename; reject unknown names, and restore the matching files. A basename can match multiple paths.

Unrequested modified student files remain unchanged and are reported. If no student files differ, report that none are modified. Reset does not save a commit, call daycare, advance metadata, or change server state. Step-start bytes come from server continuation/previous-step rules, not necessarily the original first-step starter tree.
