//! Yaki's session tray item. The application owns the handle and consumes actions on its UI thread.

use std::num::NonZeroUsize;

use compio_zbus::{CompioRuntime, RuntimeOwner};
use futures_channel::mpsc::{self, UnboundedReceiver};
use futures_util::{
    StreamExt,
    future::{Either, ready, select},
};
use snafu::{ResultExt, Snafu};
use zbus::{
    Connection,
    fdo::DBusProxy,
    names::BusName,
    object_server::InterfaceRef,
    runtime::traits::{Runtime, TaskHandle},
};

use crate::{item::Item, menu::Menu};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM_PATH: &str = "/StatusNotifierItem";

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Show(Option<String>),
    Quit,
}

#[derive(Debug, Snafu)]
pub enum Error {
    #[snafu(display("Cannot start the Compio tray runtime: {source}"))]
    Runtime { source: std::io::Error },
    #[snafu(display("Cannot set up the session tray: {source}"))]
    Bus { source: zbus::Error },
}

pub struct Tray {
    item: InterfaceRef<Item>,
    connection: Connection,
    _owner: RuntimeOwner,
}

impl Tray {
    /// Export the item before registering it. The watcher can start later than yaki.
    pub async fn connect(tooltip: String) -> Result<(Self, UnboundedReceiver<Action>), Error> {
        let (runtime, owner) = CompioRuntime::new(NonZeroUsize::MIN).context(RuntimeSnafu)?;
        let (send, actions) = mpsc::unbounded();
        let connection = zbus::connection::Builder::session()
            .runtime(runtime.clone())
            .serve_at(ITEM_PATH, Item::new(send.clone(), tooltip))
            .serve_at(crate::menu::PATH, Menu::new(send))
            .build()
            .await
            .context(BusSnafu)?;
        let item = connection
            .object_server()
            .interface(ITEM_PATH)
            .await
            .context(BusSnafu)?;
        let watcher = zbus::Proxy::new(&connection, WATCHER, WATCHER_PATH, WATCHER)
            .await
            .context(BusSnafu)?;
        // Subscribe first. A replacement between the query and registration must not be lost.
        let mut changes = watcher.receive_owner_changed().await.context(BusSnafu)?;
        let dbus = DBusProxy::new(&connection).await.context(BusSnafu)?;
        let name = BusName::try_from(WATCHER).expect("valid watcher bus name");
        let initial = match dbus.get_name_owner(name).await {
            Ok(owner) => Some(owner.into_inner()),
            Err(zbus::fdo::Error::NameHasNoOwner(_)) => None,
            Err(e) => return Err(Error::Bus { source: e.into() }),
        };
        let conn = connection.clone();
        runtime
            .spawn("tray watcher", async move {
                let mut next = Some(initial);
                while let Some(owner) = next {
                    // A queued signal can repeat the initial snapshot.
                    let mut distinct = changes.by_ref().filter(|new| ready(new != &owner));
                    let changed = distinct.next();
                    let Some(dest) = &owner else {
                        next = changed.await;
                        continue;
                    };

                    let register = conn.call_method(
                        Some(dest.as_ref()),
                        WATCHER_PATH,
                        Some(WATCHER),
                        "RegisterStatusNotifierItem",
                        &ITEM_PATH,
                    );
                    futures_util::pin_mut!(register);
                    // A watcher can give up its name without ever replying.
                    next = match select(register, changed).await {
                        Either::Left((reply, changed)) => {
                            if let Err(error) = reply {
                                eprintln!("Cannot register the tray item: {error}");
                            }
                            changed.await
                        }
                        Either::Right((new, _)) => new,
                    };
                }
            })
            .detach();
        Ok((
            Self {
                item,
                connection,
                _owner: owner,
            },
            actions,
        ))
    }

    pub async fn set_tooltip(&self, text: String) -> zbus::Result<()> {
        self.item
            .get_mut()
            .await
            .update(text, self.item.signal_emitter())
            .await
    }

    /// Close the connection to remove the item from the host.
    pub async fn shutdown(self) -> zbus::Result<()> {
        self.connection.close().await
    }
}
