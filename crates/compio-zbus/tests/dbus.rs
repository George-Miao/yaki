use std::{num::NonZeroUsize, process::Command, time::Duration};

use compio_zbus::CompioRuntime;

#[test]
fn private_bus_handshake_and_method_reply() {
    // Give this test its own bus. Do not depend on the user's desktop session.
    const CHILD: &str = "YAKI_TEST_PRIVATE_BUS";
    if std::env::var_os(CHILD).is_none() {
        let status = Command::new("dbus-run-session")
            .arg("--")
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "private_bus_handshake_and_method_reply"])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    compio::runtime::Runtime::new().unwrap().block_on(async {
        compio::time::timeout(Duration::from_secs(10), round_trip())
            .await
            .unwrap();
    });
}

async fn round_trip() {
    use zbus::runtime::traits::{Runtime, TaskHandle};
    let (runtime, owner) = CompioRuntime::new(NonZeroUsize::MIN).unwrap();
    let connection = zbus::connection::Builder::session()
        .runtime(runtime.clone())
        .build()
        .await
        .unwrap();
    let reply = connection
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetId",
            &(),
        )
        .await
        .unwrap();
    let id: String = reply.body().deserialize().unwrap();
    assert!(id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit()));
    let (started, running) = futures_channel::oneshot::channel();
    let (held, released) = futures_channel::oneshot::channel::<()>();
    runtime
        .spawn("pending connection", async move {
            let _held = (connection, held);
            started.send(()).unwrap();
            std::future::pending::<()>().await;
        })
        .detach();
    running.await.unwrap();
    drop(runtime);
    drop(owner);
    assert!(released.await.is_err());
}
