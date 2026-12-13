use crate::config::{AutomaticGit, DOT_FILE_NAME, abbreviate_home};
use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use tempfile::tempdir;

pub enum Event<'a> {
    Download(&'a Path),
    Sync,
    Grade(bool),
    Start,
    Action(&'a str),
    Reset,
}

pub struct Snapshot<'a> {
    pub dir: &'a Path,
    pub problem: &'a str,
    pub step: i64,
    pub paths: &'a BTreeSet<String>,
    pub removed: &'a BTreeSet<String>,
}

impl Snapshot<'_> {
    pub fn record(&self, mode: AutomaticGit, name: &str, event: Event<'_>) {
        if mode == AutomaticGit::None {
            return;
        }
        let mut root = self.dir.to_path_buf();
        if let Err(error) = self.save(mode, name, event, &mut root) {
            eprintln!(
                "{}: Git warning: {}",
                abbreviate_home(&root),
                error.to_string().lines().next().unwrap_or("operation failed")
            );
        }
    }

    fn save(
        &self,
        mode: AutomaticGit,
        name: &str,
        event: Event<'_>,
        root: &mut PathBuf,
    ) -> io::Result<()> {
        let dir = self.dir.canonicalize()?;
        let mut existing = None;
        for ancestor in dir.ancestors() {
            let marker = ancestor.join(".git");
            if marker.is_symlink() || marker.try_exists()? {
                existing = Some(ancestor);
                break;
            }
        }
        if let Some(repo) = existing {
            *root = repo.to_owned();
        } else if let Event::Download(set) = event {
            let (target, level) = match mode {
                AutomaticGit::Course => (set.parent().unwrap_or(set), "course"),
                AutomaticGit::ProblemSet => (set, "problem set"),
                AutomaticGit::Problem => (self.dir, "problem"),
                AutomaticGit::None => return Ok(()),
            };
            *root = target.canonicalize()?;
            run(git(root).args(["init", "--quiet"]))?;
            println!("{}: git repo created for {level}", abbreviate_home(root));
            let info = root.join(".git/info");
            fs::create_dir_all(&info)?;
            writeln!(
                OpenOptions::new().create(true).append(true).open(info.join("exclude"))?,
                "\n.grind"
            )?;
        } else {
            return Ok(());
        }
        let reason = match event {
            Event::Download(_) => "initial download".to_owned(),
            Event::Grade(true) => "grade passed".to_owned(),
            Event::Grade(false) => "grade failed".to_owned(),
            Event::Start => "starting state".to_owned(),
            Event::Sync => "sync".to_owned(),
            Event::Action(action) => format!("action {action}"),
            Event::Reset => "reset".to_owned(),
        };
        let message = format!("{} step {} — {reason}", self.problem, self.step);
        let always =
            matches!(event, Event::Download(_) | Event::Grade(_) | Event::Start | Event::Reset);
        let head = check_branch(root, matches!(event, Event::Download(_)))?;
        // Build from HEAD, never from the student's staged changes.
        let temp = tempdir()?;
        let index = temp.path().join("index");
        let staged = || {
            let mut cmd = git(&dir);
            cmd.env("GIT_INDEX_FILE", &index);
            cmd
        };
        run(staged().args(["read-tree", if head { "HEAD" } else { "--empty" }]))?;
        let mut paths = Vec::new();
        for path in self.paths {
            if path == DOT_FILE_NAME {
                continue;
            }
            if !dir.join(path).symlink_metadata()?.is_file() {
                return Err(io::Error::other(format!("not a regular file: {path}")));
            }
            paths.extend_from_slice(path.as_bytes());
            paths.push(0);
        }
        if !self.removed.is_empty() {
            let deleted = run(staged().args(["ls-files", "--deleted", "-z"]))?;
            for bytes in deleted.stdout.split(|b| *b == 0) {
                if let Ok(path) = str::from_utf8(bytes)
                    && path != DOT_FILE_NAME
                    && self.removed.contains(path)
                {
                    paths.extend_from_slice(bytes);
                    paths.push(0);
                }
            }
        }
        let list = temp.path().join("paths");
        if !paths.is_empty() {
            fs::write(&list, &paths)?;
            run(staged()
                .args(["add", "--force", "--pathspec-file-nul", "--pathspec-from-file"])
                .arg(&list))?;
        }
        if !always
            && run(staged().args(["diff", "--cached", "--name-only", "-z"]))?.stdout.is_empty()
        {
            return Ok(());
        }
        let mut commit = staged();
        for (key, fallback) in [("user.name", name), ("user.email", "student@codegrinder.invalid")]
        {
            if git(root).args(["config", "--get", key]).output()?.stdout.is_empty() {
                commit.arg("-c").arg(format!("{key}={fallback}"));
            }
        }
        run(commit.args(["commit", "--quiet", "--allow-empty", "-m", &message]))?;
        println!("{}: committed {message}", abbreviate_home(root));
        // Only reconcile the paths in this snapshot with the new HEAD.
        if !paths.is_empty() {
            run(git(&dir)
                .args(["reset", "-q", "--pathspec-file-nul", "--pathspec-from-file"])
                .arg(&list)
                .arg("HEAD"))?;
        }
        Ok(())
    }
}

fn git(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .current_dir(dir)
        .stdin(Stdio::null())
        .arg("--literal-pathspecs")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env("GIT_TERMINAL_PROMPT", "0");
    #[cfg(test)]
    command
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_AUTHOR_NAME")
        .env_remove("GIT_AUTHOR_EMAIL")
        .env_remove("GIT_COMMITTER_NAME")
        .env_remove("GIT_COMMITTER_EMAIL");
    command
}

fn run(command: &mut Command) -> io::Result<Output> {
    let output = command.output()?;
    if !output.status.success() {
        return Err(io::Error::other(String::from_utf8_lossy(&output.stderr).trim().to_owned()));
    }
    Ok(output)
}

fn check_branch(root: &Path, allow_initial: bool) -> io::Result<bool> {
    let top = run(git(root).args(["rev-parse", "--show-toplevel"]))?;
    if top.stdout.strip_suffix(b"\n") != Some(root.as_os_str().as_encoded_bytes()) {
        return Err(io::Error::other("skipping unexpected Git worktree"));
    }
    let meta = run(git(root).args(["rev-parse", "--absolute-git-dir"]))?;
    let meta = PathBuf::from(String::from_utf8_lossy(&meta.stdout).trim_end());
    for state in [
        "index.lock",
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "REBASE_HEAD",
        "rebase-apply",
        "rebase-merge",
        "sequencer",
        "BISECT_START",
    ] {
        if meta.join(state).try_exists()? {
            return Err(io::Error::other(format!(
                "skipping commit during Git operation ({state})"
            )));
        }
    }
    if !run(git(root).args(["ls-files", "--unmerged", "-z"]))?.stdout.is_empty() {
        return Err(io::Error::other("skipping commit with unresolved conflicts"));
    }
    let branch = git(root).args(["symbolic-ref", "--quiet", "HEAD"]).output()?;
    if !branch.status.success() || !branch.stdout.starts_with(b"refs/heads/") {
        return Err(io::Error::other("skipping commit outside a local branch"));
    }
    if git(root)
        .args(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
        .output()?
        .status
        .success()
    {
        return Ok(true);
    }
    if allow_initial && !meta.join("logs/HEAD").try_exists()? {
        return Ok(false);
    }
    Err(io::Error::other("skipping commit without a valid HEAD"))
}

#[cfg(test)]
mod tests {
    use super::{Event, Snapshot, git, run};
    use crate::config::AutomaticGit;
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;
    use tempfile::tempdir;

    fn output(dir: &Path, args: &[&str]) -> String {
        let result = run(git(dir).args(args)).unwrap();
        String::from_utf8(result.stdout).unwrap()
    }

    #[test]
    fn shared_repo_preserves_index_and_commits_only_named_paths() {
        let temp = tempdir().unwrap();
        let course = temp.path();
        let set = course.join("assignment");
        let dir = set.join("first");
        fs::create_dir_all(&dir).unwrap();
        fs::write(set.join(".grind"), "metadata").unwrap();
        fs::write(dir.join(".gitignore"), "*.c\n").unwrap();
        fs::write(dir.join("a[1].c"), "original").unwrap();
        fs::write(dir.join("a1.c"), "ignored").unwrap();
        let paths = BTreeSet::from([".gitignore".to_owned(), "a[1].c".to_owned()]);
        let empty = BTreeSet::new();
        let first =
            Snapshot { dir: &dir, problem: "first", step: 1, paths: &paths, removed: &empty };
        let mut root = dir.clone();
        first.record(AutomaticGit::None, "Student", Event::Download(&set));
        assert!(!set.join(".git").exists());
        first.save(AutomaticGit::Course, "Student", Event::Download(&set), &mut root).unwrap();
        assert_eq!(root, course.canonicalize().unwrap());
        assert_eq!(
            output(course, &["log", "-1", "--format=%an <%ae>"]),
            "Student <student@codegrinder.invalid>\n"
        );
        assert_eq!(output(course, &["status", "--porcelain"]), "");
        assert_eq!(
            output(course, &["ls-files"]),
            "assignment/first/.gitignore\nassignment/first/a[1].c\n"
        );
        output(course, &["config", "user.name", "Configured"]);
        output(course, &["config", "user.email", "configured@example.org"]);
        fs::write(course.join("notes"), "staged").unwrap();
        output(course, &["add", "notes"]);
        fs::write(course.join("notes"), "unstaged").unwrap();
        fs::write(dir.join("a[1].c"), "old staged").unwrap();
        output(&dir, &["add", "a[1].c"]);
        fs::write(dir.join("a[1].c"), "new").unwrap();
        first.save(AutomaticGit::Problem, "Student", Event::Sync, &mut root).unwrap();
        assert_eq!(output(course, &["show", "HEAD:assignment/first/a[1].c"]), "new");
        assert_eq!(
            output(course, &["log", "-1", "--format=%an <%ae>"]),
            "Configured <configured@example.org>\n"
        );
        assert_eq!(output(course, &["show", ":notes"]), "staged");
        assert_eq!(output(course, &["status", "--porcelain"]), "AM notes\n");
        first.save(AutomaticGit::Course, "Student", Event::Action("check"), &mut root).unwrap();
        assert_eq!(output(course, &["rev-list", "--count", "HEAD"]), "2\n");
        first.save(AutomaticGit::Course, "Student", Event::Grade(true), &mut root).unwrap();
        fs::remove_file(dir.join("a[1].c")).unwrap();
        let next = Snapshot {
            step: 2,
            paths: &BTreeSet::from([".gitignore".to_owned()]),
            removed: &BTreeSet::from(["a[1].c".to_owned()]),
            ..first
        };
        next.save(AutomaticGit::Course, "Student", Event::Start, &mut root).unwrap();
        assert_eq!(
            output(course, &["ls-tree", "-r", "--name-only", "HEAD"]),
            "assignment/first/.gitignore\n"
        );
        assert_eq!(output(course, &["status", "--porcelain"]), "AM notes\n");
        let second = set.join("second");
        fs::create_dir(&second).unwrap();
        fs::write(second.join("b"), "other").unwrap();
        let other = Snapshot {
            dir: &second,
            problem: "second",
            step: 1,
            paths: &BTreeSet::from(["b".to_owned()]),
            removed: &empty,
        };
        other.save(AutomaticGit::ProblemSet, "Student", Event::Download(&set), &mut root).unwrap();
        assert!(!set.join(".git").exists());
        assert_eq!(
            output(course, &["log", "-1", "--format=%s"]),
            "second step 1 — initial download\n"
        );
        assert_eq!(output(course, &["status", "--porcelain"]), "AM notes\n");
    }

    #[test]
    fn skip_detached_head_and_in_progress_operations() {
        let temp = tempdir().unwrap();
        let dir = temp.path();
        let mut root = dir.to_owned();
        fs::write(dir.join("file"), "a").unwrap();
        let snapshot = Snapshot {
            dir,
            problem: "p",
            step: 1,
            paths: &BTreeSet::from(["file".to_owned()]),
            removed: &BTreeSet::new(),
        };
        snapshot.save(AutomaticGit::ProblemSet, "Student", Event::Sync, &mut root).unwrap();
        assert!(!dir.join(".git").exists());
        snapshot
            .save(AutomaticGit::ProblemSet, "Student", Event::Download(dir), &mut root)
            .unwrap();
        fs::write(dir.join(".git/MERGE_HEAD"), "busy").unwrap();
        assert!(
            snapshot
                .save(AutomaticGit::ProblemSet, "Student", Event::Grade(false), &mut root)
                .is_err()
        );
        fs::remove_file(dir.join(".git/MERGE_HEAD")).unwrap();
        output(dir, &["checkout", "--detach", "--quiet"]);
        assert!(
            snapshot
                .save(AutomaticGit::ProblemSet, "Student", Event::Grade(false), &mut root)
                .is_err()
        );
        assert_eq!(output(dir, &["rev-list", "--count", "HEAD"]), "1\n");
    }
}
