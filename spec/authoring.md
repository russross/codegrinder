Problem authoring, catalog publication, and type administration
===============================================================

Configuration and step material
-------------------------------

A `problem.cfg` has a `[problem]` section with `unique`, `note`, optional repeated `tag` and `option` keys, and an optional common `type`. An implicit single step uses the problem directory and note. Explicit `[step "N"]` sections start at one with no gaps. Each names a step directory and supplies a note, optional weight (default one), and a type if the problem does not specify a common one. Specify types at one level. A set configuration uses `[problemset]` with `unique`, `note`, optional repeated `tag` and optional `continues`, and `[problem "ID"]` sections with optional `weight` and `steps`. Parse weights as positive integers and validate them on the server. Omit both slice bounds for whole problems and omit the continuation ID when absent. Membership inherits its set ID from the enclosing set. Fetch canonical files once per distinct type during each problem preparation.

A problem set is the LMS-visible unit. Authors can bundle complete problems with weights or assign an inclusive step range of one problem. A slice starting after step one must continue a slice of the same problem ending at the preceding step. Assignment reads use the [set’s scope and continuation](assignments.md).


Preparing and validating a draft
--------------------------------

1. Without a positional config, locate the nearest `problem.cfg` and resolve its ordered step directories. For each step fetch and write canonical problem-type files, then run `make clean` in that step. A clean failure stops preparation. This is part of author validation, distinct from routine incremental client builds.
2. Gather metadata, authored main-tree files, and `_starter/` files into `AuthorProblemDraft`. Exclude `.git`, canonical type files, and files ignored by the effective hierarchical Git-style ignore rules. Client and server ignore semantics must remain aligned. Report each affected text file's whitespace problems without normalizing bytes.
3. Send the draft to `RunAuthorProblem` with explicit create/update intent. The server classifies solution/system files, derives cumulative ownership, validates continuity, and retains trusted runtime snapshots; the CLI must not reconstruct those policies.
4. Consume step-tagged output and validation reports. Suppress successful validation transcripts and replay failing reports/transcripts. The server requires every step to pass with score `1.0` before atomically saving prepared material; the CLI sends no result bundles and makes no separate save call.
5. Report success only after the final save. A validation failure leaves no newly saved problem. A final save failure can occur after all validations have passed, including an existence or assigned-shape conflict.

Type-owned `.gitignore` rules apply to author uploads through the server overlay. Match generated directories by their contents (for example `/target/**`) because the server checks file paths individually. Keep fixture paths visible. In particular, `rustinout` can supply `Cargo.lock` and `python3inout` can supply `database.db`.

`--update` requires an existing problem and preserves the shape of assigned problems. Default create requires absence and also creates the same-ID default problem set. Do not add a separate existence preflight to predict the final save outcome.

`grind create --action ACTION` sends the draft and selected active step/action to `RunAuthorProblem`, displays live output, and requires completion without persistence. Multi-step use requires a concrete step directory. `--update` and `--action` cannot be combined.

`grind create PSET.cfg` uploads only problem-set metadata and membership/weights to `SaveProblemSet` with explicit create/update intent. It rejects `--action` and multiple-problem slicing. It does not refresh step source or run daycare. Assigned sets retain membership, bounds, and continuation shape.

The server overlays canonical type files on the uploaded tree before interpreting hierarchical ignore rules. Canonical paths take precedence and are omitted from persisted step files. Instructions are ordinary authored files.

At each step, add paths from `_starter/` to the cumulative set of student-owned paths. Require a main-tree solution at every such path, including paths introduced in previous steps. Classify other authored main-tree files as system-owned. A numbered directory supplies a complete step snapshot. Preserve file bytes, including non-Unix line endings and trailing spaces.

Retain prepared regular, starter and solution files in memory. Validate steps in order with their canonical grade action outside a transaction. Stop on the first failure. After all reports pass with score 1.0, check create/update intent and write the prepared problem in one transaction. Default creation also creates the unsliced, same-ID set containing just that problem at weight one. An action-only request selects one step and never publishes, including when the action is grade.

*   Once a problem is assigned, `RunAuthorProblem` may update metadata, weights, and authored file sets, but must preserve existing steps' problem types. An assigned whole-problem set prevents step-count changes; assigned slices permit changes outside their bounds. Removing steps must also preserve the bounds of unassigned slices.
*   Once a problem set is assigned, `SaveProblemSet` may update metadata and problem weights, but must reject changes to problem membership, first/last step slice bounds, or continuation shape.
*   Do not add separate preflight existence checks purely to distinguish create from update. Catch that error at save time.


`grind type`
------------

*   `grind type --list` lists problem types and their actions without files by calling `GetProblemTypes`.
*   For `--list`, extra type names or `--remove` are ignored with a warning; listing must not write local files.
*   `grind type TYPE` downloads canonical files for one problem type by calling `GetProblemType(TYPE)` and writing those files into the current directory.
*   `grind type` without a type name must resolve the nearest author `problem.cfg`, determine the active step's configured problem type, and write canonical type files into that step directory. In multi-step layouts it must be run from a step directory.
*   `grind type --remove TYPE` or `grind type --remove` removes the canonical files for the resolved problem type from the target directory.
*   The server owns problem type definitions, canonical files, and action lists. `grind` only writes or removes exactly the returned canonical file paths.


`grind problemtype`
-------------------

*   `grind problemtype` is hidden from normal help unless cached admin mode is enabled locally. Hidden commands remain invokable; the server must enforce admin permissions for every problem type mutation RPC.
*   The independent problemtypes repository lives on ocean at ~/codegrinder/problemtypes. Access it through mnt/problemtypes/ from the desktop.
*   The problem type source layout is `problemtypes/types/TYPE/type.conf` for metadata/actions, `problemtypes/types/TYPE/files/` for canonical files, `problemtypes/common/` for shared symlink targets, `problemtypes/containers/NAME/Dockerfile` for container builds, and `problemtypes/bin/` for deployment scripts.
*   `problemtypes/bin/sync-actions [TYPE...]` reads `type.conf` files and calls `grind problemtype action set`; `problemtypes/bin/sync-files [TYPE...]` replaces canonical file sets from `files/`; `problemtypes/bin/build-containers [NAME...]` builds container images.
*   `grind problemtype list` lists all problem types, containers, and actions by calling `GetProblemTypes`.
*   `grind problemtype show --problem-type TYPE` prints one problem type's container, actions, and canonical file paths by calling `GetProblemType`.
*   `grind problemtype action set --problem-type TYPE --container CONTAINER --action ACTION_SPEC ...` creates or updates a problem type row and replaces its complete action list with the supplied actions. It must not delete and recreate the problem type row.
*   `ACTION_SPEC` is `ACTION|COMMAND|PARSER|MAX_CPU|MAX_FD|MAX_FILE_SIZE|MAX_MEMORY|MAX_THREADS`. Parser values are `none`, `xunit`, and `check`; `none` stores no parser.
*   `SaveProblemType` applies metadata and action changes with SQLite upserts for retained rows and deletes only action rows that are absent from the submitted complete action set.
*   Problem type and action mutations are admin-only server operations and must be applied transactionally.


`grind problemtype files`
-------------------------

*   `grind problemtype files` is hidden from normal help unless cached admin mode is enabled locally. Hidden commands remain invokable; the server must enforce admin permissions.
*   `grind problemtype files [--type TYPE]` reports the status of the canonical server-owned file set for a problem type compared to local files. It must not detect or report local files that are not in the server-owned file set.
*   Without `--type`, `grind problemtype files` resolves the nearest author `problem.cfg`, determines the active step's configured problem type, and compares against that step directory. In multi-step layouts it must be run from a step directory.
*   `--type TYPE` explicitly selects a problem type and compares against the current directory. There is no shortcut for `--type`.
*   Status output covers every canonical server file path and reports each as unchanged, changed, or missing.
*   `grind problemtype files --set [--type TYPE]` replaces the server canonical file set for the resolved problem type with the complete regular-file tree under the resolved target directory. Symlinked files are followed and stored as bytes at the symlink path.
*   `SaveProblemTypeFiles` replaces canonical files with SQLite upserts for retained rows and deletes only file rows that are absent from the submitted complete file set.
*   `grind problemtype files --set` skips `.git` directories and their contents.
*   The server must reject multiple submitted file paths that normalize to the same canonical path.
