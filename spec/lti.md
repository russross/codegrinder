Canvas launches, sessions, and grade passback
=============================================

LMS launch and session establishment
------------------------------------

1. Parse the launch UI and problem-set identifier, reconstruct the public launch URL using proxy headers, and verify the LTI OAuth signature. Testing-center exam launches enforce the configured IP whitelist when enabled, with the course instructor launch exception. Attended quizzes require an allowed station and use the separate [quiz entry flow](quiz.md).
2. In one write transaction, resolve the problem set and upsert the course, user, course roles, and assignment. Refresh the LMS title, outcome target, restriction flag, and unlock/due/lock times. After signature verification, trim surrounding whitespace from the assignment title; an empty title uses the problem-set ID. Conditional upserts identify actual record changes. The bootstrap launch updates course/user membership without creating an assignment.
3. Commit before issuing the short-lived, one-use login token and redirecting to the selected UI with the assignment key and token. A continuation whose prerequisite is unfinished still gets its assignment row.
4. `Hello(token)` consumes the token and creates a database-backed session, returning the raw session key, authenticated identity, role flags, and client version policy. Subsequent `Hello` calls use an empty token and `authorization: Bearer SESSION_KEY`; they validate the session and need not return a replacement key.
5. Authenticate subsequent protected TA requests from that metadata. Cached client roles, request user IDs, cookies, and possession of an assignment key are not authorization. Problem-type reads are public TA operations; problem-type mutations require admin access.

Tokens are in-memory launch credentials; durable sessions are database-backed. A restart may invalidate an unused launch token without invalidating all durable sessions.

Ordinary and quiz launches log separate `lti_course_saved`, `lti_user_saved`, `lti_user_course_saved`, and `lti_assignment_saved` events after commit only when the corresponding row was inserted or changed. Failed launches log `lti_launch_failed` with the peer, UI, problem-set ID, selected untrusted form identity/title fields, HTTP status, and error. Full forms, signatures, outcome identifiers, and login/session credentials are excluded. Login-token exchange and quiz redemption log `user_session_created` only after their session transaction commits.

LTI signature verification always uses the original form. Before launch writes, trim user/course display names, the outcome URL, and accepted outcome extensions; required results must be nonempty. The outcome URL must be an absolute HTTP(S) URL. Normalize comma-separated role tokens by trimming each token and rejecting empty tokens or whitespace within tokens; authorization (including picker and restricted-launch instructor checks) uses the same normalization as stored membership. User/course IDs, login IDs, and consumer keys must be nonempty and have no surrounding whitespace; grade identifiers may be absent but must have no surrounding whitespace when supplied. Preserve these identity/opaque values exactly and never include them in validation error messages. Blank assignment dates and each date field’s exact unresolved Canvas substitution literal (such as `$Canvas.assignment.unlockAt.iso8601` for the unlock field) mean absent; other nonblank dates must parse as RFC 3339 instants. Validate unlock ≤ due ≤ lock, and unlock ≤ lock even without a due date, before writing records. Invalid inputs produce HTTP 400 with field-specific errors rather than database constraint failures. Failed-launch logs include all received values of the custom unlock, due, and lock fields, preserving whitespace and distinguishing missing fields from empty values. Bootstrap launches validate only the course/user/membership fields they persist.

Ordinary Canvas launches use `/lti/problem_sets/UI/SET`. The CLI mode redirects to `/grind/`, web to `/web/`, and exam to `/client/`, with URL-encoded assignment, token and course parameters. The server also accepts the legacy `js` selector and redirects to `/js/`; the current public deployment has no static client at that path. The bootstrap problem-set identifier is `bootstrap-codegrinder`. Launch tokens expire after five minutes. Store a keyed hash of the session key in SQLite. Authentication requires an unrevoked session within its expiry and updates its last-used time at most once per ten minutes. A new session uses the next future configured expiry, falling back to 180 days. See [attended quiz entry](quiz.md) for station-bound sessions.


LMS passback and recovery
-------------------------

After graded persistence commits, a separate short transaction determines passback work and records its state. A locked assignment records the lock reason; a missing outcome target records the no-target reason. Otherwise record pending, calculate the assignment score, and prepare the report before scheduling network work.

Send an OAuth-signed LTI replaceResultRequest with the LMS outcome identifier and weighted assignment score to five decimal places. Include a textual result when the target accepts it. Render the grading transcript as HTML, escape file paths and text, and identify binary files without embedding their contents. The transport treats HTTP 200 as success.

Before XML encoding, the background task caps the Canvas report HTML at 256 KiB. Oversized reports retain a prefix ending at a UTF-8 boundary outside any tag or entity. The task closes open tags and appends the number of bytes removed from the original HTML, with the notice and closing tags included in the limit. Normal submissions and startup recovery use the same cap.

The background task signs the LMS request and retries transient failures up to ten attempts, starting at ten seconds and doubling to a five-minute cap. Permanent failures stop immediately and are recorded separately from exhausted transient failures. Success records posted in a new transaction. Startup recovery selects pending and transient-failed assignments, waits a randomized delay, and rechecks status and target availability before preparing another attempt. Permanent failures are not automatically retried at startup. Current recovery and already-scheduled retries do not recheck lock dates before each HTTP attempt; the lock decision belongs to the original submission path, not a guarantee that delivery occurs before the deadline.

Record `post_pending`, `posted`, `post_failed` (exhausted transient failures), `post_failed_permanent`, `not_posted_no_target` or `not_posted_locked` on the assignment.

The grade RPC can succeed before the LMS responds. A failure after commit cannot roll back the saved student grade. Passback state is assignment-level bookkeeping, not a guarantee of exactly-once external delivery. Relaunching from Canvas refreshes an extension; rerunning grade can then initiate passback under the updated dates.

Canvas instructor launches do not supply an LMS passback target. Instructor lock-date handling therefore does not need a separate grade-posting exception. This does not change the course-instructor exemption from student download restrictions.
