use crate::config::{DOT_FILE_NAME, DotFile, load_dotfile, save_dotfile};
use crate::error::Result;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::Path;
use std::time::SystemTime;

fn scan(
    root: &Path,
    dir: &Path,
    hash: &mut DefaultHasher,
    started: Option<SystemTime>,
) -> io::Result<()> {
    let mut entries = fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name();
        if name == ".git" || (dir == root && name == DOT_FILE_NAME) {
            continue;
        }
        let path = entry.path();
        let meta = entry.metadata()?;
        path.strip_prefix(root).expect("workspace entry").hash(hash);
        meta.file_type().hash(hash);
        if meta.is_dir() {
            scan(root, &path, hash, started)?;
        } else if meta.is_file() {
            meta.len().hash(hash);
            let modified = meta.modified()?;
            // An edit while the RPCs were in flight may not have been uploaded.
            if started.is_some_and(|start| modified >= start) {
                return Err(io::Error::other("file changed during sync"));
            }
            modified.hash(hash);
        } else {
            return Err(io::Error::other("non-regular workspace entry"));
        }
    }
    Ok(())
}

fn fingerprint(
    root: &Path,
    dot: &DotFile,
    revision: &str,
    started: Option<SystemTime>,
) -> io::Result<String> {
    let mut hash = DefaultHasher::new();
    revision.hash(&mut hash);
    dot.assignment.hash(&mut hash);
    dot.problems.hash(&mut hash);
    scan(root, root, &mut hash, started)?;
    Ok(format!("{:016x}", hash.finish()))
}

pub fn unchanged(root: &Path, cwd: &Path, dot: &DotFile, revision: Option<&str>) -> bool {
    let (Some(saved), Some(revision)) = (&dot.sync_fingerprint, revision) else { return false };
    root.canonicalize().is_ok_and(|dir| !cwd.starts_with(dir))
        && fingerprint(root, dot, revision, None).is_ok_and(|current| current == *saved)
}

pub fn remember(root: &Path, revision: Option<&str>, started: Option<SystemTime>) -> Result<()> {
    let path = root.join(DOT_FILE_NAME);
    if path.is_symlink() {
        return Ok(());
    }
    let mut dot = load_dotfile(&path)?;
    let current = revision.and_then(|rev| fingerprint(root, &dot, rev, started).ok());
    if current != dot.sync_fingerprint {
        dot.sync_fingerprint = current;
        save_dotfile(&dot)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{remember, unchanged};
    use crate::config::load_dotfile;
    use std::fs;
    use std::time::UNIX_EPOCH;
    use tempfile::tempdir;

    #[test]
    fn skip_requires_matching_metadata_revision_and_an_outside_cwd() {
        let tmp = tempdir().unwrap();
        let root = tmp.path().join("set");
        fs::create_dir_all(root.join("p/.git")).unwrap();
        let path = root.join(".grind");
        fs::write(&path,"[assignment]\nuser_id='u'\ncourse_id='c'\nproblem_set_id='set'\n[problems.p]\nproblem_id='p'\nstep=1\n").unwrap();
        let file = root.join("p/file");
        fs::write(&file, "one").unwrap();
        let rev = Some("one");
        let outside = tmp.path();
        let cached = || load_dotfile(&path).unwrap();
        assert!(!unchanged(&root, outside, &cached(), rev));
        remember(&root, rev, None).unwrap();
        let dot = cached();
        fs::write(root.join("p/.git/index"), "ignored").unwrap();
        assert!(unchanged(&root, outside, &dot, rev));
        assert!(!unchanged(&root, outside, &dot, None));
        assert!(!unchanged(&root, outside, &dot, Some("two")));
        assert!(!unchanged(&root, &root.canonicalize().unwrap().join("p"), &dot, rev));
        fs::write(&file, "changed").unwrap();
        assert!(!unchanged(&root, outside, &dot, rev));
        remember(&root, rev, Some(UNIX_EPOCH)).unwrap();
        assert!(cached().sync_fingerprint.is_none());
        remember(&root, rev, None).unwrap();
        fs::remove_file(&file).unwrap();
        assert!(!unchanged(&root, outside, &cached(), rev));
    }
}
