use crate::automatic_git::{Event, Snapshot};
use crate::client::Session;
use crate::config::{
    ApiTrace, DotFile, ProblemInfo, abbreviate_home, assignment_ref_from_key, load_config,
    load_dotfile, save_dotfile,
};
use crate::error::{Result, fail};
use crate::files::{update_files, workspace_file_map};
use crate::presentation::{
    assignment_directory, assignment_label, course_directory, print_assignment_list,
    sorted_assignment_items,
};
use crate::proto::codegrinder::{
    AssignmentDownloadStatus, AssignmentKey, AssignmentListItem, AssignmentListProblem,
    AssignmentProblemProgress, GetAssignmentResponse, WorkspaceFileState,
};
use crate::student::sync_problem;
use crate::workspace_checks::check_workspace;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use tempfile::Builder;

pub async fn command_list(extra: Vec<String>, trace: ApiTrace) -> Result<()> {
    if !extra.is_empty() {
        fail("usage: grind list")?;
    }
    let mut config = load_config()?;
    config.trace = trace;
    let mut session = Session::connect(config, trace).await?;
    let items = sorted_assignment_items(session.list_assignments(Vec::new(), false).await?.items);
    if items.is_empty() {
        fail(
            "no assignments found\nyou must start each assignment through Canvas before you can access it here",
        )?;
    }
    print_assignment_list(&items, &session.config.workspace_root);
    Ok(())
}

pub async fn command_sync(extra: Vec<String>, trace: ApiTrace) -> Result<()> {
    if !extra.is_empty() {
        fail("usage: grind sync")?;
    }
    let mut config = load_config()?;
    config.trace = trace;
    let mut session = Session::connect(config, trace).await?;
    let root_dir = session.config.workspace_root.clone();
    let items = sorted_assignment_items(session.list_assignments(Vec::new(), false).await?.items);
    for item in &items {
        let Some(assignment) = item.assignment.clone() else {
            continue;
        };
        if assignment.user_id != session.user.user_id {
            continue;
        }
        match item.download_status() {
            AssignmentDownloadStatus::Available => {}
            AssignmentDownloadStatus::PrereqNotReady => {
                let label = format!(
                    "{}/{}",
                    course_directory(&item.course_name),
                    assignment.problem_set_id
                );
                eprintln!(
                    "warning: assignment {label} is waiting for {}; skipping",
                    item.prerequisite_problem_set_id
                );
                continue;
            }
            _ => continue,
        }
        let target_dir =
            assignment_directory(&root_dir, &item.course_name, &assignment.problem_set_id);
        let pretty_full = abbreviate_home(&target_dir);
        let info = session.get_assignment(assignment).await?;
        if !target_dir.try_exists()? {
            let downloaded =
                download_assignment_summary(&mut session, &info, &target_dir, &pretty_full).await?;
            println!("{pretty_full}: downloaded new problem set");
            for (problem, paths) in info.problems.iter().zip(downloaded) {
                Snapshot {
                    dir: &problem_directory(&target_dir, &info, &problem.problem_id),
                    problem: &problem.problem_id,
                    step: problem.current_step_number,
                    paths: &paths,
                    removed: &BTreeSet::new(),
                }
                .record(
                    session.config.automatic_git,
                    &session.user.user_name,
                    Event::Download(&target_dir),
                );
            }
            continue;
        }
        if let Some(warning) = existing_assignment_warning(item, &target_dir, Some(&info)) {
            eprintln!("{warning}");
            continue;
        }
        let key = validate_assignment_summary(&info)?;
        for problem in &info.problems {
            let dir = problem_directory(&target_dir, &info, &problem.problem_id);
            if target_dir.is_symlink() || dir.is_symlink() {
                eprintln!("warning: {} is a linked workspace; skipping", abbreviate_home(&dir));
                continue;
            }
            let workspace = session
                .get_workspace(
                    key.clone(),
                    problem.problem_id.clone(),
                    problem.current_step_number,
                    WorkspaceFileState::Current,
                    true,
                    false,
                )
                .await?;
            let (report, paths, removed) = sync_problem(&dir, workspace, async |commit| {
                session.save_workspace_commit(commit).await
            })
            .await?;
            if !report.is_empty() {
                println!("{}: {report}", abbreviate_home(&dir));
            }
            Snapshot {
                dir: &dir,
                problem: &problem.problem_id,
                step: problem.current_step_number,
                paths: &paths,
                removed: &removed,
            }
            .record(session.config.automatic_git, &session.user.user_name, Event::Sync);
        }
    }
    check_workspace(&root_dir, &items, &session.user.user_id);
    Ok(())
}

fn problem_directory(root: &Path, info: &GetAssignmentResponse, id: &str) -> PathBuf {
    if info.problems.len() == 1 { root.to_path_buf() } else { root.join(id) }
}

pub async fn download_assignment_to_root(
    session: &mut Session,
    assignment: AssignmentKey,
    root_dir: &Path,
    pretty_root: &str,
) -> Result<PathBuf> {
    let info = session.get_assignment(assignment).await?;
    let assignment = assignment_key_from_summary(&info)?;
    let target_dir = assignment_directory(root_dir, &info.course_name, &assignment.problem_set_id);
    let pretty_full = abbreviate_home(
        &PathBuf::from(pretty_root)
            .join(course_directory(&info.course_name))
            .join(&assignment.problem_set_id),
    );
    if target_dir.exists() {
        fail(format!(
            "directory {pretty_full} already exists\ndelete it first if you want to re-download the assignment"
        ))?;
    }
    download_assignment_summary(session, &info, &target_dir, &pretty_full).await?;
    Ok(target_dir)
}

pub async fn download_assignment_summary(
    session: &mut Session,
    info: &GetAssignmentResponse,
    root_dir: &Path,
    pretty_full: &str,
) -> Result<Vec<BTreeSet<String>>> {
    validate_assignment_summary(info)?;
    match info.download_status() {
        AssignmentDownloadStatus::Available => {}
        AssignmentDownloadStatus::PrereqNotReady => {
            fail(format!("assignment {pretty_full} prerequisite is not ready"))?
        }
        _ => fail(format!("assignment {pretty_full} is not open yet"))?,
    }
    let parent = root_dir.parent().ok_or_else(|| {
        crate::error::CliError::Message(format!("invalid assignment path {}", root_dir.display()))
    })?;
    fs::create_dir_all(parent)?;
    let staging = Builder::new()
        .prefix(&format!(".{}.", root_dir.file_name().unwrap_or_default().to_string_lossy()))
        .tempdir_in(parent)?;
    let staging_path = staging.path().to_path_buf();
    let downloaded = unpack_assignment(session, info, &staging_path).await?;
    if root_dir.exists() {
        fail(format!(
            "directory {pretty_full} already exists\ndelete it first if you want to re-download the assignment"
        ))?;
    }
    fs::rename(&staging_path, root_dir)?;
    let _kept = staging.keep();
    Ok(downloaded)
}

async fn unpack_assignment(
    session: &mut Session,
    info: &GetAssignmentResponse,
    root_dir: &Path,
) -> Result<Vec<BTreeSet<String>>> {
    let mut downloaded = Vec::new();
    let mut infos = BTreeMap::new();
    let assignment = assignment_key_from_summary(info)?.clone();
    for problem in &info.problems {
        let problem_id = problem.problem_id.clone();
        let target = problem_directory(root_dir, info, &problem_id);
        let workspace = session
            .get_workspace(
                assignment.clone(),
                problem_id.clone(),
                problem.current_step_number,
                WorkspaceFileState::Current,
                true,
                false,
            )
            .await?;
        let mut files = workspace_file_map(&workspace.system_owned_files)?;
        files.extend(workspace_file_map(&workspace.student_owned_files)?);
        update_files(&target, &files, None, false)?;
        downloaded.push(files.into_keys().collect());
        infos.insert(
            problem_id.clone(),
            ProblemInfo { problem_id, step: problem.current_step_number },
        );
    }
    save_dotfile(&DotFile {
        assignment: assignment_ref_from_key(&assignment),
        problems: infos,
        path: root_dir.join(".grind"),
    })?;
    Ok(downloaded)
}

fn assignment_key_from_summary(info: &GetAssignmentResponse) -> Result<&AssignmentKey> {
    info.assignment.as_ref().ok_or_else(|| {
        crate::error::CliError::Message(
            "server returned assignment summary without an assignment key".to_string(),
        )
    })
}

fn validate_assignment_summary(info: &GetAssignmentResponse) -> Result<&AssignmentKey> {
    let assignment = assignment_key_from_summary(info)?;
    if info.problems.is_empty() {
        return fail(format!(
            "server returned assignment {}/{} without any problems",
            info.course_name, assignment.problem_set_id
        ));
    }
    for problem in &info.problems {
        let mut parts = Path::new(&problem.problem_id).components();
        if !matches!(parts.next(), Some(Component::Normal(id)) if id == problem.problem_id.as_str() && id != ".git")
        {
            return fail(format!("invalid problem directory {:?}", problem.problem_id));
        }
    }
    Ok(assignment)
}

pub fn existing_assignment_warning(
    item: &AssignmentListItem,
    target_dir: &Path,
    info: Option<&GetAssignmentResponse>,
) -> Option<String> {
    let assignment = item.assignment.as_ref()?;
    let label = assignment_label(&item.course_name, &assignment.problem_set_id);
    let dotfile_path = target_dir.join(".grind");
    if !dotfile_path.exists() {
        return Some(format!(
            "warning: assignment {label} directory exists but has no .grind metadata; skipping"
        ));
    }
    let dotfile = match load_dotfile(&dotfile_path) {
        Ok(dotfile) => dotfile,
        Err(_) => {
            return Some(format!(
                "warning: assignment {label} has invalid .grind metadata; skipping"
            ));
        }
    };
    if !dotfile_matches_assignment(&dotfile, assignment) {
        return Some(format!(
            "warning: assignment {label} directory belongs to a different assignment; skipping"
        ));
    }
    if let Some(info) = info {
        if !dotfile_matches_assignment_summary(&dotfile, info) {
            return Some(format!(
                "warning: assignment {label} has different problem metadata; skipping"
            ));
        }
    } else if !dotfile_matches_problems(&dotfile, &item.problems) {
        return Some(format!(
            "warning: assignment {label} has different problem metadata; skipping"
        ));
    }
    None
}

fn dotfile_matches_assignment(dotfile: &DotFile, assignment: &AssignmentKey) -> bool {
    dotfile.assignment.user_id == assignment.user_id
        && dotfile.assignment.course_id == assignment.course_id
        && dotfile.assignment.problem_set_id == assignment.problem_set_id
}

fn dotfile_matches_problems(dotfile: &DotFile, problems: &[AssignmentListProblem]) -> bool {
    let actual = dotfile.problems.keys().cloned().collect::<std::collections::BTreeSet<_>>();
    let expected = problems
        .iter()
        .map(|problem| problem.problem_id.clone())
        .collect::<std::collections::BTreeSet<_>>();
    actual == expected
}

fn dotfile_matches_assignment_summary(dotfile: &DotFile, info: &GetAssignmentResponse) -> bool {
    let expected = info
        .problems
        .iter()
        .map(|problem: &AssignmentProblemProgress| {
            (
                problem.problem_id.clone(),
                ProblemInfo {
                    problem_id: problem.problem_id.clone(),
                    step: problem.current_step_number,
                },
            )
        })
        .collect::<BTreeMap<_, _>>();
    dotfile.problems == expected
}

#[cfg(test)]
mod tests {
    use super::validate_assignment_summary;
    use crate::proto::codegrinder::{
        AssignmentKey, AssignmentProblemProgress, GetAssignmentResponse,
    };

    #[test]
    fn assignment_summary_validation_rejects_missing_assignment_key() {
        let info = GetAssignmentResponse {
            problems: vec![AssignmentProblemProgress {
                problem_id: "p1".to_string(),
                current_step_number: 1,
                ..AssignmentProblemProgress::default()
            }],
            ..GetAssignmentResponse::default()
        };

        assert!(validate_assignment_summary(&info).is_err());
    }

    #[test]
    fn assignment_summary_validation_rejects_empty_problem_list() {
        let info = GetAssignmentResponse {
            assignment: Some(AssignmentKey {
                user_id: "u1".to_string(),
                course_id: "c1".to_string(),
                problem_set_id: "ps1".to_string(),
            }),
            course_name: "Course".to_string(),
            ..GetAssignmentResponse::default()
        };

        assert!(validate_assignment_summary(&info).is_err());
    }
}
