use std::{num::NonZeroUsize, process::Command, time::Duration};

use compio_zbus::CompioRuntime;
use futures_channel::{mpsc, oneshot};
use futures_util::StreamExt;
use yaki::tray::{Action, Tray};
use zbus::{
    Connection, Proxy, Variant,
    message::{Flags, Header},
};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";

struct Watcher {
    registered: mpsc::UnboundedSender<String>,
    reply: Option<oneshot::Receiver<()>>,
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    async fn register_status_notifier_item(
        &mut self,
        path: &str,
        #[zbus(header)] header: Header<'_>,
    ) {
        assert_eq!(path, "/StatusNotifierItem");
        assert!(!header.primary().flags().contains(Flags::NO_REPLY_EXPECTED));
        self.registered
            .unbounded_send(header.sender().unwrap().to_string())
            .unwrap();
        if let Some(reply) = self.reply.take() {
            reply.await.unwrap();
        }
    }
}

async fn host(
    runtime: CompioRuntime,
    reply: Option<oneshot::Receiver<()>>,
) -> (Connection, mpsc::UnboundedReceiver<String>) {
    let (registered, rx) = mpsc::unbounded();
    let conn = zbus::connection::Builder::session()
        .runtime(runtime)
        .serve_at("/StatusNotifierWatcher", Watcher { registered, reply })
        .name(WATCHER)
        .build()
        .await
        .unwrap();
    (conn, rx)
}

async fn exercise() {
    let (runtime, _owner) = CompioRuntime::new(NonZeroUsize::MIN).unwrap();
    let (tray, mut actions) = Tray::connect("On battery".into()).await.unwrap();
    let (first, mut registered) = host(runtime.clone(), None).await;
    let service = registered.next().await.unwrap();
    first.close().await.unwrap();

    // Losing the name does not disconnect this watcher or finish its pending call.
    let (reply, wait) = oneshot::channel();
    let (outgoing, mut registered) = host(runtime.clone(), Some(wait)).await;
    assert_eq!(registered.next().await.unwrap(), service);
    assert!(outgoing.release_name(WATCHER).await.unwrap());
    let (second, mut registered) = host(runtime, None).await;
    assert_eq!(registered.next().await.unwrap(), service);
    reply.send(()).unwrap();

    let item = Proxy::new(
        &second,
        service.as_str(),
        "/StatusNotifierItem",
        "org.kde.StatusNotifierItem",
    )
    .await
    .unwrap();
    let mut changes = item.receive_signal("NewToolTip").await.unwrap();
    tray.set_tooltip("Charging".into()).await.unwrap();
    changes.next().await.unwrap();
    let (_, _, _, text): (String, Vec<(i32, i32, Vec<u8>)>, String, String) =
        item.get_property("ToolTip").await.unwrap();
    assert_eq!(text, "Charging");
    item.call::<_, _, ()>("ProvideXdgActivationToken", &"click")
        .await
        .unwrap();
    item.call::<_, _, ()>("Activate", &(0i32, 0i32))
        .await
        .unwrap();
    assert_eq!(
        actions.next().await,
        Some(Action::Show(Some("click".into())))
    );
    let menu = Proxy::new(
        &second,
        service.as_str(),
        "/MenuBar",
        "com.canonical.dbusmenu",
    )
    .await
    .unwrap();
    let reply = menu
        .call_method("GetLayout", &(0i32, -1i32, Vec::<String>::new()))
        .await
        .unwrap();
    type Node = (
        i32,
        std::collections::HashMap<String, zbus::OwnedVariant>,
        Vec<zbus::OwnedVariant>,
    );
    let (_, (_, _, children)): (u32, Node) = reply.body().deserialize().unwrap();
    assert_eq!(children.len(), 2);
    for (id, action) in [(1, Action::Show(None)), (2, Action::Quit)] {
        menu.call::<_, _, ()>("Event", &(id, "clicked", Variant::from(0i32), 0u32))
            .await
            .unwrap();
        assert_eq!(actions.next().await, Some(action));
    }
    tray.shutdown().await.unwrap();
    assert!(item.call_method("Activate", &(0i32, 0i32)).await.is_err());
}

#[test]
fn hosts_register_activate_and_restart() {
    const CHILD: &str = "YAKI_TRAY_TEST_PRIVATE_BUS";
    if std::env::var_os(CHILD).is_none() {
        assert!(
            Command::new("dbus-run-session")
                .arg("--")
                .arg(std::env::current_exe().unwrap())
                .args(["--exact", "hosts_register_activate_and_restart"])
                .env(CHILD, "1")
                .status()
                .unwrap()
                .success()
        );
        return;
    }
    compio::runtime::Runtime::new().unwrap().block_on(async {
        compio::time::timeout(Duration::from_secs(15), exercise())
            .await
            .unwrap();
    });
}
