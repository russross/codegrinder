use crate::error::{CliError, Result};
use crate::proto::codegrinder::{
    AssignmentDownloadStatus, AssignmentKey, AssignmentListItem, AssignmentProblemProgress,
    GetAssignmentResponse, ProblemCatalogSet,
};
use chrono::DateTime;
use chrono_tz::Tz;
use libc::{localtime_r, strftime, tm};
use prost_types::Timestamp;
use std::collections::BTreeMap;
use std::ffi::CStr;
use std::mem::MaybeUninit;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use std::{env, fs};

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
    let timezone = local_time_zone();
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
        let when = item.last_activity_at.as_ref().map_or_else(
            || "No saved work".to_owned(),
            |ts| format_local_timestamp(ts.seconds, timezone),
        );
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

fn scoped_step(problem: &AssignmentProblemProgress) -> String {
    let position = problem.current_step_number - problem.first_step_number + 1;
    let count = problem.last_step_number - problem.first_step_number + 1;
    format!("{position}/{count}")
}

fn problem_step_label(problem: &AssignmentProblemProgress) -> String {
    let step = scoped_step(problem);
    if problem.first_step_number > 1 {
        format!("{step} (step {})", problem.current_step_number)
    } else {
        step
    }
}

fn completion_percent(score: f64) -> i64 {
    (score * 100.0).round() as i64
}

pub fn list_rows(items: &[AssignmentListItem], all: bool) -> Result<Vec<StudentAssignment<'_>>> {
    let mut rows = Vec::new();
    for item in items {
        if !all && item.assignment_score >= 1.0 {
            continue;
        }
        let key = item
            .assignment
            .as_ref()
            .ok_or_else(|| CliError::Message("missing assignment key".into()))?;
        rows.push((key, item));
    }
    rows.sort_by_key(|&(key, item)| {
        let due = item.due_at.as_ref().map(|t| (t.seconds, t.nanos));
        (&key.course_id, due.is_none(), due, &key.problem_set_id)
    });
    Ok(rows)
}

pub fn print_assignment_row(
    key: &AssignmentKey,
    item: &AssignmentListItem,
    width: usize,
    zone: Option<Tz>,
) {
    let due =
        item.due_at.as_ref().map(|t| local_date(t.seconds, zone, c"%Y-%m-%d")).unwrap_or_default();
    let percent = completion_percent(item.assignment_score);
    let title = assignment_title(item).replace(['\r', '\n'], " ");
    let suffix = if item.download_status() == AssignmentDownloadStatus::PrereqNotReady {
        format!(" waiting for {}", item.prerequisite_problem_set_id)
    } else {
        String::new()
    };
    println!("{percent:>3}%  {due:<10}  {:<width$}  {title}{suffix}", key.problem_set_id);
}

fn assignment_dates(item: &AssignmentListItem, zone: Option<Tz>, now: Timestamp) -> String {
    let time = |t: &Timestamp| local_date(t.seconds, zone, c"%Y-%m-%d %H:%M");
    let nanos = |t: &Timestamp| i128::from(t.seconds) * 1_000_000_000 + i128::from(t.nanos);
    let now = nanos(&now);
    let mut dates = Vec::with_capacity(3);
    if let Some(due) = &item.due_at {
        let late = now - nanos(due);
        let mut label = format!("Due at {}", time(due));
        if item.assignment_score < 1.0 && late > 0 {
            let days = late.unsigned_abs().div_ceil(86_400_000_000_000);
            let unit = if days == 1 { "day" } else { "days" };
            label.push_str(&format!(" ({days} {unit} late)"));
        }
        dates.push(label);
    }
    if let Some(open) = &item.unlock_at {
        let verb = if now >= nanos(open) { "Opened" } else { "Opens" };
        dates.push(format!("{verb} at {}", time(open)));
    }
    if let Some(close) = &item.lock_at {
        let verb = if now >= nanos(close) { "Closed" } else { "Closes" };
        dates.push(format!("{verb} at {}", time(close)));
    }
    dates.join(", ")
}

pub fn print_assignment_details(
    item: &AssignmentListItem,
    problems: &[AssignmentProblemProgress],
    zone: Option<Tz>,
    now: SystemTime,
) {
    let dates = assignment_dates(item, zone, now.into());
    if !dates.is_empty() {
        println!("      {dates}");
    }
    let width = if problems.len() == 1 {
        1
    } else {
        problems.iter().map(|p| p.problem_id.chars().count()).max().unwrap_or(0)
    };
    for problem in problems {
        let percent = completion_percent(problem.problem_score);
        let step = scoped_step(problem);
        let dir = if problems.len() == 1 { "." } else { &problem.problem_id };
        let note = problem.step_note.replace(['\r', '\n'], " ");
        println!("      {percent:>3}%  {step:>5}  {dir:<width$}  {note}");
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

pub fn local_time_zone() -> Option<Tz> {
    let source = env::var_os("TZ")
        .or_else(|| fs::read_link("/etc/localtime").ok().map(PathBuf::into_os_string))?;
    let name = source.to_str()?;
    let name = name.strip_prefix(':').unwrap_or(name);
    let name = name.rsplit_once("/zoneinfo/").map_or(name, |(_, zone)| zone);
    name.parse().ok()
}

fn format_local_timestamp(seconds: i64, timezone: Option<Tz>) -> String {
    local_date(seconds, timezone, c"%d %b %y %H:%M %Z")
}

fn local_date(seconds: i64, timezone: Option<Tz>, pattern: &CStr) -> String {
    if let Some(timezone) = timezone {
        let Some(instant) = DateTime::from_timestamp_secs(seconds) else {
            return "Invalid timestamp".to_owned();
        };
        return instant
            .with_timezone(&timezone)
            .format(pattern.to_str().expect("ASCII date format"))
            .to_string();
    }

    // The system also accepts localtime files and POSIX TZ strings without IANA names.
    let mut local = MaybeUninit::<tm>::uninit();
    // A non-null result means localtime_r initialized the caller's tm.
    if unsafe { localtime_r(&seconds, local.as_mut_ptr()) }.is_null() {
        return "Invalid timestamp".to_owned();
    }
    let mut buffer = [0; 64];
    // Pass the initialized tm and the full size of the writable buffer.
    let len = unsafe {
        strftime(buffer.as_mut_ptr().cast(), buffer.len(), pattern.as_ptr(), local.as_ptr())
    };
    if len == 0 {
        return "Invalid timestamp".to_owned();
    }
    String::from_utf8_lossy(&buffer[..len]).into_owned()
}

#[cfg(test)]
mod tests {
    use super::{
        assignment_dates, course_directory, format_local_timestamp, list_rows, problem_step_label,
        sorted_student_assignment_items,
    };
    use crate::proto::codegrinder::{AssignmentKey, AssignmentListItem, AssignmentProblemProgress};
    use chrono::DateTime;
    use chrono_tz::America::Denver;
    use prost_types::Timestamp;

    #[test]
    fn verbose_dates_omit_missing_fields_and_round_up_elapsed_days() {
        let stamp = |seconds| Timestamp { seconds, nanos: 0 };
        let dates =
            |item: &AssignmentListItem, now| assignment_dates(item, Some(Denver), stamp(now));
        let mut item = AssignmentListItem::default();
        assert_eq!(dates(&item, 0), "");
        item.due_at = Some(stamp(0));
        assert_eq!(dates(&item, 0), "Due at 1969-12-31 17:00");
        assert_eq!(dates(&item, 86400), "Due at 1969-12-31 17:00 (1 day late)");
        item.unlock_at = Some(stamp(-3600));
        item.lock_at = Some(stamp(172800));
        assert_eq!(
            dates(&item, 86401),
            "Due at 1969-12-31 17:00 (2 days late), Opened at 1969-12-31 16:00, Closes at 1970-01-02 17:00"
        );
        item.assignment_score = 1.0;
        item.unlock_at = None;
        assert_eq!(dates(&item, 172800), "Due at 1969-12-31 17:00, Closed at 1970-01-02 17:00");
        item.due_at = None;
        item.unlock_at = Some(stamp(0));
        assert_eq!(dates(&item, -1), "Opens at 1969-12-31 17:00, Closes at 1970-01-02 17:00");
    }

    #[test]
    fn course_directory_normalizes_common_course_names() {
        assert_eq!(course_directory("CS-2810 Fall 2026"), "cs2810");
        assert_eq!(course_directory("CS 101"), "cs101");
        assert_eq!(course_directory("CS3520A Section 1"), "cs3520a");
    }

    #[test]
    fn student_assignment_activity_uses_local_date_and_seasonal_zone_label() {
        for (utc, local) in [
            ("2026-01-15T06:00:00Z", "14 Jan 26 23:00 MST"),
            ("2026-07-15T05:00:00Z", "14 Jul 26 23:00 MDT"),
        ] {
            let instant = DateTime::parse_from_rfc3339(utc).unwrap();
            assert_eq!(format_local_timestamp(instant.timestamp(), Some(Denver)), local);
        }
    }

    #[test]
    fn list_filters_before_sorting_by_due_then_id() {
        let row = |id: &str, seconds: Option<i64>, assignment_score| AssignmentListItem {
            assignment: Some(AssignmentKey { problem_set_id: id.into(), ..Default::default() }),
            due_at: seconds.map(|seconds| Timestamp { seconds, nanos: 0 }),
            assignment_score,
            ..Default::default()
        };
        let items = [
            row("b", None, 0.),
            row("z", Some(2), 0.),
            row("a", None, 0.),
            row("y", Some(2), 0.999),
            row("x", Some(1), 1.),
        ];
        let ids = |all| {
            list_rows(&items, all)
                .unwrap()
                .into_iter()
                .map(|(key, _)| key.problem_set_id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(false), ["y", "z", "a", "b"]);
        assert_eq!(ids(true), ["x", "y", "z", "a", "b"]);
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
