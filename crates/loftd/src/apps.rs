// Added for Aere Agents.
//! The person's apps on this daemon, and what becomes of it once they are gone.

use loft_core::Core;
use loft_protocol::ClientKind;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

/// Those on this computer, and another one's over SSH, by connection.
#[derive(Clone, Default)]
pub(crate) struct Apps(Arc<watch::Sender<Open>>);

#[derive(Default)]
struct Open {
    apps: HashMap<u64, App>,
    /// This computer's app ended while another one's was here: with the last of them the daemon ends too.
    ends_with_last: bool,
}

/// Which app: how it is connected, and its process.
pub(crate) type App = (ClientKind, Option<u32>);

/// A line that broke may come back so soon.
const COMES_BACK: Duration = Duration::from_secs(10);
/// So often it looks whether the agents are done, while nobody is there who hears it.
const LOOKS: Duration = Duration::from_secs(60);
/// So often in a row nothing may be at work: a coordinator waits a little before it reads its threads' reports.
const DONE: u32 = 3;

/// What is left to do without an app.
#[derive(Clone, Copy)]
enum Left {
    /// The person wants none of it.
    Unwanted,
    Work,
    Nothing,
}

impl Apps {
    pub(crate) fn comes(&self, id: u64, app: App) {
        self.0.send_modify(|open| {
            open.ends_with_last &= app.0 != ClientKind::LocalUi;
            open.apps.insert(id, app);
        });
    }

    pub(crate) fn goes(&self, id: u64) {
        // (Agents' lines and browsers' go by here too.)
        (self.0).send_if_modified(|open| open.apps.remove(&id).is_some());
    }

    /// `app` ends, with all its connections. Whether it was the last one.
    pub(crate) fn ends(&self, app: Option<App>) -> bool {
        let mut is_last = false;
        self.0.send_modify(|open| {
            // (An older app doesn't say its process.)
            (open.apps).retain(|_, other| other.1.is_none() || Some(*other) != app);
            is_last = open.apps.is_empty();
            open.ends_with_last = !is_last;
        });
        is_last
    }

    /// After an `ends` that wasn't the last: once the others are gone too, and no agent works that may go on without an app.
    /// `false`: this computer's app is back, which decides again when it goes.
    pub(crate) async fn all_gone(&self, core: &Core) -> bool {
        let left = || match core.config().threads.keep_working {
            false => Left::Unwanted,
            true if core.has_work_left() => Left::Work,
            true => Left::Nothing,
        };
        self.all_gone_after(tokio::time::sleep, left).await
    }

    async fn all_gone_after<R: Future<Output = ()>>(
        &self,
        rests: impl Fn(Duration) -> R,
        left: impl Fn() -> Left,
    ) -> bool {
        let mut sees = self.0.subscribe();
        let (mut rest, mut done) = (COMES_BACK, 0);
        loop {
            let gone = |open: &Open| open.apps.is_empty() || !open.ends_with_last;
            let is_wanted = (sees.wait_for(gone).await).map_or(true, |open| !open.ends_with_last);
            if is_wanted {
                return false;
            }
            tokio::select! {
                _ = sees.changed() => (rest, done) = (COMES_BACK, 0),
                () = rests(rest) => {
                    rest = LOOKS;
                    done = match left() {
                        Left::Unwanted => return true,
                        Left::Work => 0,
                        Left::Nothing => done + 1,
                    };
                    if done == DONE {
                        return true;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tokio::sync::{mpsc, oneshot};

    const HERE: App = (ClientKind::LocalUi, Some(1));
    const THERE: App = (ClientKind::RemoteUi, Some(2));

    /// Its waits, each of which ends when the test says so.
    struct Watched {
        apps: Apps,
        left: Arc<Mutex<Left>>,
        waits: mpsc::UnboundedReceiver<(Duration, oneshot::Sender<()>)>,
        gone: tokio::task::JoinHandle<bool>,
    }

    /// This computer's app ended while another one's was here.
    fn watched() -> Watched {
        let apps = Apps::default();
        let left = Arc::new(Mutex::new(Left::Unwanted));
        apps.comes(1, HERE);
        apps.comes(2, THERE);
        assert!(!apps.ends(Some(HERE)));
        let (tells, waits) = mpsc::unbounded_channel();
        let gone = tokio::spawn({
            let (apps, left) = (apps.clone(), left.clone());
            async move {
                let rests = |time| {
                    let (over, is_over) = oneshot::channel();
                    tells.send((time, over)).unwrap();
                    async { _ = is_over.await }
                };
                apps.all_gone_after(rests, || *left.lock().unwrap()).await
            }
        });
        Watched {
            apps,
            left,
            waits,
            gone,
        }
    }

    #[tokio::test]
    async fn a_line_that_comes_back_begins_the_wait_anew() {
        let mut it = watched();
        it.apps.goes(2);
        let (time, over) = it.waits.recv().await.unwrap();
        assert_eq!(time, COMES_BACK);
        // Some agent's line, which is none of the apps.
        it.apps.goes(99);
        assert!(it.waits.try_recv().is_err());
        it.apps.comes(3, THERE);
        it.apps.goes(3);
        let (time, now) = it.waits.recv().await.unwrap();
        assert_eq!(time, COMES_BACK);
        assert!(over.send(()).is_err(), "the first wait is over");
        now.send(()).unwrap();
        assert!(it.gone.await.unwrap());
    }

    #[tokio::test]
    async fn agents_at_work_keep_it() {
        let mut it = watched();
        *it.left.lock().unwrap() = Left::Nothing;
        it.apps.goes(2);
        // A coordinator goes on with what its threads did, and is done then.
        let looks = [Left::Nothing, Left::Nothing, Left::Work];
        let done = [Left::Nothing; 3];
        for (n, left) in looks.into_iter().chain(done).enumerate() {
            let (time, over) = it.waits.recv().await.unwrap();
            assert_eq!(time, if n == 0 { COMES_BACK } else { LOOKS });
            *it.left.lock().unwrap() = left;
            over.send(()).unwrap();
        }
        assert!(it.gone.await.unwrap());
        assert!(it.waits.recv().await.is_none());
    }

    #[tokio::test]
    async fn this_computer_s_app_decides_again() {
        let mut it = watched();
        it.apps.goes(2);
        let (_, over) = it.waits.recv().await.unwrap();
        it.apps.comes(3, HERE);
        assert!(!it.gone.await.unwrap());
        assert!(over.send(()).is_err());
        // It went without asking for the end, so the engine stays.
        it.apps.goes(3);
        assert!(!it.apps.0.borrow().ends_with_last);
    }
}
