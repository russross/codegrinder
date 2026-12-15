use crate::error::{CliError, Result};
use crate::proto::codegrinder::{
    AssignmentDownloadStatus, AssignmentKey, AssignmentListItem, AssignmentProblemProgress,
    ProblemCatalogSet, StepProgress,
};
use chrono::DateTime;
use chrono_tz::Tz;
use libc::{localtime_r, strftime, tm};
use prost_types::Timestamp;
use std::collections::BTreeMap;
use std::ffi::CStr;
use std::fmt::Write;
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

pub fn print_student_assignment_items(rows: &[StudentAssignment<'_>], verbose: bool) -> Result<()> {
    let timezone = local_time_zone();
    for (index, group) in rows
        .chunk_by(|(a, _), (b, _)| a.user_id == b.user_id && a.course_id == b.course_id)
        .enumerate()
    {
        if index > 0 {
            println!();
        }
        let item = group[0].1;
        let header = format!("{} ({}), {}", item.user_name, item.user_login, item.course_name);
        println!("{header}");
        println!("{}", "-".repeat(header.chars().count()));
        print!("{}", student_table(group, verbose, timezone)?);
    }
    Ok(())
}

fn with_note(label: String, note: &str) -> String {
    if note.is_empty() { label } else { format!("{label} ({})", note.replace(['\r', '\n'], " ")) }
}

fn student_table(
    rows: &[StudentAssignment<'_>],
    verbose: bool,
    timezone: Option<Tz>,
) -> Result<String> {
    let mut lines = vec![("Done  Problem Set".to_owned(), "Last Modified".to_owned())];
    for &(key, item) in rows {
        let label = with_note(
            format!("{:>3}%  {}", completion_percent(item.assignment_score), key.problem_set_id),
            &item.problem_set_note,
        );
        let when = item.last_activity_at.as_ref().map_or_else(
            || "No saved work".to_owned(),
            |ts| format_local_timestamp(ts.seconds, timezone),
        );
        lines.push((label, when));
        if !verbose {
            continue;
        }
        for problem in &item.problems {
            let label = with_note(
                format!(
                    "    {:>3}%  problem:{}",
                    completion_percent(problem.problem_score),
                    problem.problem_id
                ),
                &problem.problem_note,
            );
            lines.push((label, String::new()));
            let mut saved = problem.steps.iter().peekable();
            for number in problem.first_step_number..=problem.last_step_number {
                let step = saved.next_if(|step| step.step_number == number);
                let current = number == problem.current_step_number;
                if !current && step.is_none() {
                    continue;
                }
                let indent = if current { "    --> " } else { "        " };
                let score = step.and_then(|s| s.score).map_or_else(
                    || "---".to_owned(),
                    |value| format!("{}%", completion_percent(value)),
                );
                let note = step.map_or(problem.step_note.as_str(), |s| s.step_note.as_str());
                let label = with_note(
                    format!("{indent}{score:>4}  step:{number}/{}", problem.last_step_number),
                    note,
                );
                let times = match step {
                    None => "No saved work".to_owned(),
                    Some(StepProgress {
                        created_at: Some(created),
                        updated_at: Some(updated),
                        ..
                    }) => format!(
                        "created:{:<19}  modified:{}",
                        format_local_timestamp(created.seconds, timezone),
                        format_local_timestamp(updated.seconds, timezone)
                    ),
                    Some(_) => {
                        return Err(CliError::Message(
                            "server omitted saved step timestamps".into(),
                        ));
                    }
                };
                lines.push((label, times));
            }
        }
    }
    let width = lines
        .iter()
        .filter(|(_, time)| !time.is_empty())
        .map(|(label, _)| label.chars().count())
        .max()
        .unwrap_or_default();
    let mut output = String::new();
    for (label, time) in lines {
        if time.is_empty() {
            writeln!(output, "{label}").unwrap();
        } else {
            writeln!(output, "{label:<width$}  {time}").unwrap();
        }
    }
    Ok(output)
}

fn scoped_step(problem: &AssignmentProblemProgress) -> String {
    let position = problem.current_step_number - problem.first_step_number + 1;
    let count = problem.last_step_number - problem.first_step_number + 1;
    format!("{position}/{count}")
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
        format!(
            " waiting for {}",
            item.prerequisite_problem_set_id.as_deref().unwrap_or("prerequisite")
        )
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
        assignment_dates, course_directory, format_local_timestamp, list_rows,
        sorted_student_assignment_items, student_table,
    };
    use crate::proto::codegrinder::{
        AssignmentKey, AssignmentListItem, AssignmentProblemProgress, StepProgress,
    };
    use chrono::DateTime;
    use chrono_tz::America::Denver;
    use prost_types::Timestamp;

    #[test]
    fn student_tables_align_saved_steps_and_mark_the_original_current_step() {
        let key = AssignmentKey { problem_set_id: "set".into(), ..Default::default() };
        let saved = StepProgress {
            step_number: 4,
            score: Some(0.0),
            created_at: Some(Timestamp::default()),
            updated_at: Some(Timestamp { seconds: 119, nanos: 0 }),
            step_note: "Read".into(),
        };
        let item = AssignmentListItem {
            problem_set_note: "Example".into(),
            assignment_title: "Canvas title".into(),
            last_activity_at: saved.updated_at,
            problems: vec![AssignmentProblemProgress {
                problem_id: "loops".into(),
                problem_note: "Count".into(),
                first_step_number: 4,
                current_step_number: 5,
                last_step_number: 5,
                steps: vec![
                    saved.clone(),
                    StepProgress {
                        step_number: 5,
                        score: None,
                        step_note: "Write".into(),
                        ..saved
                    },
                ],
                ..Default::default()
            }],
            ..Default::default()
        };
        let rows = [(&key, &item)];
        let regular = student_table(&rows, false, Some(Denver)).unwrap();
        assert_eq!(
            regular,
            "Done  Problem Set    Last Modified\n  0%  set (Example)  31 Dec 69 17:01 MST\n"
        );
        let output = student_table(&rows, true, Some(Denver)).unwrap();
        let lines: Vec<_> = output.lines().collect();
        assert_eq!(lines.len(), 5);
        assert_eq!(lines[2], "      0%  problem:loops (Count)");
        assert!(lines[3].starts_with("          0%  step:4/5 (Read)"));
        assert!(lines[4].starts_with("    -->  ---  step:5/5 (Write)  created:"));
        let column = lines[0].find("Last Modified").unwrap();
        assert_eq!(lines[1].find("31 Dec"), Some(column));
        for line in &lines[3..] {
            assert_eq!(
                &line[column..],
                "created:31 Dec 69 17:00 MST  modified:31 Dec 69 17:01 MST"
            );
        }
    }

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
    fn student_table_marks_unsaved_current_step_only() {
        let key = AssignmentKey { problem_set_id: "set".into(), ..Default::default() };
        let item = AssignmentListItem {
            problems: vec![AssignmentProblemProgress {
                problem_id: "loops".into(),
                first_step_number: 4,
                current_step_number: 4,
                last_step_number: 6,
                step_note: "Begin".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let output = student_table(&[(&key, &item)], true, None).unwrap();
        assert_eq!(output.lines().count(), 4);
        assert!(output.ends_with("    -->  ---  step:4/6 (Begin)  No saved work\n"));
    }
}
