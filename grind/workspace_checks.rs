use crate::config::{DOT_FILE_NAME, abbreviate_home};
use crate::presentation::course_directory;
use crate::proto::codegrinder::AssignmentListItem;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn check_workspace(root: &Path, items: &[AssignmentListItem], user_id: &str) {
    let mut courses = BTreeMap::<PathBuf, BTreeMap<&str, _>>::new();
    for item in items {
        let Some(key) = &item.assignment else { continue };
        if key.user_id == user_id {
            courses
                .entry(root.join(course_directory(&item.course_name)))
                .or_default()
                .insert(&key.problem_set_id, &item.problems);
        }
    }
    for (course, sets) in courses {
        if !course.is_dir() || course.is_symlink() {
            continue;
        }
        report_entries(&course, false, |name| sets.contains_key(name));
        report_git(&course, "course");
        for (id, problems) in sets {
            let set = course.join(id);
            if !set.is_dir() || set.is_symlink() {
                continue;
            }
            report_git(&set, "problem set");
            if problems.len() > 1 {
                report_entries(&set, true, |name| problems.iter().any(|p| p.problem_id == name));
                for problem in problems {
                    let dir = set.join(&problem.problem_id);
                    if dir.is_dir() && !dir.is_symlink() {
                        report_git(&dir, "problem");
                    }
                }
            }
        }
    }
}

fn report_entries(dir: &Path, set: bool, expected: impl Fn(&str) -> bool) {
    match unexpected_entries(dir, set, expected) {
        Ok(entries) => {
            for (name, kind) in entries {
                println!("{}: unexpected {kind} {}", abbreviate_home(dir), name.display());
            }
        }
        Err(error) => eprintln!("{}: cannot list directory: {error}", abbreviate_home(dir)),
    }
}

fn unexpected_entries(
    dir: &Path,
    set: bool,
    expected: impl Fn(&str) -> bool,
) -> io::Result<BTreeMap<PathBuf, &'static str>> {
    let mut entries = BTreeMap::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".git" || name == ".gitignore" {
            continue;
        }
        let kind = entry.file_type()?;
        if (set && name == OsStr::new(DOT_FILE_NAME) && kind.is_file())
            || (kind.is_dir() && name.to_str().is_some_and(&expected))
        {
            continue;
        }
        entries.insert(PathBuf::from(name), if kind.is_dir() { "directory" } else { "file" });
    }
    Ok(entries)
}

fn report_git(dir: &Path, level: &str) {
    match git_dirty(dir) {
        Ok(true) => println!("{}: {level} has uncommitted changes", abbreviate_home(dir)),
        Ok(false) => {}
        Err(error) => eprintln!("{}: cannot check Git status: {error}", abbreviate_home(dir)),
    }
}

fn git_dirty(dir: &Path) -> io::Result<bool> {
    if !dir.join(".git").is_dir() {
        return Ok(false);
    }
    let result = Command::new("git")
        .current_dir(dir)
        .args([
            "--no-optional-locks",
            "--git-dir=.git",
            "--work-tree=.",
            "status",
            "--porcelain=v1",
            "--untracked-files=normal",
            "--no-ahead-behind",
        ])
        .output();
    let output = match result {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        other => other?,
    };
    if !output.status.success() {
        return Err(io::Error::other(String::from_utf8_lossy(&output.stderr).trim().to_owned()));
    }
    Ok(!output.stdout.is_empty())
}

#[cfg(test)]
mod tests {
    use super::{git_dirty, unexpected_entries};
    use std::collections::BTreeMap;
    use std::fs;
    use std::io::ErrorKind;
    use std::path::PathBuf;
    use std::process::Command;
    use tempfile::tempdir;

    #[test]
    fn reports_only_unexpected_immediate_entries() {
        let root = tempdir().unwrap();
        let dir = root.path();
        for name in [".git", "known", "extra"] {
            fs::create_dir(dir.join(name)).unwrap();
        }
        for name in [".gitignore", ".grind", "notes", "known/work", "wrong-type"] {
            fs::write(dir.join(name), []).unwrap();
        }
        let expected = |name: &str| matches!(name, "known" | "wrong-type");
        let mut extras = BTreeMap::from([
            (PathBuf::from("extra"), "directory"),
            (PathBuf::from("notes"), "file"),
            (PathBuf::from("wrong-type"), "file"),
        ]);
        assert_eq!(unexpected_entries(dir, true, expected).unwrap(), extras);
        extras.insert(PathBuf::from(".grind"), "file");
        assert_eq!(unexpected_entries(dir, false, expected).unwrap(), extras);
        assert!(dir.join("notes").exists());
        assert!(dir.join("extra").is_dir());
    }

    #[test]
    fn git_checks_only_repository_roots_and_includes_untracked_files() {
        let root = tempdir().unwrap();
        let dir = root.path();
        let result = Command::new("git").current_dir(dir).args(["init", "--quiet"]).status();
        if matches!(&result, Err(error) if error.kind() == ErrorKind::NotFound) {
            return;
        }
        assert!(result.unwrap().success());
        assert!(!git_dirty(dir).unwrap());
        let child = dir.join("problem");
        fs::create_dir(&child).unwrap();
        fs::write(child.join("work.txt"), "work").unwrap();
        assert!(git_dirty(dir).unwrap());
        assert!(!git_dirty(&child).unwrap());
        fs::write(dir.join(".git/info/exclude"), "problem/\n").unwrap();
        assert!(!git_dirty(dir).unwrap());
    }
}
