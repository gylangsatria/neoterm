//! Git branch for a working directory, read straight from `.git/HEAD` (no subprocess).
//! Parent directories are walked, so a shell anywhere inside a repo reports its branch.

use std::path::{Path, PathBuf};

/// Branch name, or the short hash when HEAD is detached; `None` outside a repository.
pub fn branch(cwd: &str) -> Option<String> {
    let dir = abs(cwd)?;
    // Walk the parents: the shell's cwd is often a subdirectory of the repo.
    dir.ancestors()
        .find_map(head_file)
        .and_then(|head| short_head(head.trim()))
}

/// The contents of `repo/.git/HEAD`, or `None` when `repo` is not a repository.
fn head_file(repo: &Path) -> Option<String> {
    let dotgit = repo.join(".git");
    if dotgit.is_dir() {
        return std::fs::read_to_string(dotgit.join("HEAD")).ok();
    }
    // `.git` can be a file (`gitdir: …`) for worktrees and submodules.
    let text = std::fs::read_to_string(&dotgit).ok()?;
    let target = text.strip_prefix("gitdir:")?.trim();
    std::fs::read_to_string(repo.join(target).join("HEAD")).ok()
}

fn abs(cwd: &str) -> Option<PathBuf> {
    if cwd.is_empty() {
        return None;
    }
    let path = Path::new(cwd);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(path)
    };
    Some(path.canonicalize().unwrap_or(path))
}

fn short_head(head: &str) -> Option<String> {
    if let Some(name) = head.strip_prefix("ref: refs/heads/") {
        return Some(name.to_owned());
    }
    // Any other `ref:` (tags, remotes) is not a branch; otherwise a raw hash = detached HEAD.
    if head.starts_with("ref:") {
        return None;
    }
    head.get(..7).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_of_a_foreign_directory_is_none() {
        let dir =
            std::env::temp_dir().join(format!("neoterm-git-{}", crate::session::store::uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(branch(dir.to_str().unwrap()), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn branch_reads_head_and_follows_a_gitdir_file() {
        let dir =
            std::env::temp_dir().join(format!("neoterm-git-{}", crate::session::store::uuid()));
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/nightly\n").unwrap();
        assert_eq!(branch(dir.to_str().unwrap()), Some("nightly".to_owned()));
        // A subdirectory of the repo resolves to the same branch (parents are walked).
        let sub = dir.join("src/nested");
        std::fs::create_dir_all(&sub).unwrap();
        assert_eq!(branch(sub.to_str().unwrap()), Some("nightly".to_owned()));

        // Worktree/submodule: `.git` is a file pointing at the real gitdir.
        let real = dir.join("real");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(real.join("HEAD"), "ref: refs/heads/work\n").unwrap();
        std::fs::remove_dir_all(dir.join(".git")).unwrap();
        std::fs::write(dir.join(".git"), "gitdir: real\n").unwrap();
        assert_eq!(branch(dir.to_str().unwrap()), Some("work".to_owned()));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn branch_reflects_a_switch_without_a_cwd_change() {
        let dir =
            std::env::temp_dir().join(format!("neoterm-git-{}", crate::session::store::uuid()));
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/nightly\n").unwrap();
        assert_eq!(branch(dir.to_str().unwrap()), Some("nightly".to_owned()));
        // `git switch main` rewrites HEAD; the same call must pick it up (no cwd change).
        std::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        assert_eq!(branch(dir.to_str().unwrap()), Some("main".to_owned()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn head_names_the_branch_or_the_detached_hash() {
        assert_eq!(
            short_head("ref: refs/heads/nightly"),
            Some("nightly".to_owned())
        );
        assert_eq!(short_head("ref: refs/tags/v1"), None);
        assert_eq!(short_head("0d1efd64abc123"), Some("0d1efd6".to_owned()));
    }
}
