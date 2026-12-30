// Added for Aere Agents.
//! What a chat's copy starts from is fetched before the copy's turn to be made
//! comes (`Core::worktree_lock`): a remote that is slow or doesn't answer
//! holds up the chats that need it, and no others.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Instant;

use crate::lock;

/// The repository, its remote and the branch there.
type What = (PathBuf, String, String);
/// How a fetch ended, for all who asked for it.
pub(crate) type Done = Result<(), Arc<anyhow::Error>>;

#[derive(Clone)]
struct Fetch {
    began: Instant,
    done: Done,
}

type LastOf = Arc<Mutex<Option<Fetch>>>;

/// The last fetch of each that somebody has a [`Fetched`] of or waits for.
static LAST: LazyLock<Mutex<HashMap<What, LastOf>>> = LazyLock::new(Mutex::default);
static KEPT: Mutex<Vec<(u64, What, Fetch)>> = Mutex::new(Vec::new());

/// While it is held, [`kept`] says how this fetch ended.
pub(crate) struct Fetched(u64);

impl Drop for Fetched {
    fn drop(&mut self) {
        lock(&KEPT).retain(|(id, ..)| *id != self.0);
    }
}

/// Fetches it, or waits for a fetch of the same that somebody else begins
/// from now on. Blocking.
pub(crate) fn ahead(
    repo: &Path,
    remote: &str,
    branch: &str,
    fetch: impl FnOnce() -> anyhow::Result<()>,
) -> Fetched {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let asked = Instant::now();
    let what = (repo.to_owned(), remote.to_owned(), branch.to_owned());
    let of_it = lock(&LAST).entry(what.clone()).or_default().clone();
    let mut last = lock(&of_it);
    let fetched = match &*last {
        // (One that began before may have missed what was pushed since.)
        Some(other) if other.began >= asked => other.clone(),
        _ => {
            let began = Instant::now();
            let done = fetch().map_err(Arc::new);
            last.insert(Fetch { began, done }).clone()
        }
    };
    drop(last);
    drop(of_it);
    lock(&LAST).retain(|_, of_it| Arc::strong_count(of_it) > 1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    lock(&KEPT).push((id, what, fetched));
    Fetched(id)
}

/// How the newest fetch of it ended that somebody holds.
pub(crate) fn kept(repo: &Path, remote: &str, branch: &str) -> Option<Done> {
    let kept = lock(&KEPT);
    let of_it = kept.iter().filter(|(_, (its_repo, its_remote, its), _)| {
        its_repo == repo && its_remote == remote && its == branch
    });
    let newest = of_it.map(|(.., fetch)| fetch).max_by_key(|f| f.began)?;
    Some(newest.done.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn it_is_known_as_long_as_it_is_held() {
        let repo = Path::new("/known-as-long-as-held");
        let first = ahead(repo, "origin", "main", || Ok(()));
        assert!(kept(repo, "origin", "main").unwrap().is_ok());
        assert!(kept(repo, "origin", "other").is_none());
        assert!(kept(repo, "fork", "main").is_none());
        // The newest counts, and why it failed stays known.
        let failed = ahead(repo, "origin", "main", || {
            anyhow::bail!(loft_git::TookTooLong)
        });
        let done = kept(repo, "origin", "main").unwrap();
        assert!(done.unwrap_err().is::<loft_git::TookTooLong>());
        drop(failed);
        assert!(kept(repo, "origin", "main").unwrap().is_ok());
        drop(first);
        assert!(kept(repo, "origin", "main").is_none());
        assert!(!lock(&LAST).keys().any(|(of, ..)| of == repo));
    }

    /// Ten chats that start at once: the first fetches, and one more for the
    /// nine that asked while it did.
    #[test]
    fn those_who_wait_share_the_next_one() {
        let repo = Path::new("/share-the-next-one");
        let (goes_on, waits) = mpsc::channel::<()>();
        let (began, has_begun) = mpsc::channel();
        let count = AtomicU64::new(0);
        std::thread::scope(|scope| {
            let first = scope.spawn(|| {
                ahead(repo, "origin", "main", move || {
                    began.send(()).unwrap();
                    waits.recv().unwrap();
                    Ok(())
                })
            });
            has_begun.recv().unwrap();
            let others: Vec<_> = (0..9)
                .map(|_| {
                    scope.spawn(|| {
                        ahead(repo, "origin", "main", || {
                            count.fetch_add(1, Ordering::Relaxed);
                            Ok(())
                        })
                    })
                })
                .collect();
            // All of them wait for the first: it, the list and each hold it.
            let what = (repo.to_owned(), "origin".into(), "main".into());
            let wait_for_it = || Arc::strong_count(&lock(&LAST)[&what]);
            while wait_for_it() < 11 {
                std::thread::yield_now();
            }
            assert_eq!(count.load(Ordering::Relaxed), 0);
            goes_on.send(()).unwrap();
            drop(first.join().unwrap());
            others.into_iter().for_each(|o| drop(o.join().unwrap()));
        });
        assert_eq!(count.load(Ordering::Relaxed), 1);
    }
}
