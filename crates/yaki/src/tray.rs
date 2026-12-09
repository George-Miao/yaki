//! Yaki's session tray item. The application owns the handle and consumes actions on its UI thread.

use std::num::NonZeroUsize;

use compio_zbus::{CompioRuntime, RuntimeOwner};
use futures_channel::mpsc::{self, UnboundedReceiver};
use futures_util::StreamExt;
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
            Ok(owner) => Some(owner.to_string()),
            Err(zbus::fdo::Error::NameHasNoOwner(_)) => None,
            Err(e) => return Err(Error::Bus { source: e.into() }),
        };
        let conn = connection.clone();
        runtime
            .spawn("tray watcher", async move {
                let mut last = None;
                let mut owner = initial;
                loop {
                    if owner != last {
                        if let Some(dest) = &owner {
                            if let Err(error) = conn
                                .call_method(
                                    Some(dest.as_str()),
                                    WATCHER_PATH,
                                    Some(WATCHER),
                                    "RegisterStatusNotifierItem",
                                    &ITEM_PATH,
                                )
                                .await
                            {
                                eprintln!("Cannot register the tray item: {error}");
                            }
                        }
                        last = owner;
                    }
                    let Some(next) = changes.next().await else {
                        break;
                    };
                    owner = next.map(|name| name.to_string());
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
