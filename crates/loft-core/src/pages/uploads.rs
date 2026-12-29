// Changed for Aere Agents.
//! Which files an agent may hand a page (`upload`): regular files inside
//! the thread's workspace or the temporary folder, judged by where they
//! really are (links followed), and not hard-linked from elsewhere.
//!
//! Which local files an agent below full access may open in its tab
//! (`navigate` to a `file:` address, [`check_open`]): the same kind of
//! file, inside the thread's workspace or its own captures folder only,
//! as Playwright MCP allows by default.

use std::path::{Path, PathBuf};

/// The folders uploads may come from: `roots` (the thread's workspace),
/// the system's temporary folder and, on Unix, `/tmp`; those that are there,
/// sorted, once each.
pub fn upload_roots(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut shared = vec![std::env::temp_dir()];
    if cfg!(unix) {
        shared.push(PathBuf::from("/tmp"));
    }
    let shared = shared
        .iter()
        .filter_map(|dir| loft_config::canonicalize(dir).ok());
    let mut real = real_roots(roots);
    real.extend(shared);
    real.sort();
    real.dedup();
    real
}

/// A file that passed one of the checks below, unless it is in the engine's
/// own folder (`DriveOptions::private_dir`), which a project can hold.
pub fn not_private(real: PathBuf, private: Option<&Path>) -> Result<PathBuf, String> {
    let private = private.map(|dir| loft_config::canonicalize(dir).unwrap_or(dir.to_owned()));
    match private {
        Some(dir) if real.starts_with(&dir) => {
            Err(format!("{} is Aere's own: no page gets it", real.display()))
        }
        _ => Ok(real),
    }
}

/// Where `path` really is, if a page may be given it.
pub fn check_upload(path: &str, roots: &[PathBuf]) -> Result<PathBuf, String> {
    let listed = || {
        roots
            .iter()
            .map(|r| r.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let given = path.trim();
    if given.is_empty() || !Path::new(given).is_absolute() {
        return Err(format!(
            "{given:?} is not an absolute path: give the full path of a file in {}",
            listed()
        ));
    }
    let real =
        loft_config::canonicalize(given).map_err(|e| format!("{given} can't be uploaded: {e}"))?;
    if !roots
        .iter()
        .any(|root| real != *root && real.starts_with(root))
    {
        return Err(format!(
            "{given} is outside the folders files may be uploaded from ({}): copy it into the \
             workspace or the temporary folder first",
            listed()
        ));
    }
    let meta = std::fs::metadata(&real).map_err(|e| format!("{given} can't be uploaded: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{given} is not a file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if meta.nlink() > 1 {
            return Err(format!(
                "{given} has other names elsewhere (hard links): copy it to a file of its own \
                 first"
            ));
        }
    }
    Ok(real)
}

/// Where the local file `path` really is, if an agent below full access may
/// open it in its tab: within `roots` (canonical, as [`upload_roots`]
/// makes them, but without the temporary folder).
pub fn check_open(path: &Path, roots: &[PathBuf]) -> Result<PathBuf, String> {
    let listed = roots
        .iter()
        .map(|r| r.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let shown = path.display();
    let outside = || {
        format!(
            "{shown} is outside the folders this thread may open local files from ({listed}). \
             Save the page in the workspace and open it from there; only a thread with full \
             access may open other local files."
        )
    };
    // A missing file says nothing about where it would be.
    let Ok(real) = loft_config::canonicalize(path) else {
        return Err(outside());
    };
    if !roots.iter().any(|root| real.starts_with(root)) {
        return Err(outside());
    }
    let meta = std::fs::metadata(&real).map_err(|_| outside())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if meta.is_file() && meta.nlink() > 1 {
            return Err(format!(
                "{shown} has other names elsewhere (hard links): copy it to a file of its own first"
            ));
        }
    }
    let _ = meta;
    Ok(real)
}

/// Those of `roots` that are still there. They came without links: one that
/// leads elsewhere by now was put there by somebody else, an agent maybe.
pub fn real_roots(roots: &[PathBuf]) -> Vec<PathBuf> {
    let is_itself = |root: &&PathBuf| loft_config::canonicalize(root).is_ok_and(|r| r == **root);
    roots.iter().filter(is_itself).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_engine_s_own_folder_is_no_part_of_a_project() {
        let project = tempfile::tempdir().unwrap();
        let private = project.path().join("home/private");
        std::fs::create_dir_all(&private).unwrap();
        for (file, given) in [("home/notes", true), ("home/private/app.key", false)] {
            let file = project.path().join(file);
            std::fs::write(&file, "x").unwrap();
            let roots = real_roots(&[loft_config::canonicalize(project.path()).unwrap()]);
            for real in [
                check_upload(&file.to_string_lossy(), &roots).unwrap(),
                check_open(&file, &roots).unwrap(),
            ] {
                assert_eq!(not_private(real, Some(&private)).is_ok(), given);
            }
        }
    }

    #[test]
    fn local_pages_open_from_the_workspace_only() {
        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let roots = real_roots(&[loft_config::canonicalize(workspace.path()).unwrap()]);
        let page = workspace.path().join("site/index.html");
        std::fs::create_dir_all(page.parent().unwrap()).unwrap();
        std::fs::write(&page, "<p>hi").unwrap();
        assert_eq!(
            check_open(&page, &roots).unwrap(),
            loft_config::canonicalize(&page).unwrap()
        );
        // A folder of it (a listing) too.
        check_open(&workspace.path().join("site"), &roots).unwrap();

        let secret = outside.path().join("id_ed25519");
        std::fs::write(&secret, "key").unwrap();
        let refused = check_open(&secret, &roots).unwrap_err();
        assert!(refused.contains("outside"), "{refused}");
        assert!(refused.contains("full access"), "{refused}");
        // Whether a file exists elsewhere isn't told.
        let missing = check_open(&outside.path().join("nope"), &roots).unwrap_err();
        assert!(missing.contains("outside"), "{missing}");
        assert!(check_open(Path::new("/etc/hosts"), &roots).is_err());
        // Up and out again.
        let dotted = workspace
            .path()
            .join("site/../../")
            .join(outside.path().file_name().unwrap());
        assert!(check_open(&dotted.join("id_ed25519"), &roots).is_err());

        #[cfg(unix)]
        {
            let link = workspace.path().join("key.html");
            std::os::unix::fs::symlink(&secret, &link).unwrap();
            assert!(check_open(&link, &roots).is_err());
            let hard = workspace.path().join("hard.html");
            std::fs::hard_link(&secret, &hard).unwrap();
            assert!(check_open(&hard, &roots).is_err());
        }
    }

    /// An agent can put a link where a folder was that the person gave it.
    #[cfg(unix)]
    #[test]
    fn a_folder_that_became_a_link_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let dir = loft_config::canonicalize(dir.path()).unwrap();
        let (given, elsewhere) = (dir.join("given"), dir.join("elsewhere"));
        for folder in [&given, &elsewhere] {
            std::fs::create_dir(folder).unwrap();
            std::fs::write(folder.join("a.html"), "x").unwrap();
        }
        let roots = [given.clone()];
        let page = given.join("a.html");
        check_open(&page, &real_roots(&roots)).unwrap();
        std::fs::remove_dir_all(&given).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &given).unwrap();
        assert!(check_open(&page, &real_roots(&roots)).is_err());
        assert!(
            !upload_roots(&roots)
                .iter()
                .any(|r| *r == given || *r == elsewhere)
        );
    }

    #[test]
    fn files_in_the_roots_only() {
        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        // Only the workspace (the temporary folder would hold `outside`).
        let roots = vec![loft_config::canonicalize(workspace.path()).unwrap()];
        let file = workspace.path().join("report.txt");
        std::fs::write(&file, "hello").unwrap();
        let real = check_upload(&format!(" {} ", file.display()), &roots).unwrap();
        assert_eq!(real, loft_config::canonicalize(&file).unwrap());

        assert!(check_upload("report.txt", &roots).is_err());
        assert!(check_upload("", &roots).is_err());
        let workspace_itself = check_upload(&workspace.path().to_string_lossy(), &roots);
        assert!(workspace_itself.is_err());
        let missing =
            check_upload(&workspace.path().join("nope.txt").to_string_lossy(), &roots).unwrap_err();
        assert!(missing.contains("nope.txt"), "{missing}");
        let elsewhere = outside.path().join("secret.txt");
        std::fs::write(&elsewhere, "secret").unwrap();
        let refused = check_upload(&elsewhere.to_string_lossy(), &roots).unwrap_err();
        assert!(refused.contains("outside"), "{refused}");
    }

    #[cfg(unix)]
    #[test]
    fn links_out_are_refused() {
        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let roots = vec![loft_config::canonicalize(workspace.path()).unwrap()];
        let elsewhere = outside.path().join("secret.txt");
        std::fs::write(&elsewhere, "secret").unwrap();
        let link = workspace.path().join("link.txt");
        std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
        let refused = check_upload(&link.to_string_lossy(), &roots).unwrap_err();
        assert!(refused.contains("outside"), "{refused}");
        let hard = workspace.path().join("hard.txt");
        std::fs::hard_link(&elsewhere, &hard).unwrap();
        let refused = check_upload(&hard.to_string_lossy(), &roots).unwrap_err();
        assert!(refused.contains("hard links"), "{refused}");
        let refused = check_upload("/etc/hosts", &roots).unwrap_err();
        assert!(refused.contains("outside"), "{refused}");
    }

    #[test]
    fn roots_are_real_and_include_the_temporary_folder() {
        let workspace = tempfile::tempdir().unwrap();
        let missing = workspace.path().join("missing");
        let roots = upload_roots(&[
            workspace.path().to_path_buf(),
            workspace.path().to_path_buf(),
            missing,
        ]);
        let temp = loft_config::canonicalize(std::env::temp_dir()).unwrap();
        assert!(
            roots
                .iter()
                .any(|r| *r == loft_config::plain_path(temp.clone()))
        );
        let real = loft_config::canonicalize(workspace.path()).unwrap();
        assert_eq!(roots.iter().filter(|r| **r == real).count(), 1);
        assert!(roots.windows(2).all(|w| w[0] < w[1]));
    }
}
