// Changed for Aere Agents: new here.
//! Notifications on Linux: the desktop's own (org.freedesktop.Notifications). GPUI has them too, but can't take one back.

use super::Post;
use futures::StreamExt as _;
use gpui_kit::{App, Task};
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use zbus::proxy::OwnerChangedStream;
use zbus::{Connection, connection::Builder, zvariant::Value};

/// So long the desktop has for an answer.
const PATIENCE: Duration = Duration::from_secs(10);
/// What the press on the notification itself is called.
const PRESSED: &str = "default";

#[zbus::proxy(
    interface = "org.freedesktop.Notifications",
    default_service = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications",
    gen_blocking = false
)]
trait Notifications {
    fn get_capabilities(&self) -> zbus::Result<Vec<String>>;

    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: &[&str],
        hints: HashMap<&str, Value<'_>>,
        expire_timeout: i32,
    ) -> zbus::Result<u32>;

    fn close_notification(&self, id: u32) -> zbus::Result<()>;

    #[zbus(signal)]
    fn action_invoked(&self, id: u32, action: String) -> zbus::Result<()>;

    #[zbus(signal)]
    fn notification_closed(&self, id: u32, reason: u32) -> zbus::Result<()>;
}

enum Wish {
    Show {
        key: String,
        title: String,
        body: String,
    },
    Withdraw(String),
}

pub(super) struct Desktop {
    pressed: UnboundedSender<String>,
    /// Since the first notification.
    wishes: Option<(UnboundedSender<Wish>, Task<()>)>,
}

impl Desktop {
    pub(super) fn new(pressed: UnboundedSender<String>) -> Self {
        Self {
            pressed,
            wishes: None,
        }
    }
}

impl Post for Desktop {
    fn show(&mut self, key: &str, title: &str, body: &str, cx: &App) {
        let (wishes, _) = self.wishes.get_or_insert_with(|| {
            let (wishes, coming) = mpsc::unbounded_channel();
            let connect = || async {
                let session = Builder::session()?;
                session.method_timeout(PATIENCE).build().await
            };
            let work = grant(coming, connect, self.pressed.clone());
            (wishes, cx.background_executor().spawn(work))
        });
        _ = wishes.send(Wish::Show {
            key: key.to_owned(),
            title: title.to_owned(),
            body: body.to_owned(),
        });
    }

    fn withdraw(&mut self, key: &str, _: &App) {
        if let Some((wishes, _)) = &self.wishes {
            _ = wishes.send(Wish::Withdraw(key.to_owned()));
        }
    }
}

/// One after the other, as they come; and the person's presses. It waits for either, and does nothing else.
async fn grant<C: Future<Output = zbus::Result<Connection>>>(
    mut wishes: UnboundedReceiver<Wish>,
    connect: impl Fn() -> C,
    pressed: UnboundedSender<String>,
) {
    let mut line: Option<Line> = None;
    loop {
        let heard = match &mut line {
            None => Heard::Wish(wishes.recv().await),
            Some(line) => tokio::select! {
                wish = wishes.recv() => Heard::Wish(wish),
                signal = line.presses.next() => match signal {
                    Some(signal) => Heard::Press(signal),
                    None => Heard::End,
                },
                signal = line.closes.next() => match signal {
                    Some(signal) => Heard::Close(signal),
                    None => Heard::End,
                },
                owner = line.owners.next() => match owner {
                    Some(owner) => Heard::Owner(owner.is_some()),
                    None => Heard::End,
                },
            },
        };
        let wish = match heard {
            Heard::Wish(None) => return,
            Heard::Wish(Some(wish)) => wish,
            Heard::Press(signal) => {
                if let (Some(line), Ok(args)) = (&line, signal.args())
                    && args.action == PRESSED
                    && let Some(key) = line.key_of(args.id)
                {
                    _ = pressed.send(key);
                }
                continue;
            }
            Heard::Close(signal) => {
                if let (Some(line), Ok(args)) = (&mut line, signal.args()) {
                    line.ids.retain(|_, id| *id != args.id);
                }
                continue;
            }
            Heard::Owner(is_there) => {
                // (One that begins because of our own notification has just been given it.)
                if let Some(line) = &mut line
                    && std::mem::replace(&mut line.is_there, is_there)
                {
                    line.ids.clear();
                }
                continue;
            }
            Heard::End => {
                line = None;
                continue;
            }
        };
        if line.is_none() && matches!(wish, Wish::Show { .. }) {
            line = match Line::new(connect().await).await {
                Ok(line) => Some(line),
                Err(err) => {
                    // There may be a desktop for the next one.
                    tracing::info!("no notifications here: {err}");
                    None
                }
            };
        }
        if let Some(there) = &mut line
            && let Err(err) = there.grant(wish).await
        {
            tracing::info!("a notification: {err}");
        }
    }
}

enum Heard {
    Wish(Option<Wish>),
    Press(ActionInvoked),
    Close(NotificationClosed),
    /// The desktop's part for them ended or began anew. It numbers from the start, and what the old one showed is gone.
    Owner(bool),
    /// Nothing more comes on this line.
    End,
}

/// The line to the desktop.
struct Line {
    desktop: NotificationsProxy<'static>,
    presses: ActionInvokedStream,
    closes: NotificationClosedStream,
    owners: OwnerChangedStream<'static>,
    /// The desktop's part for them runs. (Many begin it only for a notification.)
    is_there: bool,
    /// What the desktop calls each notification that is there.
    ids: HashMap<String, u32>,
    /// It reads what stands under the title as marked up text.
    is_marked_up: bool,
}

impl Line {
    async fn new(connection: zbus::Result<Connection>) -> zbus::Result<Self> {
        let desktop = NotificationsProxy::new(&connection?).await?;
        let can = desktop.get_capabilities().await?;
        Ok(Self {
            presses: desktop.receive_action_invoked().await?,
            closes: desktop.receive_notification_closed().await?,
            is_there: true,
            owners: desktop.inner().receive_owner_changed().await?,
            is_marked_up: can.iter().any(|can| can == "body-markup"),
            ids: HashMap::new(),
            desktop,
        })
    }

    fn key_of(&self, id: u32) -> Option<String> {
        let mut ids = self.ids.iter();
        ids.find(|(_, shown)| **shown == id)
            .map(|(key, _)| key.clone())
    }

    async fn grant(&mut self, wish: Wish) -> zbus::Result<()> {
        match wish {
            Wish::Show { key, title, body } => {
                let instead = self.ids.get(&key).copied().unwrap_or(0);
                let body = if self.is_marked_up {
                    plain(&body)
                } else {
                    body
                };
                let actions = [PRESSED, "Open"];
                let id = (self.desktop)
                    .notify(
                        "Aere Agents",
                        instead,
                        "",
                        &title,
                        &body,
                        &actions,
                        HashMap::new(),
                        -1,
                    )
                    .await?;
                self.ids.insert(key, id);
                Ok(())
            }
            Wish::Withdraw(key) => match self.ids.remove(&key) {
                Some(id) => self.desktop.close_notification(id).await,
                None => Ok(()),
            },
        }
    }
}

/// An agent's words are no markup.
fn plain(text: &str) -> String {
    (text.replace('&', "&amp;"))
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use zbus::object_server::SignalEmitter;

    /// A desktop: it numbers what it shows, and says what it was asked.
    struct Fake {
        asked: UnboundedSender<String>,
        last: u32,
    }

    #[zbus::interface(name = "org.freedesktop.Notifications")]
    impl Fake {
        fn get_capabilities(&self) -> Vec<String> {
            vec!["body".into(), "body-markup".into(), "actions".into()]
        }

        #[allow(clippy::too_many_arguments)]
        fn notify(
            &mut self,
            _app_name: &str,
            replaces_id: u32,
            _app_icon: &str,
            summary: &str,
            body: &str,
            _actions: Vec<String>,
            _hints: HashMap<String, zbus::zvariant::OwnedValue>,
            _expire_timeout: i32,
        ) -> u32 {
            if replaces_id == 0 {
                self.last += 1;
            }
            let id = if replaces_id == 0 {
                self.last
            } else {
                replaces_id
            };
            _ = self.asked.send(format!("show {id}: {summary}, {body}"));
            id
        }

        fn close_notification(&self, id: u32) {
            _ = self.asked.send(format!("close {id}"));
        }

        #[zbus(signal)]
        async fn action_invoked(at: &SignalEmitter<'_>, id: u32, action: &str) -> zbus::Result<()>;

        #[zbus(signal)]
        async fn notification_closed(
            at: &SignalEmitter<'_>,
            id: u32,
            reason: u32,
        ) -> zbus::Result<()>;
    }

    fn show(key: &str, title: &str, body: &str) -> Wish {
        Wish::Show {
            key: key.into(),
            title: title.into(),
            body: body.into(),
        }
    }

    #[tokio::test]
    async fn one_is_shown_changed_pressed_and_taken_back() {
        let all = shown_changed_pressed_and_taken_back();
        tokio::time::timeout(Duration::from_secs(60), all)
            .await
            .expect("it hangs");
    }

    // (Its other name wants `async-io` itself, for this test only.)
    #[allow(deprecated)]
    async fn shown_changed_pressed_and_taken_back() {
        let (asked, mut asks) = mpsc::unbounded_channel();
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let desktop = async {
            let guid = zbus::Guid::generate();
            let fake = Fake { asked, last: 0 };
            (Builder::unix_stream(theirs).server(guid)?.p2p())
                .serve_at("/org/freedesktop/Notifications", fake)?
                .build()
                .await
        };
        let ours = Mutex::new(Some(ours));
        let connect = move || {
            let ours = ours.lock().unwrap().take();
            async move {
                let ours = ours.ok_or(zbus::Error::InvalidReply)?;
                Builder::unix_stream(ours).p2p().build().await
            }
        };
        let (wishes, coming) = mpsc::unbounded_channel();
        let (pressed, mut presses) = mpsc::unbounded_channel();
        let work = tokio::spawn(grant(coming, connect, pressed));
        // Nothing is there to take back, and no line is opened for it.
        _ = wishes.send(Wish::Withdraw("a".into()));
        _ = wishes.send(show("a", "“Kettle” needs you", "Run <b>rm</b> & go?"));
        let desktop = desktop.await.unwrap();
        let first = "show 1: “Kettle” needs you, Run &lt;b&gt;rm&lt;/b&gt; &amp; go?";
        assert_eq!(asks.recv().await.unwrap(), first);
        _ = wishes.send(show("b", "Two", ""));
        assert_eq!(asks.recv().await.unwrap(), "show 2: Two, ");
        // The same one again takes its place.
        _ = wishes.send(show("a", "One", "more"));
        assert_eq!(asks.recv().await.unwrap(), "show 1: One, more");
        let at = SignalEmitter::new(&desktop, "/org/freedesktop/Notifications").unwrap();
        // Another program's, and a button we don't have.
        Fake::action_invoked(&at, 9, PRESSED).await.unwrap();
        Fake::action_invoked(&at, 1, "else").await.unwrap();
        Fake::action_invoked(&at, 2, PRESSED).await.unwrap();
        assert_eq!(presses.recv().await.unwrap(), "b");
        // The person closed that one: there is nothing to take back.
        Fake::notification_closed(&at, 2, 2).await.unwrap();
        Fake::action_invoked(&at, 1, PRESSED).await.unwrap();
        assert_eq!(presses.recv().await.unwrap(), "a");
        _ = wishes.send(show("b", "Two", "anew"));
        assert_eq!(asks.recv().await.unwrap(), "show 3: Two, anew");
        _ = wishes.send(Wish::Withdraw("a".into()));
        assert_eq!(asks.recv().await.unwrap(), "close 1");
        // The desktop's part for them ends, and what it calls 3 later is none of ours. (The bus says so, which there isn't here.)
        let bus = "org.freedesktop.DBus";
        let ended = ("org.freedesktop.Notifications", ":1.1", "");
        let ended = zbus::Message::signal("/org/freedesktop/DBus", bus, "NameOwnerChanged")
            .and_then(|signal| signal.sender(bus))
            .and_then(|signal| signal.build(&ended));
        desktop.send(&ended.unwrap()).await.unwrap();
        // (It hears of that in its own time.)
        loop {
            _ = wishes.send(show("b", "Two", "again"));
            match &*asks.recv().await.unwrap() {
                "show 3: Two, again" => tokio::task::yield_now().await,
                said => break assert_eq!(said, "show 4: Two, again"),
            }
        }
        // Another begins, for that one.
        let began = ("org.freedesktop.Notifications", "", ":1.2");
        let began = zbus::Message::signal("/org/freedesktop/DBus", bus, "NameOwnerChanged")
            .and_then(|signal| signal.sender(bus))
            .and_then(|signal| signal.build(&began));
        desktop.send(&began.unwrap()).await.unwrap();
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        _ = wishes.send(show("b", "Two", "still"));
        assert_eq!(asks.recv().await.unwrap(), "show 4: Two, still");
        // (Its signals come from it now, which these don't say: they end here.)
        let ended = ("org.freedesktop.Notifications", ":1.2", "");
        let ended = zbus::Message::signal("/org/freedesktop/DBus", bus, "NameOwnerChanged")
            .and_then(|signal| signal.sender(bus))
            .and_then(|signal| signal.build(&ended));
        desktop.send(&ended.unwrap()).await.unwrap();
        loop {
            _ = wishes.send(show("b", "Two", "last"));
            match &*asks.recv().await.unwrap() {
                "show 4: Two, last" => tokio::task::yield_now().await,
                said => break assert_eq!(said, "show 5: Two, last"),
            }
        }
        Fake::action_invoked(&at, 4, PRESSED).await.unwrap();
        Fake::action_invoked(&at, 5, PRESSED).await.unwrap();
        assert_eq!(presses.recv().await.unwrap(), "b");
        drop(wishes);
        work.await.unwrap();
        assert!(presses.recv().await.is_none());
    }
}
