Assignment access, workspaces, and progress
===========================================

Identity, state, and authority
------------------------------

An assignment is identified by `(user_id, course_id, problem_set_id)`. A saved problem step adds `(problem_id, step_number)`. There is one current commit per assignment problem step; saves replace its complete file set rather than append an immutable history. Creation time is retained on update; persistence timestamps come from the server.

Problem sets define the scope of scoring and progression. A set contains complete problems with weights, or an inclusive step slice of exactly one problem. A slice beginning after step one must continue a slice of the same problem ending immediately before it. Commits remain under their original assignment keys; continuation never migrates them.

The TA owns identity, authorization, canonical files, ownership, sequencing, persistence, and LMS bookkeeping. The daycare executes in-process runtime values without querying assignment state. Browser execution and client-reported scores are never grading authority.

File maps contain normalized relative paths and byte contents. Reject invalid paths and normalization collisions before persistence or packaging. Submitted student paths must belong to the step's solution whitelist. System files and arbitrary extra files cannot become student-owned through a save. Contents are opaque bytes; author whitespace is not normalized.


Assignment discovery and workspace reads
----------------------------------------

`ListAssignments` and `GetAssignment` use the same server-owned visibility and download policy. Owners see their assignments; course instructors can inspect assignments in their courses. Restricted student assignments are filtered or denied when the request IP is not allowed. Global cached instructor visibility does not grant access to every course.

`accessible_assignments` combines disjoint owner and instructor-inspection branches with `UNION ALL`. The owner branch incorporates the owner's course instructor privileges; the inspection branch excludes self-access. This produces one row per viewer and assignment without aggregation, allowing assignment-key filters to reach the underlying indexed lookups.

Download status distinguishes available, not open, and prerequisite not ready. Future `unlock_at` prevents student workspace downloads. A continuation requires a passing saved final step in the preceding slice for the same student and course. Course instructors bypass download timing and prerequisite restrictions. `lock_at` does not hide an assignment or block downloads, student saves, execution, or progression; it governs student LMS passback. Due dates are presentation data, not a separate execution gate.

1. `GetWorkspace` requires an explicit `CURRENT` or `STEP_START` file state; reject omitted and unknown enum values. Recheck assignment access and download availability even when the client previously listed the assignment.
2. Resolve an omitted step to the assignment's current in-scope step. Explicit steps must be positive and exist in the problem-set scope. Progress selects the first unpassed scoped step, or the final scoped step when all have passed.
    Workspace reads share the assignment access lookup with assignment summaries, but query `workspace_step_context` directly for the requested problem. That query resolves explicit or current steps with one progress calculation. Solution access reuses the course instructor flag from the initial policy lookup.
3. For `CURRENT`, use the saved commit's file map when a commit exists, including an empty saved map. Otherwise construct step-start files. `STEP_START` always constructs the reset source rather than using the current step's saved work.
4. Construct step-start student files by walking backward through preceding steps and linked continuation slices until a saved commit supplies the base, or step one is reached. Replay starter overlays for every unsaved intervening step and the requested step in chronological order. Step one begins with its starter files; authored solutions are never a fallback. Saved file maps are authoritative, including empty maps and omitted paths. This reconstructs instructor workspaces across unfinished slices without creating commits. Refresh canonical problem-type files over authored regular files and return separate system/student maps, action names, and slice bounds.
5. Return solution files only when explicitly requested and authorized for an author or instructor of the assignment's course. `include_contents=false` retains file names with empty contents; it is not a different ownership model.

Read access to an explicit step is distinct from permission to save it. Every owner save independently requires all earlier in-scope steps to have passing saved commits and rejects an earlier step once later in-scope saved work exists. A passing step requires both `report_card.passed` and score `1.0`.

Assignment scores are weighted averages: step scores within each scoped problem, then problem scores within the set. Missing scores count as zero. Out-of-scope steps cannot affect a slice's score or completion.

Assignment reads resolve availability and metadata through `assignment_policy_fields`, then viewer access through `accessible_assignment_policy`. Permission checks, assignment detail reads, and commit policy consume these unscored views. List presentation adds scores through `assignment_list_fields` or `accessible_assignment_fields`. `assignment_scores` correlates both weighting stages to each selected assignment key; single-assignment reads do not aggregate unrelated assignments. `passed_commit_steps` filters the unique current commit rows directly, allowing progression and prerequisite joins to look up individual step keys.

Student inspection rows include the latest saved commit time. For visible assignments, `ListAssignments` with `SAVED_STEPS` returns resolved inclusive step bounds, problem notes and weighted scores, and only in-scope saved steps with original numbers, step notes, optional scores and both stored timestamps. Omit the step score when the report card is JSON null, including legacy files-only rows stored with numeric zero. A graded zero with a report remains present. Omit files, reports and transcripts. `PROBLEMS` returns the same problem progress as `GetAssignment`, without saved steps. Default `SUMMARY` includes only problem IDs for workspace checks and omits progress rows. Prerequisite IDs are absent when there is no prerequisite. By default `GetAssignment` omits saved steps and inspection fields. With `include_saved_steps`, it returns the same saved steps as `SAVED_STEPS`, student name and login, weighted assignment score and latest save time, from the same read transaction as the current steps. Both modes use the same visibility checks. Owner assignment detail includes the same optional sync revision as owner listings. Assignment detail includes the current step note and the scoped problem score used in the weighted assignment average.


Workspace persistence
---------------------

1. Authenticate `SaveWorkspaceCommit`, require an assignment, problem and step, and load the assignment commit policy and scoped grading context in one write transaction.
2. Enforce restricted access and validate every submitted path against the student whitelist. Ownership comes from the database view, not a rewritten request assignment key.
3. For an owner, enforce step sequencing, upsert the commit metadata, and replace its entire file set. A new files-only commit stores SQL NULL for the score and JSON null for the report card. Later files-only saves preserve the stored grading fields. A previous grade does not certify the new bytes as freshly graded.
4. Return `SAVED` only after persistence commits. An authorized non-owner inspection returns `NOT_SAVED_NOT_OWNER` without changing student state. The current policy does not return `NOT_SAVED_LOCKED` for owner saves.

This operation neither allocates a daycare bundle nor posts an LMS grade. A whitelist permits paths; it is not a requirement that the request include every permitted path.

Collection reads return an opaque sync revision for owner rows. Include membership and step scope, problem-set and problem update timestamps, and per-step owner commit update times including continuation sources, using existing second precision. Replacing canonical type files touches dependent problems. See [CLI synchronization](cli-workspaces.md) for cache invalidation.


Roles and storage
-----------------

Global admin status belongs to the user, author status to membership in the authors table, and instructor status to the course membership supplied by LTI. A course membership recognizes Instructor and the IMS TeachingAssistant role. The global instructor flag used for client help means the viewer instructs at least one course. Ordinary assignment listing selects the viewer’s own assignments. Student inspection can include others in courses the viewer instructs. Each supplied search term filters the combined course, user name/login, assignment title, set ID, note and tags.

Persist step definitions separately from assignment commits. Regular, starter and solution files belong to a problem step. Canonical files and action definitions belong to its problem type. Commit file contents are blobs keyed by step identity and relative path. A commit stores optional score and report, ordered transcript events, note, action, and server timestamps. Use normalized relative paths without backslashes, absolute paths or dot components. SQLite views own access and save policy. Consult [schema.sql](../setup/schema.sql) for keys, constraints and view definitions.
