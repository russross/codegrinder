use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, OptionalExtension, Row, Statement, params};
use sha2::{Digest, Sha256};

use crate::db::Db;
use crate::error::{AppError, AppResult};
use crate::files::split_system_and_student;
use crate::proto;
use crate::proto::{
    AssignmentDetail, AssignmentDownloadStatus, AssignmentKey, AssignmentListItem,
    AssignmentProblemProgress, GetAssignmentResponse, GetWorkspaceResponse, ProblemCatalogProblem,
    ProblemCatalogSet, ProblemCatalogStep, ProblemType, ProblemTypeAction, StepProgress,
};
use crate::timeutil::timestamp_opt;

pub async fn assignment_log_names(db: &Db, key: &AssignmentKey) -> String {
    let key = key.clone();
    db.transaction(false, move |conn| {
        let user_name: Option<String> = conn
            .query_row("SELECT user_name FROM users WHERE user_id = ?", [&key.user_id], |row| row.get(0))
            .optional()?;
        let course_name: Option<String> = conn
            .query_row("SELECT course_name FROM courses WHERE course_id = ?", [&key.course_id], |row| row.get(0))
            .optional()?;
        let assignment_title: Option<String> = conn
            .query_row(
                "SELECT assignment_title FROM assignments WHERE user_id = ? AND course_id = ? AND problem_set_id = ?",
                params![key.user_id, key.course_id, key.problem_set_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(format!("user_name={user_name:?} course_name={course_name:?} assignment_title={assignment_title:?}"))
    })
    .await
    .unwrap_or_else(|err| format!("name_lookup_error={err:?}"))
}

#[derive(Clone, Debug)]
pub struct UserRow {
    pub user_id: String,
    pub user_name: String,
    pub user_login: String,
    pub admin: bool,
    pub author: bool,
    pub instructor: bool,
    pub quiz_scope: Option<crate::quiz::QuizScope>,
}

pub fn load_user_by_id(conn: &Connection, user_id: &str) -> AppResult<UserRow> {
    conn.query_row(
        "SELECT * FROM user_role_flags WHERE user_id = ?",
        params![user_id],
        user_from_row,
    )
    .optional()?
    .ok_or_else(|| AppError::NotFound("user not found".to_owned()))
}

fn user_from_row(row: &Row<'_>) -> rusqlite::Result<UserRow> {
    Ok(UserRow {
        user_id: row.get("user_id")?,
        user_name: row.get("user_name")?,
        user_login: row.get("user_login")?,
        admin: row.get::<_, i64>("admin")? != 0,
        author: row.get::<_, i64>("author")? != 0,
        instructor: row.get::<_, i64>("instructor")? != 0,
        quiz_scope: None,
    })
}

const LAST_ACTIVITY_SQL: &str = "(SELECT commit_updated_at FROM commits
              WHERE commits.user_id = accessible_assignment_fields.assignment_user_id
                AND commits.course_id = accessible_assignment_fields.course_id
                AND commits.problem_set_id = accessible_assignment_fields.problem_set_id
              ORDER BY julianday(commit_updated_at) DESC, commit_updated_at DESC
              LIMIT 1)";

pub fn list_assignments(
    conn: &Connection,
    current_user: &UserRow,
    search: &[String],
    include_student_context: bool,
    detail: AssignmentDetail,
    ip_allowed: bool,
) -> AppResult<Vec<AssignmentListItem>> {
    let mut sql = String::from("SELECT accessible_assignment_fields.*, ");
    if include_student_context {
        sql.push_str(LAST_ACTIVITY_SQL);
    } else {
        sql.push_str("NULL");
    }
    sql.push_str(" AS last_activity_at FROM accessible_assignment_fields WHERE viewer_user_id = ?");
    let mut values: Vec<String> = vec![current_user.user_id.clone()];
    if !include_student_context {
        sql.push_str(" AND is_owner");
    }
    if !ip_allowed {
        sql.push_str(" AND NOT restricted");
    }
    for term in search {
        sql.push_str(" AND search_text LIKE ?");
        values.push(format!("%{term}%"));
    }
    sql.push_str(" ORDER BY course_name, assignment_title, problem_set_id, user_name");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(values), |row| {
        Ok(AssignmentListItem {
            assignment: Some(AssignmentKey {
                user_id: row.get("assignment_user_id")?,
                course_id: row.get("course_id")?,
                problem_set_id: row.get("problem_set_id")?,
            }),
            problem_set_note: row.get("problem_set_note")?,
            unlock_at: timestamp_opt(row.get::<_, Option<String>>("unlock_at")?)
                .map_err(to_sql_err)?,
            due_at: timestamp_opt(row.get::<_, Option<String>>("due_at")?).map_err(to_sql_err)?,
            lock_at: timestamp_opt(row.get::<_, Option<String>>("lock_at")?).map_err(to_sql_err)?,
            course_name: row.get("course_name")?,
            user_name: row.get("user_name")?,
            user_login: row.get("user_login")?,
            problems: Vec::new(),
            problem_ids: Vec::new(),
            download_status: row.get::<_, i32>("download_status")?,
            assignment_title: row.get("assignment_title")?,
            assignment_score: row.get("assignment_score")?,
            prerequisite_problem_set_id: row.get("prerequisite_problem_set_id")?,
            sync_revision: None,
            last_activity_at: timestamp_opt(row.get("last_activity_at")?).map_err(to_sql_err)?,
        })
    })?;
    let mut items = rows.collect::<Result<Vec<_>, _>>()?;
    let mut visible = Vec::new();
    for item in items.drain(..) {
        let key = item.assignment.as_ref().ok_or_else(|| {
            AppError::Internal("assignment list item missing assignment key".into())
        })?;
        match crate::quiz::require_access(conn, current_user, key) {
            Ok(()) => visible.push(item),
            Err(AppError::Forbidden(_)) => {}
            Err(error) => return Err(error),
        }
    }
    let mut items = visible;
    let mut revision = conn.prepare(SYNC_REVISION_SQL)?;
    for item in &mut items {
        let Some(key) = item.assignment.as_ref() else {
            return Err(AppError::Internal(
                "assignment list item missing assignment key".to_owned(),
            ));
        };
        match detail {
            AssignmentDetail::Summary => {
                item.problem_ids = conn.prepare(
                    "SELECT problem_id FROM problem_set_problems WHERE problem_set_id = ? ORDER BY problem_id",
                )?.query_map(params![key.problem_set_id], |row| row.get(0))?.collect::<Result<_, _>>()?;
            }
            AssignmentDetail::Problems | AssignmentDetail::SavedSteps => {
                item.problems = problem_progress(conn, key)?;
                if detail == AssignmentDetail::SavedSteps {
                    load_saved_steps(conn, key, &mut item.problems)?;
                }
            }
        }
        if !include_student_context {
            item.sync_revision = Some(sync_revision(&mut revision, key)?);
        }
    }
    Ok(items)
}

// Include earlier slices because their saved files can seed the current workspace.
// Hash ordered metadata only, without reading file contents or grading output.
const SYNC_REVISION_SQL: &str = "WITH RECURSIVE sources(problem_set_id) AS (
            SELECT ?1
            UNION
            SELECT continues_problem_set_id FROM sources NATURAL JOIN problem_sets
            WHERE continues_problem_set_id IS NOT NULL
         )
         SELECT json_array(problem_set_id, problem_set_updated_at, problem_id,
                           first_step, last_step, problem_updated_at, step_number, commit_updated_at)
         FROM sources NATURAL JOIN problem_sets NATURAL JOIN problem_set_problems
         NATURAL JOIN problems
         LEFT JOIN (SELECT problem_set_id, problem_id, step_number, commit_updated_at FROM commits
                    WHERE user_id = ?2 AND course_id = ?3) USING (problem_set_id, problem_id)
         ORDER BY problem_set_id, problem_id, step_number";

fn sync_revision(stmt: &mut Statement<'_>, key: &AssignmentKey) -> AppResult<String> {
    let mut hash = Sha256::new();
    let mut rows = stmt.query(params![key.problem_set_id, key.user_id, key.course_id])?;
    while let Some(row) = rows.next()? {
        hash.update(row.get::<_, String>(0)?);
    }
    Ok(hex::encode(hash.finalize()))
}

fn load_saved_steps(
    conn: &Connection,
    key: &AssignmentKey,
    problems: &mut [AssignmentProblemProgress],
) -> AppResult<()> {
    let mut steps = conn.prepare(
        "SELECT step_number, step_note,
                CASE WHEN json_type(report_card) = 'object' THEN score END,
                commit_created_at, commit_updated_at
         FROM commits NATURAL JOIN problem_set_step_scope
         WHERE user_id = ? AND course_id = ? AND problem_set_id = ? AND problem_id = ?
         ORDER BY step_number",
    )?;
    for problem in problems {
        problem.steps = steps
            .query_map(
                params![key.user_id, key.course_id, key.problem_set_id, problem.problem_id],
                |step| {
                    Ok(StepProgress {
                        step_number: step.get(0)?,
                        step_note: step.get(1)?,
                        score: step.get(2)?,
                        created_at: timestamp_opt(step.get(3)?).map_err(to_sql_err)?,
                        updated_at: timestamp_opt(step.get(4)?).map_err(to_sql_err)?,
                    })
                },
            )?
            .collect::<Result<_, _>>()?;
    }
    Ok(())
}

struct AssignmentAccess {
    problem_set_note: String,
    course_name: String,
    download_status: AssignmentDownloadStatus,
    prerequisite_problem_set_id: Option<String>,
    is_course_instructor: bool,
}

// Resolve viewer policy before reading assignment progress or workspace files.
fn assignment_access(
    conn: &Connection,
    current_user: &UserRow,
    key: &AssignmentKey,
    ip_allowed: bool,
) -> AppResult<AssignmentAccess> {
    crate::quiz::require_access(conn, current_user, key)?;
    let (
        problem_set_note,
        course_name,
        download_status,
        restricted,
        prerequisite_problem_set_id,
        is_course_instructor,
    ) = conn
        .query_row(
            "SELECT problem_set_note, course_name, download_status, restricted, prerequisite_problem_set_id, is_course_instructor FROM accessible_assignment_policy WHERE viewer_user_id = ? AND assignment_user_id = ? AND course_id = ? AND problem_set_id = ?",
            params![current_user.user_id, key.user_id, key.course_id, key.problem_set_id],
            |row| {
                Ok((
                    row.get::<_, String>("problem_set_note")?,
                    row.get::<_, String>("course_name")?,
                    row.get::<_, i32>("download_status")?,
                    row.get::<_, i64>("restricted")? != 0,
                    row.get("prerequisite_problem_set_id")?,
                    row.get::<_, i64>("is_course_instructor")? != 0,
                ))
            },
        )
        .optional()?
        .ok_or_else(|| AppError::NotFound("assignment not found".to_owned()))?;
    if !ip_allowed && restricted && !is_course_instructor {
        return Err(AppError::Forbidden(
            "assignment is restricted to approved IP ranges".to_owned(),
        ));
    }
    Ok(AssignmentAccess {
        problem_set_note,
        course_name,
        download_status: AssignmentDownloadStatus::try_from(download_status)
            .map_err(|_| AppError::Internal("unknown assignment download status".to_owned()))?,
        prerequisite_problem_set_id,
        is_course_instructor,
    })
}

pub fn get_assignment(
    conn: &Connection,
    current_user: &UserRow,
    key: &AssignmentKey,
    ip_allowed: bool,
    include_saved_steps: bool,
) -> AppResult<GetAssignmentResponse> {
    let access = assignment_access(conn, current_user, key, ip_allowed)?;
    let problems = problem_progress(conn, key)?;
    let sync_revision = if current_user.user_id == key.user_id {
        Some(sync_revision(&mut conn.prepare(SYNC_REVISION_SQL)?, key)?)
    } else {
        None
    };
    let mut response = GetAssignmentResponse {
        assignment: Some(key.clone()),
        problem_set_note: access.problem_set_note,
        course_name: access.course_name,
        problems,
        sync_revision,
        download_status: access.download_status as i32,
        prerequisite_problem_set_id: access.prerequisite_problem_set_id,
        ..Default::default()
    };
    if include_saved_steps {
        load_saved_steps(conn, key, &mut response.problems)?;
        let sql = format!(
            "SELECT user_name, user_login, assignment_score, {LAST_ACTIVITY_SQL}
             FROM accessible_assignment_fields
             WHERE viewer_user_id = ? AND assignment_user_id = ? AND course_id = ? AND problem_set_id = ?"
        );
        (
            response.user_name,
            response.user_login,
            response.assignment_score,
            response.last_activity_at,
        ) = conn.query_row(
            &sql,
            params![current_user.user_id, key.user_id, key.course_id, key.problem_set_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    timestamp_opt(row.get(3)?).map_err(to_sql_err)?,
                ))
            },
        )?;
    }
    Ok(response)
}

fn problem_progress(
    conn: &Connection,
    key: &AssignmentKey,
) -> AppResult<Vec<AssignmentProblemProgress>> {
    // Assignment summaries include progress for every problem in the set.
    let mut stmt = conn.prepare(
        "SELECT progress.problem_id, progress.problem_note, progress.current_step_number,
                progress.first_step_number, progress.last_step_number, progress.completed,
                scores.problem_score, problem_steps.step_note
         FROM assignment_problem_progress AS progress
         NATURAL JOIN assignment_problem_scores AS scores
         JOIN problem_steps ON problem_steps.problem_id = progress.problem_id
            AND problem_steps.step_number = progress.current_step_number
         WHERE user_id = ? AND course_id = ? AND problem_set_id = ?
         ORDER BY progress.problem_id",
    )?;
    let problems = stmt
        .query_map(params![key.user_id, key.course_id, key.problem_set_id], |row| {
            Ok(AssignmentProblemProgress {
                problem_id: row.get(0)?,
                problem_note: row.get(1)?,
                current_step_number: row.get(2)?,
                first_step_number: row.get(3)?,
                last_step_number: row.get(4)?,
                completed: row.get(5)?,
                problem_score: row.get(6)?,
                step_note: row.get(7)?,
                steps: Vec::new(),
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(problems)
}

pub fn list_problem_types(conn: &Connection) -> AppResult<Vec<ProblemType>> {
    let rows = conn
        .prepare("SELECT problem_type, container FROM problem_types ORDER BY problem_type")?
        .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|(problem_type, container)| {
            Ok(ProblemType {
                problem_type: problem_type.clone(),
                container,
                files: BTreeMap::new(),
                actions: load_problem_type_actions(conn, &problem_type)?,
            })
        })
        .collect()
}

pub fn load_problem_type(conn: &Connection, problem_type: &str) -> AppResult<ProblemType> {
    let container = conn
        .query_row(
            "SELECT container FROM problem_types WHERE problem_type = ?",
            params![problem_type],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .ok_or_else(|| AppError::NotFound("problem type not found".to_owned()))?;
    Ok(ProblemType {
        problem_type: problem_type.to_owned(),
        container,
        files: load_problem_type_files(conn, problem_type)?,
        actions: load_problem_type_actions(conn, problem_type)?,
    })
}

pub fn load_problem_type_files(
    conn: &Connection,
    problem_type: &str,
) -> AppResult<BTreeMap<String, Vec<u8>>> {
    load_file_map(
        conn,
        "SELECT path, content FROM problem_type_files WHERE problem_type = ? ORDER BY path",
        &[problem_type],
    )
}

fn load_problem_type_actions(
    conn: &Connection,
    problem_type: &str,
) -> AppResult<BTreeMap<String, ProblemTypeAction>> {
    let mut stmt = conn.prepare(
        "SELECT action, command, COALESCE(parser, ''), max_cpu, max_fd, max_file_size, max_memory, max_threads FROM problem_type_actions WHERE problem_type = ? ORDER BY action",
    )?;
    Ok(stmt
        .query_map(params![problem_type], |row| {
            Ok((
                row.get::<_, String>(0)?,
                ProblemTypeAction {
                    command: row.get(1)?,
                    parser: row.get(2)?,
                    max_cpu: row.get(3)?,
                    max_fd: row.get(4)?,
                    max_file_size: row.get(5)?,
                    max_memory: row.get(6)?,
                    max_threads: row.get(7)?,
                },
            ))
        })?
        .collect::<Result<BTreeMap<_, _>, _>>()?)
}

pub fn get_workspace(
    conn: &Connection,
    current_user: &UserRow,
    query: WorkspaceQuery,
) -> AppResult<GetWorkspaceResponse> {
    if query.file_state == proto::WorkspaceFileState::Unspecified as i32 {
        return Err(AppError::BadRequest("workspace file state is required".to_owned()));
    }
    if query.file_state != proto::WorkspaceFileState::Current as i32
        && query.file_state != proto::WorkspaceFileState::StepStart as i32
    {
        return Err(AppError::BadRequest("unknown workspace file state".to_owned()));
    }
    let access = assignment_access(conn, current_user, &query.key, query.ip_allowed)?;
    if access.download_status != AssignmentDownloadStatus::Available {
        return Err(AppError::Forbidden("assignment is not available for download".to_owned()));
    }
    // Resolve implicit steps using only this problem's view-owned progress.
    let context = conn
        .query_row(
            "SELECT problem_note, problem_type, step_note, first_step_number, last_step_number, step_number FROM workspace_step_context WHERE user_id = ?1 AND course_id = ?2 AND problem_set_id = ?3 AND problem_id = ?4 AND step_number = COALESCE(?5, current_step_number)",
            params![
                query.key.user_id,
                query.key.course_id,
                query.key.problem_set_id,
                query.problem_id,
                query.requested_step
            ],
            |row| {
                Ok((
                    row.get::<_, String>("problem_note")?,
                    row.get::<_, String>("problem_type")?,
                    row.get::<_, String>("step_note")?,
                    row.get::<_, i64>("first_step_number")?,
                    row.get::<_, i64>("last_step_number")?,
                    row.get::<_, i64>("step_number")?,
                ))
            },
        )
        .optional()?
        .ok_or_else(|| AppError::NotFound("workspace step not found".to_owned()))?;
    let step = context.5;
    let mut regular_files = load_step_files(conn, &query.problem_id, step, "regular", true)?;
    let starter_files = load_step_files(conn, &query.problem_id, step, "starter", true)?;
    let student_files = if query.file_state == proto::WorkspaceFileState::Current as i32 {
        match commit_files_if_commit_exists(conn, &query.key, &query.problem_id, step)? {
            Some(files) => files,
            None => {
                starter_student_files(conn, &query.key, &query.problem_id, step, starter_files)?
            }
        }
    } else {
        starter_student_files(conn, &query.key, &query.problem_id, step, starter_files)?
    };
    if query.include_solution_files && !current_user.author && !access.is_course_instructor {
        return Err(AppError::Forbidden(
            "solution files require author or instructor access".to_owned(),
        ));
    }
    let problem_type = load_problem_type(conn, &context.1)?;
    regular_files.extend(problem_type.files.iter().map(|(path, content)| {
        (path.clone(), if query.include_contents { content.clone() } else { Vec::new() })
    }));
    let (system_owned_files, student_owned_files) =
        split_system_and_student(regular_files, student_files, query.include_contents);
    Ok(GetWorkspaceResponse {
        assignment: Some(query.key),
        problem_id: query.problem_id.clone(),
        problem_note: context.0,
        step_number: step,
        problem_type: context.1,
        step_note: context.2,
        actions: problem_type.actions.keys().cloned().collect(),
        system_owned_files,
        student_owned_files,
        solution_files: if query.include_solution_files {
            load_step_files(conn, &query.problem_id, step, "solution", query.include_contents)?
        } else {
            BTreeMap::new()
        },
        first_step_number: context.3,
        last_step_number: context.4,
    })
}

fn starter_student_files(
    conn: &Connection,
    key: &AssignmentKey,
    problem_id: &str,
    step: i64,
    starter_files: BTreeMap<String, Vec<u8>>,
) -> AppResult<BTreeMap<String, Vec<u8>>> {
    // Walk backward across slice boundaries until saved work supplies the base.
    // Missing commits contribute starter overlays without creating stored work.
    let mut previous_key = key.clone();
    let mut previous_step = step;
    let mut overlays = vec![starter_files];
    let mut files = BTreeMap::new();
    while previous_step > 1 {
        if let Some(previous_problem_set_id) = conn
            .query_row(
                "SELECT prerequisite_problem_set_id FROM problem_set_continuations WHERE problem_set_id = ? AND problem_id = ? AND first_step = ?",
                params![previous_key.problem_set_id, problem_id, previous_step],
                |row| row.get::<_, String>(0),
            )
            .optional()?
        {
            previous_key.problem_set_id = previous_problem_set_id;
        }
        previous_step -= 1;
        if let Some(previous) =
            commit_files_if_commit_exists(conn, &previous_key, problem_id, previous_step)?
        {
            files = previous;
            break;
        }
        overlays.push(load_step_files(conn, problem_id, previous_step, "starter", true)?);
    }

    // Apply overlays in chronological order so later starters replace earlier bytes.
    // A saved file map remains authoritative, including deliberately omitted files.
    for overlay in overlays.into_iter().rev() {
        files.extend(overlay);
    }
    Ok(files)
}

fn commit_files_if_commit_exists(
    conn: &Connection,
    key: &AssignmentKey,
    problem_id: &str,
    step: i64,
) -> AppResult<Option<BTreeMap<String, Vec<u8>>>> {
    let exists = conn
        .query_row(
            "SELECT 1 FROM commits WHERE user_id = ? AND course_id = ? AND problem_set_id = ? AND problem_id = ? AND step_number = ?",
            params![
                key.user_id,
                key.course_id,
                key.problem_set_id,
                problem_id,
                step
            ],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if exists {
        current_commit_files(conn, key, problem_id, step, true).map(Some)
    } else {
        Ok(None)
    }
}

#[derive(Clone)]
pub struct WorkspaceQuery {
    pub key: AssignmentKey,
    pub problem_id: String,
    pub requested_step: Option<i64>,
    pub file_state: i32,
    pub include_contents: bool,
    pub include_solution_files: bool,
    pub ip_allowed: bool,
}

pub fn load_step_files(
    conn: &Connection,
    problem_id: &str,
    step: i64,
    file_type: &str,
    include_contents: bool,
) -> AppResult<BTreeMap<String, Vec<u8>>> {
    let files = load_file_map(
        conn,
        "SELECT path, content FROM problem_step_files WHERE problem_id = ? AND step_number = ? AND file_type = ? ORDER BY path",
        &[problem_id, &step.to_string(), file_type],
    )?;
    Ok(if include_contents {
        files
    } else {
        files.into_keys().map(|path| (path, Vec::new())).collect()
    })
}

fn current_commit_files(
    conn: &Connection,
    key: &AssignmentKey,
    problem_id: &str,
    step: i64,
    include_contents: bool,
) -> AppResult<BTreeMap<String, Vec<u8>>> {
    let files = load_file_map(
        conn,
        "SELECT path, content FROM commit_files WHERE user_id = ? AND course_id = ? AND problem_set_id = ? AND problem_id = ? AND step_number = ? ORDER BY path",
        &[&key.user_id, &key.course_id, &key.problem_set_id, problem_id, &step.to_string()],
    )?;
    Ok(if include_contents {
        files
    } else {
        files.into_keys().map(|path| (path, Vec::new())).collect()
    })
}

pub fn search_problem_catalog(
    conn: &Connection,
    current_user: &UserRow,
    search: &[String],
) -> AppResult<Vec<ProblemCatalogSet>> {
    let can_search_full_catalog =
        current_user.admin || current_user.author || current_user.instructor;
    let mut sql = if can_search_full_catalog {
        String::from(
            "SELECT problem_set_id, problem_set_note, problem_set_tags FROM problem_catalog_sets WHERE 1",
        )
    } else {
        String::from(
            "SELECT problem_set_id, problem_set_note, problem_set_tags FROM accessible_problem_catalog_sets WHERE viewer_user_id = ?",
        )
    };
    let mut values =
        if can_search_full_catalog { Vec::new() } else { vec![current_user.user_id.clone()] };
    for term in search {
        sql.push_str(" AND search_text LIKE ?");
        values.push(format!("%{term}%"));
    }
    sql.push_str(" ORDER BY problem_set_id");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(values), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|(problem_set_id, note, tags)| {
            Ok(ProblemCatalogSet {
                problem_set_id: problem_set_id.clone(),
                problem_set_note: note,
                problem_set_tags: serde_json::from_str(&tags).unwrap_or_default(),
                problems: catalog_problems(conn, &problem_set_id)?,
            })
        })
        .collect()
}

fn catalog_problems(
    conn: &Connection,
    problem_set_id: &str,
) -> AppResult<Vec<ProblemCatalogProblem>> {
    let mut stmt = conn.prepare(
        "SELECT problem_id, problem_note, problem_weight, step_number, step_note, step_weight FROM problem_catalog_rows WHERE problem_set_id = ? ORDER BY problem_id, step_number",
    )?;
    let rows = stmt
        .query_map(params![problem_set_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                ProblemCatalogStep {
                    step_number: row.get(3)?,
                    step_note: row.get(4)?,
                    step_weight: row.get(5)?,
                },
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut problems = BTreeMap::<String, ProblemCatalogProblem>::new();
    for (problem_id, problem_note, problem_weight, step) in rows {
        problems
            .entry(problem_id.clone())
            .or_insert_with(|| ProblemCatalogProblem {
                problem_id,
                problem_note,
                problem_weight,
                steps: Vec::new(),
            })
            .steps
            .push(step);
    }
    Ok(problems.into_values().collect())
}

pub fn student_owned_paths_from_whitelist_json(raw: &str) -> AppResult<BTreeSet<String>> {
    Ok(serde_json::from_str::<BTreeMap<String, i64>>(raw)
        .map_err(|err| AppError::Internal(format!("invalid whitelist json: {err}")))?
        .into_keys()
        .collect())
}

fn load_file_map(
    conn: &Connection,
    sql: &str,
    args: &[&str],
) -> AppResult<BTreeMap<String, Vec<u8>>> {
    let mut stmt = conn.prepare(sql)?;
    Ok(stmt
        .query_map(rusqlite::params_from_iter(args.iter()), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?))
        })?
        .collect::<Result<BTreeMap<_, _>, _>>()?)
}

fn to_sql_err(error: AppError) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(Box::new(error))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::daycare::{Commit, RuntimeBundle};
    use crate::db::open_test_connection;
    use crate::mutations::{save_local_grade, save_problem_type, save_problem_type_files};
    use crate::proto::{CommitSaveStatus, ReportCard, WorkspaceFileState};
    use crate::timeutil::db_time;
    use chrono::{Duration, Utc};

    #[test]
    fn download_status_is_view_owned_for_unlock_lock_prereq_and_instructors() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_test_connection(&dir.path().join("db.sqlite")).unwrap();
        seed_store_fixture(&conn);
        insert_assignment(&conn, "student", "future", Some(Utc::now() + Duration::days(1)), None);
        insert_assignment(&conn, "student", "locked", None, Some(Utc::now() - Duration::days(1)));
        insert_assignment(&conn, "student", "slice2", None, None);
        insert_assignment(&conn, "teacher", "future", Some(Utc::now() + Duration::days(1)), None);
        let student = user(&conn, "student");
        let teacher = user(&conn, "teacher");

        let student_items =
            list_assignments(&conn, &student, &[], false, AssignmentDetail::Summary, true).unwrap();
        let status = status_by_problem_set(&student_items);
        assert_eq!(
            status["future"],
            AssignmentDownloadStatus::NotOpen as i32,
            "unlock_at, not lock_at, controls download availability"
        );
        assert_eq!(status["locked"], AssignmentDownloadStatus::Available as i32);
        assert_eq!(status["slice2"], AssignmentDownloadStatus::PrereqNotReady as i32);
        assert!(
            get_workspace(
                &conn,
                &student,
                WorkspaceQuery {
                    key: key("student", "future"),
                    problem_id: "p1".to_owned(),
                    requested_step: None,
                    file_state: WorkspaceFileState::Current as i32,
                    include_contents: true,
                    include_solution_files: false,
                    ip_allowed: true,
                },
            )
            .is_err()
        );
        assert!(
            get_workspace(
                &conn,
                &student,
                WorkspaceQuery {
                    key: key("student", "locked"),
                    problem_id: "p1".to_owned(),
                    requested_step: None,
                    file_state: WorkspaceFileState::Current as i32,
                    include_contents: true,
                    include_solution_files: false,
                    ip_allowed: true,
                },
            )
            .is_ok()
        );

        let instructor_items =
            list_assignments(&conn, &teacher, &[], true, AssignmentDetail::Summary, true).unwrap();
        let instructor_status = status_by_problem_set(&instructor_items);
        assert_eq!(instructor_status["future"], AssignmentDownloadStatus::Available as i32);
        assert_eq!(instructor_status["slice2"], AssignmentDownloadStatus::Available as i32);
    }

    #[test]
    fn protocol_workspace_resolves_current_step_and_preserves_explicit_step_scope() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_test_connection(&dir.path().join("db.sqlite")).unwrap();
        seed_store_fixture(&conn);
        insert_assignment(&conn, "student", "base", None, None);
        let student = user(&conn, "student");
        let query = WorkspaceQuery {
            key: key("student", "base"),
            problem_id: "p1".to_owned(),
            requested_step: None,
            file_state: WorkspaceFileState::Current as i32,
            include_contents: true,
            include_solution_files: false,
            ip_allowed: true,
        };

        // Current progress advances through passed steps and stays at the final step.
        for step in 1..=3 {
            let workspace = get_workspace(&conn, &student, query.clone()).unwrap();
            assert_eq!(workspace.step_number, step);
            assert_eq!(
                workspace.student_owned_files["answer.txt"],
                format!("starter{step}").as_bytes()
            );
            insert_commit(&conn, "student", "base", step, true, &[("answer.txt", b"passed")]);
        }
        assert_eq!(get_workspace(&conn, &student, query.clone()).unwrap().step_number, 3);
        let mut explicit = query.clone();
        explicit.requested_step = Some(0);
        assert!(matches!(
            get_workspace(&conn, &student, explicit.clone()),
            Err(AppError::NotFound(_))
        ));
        explicit.requested_step = Some(1);
        assert_eq!(get_workspace(&conn, &student, explicit).unwrap().step_number, 1);

        // Slice reads resolve their own bounds and reject steps outside that scope.
        insert_assignment(&conn, "student", "slice1", None, None);
        let mut slice = query;
        slice.key = key("student", "slice1");
        let workspace = get_workspace(&conn, &student, slice.clone()).unwrap();
        assert_eq!(
            (workspace.step_number, workspace.first_step_number, workspace.last_step_number),
            (1, 1, 1)
        );
        slice.requested_step = Some(2);
        assert!(matches!(get_workspace(&conn, &student, slice), Err(AppError::NotFound(_))));
    }

    #[test]
    fn current_workspace_layers_problem_type_and_commit_files_without_contents() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_test_connection(&dir.path().join("db.sqlite")).unwrap();
        seed_store_fixture(&conn);
        insert_assignment(&conn, "student", "base", None, None);
        insert_commit(&conn, "student", "base", 1, true, &[("answer.txt", b"passed")]);
        insert_commit(&conn, "student", "base", 2, false, &[("answer.txt", b"commit")]);
        let student = user(&conn, "student");

        let workspace = get_workspace(
            &conn,
            &student,
            WorkspaceQuery {
                key: key("student", "base"),
                problem_id: "p1".to_owned(),
                requested_step: Some(2),
                file_state: WorkspaceFileState::Current as i32,
                include_contents: false,
                include_solution_files: false,
                ip_allowed: true,
            },
        )
        .unwrap();

        assert_eq!(
            workspace.system_owned_files.keys().cloned().collect::<Vec<_>>(),
            vec!["helper.txt", "runner.py", "tests.py"]
        );
        assert_eq!(
            workspace.student_owned_files.keys().cloned().collect::<Vec<_>>(),
            vec!["answer.txt"]
        );
        assert!(workspace.system_owned_files.values().all(Vec::is_empty));
        assert!(workspace.student_owned_files.values().all(Vec::is_empty));
        assert!(workspace.solution_files.is_empty());
    }

    #[test]
    fn solution_files_require_author_or_course_instructor() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_test_connection(&dir.path().join("db.sqlite")).unwrap();
        seed_store_fixture(&conn);
        insert_assignment(&conn, "student", "base", None, None);
        let student = user(&conn, "student");
        let teacher = user(&conn, "teacher");

        let denied = get_workspace(
            &conn,
            &student,
            WorkspaceQuery {
                key: key("student", "base"),
                problem_id: "p1".to_owned(),
                requested_step: Some(1),
                file_state: WorkspaceFileState::Current as i32,
                include_contents: true,
                include_solution_files: true,
                ip_allowed: true,
            },
        );
        assert!(denied.is_err());

        let allowed = get_workspace(
            &conn,
            &teacher,
            WorkspaceQuery {
                key: key("student", "base"),
                problem_id: "p1".to_owned(),
                requested_step: Some(1),
                file_state: WorkspaceFileState::Current as i32,
                include_contents: false,
                include_solution_files: true,
                ip_allowed: true,
            },
        )
        .unwrap();
        assert_eq!(allowed.solution_files["answer.txt"], Vec::<u8>::new());
    }

    #[test]
    fn ip_restrictions_use_course_access_policy_not_global_role_flags() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_test_connection(&dir.path().join("db.sqlite")).unwrap();
        seed_store_fixture(&conn);
        insert_assignment(&conn, "student", "base", None, None);
        conn.execute(
            "UPDATE assignments SET restricted = 1 WHERE user_id = 'student' AND problem_set_id = 'base'",
            [],
        )
        .unwrap();

        let student = user(&conn, "student");
        assert!(
            list_assignments(
                &conn,
                &student,
                &["Base".to_owned()],
                false,
                AssignmentDetail::Summary,
                false
            )
            .unwrap()
            .is_empty()
        );
        assert_eq!(
            list_assignments(
                &conn,
                &student,
                &["Base".to_owned()],
                false,
                AssignmentDetail::Summary,
                true
            )
            .unwrap()
            .len(),
            1
        );

        let teacher = user(&conn, "teacher");
        assert_eq!(
            list_assignments(
                &conn,
                &teacher,
                &["Base".to_owned()],
                true,
                AssignmentDetail::Summary,
                false
            )
            .unwrap()
            .len(),
            1
        );

        conn.execute(
            "INSERT INTO users(user_id, user_name, user_login) VALUES ('cross', 'Cross', 'cross')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO courses(course_id, course_name) VALUES ('c2', 'Other Course')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO user_courses(user_id, course_id, course_roles) VALUES ('cross', 'c1', 'Learner')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO user_courses(user_id, course_id, course_roles) VALUES ('cross', 'c2', 'Instructor')",
            [],
        )
        .unwrap();
        insert_assignment(&conn, "cross", "base", None, None);
        conn.execute(
            "UPDATE assignments SET restricted = 1 WHERE user_id = 'cross' AND problem_set_id = 'base'",
            [],
        )
        .unwrap();
        let cross = user(&conn, "cross");
        assert!(cross.instructor);
        assert!(
            list_assignments(
                &conn,
                &cross,
                &["Base".to_owned()],
                false,
                AssignmentDetail::Summary,
                false
            )
            .unwrap()
            .is_empty()
        );
    }

    #[test]
    fn later_step_start_overlays_current_starters_on_previous_state() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_test_connection(&dir.path().join("db.sqlite")).unwrap();
        seed_store_fixture(&conn);
        insert_assignment(&conn, "student", "base", None, None);
        let student = user(&conn, "student");

        let from_starters = get_workspace(
            &conn,
            &student,
            WorkspaceQuery {
                key: key("student", "base"),
                problem_id: "p1".to_owned(),
                requested_step: Some(2),
                file_state: WorkspaceFileState::StepStart as i32,
                include_contents: true,
                include_solution_files: false,
                ip_allowed: true,
            },
        )
        .unwrap();
        assert_eq!(from_starters.student_owned_files["answer.txt"], b"starter2");

        insert_commit(&conn, "student", "base", 1, true, &[("answer.txt", b"previous work")]);
        let from_commit = get_workspace(
            &conn,
            &student,
            WorkspaceQuery {
                key: key("student", "base"),
                problem_id: "p1".to_owned(),
                requested_step: Some(2),
                file_state: WorkspaceFileState::StepStart as i32,
                include_contents: true,
                include_solution_files: false,
                ip_allowed: true,
            },
        )
        .unwrap();
        assert_eq!(from_commit.student_owned_files["answer.txt"], b"starter2");
    }

    #[test]
    fn instructor_workspace_propagates_across_missing_slice_commits() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_test_connection(&dir.path().join("db.sqlite")).unwrap();
        seed_store_fixture(&conn);
        conn.execute(
            "INSERT INTO problem_sets SELECT 'slice3', 'Slice Three', '[]', 'slice2', problem_set_created_at, problem_set_updated_at FROM problem_sets WHERE problem_set_id = 'slice2'",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO problem_set_problems(problem_set_id, problem_id, problem_weight, first_step, last_step) VALUES ('slice3', 'p1', 1, 3, 3)",
            [],
        )
        .unwrap();
        for slice in ["slice1", "slice2", "slice3"] {
            insert_assignment(&conn, "teacher", slice, None, None);
        }

        // Only step one introduces this path; later slices must inherit its state.
        conn.execute(
            "DELETE FROM problem_step_files WHERE file_type = 'starter' AND step_number > 1",
            [],
        )
        .unwrap();
        let teacher = user(&conn, "teacher");
        let read = |file_state| {
            get_workspace(
                &conn,
                &teacher,
                WorkspaceQuery {
                    key: key("teacher", "slice3"),
                    problem_id: "p1".to_owned(),
                    requested_step: None,
                    file_state,
                    include_contents: true,
                    include_solution_files: false,
                    ip_allowed: true,
                },
            )
            .unwrap()
            .student_owned_files
        };
        assert_eq!(read(WorkspaceFileState::Current as i32)["answer.txt"], b"starter1");
        insert_commit(&conn, "teacher", "slice1", 1, true, &[("answer.txt", b"saved work")]);
        assert_eq!(read(WorkspaceFileState::Current as i32)["answer.txt"], b"saved work");
        assert_eq!(read(WorkspaceFileState::StepStart as i32)["answer.txt"], b"saved work");

        // Intervening starters replace inherited work even without a bridge commit.
        conn.execute(
            "INSERT INTO problem_step_files(problem_id, step_number, file_type, path, content) VALUES ('p1', 2, 'starter', 'answer.txt', ?)",
            params![b"intervening starter".as_slice()],
        )
        .unwrap();
        assert_eq!(read(WorkspaceFileState::Current as i32)["answer.txt"], b"intervening starter");
        conn.execute(
            "INSERT INTO problem_step_files(problem_id, step_number, file_type, path, content) VALUES ('p1', 3, 'starter', 'answer.txt', ?)",
            params![b"current starter".as_slice()],
        )
        .unwrap();
        assert_eq!(read(WorkspaceFileState::Current as i32)["answer.txt"], b"current starter");

        // An existing empty commit is authoritative; reads never fill storage gaps.
        insert_commit(&conn, "teacher", "slice2", 2, true, &[]);
        conn.execute(
            "DELETE FROM problem_step_files WHERE file_type = 'starter' AND step_number = 3",
            [],
        )
        .unwrap();
        assert!(read(WorkspaceFileState::Current as i32).is_empty());
        let saved_steps: i64 =
            conn.query_row("SELECT count(*) FROM commits", [], |row| row.get(0)).unwrap();
        assert_eq!(saved_steps, 2);
    }

    #[test]
    fn catalog_search_roles_see_unassigned_problem_sets() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_test_connection(&dir.path().join("db.sqlite")).unwrap();
        seed_store_fixture(&conn);
        conn.execute("INSERT INTO authors(user_id) VALUES ('author')", []).unwrap();

        for catalog_user in [user(&conn, "author"), user(&conn, "teacher")] {
            let results =
                search_problem_catalog(&conn, &catalog_user, &["Slice".to_owned()]).unwrap();

            assert_eq!(
                results.iter().map(|item| item.problem_set_id.as_str()).collect::<Vec<_>>(),
                vec!["slice1", "slice2"]
            );
        }
    }

    #[test]
    fn continuation_step_start_overlays_current_starters_on_previous_slice_commit() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_test_connection(&dir.path().join("db.sqlite")).unwrap();
        seed_store_fixture(&conn);
        insert_assignment(&conn, "student", "slice1", None, None);
        insert_assignment(&conn, "student", "slice2", None, None);
        insert_commit(&conn, "student", "slice1", 1, true, &[("answer.txt", b"previous passed")]);
        let student = user(&conn, "student");

        let start = get_workspace(
            &conn,
            &student,
            WorkspaceQuery {
                key: key("student", "slice2"),
                problem_id: "p1".to_owned(),
                requested_step: Some(2),
                file_state: WorkspaceFileState::StepStart as i32,
                include_contents: true,
                include_solution_files: false,
                ip_allowed: true,
            },
        )
        .unwrap();
        assert_eq!(start.student_owned_files["answer.txt"], b"starter2");

        let current = get_workspace(
            &conn,
            &student,
            WorkspaceQuery {
                key: key("student", "slice2"),
                problem_id: "p1".to_owned(),
                requested_step: None,
                file_state: WorkspaceFileState::Current as i32,
                include_contents: true,
                include_solution_files: false,
                ip_allowed: true,
            },
        )
        .unwrap();
        assert_eq!(current.step_number, 2);
    }

    #[test]
    fn assignment_scores_and_progress_are_scoped_to_problem_set_steps() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_test_connection(&dir.path().join("db.sqlite")).unwrap();
        seed_store_fixture(&conn);
        insert_assignment(&conn, "student", "base", None, None);
        insert_assignment(&conn, "student", "slice1", None, None);
        insert_commit(&conn, "student", "base", 1, true, &[("answer.txt", b"passed")]);
        insert_commit(&conn, "student", "base", 2, false, &[("answer.txt", b"partial")]);
        insert_commit(&conn, "student", "slice1", 1, true, &[("answer.txt", b"passed")]);
        let student = user(&conn, "student");

        let full = get_assignment(&conn, &student, &key("student", "base"), true, false).unwrap();
        assert_eq!(full.problems[0].current_step_number, 2);
        assert!(full.problems[0].last_step_number > full.problems[0].first_step_number);
        assert!(!full.problems[0].completed);
        assert_eq!(full.problems[0].step_note, "Step");
        let full_score = list_assignments(
            &conn,
            &student,
            &["Base".to_owned()],
            false,
            AssignmentDetail::Summary,
            true,
        )
        .unwrap()
        .pop()
        .unwrap()
        .assignment_score;
        assert_eq!(full_score, 0.35);
        assert_eq!(full.problems[0].problem_score, full_score);

        let slice =
            get_assignment(&conn, &student, &key("student", "slice1"), true, false).unwrap();
        assert_eq!(slice.problems[0].first_step_number, 1);
        assert_eq!(slice.problems[0].last_step_number, 1);
        assert_eq!(slice.problems[0].current_step_number, 1);
        assert!(slice.problems[0].completed);
        let slice_score = list_assignments(
            &conn,
            &student,
            &["Slice One".to_owned()],
            false,
            AssignmentDetail::Summary,
            true,
        )
        .unwrap()
        .pop()
        .unwrap()
        .assignment_score;
        assert_eq!(slice_score, 1.0);
        assert_eq!(slice.problems[0].problem_score, slice_score);
    }

    #[test]
    fn owner_revision_tracks_dependencies_and_saved_work() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_test_connection(&dir.path().join("db.sqlite")).unwrap();
        seed_store_fixture(&conn);
        insert_assignment(&conn, "student", "base", None, None);
        let revision = || {
            list_assignments(
                &conn,
                &user(&conn, "student"),
                &[],
                false,
                AssignmentDetail::Summary,
                true,
            )
            .unwrap()
            .remove(0)
            .sync_revision
            .unwrap()
        };
        let first = revision();
        assert_eq!(first, revision());
        save_problem_type_files(&conn, "python", &BTreeMap::new()).unwrap();
        let second = revision();
        assert_ne!(first, second);
        insert_commit(&conn, "student", "base", 1, true, &[("answer.txt", b"passed")]);
        assert_ne!(second, revision());
    }

    #[test]
    fn student_assignment_activity_uses_latest_saved_commit_for_each_assignment() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_test_connection(&dir.path().join("db.sqlite")).unwrap();
        seed_store_fixture(&conn);
        insert_assignment(&conn, "student", "base", None, None);
        insert_assignment(&conn, "student", "slice1", None, None);
        insert_commit(&conn, "student", "base", 1, true, &[("answer.txt", b"passed")]);
        insert_commit(&conn, "student", "base", 2, false, &[("answer.txt", b"partial")]);
        conn.execute_batch(
            "UPDATE commits SET commit_created_at = '2026-01-01 00:00:00',
                commit_updated_at = CASE step_number
                    WHEN 1 THEN '2026-01-02T00:00:00+00:00'
                    ELSE '2026-01-02 01:00:00'
                END;",
        )
        .unwrap();

        let rows = list_assignments(
            &conn,
            &user(&conn, "teacher"),
            &[],
            true,
            AssignmentDetail::Summary,
            true,
        )
        .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows[0].last_activity_at,
            crate::timeutil::timestamp_opt(Some("2026-01-02 01:00:00".to_owned())).unwrap()
        );
        assert!(rows[1].last_activity_at.is_none());
        assert!(rows[0].problems.is_empty());
        assert_eq!(rows[0].problem_ids.len(), 1);
        let details = list_assignments(
            &conn,
            &user(&conn, "student"),
            &[],
            false,
            AssignmentDetail::Problems,
            true,
        )
        .unwrap();
        let info =
            get_assignment(&conn, &user(&conn, "student"), &key("student", "base"), true, false)
                .unwrap();
        assert_eq!(details[0].problems, info.problems);
        assert_eq!(info.assignment_score, None);
        assert!(
            info.user_name.is_none()
                && info.user_login.is_none()
                && info.last_activity_at.is_none()
        );
        assert!(details[0].problems[0].steps.is_empty());
        assert!(info.sync_revision.is_some());
        assert_eq!(details[0].sync_revision, info.sync_revision);
        conn.execute("UPDATE commits SET score = 0 WHERE step_number = 2", []).unwrap();
        let rows = list_assignments(
            &conn,
            &user(&conn, "teacher"),
            &[],
            true,
            AssignmentDetail::SavedSteps,
            true,
        )
        .unwrap();
        let problem = &rows[0].problems[0];
        assert_eq!(problem.first_step_number, 1);
        assert_eq!(problem.problem_score, rows[0].assignment_score);
        assert_eq!(problem.steps.len(), 2);
        assert_eq!(problem.steps[0].score, Some(1.0));
        let step = &problem.steps[1];
        assert_eq!(step.step_number, 2);
        assert_eq!(step.step_note, "Step");
        assert_eq!(step.score, Some(0.0));
        assert_eq!(
            step.created_at,
            crate::timeutil::timestamp_opt(Some("2026-01-01 00:00:00".into())).unwrap()
        );
        assert_eq!(step.updated_at, rows[0].last_activity_at);
        assert!(rows[1].problems[0].steps.is_empty());
        assert_eq!(rows[1].problems[0].last_step_number, 1);

        // Older files-only commits stored a numeric zero without a report.
        conn.execute("UPDATE commits SET report_card = 'null' WHERE step_number = 2", []).unwrap();
        let legacy = list_assignments(
            &conn,
            &user(&conn, "teacher"),
            &[],
            true,
            AssignmentDetail::SavedSteps,
            true,
        )
        .unwrap();
        assert_eq!(legacy[0].problems[0].steps[1].score, None);
        assert_eq!(legacy[0].assignment_score, rows[0].assignment_score);
    }

    #[test]
    fn assignment_scores_weight_problems_after_steps_and_isolate_assignments() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_test_connection(&dir.path().join("db.sqlite")).unwrap();
        seed_store_fixture(&conn);
        insert_assignment(&conn, "student", "base", None, None);
        insert_assignment(&conn, "teacher", "base", None, None);
        insert_assignment(&conn, "student", "slice1", None, None);
        insert_commit(&conn, "student", "base", 1, true, &[("answer.txt", b"passed")]);
        insert_commit(&conn, "student", "base", 2, false, &[("answer.txt", b"partial")]);

        // A second problem has its own step denominator and contributes according
        // to its problem weight even when this assignment has no saved work for it.
        conn.execute_batch(
            "INSERT INTO problems SELECT 'p2', problem_note, problem_tags, problem_options,
                problem_created_at, problem_updated_at FROM problems WHERE problem_id = 'p1';
             INSERT INTO problem_steps VALUES ('p2', 1, 'python', 'Other step', 10);
             INSERT INTO problem_set_problems VALUES ('base', 'p2', 3, NULL, NULL);",
        )
        .unwrap();
        let score = |owner: &str, set: &str| {
            conn.query_row(
                "SELECT assignment_score FROM assignment_scores
                 WHERE user_id = ? AND course_id = 'c1' AND problem_set_id = ?",
                params![owner, set],
                |row| row.get::<_, f64>(0),
            )
            .unwrap()
        };
        assert!((score("student", "base") - 0.0875).abs() < 1e-12);
        assert_eq!(score("teacher", "base"), 0.0);
        assert_eq!(score("student", "slice1"), 0.0);

        // Reweighting authored material changes the live calculation without
        // requiring another student save or any stored-summary refresh.
        conn.execute(
            "UPDATE problem_set_problems SET problem_weight = 1
             WHERE problem_set_id = 'base' AND problem_id = 'p2'",
            [],
        )
        .unwrap();
        assert!((score("student", "base") - 0.175).abs() < 1e-12);
    }

    #[test]
    fn progress_requires_both_passing_report_and_full_score() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_test_connection(&dir.path().join("db.sqlite")).unwrap();
        seed_store_fixture(&conn);
        insert_assignment(&conn, "student", "base", None, None);
        insert_commit(&conn, "student", "base", 1, true, &[("answer.txt", b"passed")]);
        let student = user(&conn, "student");

        // A full numeric score alone cannot advance the current step. A passing
        // report alone also cannot advance it when the numeric score is partial.
        for (report, score, expected_step) in [
            (r#"{"passed":false}"#, Some(1.0), 1),
            (r#"{"passed":true}"#, Some(0.5), 1),
            (r#"{"passed":true}"#, None, 1),
            (r#"{"passed":true}"#, Some(1.0), 2),
        ] {
            conn.execute("UPDATE commits SET report_card = ?, score = ?", params![report, score])
                .unwrap();
            let assignment =
                get_assignment(&conn, &student, &key("student", "base"), true, false).unwrap();
            assert_eq!(assignment.problems[0].current_step_number, expected_step);
            assert!(!assignment.problems[0].completed);
        }
    }

    fn status_by_problem_set(items: &[AssignmentListItem]) -> BTreeMap<String, i32> {
        items
            .iter()
            .map(|item| {
                (item.assignment.as_ref().unwrap().problem_set_id.clone(), item.download_status)
            })
            .collect()
    }

    fn seed_store_fixture(conn: &Connection) {
        save_problem_type(
            conn,
            "python",
            "python:latest",
            &BTreeMap::from([(
                "grade".to_owned(),
                ProblemTypeAction {
                    command: "pytest".to_owned(),
                    parser: "xunit".to_owned(),
                    max_cpu: 10,
                    max_fd: 20,
                    max_file_size: 30,
                    max_memory: 40,
                    max_threads: 2,
                },
            )]),
        )
        .unwrap();
        save_problem_type_files(
            conn,
            "python",
            &BTreeMap::from([
                ("runner.py".to_owned(), b"runner".to_vec()),
                ("helper.txt".to_owned(), b"type-helper".to_vec()),
            ]),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO problems(problem_id, problem_note, problem_tags, problem_options, problem_created_at, problem_updated_at)
             VALUES ('p1', 'Problem', '[]', '[]', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();
        for (step, weight, regular, starter, solution) in [
            (1, 1, b"tests1".as_slice(), b"starter1".as_slice(), b"solution1".as_slice()),
            (2, 3, b"tests2".as_slice(), b"starter2".as_slice(), b"solution2".as_slice()),
            (3, 1, b"tests3".as_slice(), b"starter3".as_slice(), b"solution3".as_slice()),
        ] {
            conn.execute(
                "INSERT INTO problem_steps(problem_id, step_number, problem_type, step_note, step_weight)
                 VALUES ('p1', ?, 'python', 'Step', ?)",
                params![step, weight],
            )
            .unwrap();
            for (kind, path, content) in [
                ("regular", "tests.py", regular),
                ("regular", "helper.txt", b"regular-helper".as_slice()),
                ("starter", "answer.txt", starter),
                ("solution", "answer.txt", solution),
            ] {
                conn.execute(
                    "INSERT INTO problem_step_files(problem_id, step_number, file_type, path, content)
                     VALUES ('p1', ?, ?, ?, ?)",
                    params![step, kind, path, content],
                )
                .unwrap();
            }
        }
        for (pset, note, continues, first, last) in [
            ("base", "Base", None, None, None),
            ("future", "Future", None, None, None),
            ("locked", "Locked", None, None, None),
            ("slice1", "Slice One", None, Some(1), Some(1)),
            ("slice2", "Slice Two", Some("slice1"), Some(2), Some(2)),
        ] {
            conn.execute(
                "INSERT INTO problem_sets(problem_set_id, problem_set_note, problem_set_tags, continues_problem_set_id, problem_set_created_at, problem_set_updated_at)
                 VALUES (?, ?, '[]', ?, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                params![pset, note, continues],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO problem_set_problems(problem_set_id, problem_id, problem_weight, first_step, last_step)
                 VALUES (?, 'p1', 1, ?, ?)",
                params![pset, first, last],
            )
            .unwrap();
        }
        for (user_id, name, login, roles) in [
            ("student", "Student", "student", "Learner"),
            ("teacher", "Teacher", "teacher", "Instructor"),
            ("author", "Author", "author", "Learner"),
        ] {
            conn.execute(
                "INSERT INTO users(user_id, user_name, user_login) VALUES (?, ?, ?)",
                params![user_id, name, login],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO courses(course_id, course_name) VALUES ('c1', 'Course')
                 ON CONFLICT(course_id) DO NOTHING",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO user_courses(user_id, course_id, course_roles) VALUES (?, 'c1', ?)",
                params![user_id, roles],
            )
            .unwrap();
        }
    }

    fn insert_assignment(
        conn: &Connection,
        user_id: &str,
        problem_set_id: &str,
        unlock_at: Option<chrono::DateTime<Utc>>,
        lock_at: Option<chrono::DateTime<Utc>>,
    ) {
        conn.execute(
            "INSERT INTO assignments(user_id, course_id, problem_set_id, assignment_title, restricted, grade_id, outcome_url, outcome_ext_accepted, consumer_key, unlock_at, lock_at)
             VALUES (?, 'c1', ?, ?, 0, ?, 'https://lms.example/outcome', 'text', 'consumer', ?, ?)",
            params![
                user_id,
                problem_set_id,
                format!("Assignment {problem_set_id}"),
                format!("{user_id}-{problem_set_id}"),
                unlock_at.map(db_time),
                lock_at.map(db_time),
            ],
        )
        .unwrap();
    }

    fn insert_commit(
        conn: &Connection,
        user_id: &str,
        problem_set_id: &str,
        step: i64,
        passed: bool,
        files: &[(&str, &[u8])],
    ) {
        let commit = Commit {
            assignment: Some(key(user_id, problem_set_id)),
            problem_id: "p1".to_owned(),
            step,
            action: "grade".to_owned(),
            note: "commit".to_owned(),
            score: if passed { 1.0 } else { 0.25 },
            report_card: Some(ReportCard {
                passed,
                note: "report".to_owned(),
                duration: None,
                results: Vec::new(),
            }),
            files: files
                .iter()
                .map(|(path, content)| ((*path).to_owned(), (*content).to_vec()))
                .collect(),
            ..Commit::default()
        };
        save_local_grade(
            conn,
            &user(conn, user_id),
            RuntimeBundle { commit: Some(commit), ..RuntimeBundle::default() },
            true,
        )
        .unwrap();
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(1) FROM commits WHERE user_id = ? AND problem_set_id = ? AND step_number = ?",
                params![user_id, problem_set_id, step],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
            1
        );
        assert_eq!(CommitSaveStatus::Saved as i32, 0);
    }

    fn user(conn: &Connection, user_id: &str) -> UserRow {
        load_user_by_id(conn, user_id).unwrap()
    }

    fn key(user_id: &str, problem_set_id: &str) -> AssignmentKey {
        AssignmentKey {
            user_id: user_id.to_owned(),
            course_id: "c1".to_owned(),
            problem_set_id: problem_set_id.to_owned(),
        }
    }
}
