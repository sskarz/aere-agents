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

impl Apps {
    pub(crate) fn comes(&self, id: u64, app: App) {
        self.0.send_modify(|open| {
            open.ends_with_last &= app.0 != ClientKind::LocalUi;
            open.apps.insert(id, app);
        });
    }

    pub(crate) fn goes(&self, id: u64) {
        self.0.send_modify(|open| _ = open.apps.remove(&id));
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
        let may_work = || core.config().threads.keep_working && core.is_busy();
        self.all_gone_after(tokio::time::sleep, may_work).await
    }

    async fn all_gone_after<R: Future<Output = ()>>(
        &self,
        rests: impl Fn(Duration) -> R,
        is_at_work: impl Fn() -> bool,
    ) -> bool {
        let mut sees = self.0.subscribe();
        let mut rest = COMES_BACK;
        loop {
            let gone = |open: &Open| open.apps.is_empty() || !open.ends_with_last;
            let is_wanted = (sees.wait_for(gone).await).map_or(true, |open| !open.ends_with_last);
            if is_wanted {
                return false;
            }
            tokio::select! {
                _ = sees.changed() => rest = COMES_BACK,
                () = rests(rest) => match is_at_work() {
                    true => rest = LOOKS,
                    false => return true,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::sync::{mpsc, oneshot};

    const HERE: App = (ClientKind::LocalUi, Some(1));
    const THERE: App = (ClientKind::RemoteUi, Some(2));

    /// Its waits, each of which ends when the test says so.
    struct Watched {
        apps: Apps,
        works: Arc<AtomicBool>,
        waits: mpsc::UnboundedReceiver<(Duration, oneshot::Sender<()>)>,
        gone: tokio::task::JoinHandle<bool>,
    }

    /// This computer's app ended while another one's was here.
    fn watched() -> Watched {
        let apps = Apps::default();
        let works = Arc::new(AtomicBool::new(false));
        apps.comes(1, HERE);
        apps.comes(2, THERE);
        assert!(!apps.ends(Some(HERE)));
        let (tells, waits) = mpsc::unbounded_channel();
        let gone = tokio::spawn({
            let (apps, works) = (apps.clone(), works.clone());
            async move {
                let rests = |time| {
                    let (over, is_over) = oneshot::channel();
                    tells.send((time, over)).unwrap();
                    async { _ = is_over.await }
                };
                let is_at_work = || works.load(Ordering::SeqCst);
                apps.all_gone_after(rests, is_at_work).await
            }
        });
        Watched {
            apps,
            works,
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
        it.works.store(true, Ordering::SeqCst);
        it.apps.goes(2);
        let (_, over) = it.waits.recv().await.unwrap();
        over.send(()).unwrap();
        let (time, over) = it.waits.recv().await.unwrap();
        assert_eq!(time, LOOKS);
        it.works.store(false, Ordering::SeqCst);
        over.send(()).unwrap();
        assert!(it.gone.await.unwrap());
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
