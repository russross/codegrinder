use crate::error::{Result, fail};
use crate::proto::codegrinder::GetWorkspaceResponse;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct WorkspacePath {
    path: PathBuf,
}

impl WorkspacePath {
    pub fn as_path(&self) -> &Path {
        &self.path
    }

    pub fn as_posix(&self) -> String {
        self.path
            .components()
            .map(|component| component.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/")
    }
}

pub fn clean_relative_path(raw: &str) -> Result<WorkspacePath> {
    if raw.trim().is_empty() || raw.contains('\\') || raw.starts_with('/') {
        fail(format!("invalid path from server: {raw:?}"))?;
    }
    let path = PathBuf::from(raw);
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_owned()),
            _ => fail(format!("invalid path from server: {raw:?}"))?,
        }
    }
    if parts.is_empty() {
        fail(format!("invalid path from server: {raw:?}"))?;
    }
    Ok(WorkspacePath { path: parts.into_iter().collect() })
}

pub fn workspace_file_map(
    entries: &BTreeMap<String, Vec<u8>>,
) -> Result<BTreeMap<String, Vec<u8>>> {
    entries
        .iter()
        .map(|(path, content)| Ok((clean_relative_path(path)?.as_posix(), content.clone())))
        .collect()
}

pub fn workspace_official_paths(workspace: &GetWorkspaceResponse) -> Result<BTreeSet<String>> {
    workspace
        .system_owned_files
        .keys()
        .chain(workspace.student_owned_files.keys())
        .map(|path| Ok(clean_relative_path(path)?.as_posix()))
        .collect()
}

pub fn update_files(
    directory: &Path,
    files: &BTreeMap<String, Vec<u8>>,
    old_files: Option<&BTreeSet<String>>,
    chatty: bool,
) -> Result<Vec<String>> {
    let mut updated = Vec::new();
    for (name, contents) in files {
        let relative_path = clean_relative_path(name)?;
        let path = directory.join(relative_path.as_path());
        if !path.exists() {
            if chatty {
                println!("saving file:   {name}");
            }
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(path, contents)?;
            updated.push(name.clone());
            continue;
        }
        if fs::read(&path)? != *contents {
            if chatty {
                println!("updating file: {name}");
            }
            fs::write(path, contents)?;
            updated.push(name.clone());
        }
    }

    if let Some(old_files) = old_files {
        for name in old_files {
            if files.contains_key(name) {
                continue;
            }
            let relative_path = clean_relative_path(name)?;
            let path = directory.join(relative_path.as_path());
            if path.exists() {
                if chatty {
                    println!("removing file: {name}");
                }
                fs::remove_file(&path)?;
            }
            if let Some(parent) = path.parent()
                && parent != directory
            {
                let _ignored = fs::remove_dir(parent);
            }
        }
    }
    Ok(updated)
}

#[derive(Default)]
pub struct Cleanup {
    pub removed: BTreeSet<String>,
    pub changed: bool,
}

pub fn clean_workspace_tree(
    directory: &Path,
    official_paths: &BTreeSet<String>,
) -> Result<Cleanup> {
    fn visit(
        root: &Path,
        dir: &Path,
        official: &BTreeSet<PathBuf>,
        cleanup: &mut Cleanup,
    ) -> Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let relative = path.strip_prefix(root).expect("entry below workspace root");
            if entry.file_name() == ".git" || relative == Path::new(".grind") {
                continue;
            }
            if entry.file_type()?.is_dir() {
                visit(root, &path, official, cleanup)?;
                cleanup.changed |= fs::remove_dir(path).is_ok();
            } else if !official.contains(relative) {
                fs::remove_file(&path)?;
                if let Some(name) = relative.to_str() {
                    cleanup.removed.insert(name.to_owned());
                }
                cleanup.changed = true;
            }
        }
        Ok(())
    }
    let mut cleanup = Cleanup::default();
    if !directory.exists() {
        return Ok(cleanup);
    }
    let official = official_paths.iter().map(PathBuf::from).collect();
    visit(directory, directory, &official, &mut cleanup)?;
    Ok(cleanup)
}

#[cfg(test)]
mod tests {
    use super::{clean_relative_path, clean_workspace_tree, update_files, workspace_file_map};
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::symlink;
    use tempfile::tempdir;

    #[cfg(unix)]
    #[test]
    fn cleanup_does_not_follow_directory_links() {
        let outside = tempdir().unwrap();
        let dir = tempdir().unwrap();
        fs::write(outside.path().join("keep"), "data").unwrap();
        symlink(outside.path(), dir.path().join("extra")).unwrap();
        assert!(clean_workspace_tree(dir.path(), &BTreeSet::new()).unwrap().changed);
        assert!(outside.path().join("keep").exists());
        assert!(!dir.path().join("extra").exists());
    }

    #[test]
    fn clean_relative_path_rejects_non_workspace_paths() {
        for raw in ["", "/tmp/file.py", "../file.py", "src/../file.py", "src\\file.py", "."] {
            assert!(clean_relative_path(raw).is_err());
        }
    }

    #[test]
    fn workspace_file_map_normalizes_and_preserves_empty_content() {
        let files = workspace_file_map(&BTreeMap::from([
            ("src/main.py".to_string(), b"print('x')\n".to_vec()),
            ("empty.txt".to_string(), Vec::new()),
        ]))
        .expect("map");

        assert_eq!(files["src/main.py"], b"print('x')\n");
        assert_eq!(files["empty.txt"], b"");
    }

    #[test]
    fn update_files_rewrites_changed_content_and_prunes_removed_paths() {
        let dir = tempdir().expect("tempdir");
        fs::create_dir_all(dir.path().join("src")).expect("mkdir");
        fs::write(dir.path().join("src/old.py"), "old\n").expect("write");
        fs::write(dir.path().join("src/main.py"), "before\n").expect("write");

        update_files(
            dir.path(),
            &BTreeMap::from([
                ("src/main.py".to_string(), b"after\n".to_vec()),
                ("new.txt".to_string(), b"new\n".to_vec()),
            ]),
            Some(&BTreeSet::from(["src/main.py".to_string(), "src/old.py".to_string()])),
            false,
        )
        .expect("update");

        assert_eq!(fs::read_to_string(dir.path().join("src/main.py")).expect("read"), "after\n");
        assert!(dir.path().join("new.txt").exists());
        assert!(!dir.path().join("src/old.py").exists());
    }

    #[test]
    fn clean_workspace_tree_preserves_metadata_and_git_directory() {
        let dir = tempdir().expect("tempdir");
        fs::create_dir_all(dir.path().join(".git")).expect("mkdir");
        fs::write(dir.path().join(".git/config"), "[core]\n").expect("write");
        fs::write(dir.path().join(".grind"), "assignment = {}\n").expect("write");
        fs::write(dir.path().join("scratch.txt"), "scratch").expect("write");

        clean_workspace_tree(dir.path(), &BTreeSet::new()).expect("clean");

        assert!(dir.path().join(".git/config").exists());
        assert!(dir.path().join(".grind").exists());
        assert!(!dir.path().join("scratch.txt").exists());
    }
}
