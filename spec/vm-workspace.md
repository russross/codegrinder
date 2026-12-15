VM workspace and editing
========================

Canvas testing-center and attended quiz launches share the same interface at /client/. The [admission policy](quiz.md) controls session scope. The browser keeps a separate editable workspace for each problem and submits official student files to the TA. See [guest lifecycle](vm-lifecycle.md) for the boundary between these files and disposable VM state.


Initial assignment load
-----------------------

1.  Parse the `assignment=user_id:course_id:problem_set_id` and optional `token` URL parameters.

2.  When the URL contains a token, call `Hello` with it. Require a non-empty authenticated user ID and session key, store the session key in `sessionStorage`, and remove the one-time token from the URL.

3.  When the URL does not contain a token, load the session key from `sessionStorage` and validate it by calling `Hello` with an empty token and the key as authorization metadata. A missing or invalid saved session requires the assignment to be relaunched from Canvas.

4.  Call `GetAssignment` with the parsed `AssignmentKey`. Require its user ID to match the authenticated user. The final action result supplies the authoritative LMS-lock decision; loading does not require an assignment-list lookup or a client-clock comparison.

5.  For each `AssignmentProblemProgress`, call `GetWorkspace` with:

    *   the assignment key and problem ID;
    *   step number omitted, selecting the student's current step;
    *   `WORKSPACE_FILE_STATE_CURRENT`;
    *   contents included; and
    *   solution files excluded.

    Store the returned `system_owned_files` and `student_owned_files` in a `ProblemWorkspace`. Build its browser-hosted 9p tree from the system files followed by the student files.

    Render `doc/doc.md`, the visible file tree, the first student-owned file, and the problem's actions. Enable the VM tab only when the current problem type has a configured VM image.


Workspace state
---------------

Instructions use CommonMark with only the Markdown table extension enabled through markdown-it. Raw HTML is omitted and unsafe URLs are rejected. Relative images resolve against the document path into canonical workspace files, are tracked as refresh dependencies, and are embedded as isolated image data URLs. Tables support inline Markdown and column alignment; footnotes, task lists, strikethrough, and automatic bare-URL linking are not enabled.

Each problem keeps three related pieces of state:

*   `systemOwnedFiles` is the latest canonical system file set from the TA. The editor displays these files read-only.

*   `studentOwnedFiles` is the current savable student file set. Editor writes and valid guest writes update this map.

*   A riscbox `Filesystem` is the current VM-owned working tree. Selection and step transitions rebuild it from official maps; guest-only namespace entries do not survive. Step-start bytes remain separate for CodeGrinder file Reset.

The UI lists only paths present in the two owned maps. Guest-created paths do not become visible or submit-capable. Guest writes, creates, or renames into an existing student-owned path update `studentOwnedFiles`. Guest removal or rename away from an owned path does not delete the canonical map entry. Guest changes to system-owned paths remain local to the live VM. Instructions and system-file views use canonical bytes even when the guest changes or removes those paths.

Host reads and writes are synchronous and copy their bytes. Notifications from both host and guest update official paths, including hard-link aliases and paths below renamed directories. Identical bytes do not increment submission revisions. A server refresh retains current student bytes on still-owned paths. If the resulting official file set changes, clear and repopulate the live 9p tree, removing stale and guest-only paths without rebooting or recording rebuild notifications as edits. An unchanged official file set leaves the live tree intact. The editor owns its buffered revisions and write failures; the application owns server acknowledgements and retry deadlines.

The workspace maintains a monotonically increasing student revision. A Save or action records the exact submitted revision. If an editor or guest change arrives while a request is in flight, the later revision remains visibly unsaved when the request completes.


Save
----

Save runs when the user clicks Save, leaves the editor, or switches files or problems. These requests, timed saves, and grading/actions enter one serialized queue. Each request captures its problem and step's save state. A request for a replaced step is ignored; a redundant workspace save becomes a no-op when it reaches the front of the queue.

The editor debounces its buffered changes for thirty seconds after the latest edit. Blur and timer flushes immediately enqueue server persistence. Each problem separately debounces guest and returned-file changes. Explicit Save and file selection flush the editor before entering the server queue. VM interaction flushes editor bytes independently of network persistence. Submitting a snapshot allows the first subsequent edit to start a new timer. Only a successful persistence response acknowledges the submitted revision. If newer edits exist, their deadline is preserved; otherwise the problem becomes clean and any remaining timer is canceled. Failed saves remain dirty and retry after 30 seconds unless an earlier timer or save request handles them. Reporting an error focuses the terminal; the resulting editor blur can enqueue an earlier retry. Acceptance tests keep a simulated outage active until pending work is checked, then restore the peer for retry.

The deadline controls when a save is requested. Network latency and an operation already running in the queue can delay persistence.

1.  If the requested problem's current revision is already saved, do nothing.

2.  Refresh the current step through `GetWorkspace`. Replace `systemOwnedFiles`; refresh the official student path set while retaining locally modified bytes for paths still owned by the student. Repopulate the live 9p tree only when the resulting official file set changes.

3.  Build a `SaveWorkspaceCommitRequest` with assignment, problem, step, only `studentOwnedFiles` and note `exam interface: save`.

4.  Call `SaveWorkspaceCommit` and record the submitted workspace revision as saved only when the response is `SAVED`. A newer concurrent revision remains unsaved, even if another problem has since been selected.


Grade and other server actions
------------------------------

The entire server-coordinated action occupies the same queue as ordinary saves. Requesting an action makes the editor read-only and disables file/problem switching, action buttons, and VM input. The VM keeps its current boot state. Returned action files can change the workspace and start an autosave deadline; that save waits for the action to finish.

1.  Refresh the current workspace as described by Save.

2.  Capture the submitted workspace revision and build `RunAssignmentActionRequest` with the assignment key, problem ID, current step, selected action, note `exam interface: ACTION`, and only `studentOwnedFiles`. Actor identity, timestamps, system files, commands, and limits come from the server.

3.  Call `RunAssignmentAction` with bearer metadata and a 120-second deadline. The server performs a files-only save/hydration transaction, runs daycare outside transactions, and for grades performs the result save and eligible LMS passback scheduling.

4.  For non-grade actions, display streamed terminal events. An `EventMessage` containing files may update only existing student-owned paths. Those bytes update both `studentOwnedFiles` and the corresponding live 9p file when its current shape permits it. A structurally incompatible path reports a write failure while retaining the returned official bytes for persistence. Require an explicit completion result for every action; ordinary stream closure is failure. A non-grade result must not contain a grade.

    For grade, ignore intermediate events and require a grade in the completion result. Acknowledge the captured revision only when the result is `SAVED`; newer editor/guest/returned-file revisions remain dirty. Apply the returned grade's commit files to the local workspace and views without changing VM power state. Failed streams acknowledge no revision, even if the server already persisted the initial snapshot; dirty work remains eligible for the ordinary save retry.

5.  A saved result passes when its commit has `report_card.passed` and score `1.0`. Fetch the next in-scope step with `GetWorkspace`, replace both owned maps, clear and repopulate the 9p tree, and select Instructions. Preserve VM power and disk overlays when the problem type stays the same; a type change force-halts and discards disk overlays. A halted VM waits for a user action to boot, except when instructions are absent and VM becomes the default tab. Mark the problem complete on its last in-scope step without resetting or rebooting the VM. Failed grades likewise leave power state unchanged. When the saved completion has `locked_for_lms`, finish output with the notice that the grade was not posted because the assignment is locked.


File Reset
----------

CodeGrinder Reset operates on the currently edited student file. It is independent of VM reboot/reset and uses the server's step-start source, which can include work carried from earlier steps or a continuation.

1. Capture the current problem, step, and editor path. Fetch `GetWorkspace(STEP_START)` with contents and without solutions, wait for the save queue, and abandon the operation if the captured selection no longer matches.
2. Flush the editor and refresh canonical workspace metadata/system files while preserving current student edits. Compare official student bytes with the fetched step-start map and show a native dialog listing changed paths.
3. Offer Reset only when the selected path is a changed student-owned file. If the workspace revision changes while the dialog is open, rebuild the confirmation state and require another confirmation rather than discarding unreviewed changes.
4. On confirmation, recheck problem/step identity, write that one path's starter bytes into the official workspace, reload the editor, and request an ordinary queued save. Other modified student files are preserved.
5. Report fetch/write/save failures without claiming a successful reset. Cancellation does not replace the selected student's bytes; canonical refresh or an earlier editor flush can already have occurred.

Unlike a VM emergency reset, this operation intentionally changes the student's official bytes and requests TA persistence. Unlike web Reset, it restores only the selected file. Failure to persist leaves the local change subject to the ordinary dirty/retry rules.


Clipboard and input boundaries
------------------------------

Instructions, editor, action output, and VM terminal share a private in-memory text clipboard. Copy/cut write that buffer; paste reads it rather than the system clipboard. Copying terminal output or instructions never deletes the source. Editor cuts/pastes preserve undo history and cannot modify system-owned read-only files.

System clipboard events carry `[redacted]` when the private buffer contains text and empty text otherwise. Clipboard API marker writes require a focused document and active user interaction; failures do not interrupt editing. The private buffer survives problem/focus changes but disappears on reload. This behavior is an application interaction policy, not a server authorization boundary.

Intercept native clipboard events before terminal handlers, block middle-button paste and HTML drag/drop, and preserve guest interrupt semantics for Ctrl+C when no selected text is copied. The VM accepts Ctrl+Shift+C/V and preserves Ctrl+C as a guest interrupt when no text is selected. Standard Ctrl/Cmd and Insert-based clipboard shortcuts operate on the private buffer. Native copy and cut events replace outgoing text with the marker. Focus and visibility changes also attempt marker writes subject to browser interaction requirements. Private terminal paste honors bracketed-paste mode and removes embedded escape characters from a bracketed payload. Grade output accepts no terminal input. VM input remains subject to editor flush, action locking, and runtime-generation checks.


Failure and completion boundaries
---------------------------------

The assignment URL identifies one assignment; authentication requires its user to match the logged-in user. The TA independently enforces restricted IP access, availability, ownership, file validation, and in-scope step sequencing. The client cannot make an unavailable assignment accessible by retaining an old workspace or session.

A successful editor flush means bytes reached the local workspace, not the TA. Only a successful `SAVED` response acknowledges a submitted revision. `RunAssignmentAction` can persist the initial snapshot before daycare runs, but the browser acknowledges it only after explicit successful completion. A later execution/final-save failure does not erase the TA's saved files and leaves the browser revision eligible for retry. Returned files and later guest edits are separate revisions requiring their own acknowledgement.

An error, missing completion, or missing grade prevents local advancement; a lost response does not prove the server failed to persist. Passing requires both the report's pass flag and score `1.0`, plus a saved result for advancement. The last in-scope step completes the problem without requesting a nonexistent next step. A failed next-step fetch leaves a grade that may already be persisted; reloading consults server progress.

The lock date does not disable editing, saves, daycare, or progression. The server decides whether an LMS post is allowed and performs eligible passback asynchronously. A saved grade is not confirmation that the LMS has received it. `RunAssignmentAction` reports the lock decision, not an LMS delivery acknowledgement.

Ordinary RPCs send a ten-second gRPC deadline; action streams send a 120-second deadline covering server preparation, queueing, execution, and result persistence. The action's abort signal combines a native 120-second browser timeout with its explicit cancellation controller. Starting another action aborts the preceding fetch, leaving the page aborts the active call, and completion or error retires its fetch and page listener. Grading ignores live output and replays the returned transcript only on failure; non-grade actions render output chunks as they arrive. These are output streams, without TTY input or argument negotiation. The server retains responsibility for container cleanup even after the browser receives completion and closes the stream.

Tab-scoped session storage retains only the client authentication key, not a durable journal of all unsaved editor/guest state. Closing or reloading the tab can lose edits that have not reached the TA; it does not revoke the database session. Guest disk overlays and guest-only paths are disposable and never a substitute for the official student map.


Quiz entry into the VM client
-----------------------------

The VM client is shared by the existing `/exam/` LTI workflow and the attended `/quiz/` connector. Server admission is described in [attended quiz admission](quiz.md). The client is stored under `client` and served at `/client/`.

A successful connector handoff opens `/client/?assignment=...#quiz=...`. `quiz-entry.ts` immediately removes the fragment, places its raw bearer key into the existing tab-scoped session storage, and renders the supplied student/course/assignment identity using text nodes in a modal dialog. Continue is required; Escape does not dismiss it. Assignment authentication and workspace requests begin after confirmation. Ordinary `/client/` entry and reload have no fragment and use their existing login-token/session restoration path. All grading, saving, and VM behavior stays shared. Session scope, exact station-IP checks, expiry, and revocation are enforced by the server rather than by the dialog or client URL.


Controls and presentation
-------------------------

Problem buttons use the problem notes. The selected problem determines the files, editor, instructions, action buttons and terminals. Save is available for dirty student work. Reset opens a dialog focused on Cancel. Sort actions by name and capitalize their labels. The power control sits at the right of the action bar.

Three resizable panes initially allocate 10%, 45% and 45% to the file tree, editor and information panel. Omit the doc directory from the visible tree. Within each directory, sort student-owned entries (including directories containing them) first, files before directories within each group, then by name. File buttons support keyboard selection and distinguish the current editor path. Initially select a student file when available.

The editor hides one trailing LF on load and serializes a nonempty edited buffer with a final LF. Tab inserts spaces to the next four-column tab stop. CodeMirror highlights C headers and source, the Risclet assembly dialect, Markdown, Python and Makefiles. Unrecognized files use plain text. Instructions default to the canonical doc/doc.md and its referenced images. When instructions are absent and a guest is available, select and boot the VM. Output selects the read-only terminal. Keep the two xterm parsers separate, with 1,000 lines of scrollback each. Grade output has a light background and hidden cursor. VM output has a dark background and blinking cursor. Resize to the pane, preserve box drawing at fractional scale, and fall back to the DOM renderer when WebGL is unavailable. Consume guest OSC 52 without touching the system clipboard.
