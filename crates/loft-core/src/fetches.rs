// Added for Aere Agents.
//! What a chat's copy starts from is fetched before the copy's turn to be made
//! comes (`Core::worktree_lock`): a remote that is slow or doesn't answer
//! holds up the chats that need it, and no others.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Instant;

use loft_git::worktree as wt;
use loft_protocol::{PermissionMode, Thread, ThreadStatus};

use crate::git_filters::by_mode;
use crate::lock;

/// The repository, its remote and the branch there.
type What = (PathBuf, String, String);
/// How a fetch ended, for all who asked for it.
type Done = Result<(), Arc<anyhow::Error>>;
type LastOf = Arc<Mutex<Option<(Instant, Done)>>>;

/// The last fetch of each that somebody waits for.
static LAST: LazyLock<Mutex<HashMap<(What, bool), LastOf>>> = LazyLock::new(Mutex::default);

fn what(repo: &Path, remote: &str, branch: &str) -> What {
    (repo.to_owned(), remote.to_owned(), branch.to_owned())
}

/// The remotes of one chat's repositories, and what was fetched for it.
#[derive(Default)]
pub(crate) struct Remotes {
    env: Arc<HashMap<String, String>>,
    fetched: HashMap<What, Done>,
}

impl Remotes {
    pub fn new(env: Arc<HashMap<String, String>>) -> Self {
        let fetched = HashMap::new();
        Self { env, fetched }
    }

    /// Has the newest of it here, for [`Self::fetch`] later. What fails is said
    /// then. `thread`: whose it is, which says what git may start. Blocking.
    pub fn fetch_ahead(&mut self, thread: &Thread, repo: &Path, remote: &str, branch: &str) {
        let what = what(repo, remote, branch);
        // (As [`by_mode`] has it.)
        let is_full = thread.permission_mode == Some(PermissionMode::FullAccess)
            && thread.status != ThreadStatus::Archived;
        let done = shared(&(what.clone(), is_full), || {
            let _lets = by_mode(thread);
            wt::fetch(repo, remote, branch, &self.env)
        });
        self.fetched.insert(what, done);
    }

    /// As it was fetched ahead, or else fetched now. Blocking.
    pub fn fetch(&self, repo: &Path, remote: &str, branch: &str) -> Done {
        match self.fetched.get(&what(repo, remote, branch)) {
            Some(done) => done.clone(),
            None => wt::fetch(repo, remote, branch, &self.env).map_err(Arc::new),
        }
    }
}

/// Fetches it, or waits for a fetch of the same that somebody else begins
/// from now on, for a chat with as much access.
fn shared(what: &(What, bool), fetch: impl FnOnce() -> anyhow::Result<()>) -> Done {
    let asked = Instant::now();
    let of_it = lock(&LAST).entry(what.clone()).or_default().clone();
    let mut last = lock(&of_it);
    let done = match &*last {
        // (One that began before may have missed what was pushed since.)
        Some((began, done)) if *began >= asked => done.clone(),
        _ => {
            let began = Instant::now();
            let done = fetch().map_err(Arc::new);
            last.insert((began, done)).1.clone()
        }
    };
    drop(last);
    drop(of_it);
    lock(&LAST).retain(|_, of_it| Arc::strong_count(of_it) > 1);
    done
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc;

    fn of(repo: &str) -> (What, bool) {
        (what(Path::new(repo), "origin", "main"), false)
    }

    #[test]
    fn nobody_gets_an_earlier_one() {
        let what = of("/an-earlier-one");
        assert!(shared(&what, || Ok(())).is_ok());
        let failed = shared(&what, || anyhow::bail!(loft_git::TookTooLong));
        assert!(failed.unwrap_err().is::<loft_git::TookTooLong>());
        assert!(shared(&what, || Ok(())).is_ok());
        assert!(!lock(&LAST).contains_key(&what));
    }

    /// Nine chats that ask while a tenth fetches: how often it is fetched for
    /// them, if that ends so.
    fn fetched_for_nine(repo: &str, done: fn() -> anyhow::Result<()>) -> u64 {
        let what = of(repo);
        let (goes_on, waits) = mpsc::channel::<()>();
        let (began, has_begun) = mpsc::channel();
        let count = AtomicU64::new(0);
        std::thread::scope(|scope| {
            let first = scope.spawn(|| {
                shared(&what, move || {
                    began.send(()).unwrap();
                    waits.recv().unwrap();
                    Ok(())
                })
            });
            has_begun.recv().unwrap();
            let others = [(); 9].map(|()| {
                scope.spawn(|| {
                    shared(&what, || {
                        count.fetch_add(1, Ordering::Relaxed);
                        done()
                    })
                })
            });
            // The map has it, and each of the ten.
            while Arc::strong_count(&lock(&LAST)[&what]) < 11 {
                std::thread::yield_now();
            }
            assert_eq!(count.load(Ordering::Relaxed), 0);
            goes_on.send(()).unwrap();
            assert!(first.join().unwrap().is_ok());
            for other in others {
                assert_eq!(other.join().unwrap().is_ok(), done().is_ok());
            }
        });
        count.into_inner()
    }

    #[test]
    fn those_who_wait_share_the_next_one() {
        assert_eq!(fetched_for_nine("/share-it", || Ok(())), 1);
        let slow = || anyhow::bail!(loft_git::TookTooLong);
        assert_eq!(fetched_for_nine("/share-it-slow", slow), 1);
    }
}
