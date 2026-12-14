use crate::assignment::sync_completed;
use crate::automatic_git::{Event, Snapshot};
use crate::client::Session;
use crate::config::{
    ApiTrace, DotFile, ProblemInfo, abbreviate_home, assignment_key_from_ref, find_dotfile,
    load_config, save_dotfile,
};
use crate::daycare::{commit_passed, run_assignment_action};
use crate::error::{Result, fail};
use crate::files::{
    clean_relative_path, clean_workspace_tree, update_files, workspace_file_map,
    workspace_official_paths,
};
use crate::proto::codegrinder::{
    AssignmentKey, Commit, CommitSaveStatus, GetWorkspaceResponse, RunAssignmentActionRequest,
    SaveWorkspaceCommitResponse, WorkspaceFileState,
};
use crate::transcript::dump_transcript;
use prost_types::Timestamp;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug)]
pub struct StudentCommandContext {
    pub workspace: GetWorkspaceResponse,
    pub commit: Commit,
    pub dotfile: DotFile,
    pub problem_info: ProblemInfo,
    pub problem_dir: PathBuf,
    pub current_paths: BTreeSet<String>,
}

impl StudentCommandContext {
    fn record(&self, session: &Session, event: Event<'_>) {
        Snapshot {
            dir: &self.problem_dir,
            problem: &self.problem_info.problem_id,
            step: self.problem_info.step,
            paths: &self.current_paths,
            removed: &BTreeSet::new(),
        }
        .record(session.config.automatic_git, &session.user.user_name, event);
    }
}

pub async fn sync_problem(
    dir: &Path,
    workspace: GetWorkspaceResponse,
    save: impl AsyncFnOnce(Commit) -> Result<SaveWorkspaceCommitResponse>,
) -> Result<(String, BTreeSet<String>, BTreeSet<String>)> {
    let official = workspace_official_paths(&workspace)?;
    for name in &official {
        let path = dir.join(name);
        if path.ancestors().take_while(|p| *p != dir).any(Path::is_symlink) {
            return fail(format!("{}: linked workspace file {name}", abbreviate_home(dir)));
        }
    }
    let updated = update_files(dir, &workspace.system_owned_files, None, false)?;
    let mut students = workspace.student_owned_files;
    let paths = students.keys().cloned().collect::<Vec<_>>();
    let mut commit = build_commit_from_disk(
        dir,
        &paths,
        &students,
        workspace.assignment.unwrap_or_default(),
        &workspace.problem_id,
        workspace.step_number,
    )?;
    let mut fields = Vec::new();
    if commit.files != students {
        commit.note = "grind sync".to_owned();
        let result = save(commit).await?;
        if result.save_status != CommitSaveStatus::Saved as i32 {
            return fail(format!("{}: server declined save", abbreviate_home(dir)));
        }
        fields.push("saved to server".to_owned());
    }
    if !updated.is_empty() {
        fields.push(format!("updated {}", updated.join(", ")));
    }
    students.retain(|name, _| !dir.join(name).exists());
    let restored = update_files(dir, &students, None, false)?;
    if !restored.is_empty() {
        fields.push(format!("restored {}", restored.join(", ")));
    }
    let cleanup = clean_workspace_tree(dir, &official)?;
    if cleanup.changed {
        fields.push("deleted extra files".to_owned());
    }
    Ok((fields.join("; "), official, cleanup.removed))
}

pub async fn command_grade(extra: Vec<String>, trace: ApiTrace) -> Result<()> {
    if !extra.is_empty() {
        fail("usage: grind grade")?;
    }
    let mut session = connect(trace).await?;
    let mut student = gather_student_context(&mut session, Path::new(".")).await?;
    println!(
        "submitting {} step {} for grading",
        student.workspace.problem_id, student.commit.step
    );
    let saved = run_assignment_action(
        &mut session,
        action_request(&student, "grade", "grind grade"),
        Path::new(""),
        false,
    )
    .await?;
    let saved_commit = saved
        .grade
        .as_ref()
        .ok_or_else(|| crate::error::CliError::Message("server returned no grade".to_owned()))?;
    let passed = commit_passed(saved_commit);
    student.record(&session, Event::Grade(passed));
    if passed {
        println!("step {} passed", saved_commit.step);
        if student.workspace.step_number >= student.workspace.last_step_number {
            println!("you have completed all steps for this problem");
            if saved.save_status == CommitSaveStatus::Saved as i32
                && let Err(error) = sync_completed(&mut session, &student.dotfile).await
            {
                eprintln!("warning: grade saved, but assignment sync failed: {error}");
            }
        } else {
            let next_step_number = student.workspace.step_number + 1;
            println!("moving to step {next_step_number}");
            let assignment = student.commit.assignment.clone().unwrap_or_default();
            let next_workspace = session
                .get_workspace(
                    assignment,
                    student.workspace.problem_id.clone(),
                    next_step_number,
                    WorkspaceFileState::Current,
                    true,
                    false,
                )
                .await?;
            let mut files = workspace_file_map(&next_workspace.system_owned_files)?;
            files.extend(workspace_file_map(&next_workspace.student_owned_files)?);
            let removed = student
                .current_paths
                .iter()
                .filter(|p| !files.contains_key(*p) && student.problem_dir.join(p).is_file())
                .cloned()
                .collect();
            update_files(&student.problem_dir, &files, Some(&student.current_paths), false)?;
            student.problem_info.step = next_step_number;
            update_dotfile_problem(&mut student.dotfile, &student.problem_info);
            save_dotfile(&student.dotfile)?;
            Snapshot {
                dir: &student.problem_dir,
                problem: &student.problem_info.problem_id,
                step: next_step_number,
                paths: &files.into_keys().collect(),
                removed: &removed,
            }
            .record(
                session.config.automatic_git,
                &session.user.user_name,
                Event::Start,
            );
        }
    } else {
        println!("  solution for step {} failed", saved_commit.step);
        if let Some(report_card) = &saved_commit.report_card {
            println!("  ReportCard: {}", report_card.note);
        }
        let transcript = dump_transcript(saved_commit);
        print!("{transcript}");
        if !transcript.is_empty() && !transcript.ends_with('\n') && !transcript.ends_with('\r') {
            println!();
        }
    }
    if saved.locked_for_lms && saved.save_status == CommitSaveStatus::Saved as i32 {
        println!("grade was not posted to the LMS because the assignment is locked");
    }
    Ok(())
}

pub async fn command_action(action_args: Vec<String>, trace: ApiTrace) -> Result<()> {
    if action_args.len() > 1 {
        fail("usage: grind action [action]")?;
    }
    let action = action_args.first().cloned().unwrap_or_default();
    if action == "grade" {
        let program = crate::config::program_name();
        fail(format!(
            "'{program} action' is for testing code, not for grading\n  to submit your code for grading, use '{program} grade'"
        ))?;
    }
    let mut session = connect(trace).await?;
    let student = gather_student_context(&mut session, Path::new(".")).await?;
    let non_grade_actions = student
        .workspace
        .actions
        .iter()
        .filter(|name| *name != "grade")
        .cloned()
        .collect::<Vec<_>>();
    if !student.workspace.actions.contains(&action) {
        println!("available actions for this step:");
        for name in non_grade_actions {
            println!("   {name}");
        }
        let program = crate::config::program_name();
        fail(format!("use '{program} action [action]' to initiate an action"))?;
    }
    println!("starting action for {} step {}", student.workspace.problem_id, student.commit.step);
    run_assignment_action(
        &mut session,
        action_request(&student, &action, &format!("grind action {action}")),
        Path::new("."),
        true,
    )
    .await?;
    student.record(&session, Event::Action(&action));
    Ok(())
}

pub async fn command_reset(reset_args: Vec<String>, trace: ApiTrace) -> Result<()> {
    let mut session = connect(trace).await?;
    let (dotfile, problem_dir, problem_id, info) = resolve_student_problem(Path::new("."))?;
    let workspace = session
        .get_workspace(
            assignment_key_from_ref(&dotfile.assignment),
            problem_id,
            info.step,
            WorkspaceFileState::StepStart,
            true,
            false,
        )
        .await?;
    let expected_student = workspace_file_map(&workspace.student_owned_files)?;
    let student_paths = expected_student.keys().cloned().collect::<Vec<_>>();
    let exact_matches = student_paths
        .iter()
        .map(|path| (path.clone(), BTreeSet::from([path.clone()])))
        .collect::<BTreeMap<_, _>>();
    let mut basename_matches: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for path in &student_paths {
        if let Some(name) = Path::new(path).file_name() {
            basename_matches
                .entry(name.to_string_lossy().to_string())
                .or_default()
                .insert(path.clone());
        }
    }
    let mut requested_paths = BTreeSet::new();
    for requested in &reset_args {
        let matches = reset_matches(requested, &exact_matches, &basename_matches);
        if matches.is_empty() {
            fail(format!(
                "no file matching {requested:?} in the list of student files for this step"
            ))?;
        }
        requested_paths.extend(matches);
    }
    let mut files = workspace_file_map(&workspace.system_owned_files)?;
    files.extend(expected_student.clone());
    let mut modified_paths = BTreeSet::new();
    for (path, expected) in &expected_student {
        let local_path = problem_dir.join(clean_relative_path(path)?.as_path());
        if !local_path.exists() || fs::read(local_path)? != *expected {
            modified_paths.insert(path.clone());
        }
    }
    for path in modified_paths.difference(&requested_paths) {
        println!("file {path} has been modified");
        files.remove(path);
    }
    if !update_files(&problem_dir, &files, None, true)?.is_empty() {
        Snapshot {
            dir: &problem_dir,
            problem: &info.problem_id,
            step: info.step,
            paths: &workspace_official_paths(&workspace)?,
            removed: &BTreeSet::new(),
        }
        .record(session.config.automatic_git, &session.user.user_name, Event::Reset);
    }
    if modified_paths.is_empty() {
        println!("no student files have been modified since the beginning of this step");
    }
    Ok(())
}

pub fn resolve_student_problem(start: &Path) -> Result<(DotFile, PathBuf, String, ProblemInfo)> {
    let (dotfile, problem_set_dir, maybe_problem_dir) = find_dotfile(start)?;
    let (unique, problem_dir) = if dotfile.problems.len() == 1 {
        let unique = dotfile.problems.keys().next().cloned().unwrap_or_default();
        (unique, problem_set_dir)
    } else {
        let problem_dir = maybe_problem_dir.ok_or_else(|| {
            crate::error::CliError::Message(
                "you must run this from within a specific problem directory".to_string(),
            )
        })?;
        let unique = problem_dir
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        (unique, problem_dir)
    };
    let info = dotfile.problems.get(&unique).cloned().ok_or_else(|| {
        crate::error::CliError::Message(format!(
            "unable to recognize the problem based on the directory name of {unique:?}"
        ))
    })?;
    Ok((dotfile, problem_dir, info.problem_id.clone(), info))
}

pub async fn gather_student_context(
    session: &mut Session,
    start: &Path,
) -> Result<StudentCommandContext> {
    let (dotfile, problem_dir, problem_id, info) = resolve_student_problem(start)?;
    let workspace = session
        .get_workspace(
            assignment_key_from_ref(&dotfile.assignment),
            problem_id,
            info.step,
            WorkspaceFileState::Current,
            true,
            false,
        )
        .await?;
    let system_files = workspace_file_map(&workspace.system_owned_files)?;
    update_files(&problem_dir, &system_files, None, true)?;
    let student_owned_paths = workspace
        .student_owned_files
        .keys()
        .map(|path| clean_relative_path(path).map(|clean| clean.as_posix()))
        .collect::<Result<Vec<_>>>()?;
    let commit = build_commit_from_disk(
        &problem_dir,
        &student_owned_paths,
        &BTreeMap::new(),
        workspace.assignment.clone().unwrap_or_default(),
        &workspace.problem_id,
        workspace.step_number,
    )?;
    let current_paths = workspace_official_paths(&workspace)?;
    Ok(StudentCommandContext {
        workspace,
        commit,
        dotfile,
        problem_info: info,
        problem_dir,
        current_paths,
    })
}

pub fn build_commit_from_disk(
    problem_dir: &Path,
    student_owned_paths: &[String],
    fallback_student_files: &BTreeMap<String, Vec<u8>>,
    assignment: AssignmentKey,
    problem_id: &str,
    step_number: i64,
) -> Result<Commit> {
    let mut files = BTreeMap::new();
    let mut missing = Vec::new();
    for name in student_owned_paths {
        let relative = clean_relative_path(name)?;
        let path = problem_dir.join(relative.as_path());
        if !path.exists() {
            if let Some(content) = fallback_student_files.get(name) {
                files.insert(relative.as_posix(), content.clone());
            } else {
                missing.push(name.clone());
            }
            continue;
        }
        files.insert(relative.as_posix(), fs::read(path)?);
    }
    if !missing.is_empty() {
        let mut lines = vec!["did not find all the expected files".to_string()];
        lines.extend(missing.into_iter().map(|name| format!("  {name} not found")));
        lines.push("all expected files must be present".to_string());
        fail(lines.join("\n"))?;
    }
    let now = timestamp_now()?;
    Ok(Commit {
        id: 0,
        assignment: Some(assignment),
        problem_id: problem_id.to_string(),
        step: step_number,
        files,
        created_at: Some(now),
        updated_at: Some(now),
        ..Commit::default()
    })
}

fn action_request(
    student: &StudentCommandContext,
    action: &str,
    note: &str,
) -> RunAssignmentActionRequest {
    RunAssignmentActionRequest {
        assignment: student.commit.assignment.clone(),
        problem_id: student.commit.problem_id.clone(),
        step: student.commit.step,
        files: student.commit.files.clone(),
        action: action.to_owned(),
        note: note.to_owned(),
    }
}

fn reset_matches(
    requested: &str,
    exact_matches: &BTreeMap<String, BTreeSet<String>>,
    basename_matches: &BTreeMap<String, BTreeSet<String>>,
) -> BTreeSet<String> {
    let clean = Path::new(requested).to_string_lossy().to_string();
    if Path::new(&clean).file_name().is_some_and(|name| name == clean.as_str()) {
        basename_matches
            .get(&clean)
            .or_else(|| exact_matches.get(&clean))
            .cloned()
            .unwrap_or_default()
    } else {
        exact_matches.get(&clean).cloned().unwrap_or_default()
    }
}

fn update_dotfile_problem(dotfile: &mut DotFile, info: &ProblemInfo) {
    if let Some(value) =
        dotfile.problems.values_mut().find(|value| value.problem_id == info.problem_id)
    {
        value.step = info.step;
    }
}

fn timestamp_now() -> Result<Timestamp> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| crate::error::CliError::Message(error.to_string()))?;
    Ok(Timestamp { seconds: now.as_secs() as i64, nanos: now.subsec_nanos() as i32 })
}

async fn connect(trace: ApiTrace) -> Result<Session> {
    let mut config = load_config()?;
    config.trace = trace;
    Session::connect(config, trace).await
}

#[cfg(test)]
mod tests {
    use super::sync_problem;
    use crate::proto::codegrinder::{
        CommitSaveStatus, GetWorkspaceResponse, SaveWorkspaceCommitResponse,
    };
    use std::collections::BTreeMap;
    use std::fs;
    use tempfile::tempdir;

    #[tokio::test]
    async fn sync_reports_only_changes_and_skips_redundant_saves() {
        let root = tempdir().unwrap();
        let dir = root.path();
        let mut workspace = GetWorkspaceResponse {
            system_owned_files: BTreeMap::from([
                ("Makefile".into(), vec![1]),
                ("test".into(), vec![2]),
            ]),
            student_owned_files: BTreeMap::from([("a".into(), vec![3]), ("b".into(), vec![4])]),
            ..Default::default()
        };
        fs::write(dir.join("a"), [5]).unwrap();
        fs::write(dir.join("test"), [0]).unwrap();
        fs::create_dir(dir.join("empty")).unwrap();
        let (report, _, _) = sync_problem(dir, workspace.clone(), async |commit| {
            assert_eq!(commit.files["a"], [5]);
            assert_eq!(commit.files["b"], [4]);
            assert_eq!(commit.files.len(), 2);
            assert_eq!(commit.note, "grind sync");
            assert!(commit.action.is_empty());
            Ok(SaveWorkspaceCommitResponse {
                save_status: CommitSaveStatus::Saved as i32,
                ..Default::default()
            })
        })
        .await
        .unwrap();
        assert_eq!(
            report,
            "saved to server; updated Makefile, test; restored b; deleted extra files"
        );
        assert_eq!(fs::read(dir.join("b")).unwrap(), [4]);
        workspace.student_owned_files.insert("a".into(), vec![5]);
        let (report, _, _) =
            sync_problem(dir, workspace.clone(), async |_| panic!("redundant save")).await.unwrap();
        assert!(report.is_empty());
        fs::remove_file(dir.join("a")).unwrap();
        let (report, _, _) =
            sync_problem(dir, workspace, async |_| panic!("restore saved")).await.unwrap();
        assert_eq!(report, "restored a");
    }
}
