use crate::config::{abbreviate_home, home_dir};
use crate::error::{CliError, Result};
use crate::proto::codegrinder::{
    AssignmentDownloadStatus, AssignmentKey, AssignmentListItem, AssignmentProblemProgress,
    GetAssignmentResponse, ProblemCatalogSet,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub fn course_directory(label: &str) -> String {
    let bytes = label.as_bytes();
    let mut letters = String::new();
    let mut index = 0;
    while index < bytes.len() && bytes[index].is_ascii_alphabetic() {
        letters.push(bytes[index] as char);
        index += 1;
    }
    while index < bytes.len() && (bytes[index] == b'-' || bytes[index] == b' ') {
        index += 1;
    }
    let mut digits = String::new();
    while index < bytes.len() && bytes[index].is_ascii_alphanumeric() {
        digits.push(bytes[index] as char);
        index += 1;
    }
    if !letters.is_empty() && !digits.is_empty() {
        format!("{letters}{digits}").to_lowercase()
    } else {
        label.to_string()
    }
}

pub fn sorted_assignment_items(mut items: Vec<AssignmentListItem>) -> Vec<AssignmentListItem> {
    items.sort_by(|left, right| assignment_sort_key(left).cmp(&assignment_sort_key(right)));
    items
}

pub type StudentAssignment<'a> = (&'a AssignmentKey, &'a AssignmentListItem);

pub fn sorted_student_assignment_items(
    items: &[AssignmentListItem],
) -> Result<Vec<StudentAssignment<'_>>> {
    let mut latest_by_course = BTreeMap::new();
    let mut rows = Vec::with_capacity(items.len());
    for item in items {
        let key = item.assignment.as_ref().ok_or_else(|| {
            CliError::Message(
                "server returned a student assignment without an assignment key".into(),
            )
        })?;
        let activity = last_activity(item);
        let latest = latest_by_course.entry((&key.user_id, &key.course_id)).or_insert(activity);
        *latest = (*latest).max(activity);
        rows.push((key, item));
    }
    rows.sort_by_key(|&(key, item)| {
        (
            &item.user_name,
            &item.user_login,
            &key.user_id,
            latest_by_course[&(&key.user_id, &key.course_id)],
            &item.course_name,
            &key.course_id,
            last_activity(item),
            &key.problem_set_id,
        )
    });
    Ok(rows)
}

fn last_activity(item: &AssignmentListItem) -> Option<(i64, i32)> {
    item.last_activity_at.as_ref().map(|ts| (ts.seconds, ts.nanos))
}

pub fn print_student_assignment_items(rows: &[StudentAssignment<'_>]) {
    let id_width =
        rows.iter().map(|(key, _)| key.problem_set_id.chars().count()).max().unwrap_or(0);
    let mut previous = None;
    for &(key, item) in rows {
        let group = (&key.user_id, &key.course_id);
        if previous != Some(group) {
            if previous.is_some() {
                println!();
            }
            print_student_course_header(item);
            previous = Some(group);
        }
        let percent = completion_percent(item.assignment_score);
        let date = item.last_activity_at.as_ref().map(|ts| format_utc_timestamp(ts.seconds));
        let when = date.as_deref().unwrap_or("No saved work");
        println!("{percent:>3}%  {:<id_width$}  {when}", key.problem_set_id);
    }
}

pub fn print_student_assignment_report(
    key: &AssignmentKey,
    item: &AssignmentListItem,
    info: &GetAssignmentResponse,
) {
    print_student_course_header(item);
    let percent = completion_percent(item.assignment_score);
    let title = assignment_title(item);
    if title == key.problem_set_id {
        println!("{percent:>3}%  {title}");
    } else {
        println!("{percent:>3}%  {} ({title})", key.problem_set_id);
    }
    println!();
    let problems: Vec<_> = info
        .problems
        .iter()
        .map(|problem| {
            let name = if problem.problem_note.is_empty() {
                &problem.problem_id
            } else {
                &problem.problem_note
            };
            (problem, name.replace('\n', " "), problem_step_label(problem))
        })
        .collect();
    let name_width = problems
        .iter()
        .map(|(_, name, _)| name.chars().count())
        .max()
        .unwrap_or(0)
        .max("Problem".len());
    let step_width =
        problems.iter().map(|(_, _, step)| step.len()).max().unwrap_or(0).max("Step".len());
    println!("  {:>4}  {:>step_width$}  {:<name_width$}  Step note", "Done", "Step", "Problem");
    for (problem, name, step) in problems {
        let percent = completion_percent(problem.problem_score);
        let step_note = problem.step_note.replace('\n', " ");
        println!("  {percent:>3}%  {step:>step_width$}  {name:<name_width$}  {step_note}");
    }
}

fn print_student_course_header(item: &AssignmentListItem) {
    let header = format!("{} ({}), {}", item.user_name, item.user_login, item.course_name);
    println!("{header}");
    println!("{}", "-".repeat(header.chars().count()));
}

fn problem_step_label(problem: &AssignmentProblemProgress) -> String {
    let position = problem.current_step_number - problem.first_step_number + 1;
    let count = problem.last_step_number - problem.first_step_number + 1;
    let step = format!("{position}/{count}");
    if problem.first_step_number > 1 {
        format!("{step} (step {})", problem.current_step_number)
    } else {
        step
    }
}

fn completion_percent(score: f64) -> i64 {
    (score * 100.0).round() as i64
}

pub fn print_assignment_list(items: &[AssignmentListItem], workspace_root: &Path) {
    let paths: Vec<_> =
        items.iter().map(|item| pretty_assignment_path(workspace_root, item)).collect();
    let width = paths.iter().map(|path| path.chars().count()).max().unwrap_or(0);
    let mut current_course_id = String::new();
    for (item, path) in items.iter().zip(paths) {
        let assignment = item.assignment.as_ref();
        let course_id = assignment.map_or("", |assignment| assignment.course_id.as_str());
        if course_id != current_course_id {
            if !current_course_id.is_empty() {
                println!();
            }
            current_course_id = course_id.to_owned();
            println!("{}", item.course_name);
            println!("{}", "-".repeat(item.course_name.len()));
        }
        let percent = completion_percent(item.assignment_score);
        let title = assignment_title(item);
        let suffix = if item.download_status() == AssignmentDownloadStatus::PrereqNotReady {
            format!(" waiting for {}", item.prerequisite_problem_set_id)
        } else {
            String::new()
        };
        println!("{percent:>3}%  {path:<width$}  {title}{suffix}");
    }
}

pub fn print_problem_catalog(problem_sets: &[ProblemCatalogSet], host: &str) {
    for (index, pset) in problem_sets.iter().enumerate() {
        if index > 0 {
            println!();
        }
        println!("{}", pset.problem_set_note);
        for problem in &pset.problems {
            if problem.problem_weight == 1 {
                println!("  * {} ({})", problem.problem_note, problem.problem_id);
            } else {
                println!(
                    "  * {} ({}, weight {})",
                    problem.problem_note, problem.problem_id, problem.problem_weight
                );
            }
            for step in &problem.steps {
                let text = step.step_note.replace('\n', "\n       ");
                let suffix = if step.step_weight == 1 {
                    String::new()
                } else {
                    format!(" (weight {})", step.step_weight)
                };
                println!("    {}. {text}{suffix}", step.step_number);
            }
        }
        println!();
        println!("  -> {}/lti/problem_sets/cli/{}", server_base_url(host), pset.problem_set_id);
    }
}

fn server_base_url(host: &str) -> String {
    let host = host.trim_end_matches('/');
    if host.starts_with("http://") || host.starts_with("https://") {
        host.to_string()
    } else {
        format!("https://{host}")
    }
}

pub fn assignment_label(course_name: &str, problem_set_id: &str) -> String {
    format!("{}/{}", course_directory(course_name), problem_set_id)
}

pub fn assignment_directory(root: &Path, course_name: &str, problem_set_id: &str) -> PathBuf {
    root.join(course_directory(course_name)).join(problem_set_id)
}

fn assignment_title(item: &AssignmentListItem) -> String {
    if !item.assignment_title.is_empty() {
        item.assignment_title.clone()
    } else if !item.problem_set_note.is_empty() {
        item.problem_set_note.clone()
    } else {
        item.assignment
            .as_ref()
            .map(|assignment| assignment.problem_set_id.clone())
            .unwrap_or_default()
    }
}

fn pretty_assignment_path(workspace_root: &Path, item: &AssignmentListItem) -> String {
    let assignment = item.assignment.as_ref();
    let root = if workspace_root.as_os_str().is_empty() {
        home_dir()
    } else {
        workspace_root.to_path_buf()
    };
    abbreviate_home(
        &root
            .join(course_directory(&item.course_name))
            .join(assignment.map_or("", |assignment| assignment.problem_set_id.as_str())),
    )
}

fn assignment_sort_key(item: &AssignmentListItem) -> (&str, i64, i64, &str, &str) {
    let assignment = item.assignment.as_ref();
    (
        assignment.map_or("", |assignment| assignment.course_id.as_str()),
        item.due_at.as_ref().map_or(0, |ts| ts.seconds),
        item.lock_at.as_ref().map_or(0, |ts| ts.seconds),
        assignment.map_or("", |assignment| assignment.user_id.as_str()),
        assignment.map_or("", |assignment| assignment.problem_set_id.as_str()),
    )
}

fn format_utc_timestamp(seconds: i64) -> String {
    const MONTHS: [&str; 12] =
        ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let days = seconds.div_euclid(86_400);
    let seconds_of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_of_day / 3_600;
    let minute = (seconds_of_day % 3_600) / 60;
    format!(
        "{day:02} {} {:02} {hour:02}:{minute:02} UTC",
        MONTHS[(month - 1) as usize],
        year.rem_euclid(100)
    )
}

fn civil_from_days(days_since_epoch: i64) -> (i64, i64, i64) {
    let days = days_since_epoch + 719_468;
    let era = if days >= 0 { days } else { days - 146_096 } / 146_097;
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    year += if month <= 2 { 1 } else { 0 };
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::{
        course_directory, print_assignment_list, problem_step_label,
        sorted_student_assignment_items,
    };
    use crate::proto::codegrinder::{AssignmentKey, AssignmentListItem, AssignmentProblemProgress};
    use prost_types::Timestamp;
    use std::path::Path;

    #[test]
    fn course_directory_normalizes_common_course_names() {
        assert_eq!(course_directory("CS-2810 Fall 2026"), "cs2810");
        assert_eq!(course_directory("CS 101"), "cs101");
        assert_eq!(course_directory("CS3520A Section 1"), "cs3520a");
    }

    #[test]
    fn assignment_list_formatting_does_not_panic() {
        let items = vec![AssignmentListItem {
            assignment: Some(AssignmentKey {
                user_id: "u1".to_string(),
                course_id: "c1".to_string(),
                problem_set_id: "sorting".to_string(),
            }),
            course_name: "CS 2810".to_string(),
            assignment_title: "Sorting lab".to_string(),
            assignment_score: 1.0,
            ..AssignmentListItem::default()
        }];
        print_assignment_list(&items, Path::new("/tmp"));
    }

    #[test]
    fn student_assignment_order_keeps_courses_together_and_latest_assignment_last() {
        let assignment =
            |student: &str, course: &str, set: &str, activity: Option<i64>| AssignmentListItem {
                assignment: Some(AssignmentKey {
                    user_id: student.into(),
                    course_id: course.into(),
                    problem_set_id: set.into(),
                }),
                user_name: student.into(),
                course_name: course.into(),
                last_activity_at: activity.map(|seconds| Timestamp { seconds, nanos: 0 }),
                ..AssignmentListItem::default()
            };
        let items = [
            assignment("Ada", "Alpha", "latest", Some(30)),
            assignment("Bob", "Alpha", "bob", Some(5)),
            assignment("Ada", "Alpha", "oldest", Some(10)),
            assignment("Ada", "Zeta", "middle", Some(20)),
            assignment("Ada", "Alpha", "untouched", None),
        ];
        let rows = sorted_student_assignment_items(&items).unwrap();
        let sets: Vec<_> = rows.iter().map(|(key, _)| key.problem_set_id.as_str()).collect();
        assert_eq!(sets, ["middle", "untouched", "oldest", "latest", "bob"]);
        assert!(sorted_student_assignment_items(&[AssignmentListItem::default()]).is_err());
    }

    #[test]
    fn student_assignment_report_uses_continuation_slice_for_step_position() {
        assert_eq!(
            problem_step_label(&AssignmentProblemProgress {
                first_step_number: 4,
                current_step_number: 5,
                last_step_number: 6,
                ..AssignmentProblemProgress::default()
            }),
            "2/3 (step 5)"
        );
    }
}
