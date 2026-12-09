# Tray and window implementation for yaki

Use one unprivileged process per graphical session to own the GTK window, settings, and power sampler. Use Winio and Compio for the application. The panel draws the tray item in a separate process.

## Winio event loop and diagram

Use a synchronous `main`. Select Winio 0.12 with `default-features = false` and features `gtk` and `compio-compat`. Call `App::builder().name(app_id).build()?.block_on(...)` with a dotted application ID. Run the root model with `run_until_event`. Do not nest `#[compio::main]` or `gtk::Application::run`. Winio runs the application future and connects Compio's file descriptor and timers to GLib. Hiding the last window does not finish that future. See the [Winio entry point](https://github.com/compio-rs/winio/blob/911594d176c15ca99b0aca75aa9228426fdc0e8c/winio-example/src/main.rs) and [GTK adapter](https://docs.rs/crate/winio-ui-gtk/0.6.0/source/src/compat.rs).

- Own one `Child<Window>` and one `Child<Canvas>` in the root model. Start with the window hidden for tray startup. Register the tray once, not in `Component::start`: Winio cancels and restarts that listener during message dispatch.
- Clone the root `ComponentSender` for the tray and D-Bus handlers. Keep both message and event payloads `Send`. Use `sender.post(Show { token })` for input. Use `sender.output(...)` only when the root should finish. No extra channel or GTK object is needed in the tray callback. See the [sender](https://docs.rs/crate/winio-elm/0.6.0/source/src/lib.rs) and [dispatch loop](https://docs.rs/crate/winio-elm/0.6.0/source/src/run.rs).
- Map `WindowEvent::Close` to a message that calls `window.hide()`. Keep the close listener active. Do not await hardware reads, settings writes, or tray refreshes inside `update`: the close listener can be inactive during a slow update. Use an asynchronous task and post its result. See the [Winio window](https://docs.rs/crate/winio/0.12.0/source/src/widgets/window.rs) and [GTK window](https://docs.rs/crate/winio-ui-gtk/0.6.0/source/src/widgets/window.rs).
- Keep the latest power sample when hidden. Return `Ok(false)` from a hidden sample update. On show, resize, theme change, or changed visible data, request a render. First lay out the controls from `window.client_size()`. Then obtain `canvas.context()` and draw the complete diagram for that size. The [GTK canvas](https://docs.rs/crate/winio-ui-gtk/0.6.0/source/src/widgets/canvas.rs) records one frame and queues a redraw when the context drops. Use text for direction and unavailable readings. Do not paint a missing measurement as zero.

## Panel and process ownership

| Entry point (proposed) | Responsibility |
|---|---|
| `yaki serve` | Own a well-known session D-Bus name, the sampler, the tray handle, and one window. Acquire the name before starting the sampler or restoring charge limits. |
| `yaki show` | Ask the owner to present its window. Forward `XDG_ACTIVATION_TOKEN` if provided. Do not initialize GTK or start another sampler in the client. |
| `yaki waybar` | Subscribe to the owner's display state. Write the initial state immediately, then write each change to stdout. Do not read sensors in this process. |

The tray uses the [`compio-zbus` workspace crate](crates/compio-zbus) on a dedicated session bus connection. The tray handle owns the runtime shutdown guard. Do not move the guard into a runtime task.

Register the application interface with `serve_at` and request its name with `name`. Install a session D-Bus `.service` file for activation when a client starts first. Start the owner at graphical login if the tray must appear before any client runs.

Expose a `Show` method and one read-only display property for Waybar. Subscribe before reading the initial property. On change, use the latest value, not a backlog of power samples. If the owner exits, end the stream rather than displaying stale power. No client needs a D-Bus method for a hardware write. See the [zbus proxy API](https://docs.rs/zbus/5/zbus/proxy/struct.Proxy.html).

## Waybar

Add `custom/yaki` to one of the bar's module lists. Proposed module configuration:

```json
{
  "custom/yaki": {
    "exec": "yaki waybar",
    "return-type": "json",
    "on-click": "yaki show",
    "exec-on-event": false,
    "restart-interval": 2,
    "escape": true
  }
}
```

Omit `interval` for a continuous process. Use `serde_json` to encode one object per line and flush stdout. Keep diagnostics on stderr. A closed pipe means this client should exit, not that the owner should quit. In text mode, `text` contains the selected source and watts. In icon mode, use a configured symbol in `text` and keep the reading in `tooltip`. Do not require a specific icon font. Keep the tray and Waybar displays independently selectable so that users can avoid duplicate panel items. See the [Waybar custom module](https://github.com/Alexays/Waybar/blob/0.15.0/man/waybar-custom.5.scd).

## Window activation on Wayland

`Action::Show` carries an optional activation token from the tray host. On the UI thread, use the GTK backend's safe [`window.as_window().to_gtk()`](https://docs.rs/winio/0.12.0/winio/prelude/struct.BorrowedWindow.html#method.to_gtk) conversion. Call `set_startup_id(token)` when a token exists, then `present()`. Do not save the token for later clicks.

A request to present a window is not a guarantee of keyboard focus. The compositor decides, particularly when the panel supplies no token. The [Waybar 0.15.0 tray item](https://github.com/Alexays/Waybar/blob/0.15.0/src/modules/sni/item.cpp) calls `Activate` with coordinates. Do not use them to anchor an external GTK popover. Present a normal window. Keep the reading and charge controls accessible as text and standard widgets, not just shapes in the diagram.

## Tray registration and updates

Call `yaki::tray::Tray::connect(tooltip).await`. Keep the handle and consume the action stream on the UI thread. The library exports `org.kde.StatusNotifierItem` at `/StatusNotifierItem` and `com.canonical.dbusmenu` at `/MenuBar`. The watcher can start before or after the application. The item registers again when the watcher gets a new owner.

Use `set_tooltip` to publish a new reading. The panel chooses when to draw it. Primary activation and **Open diagram** request the window. **Quit** requests application shutdown. Call `tray.shutdown().await` to disconnect. None of these operations requires `ksni`, Tokio, or an `async-io` executor.
