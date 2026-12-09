# yaki (焼き)

Build a Linux power monitor and charging control application with Rust and GTK.

- Support Waybar and a standard tray icon. In Waybar, let the user select a power reading or an icon. Open the GTK diagram on click.
- Store UI settings in `$XDG_CONFIG_HOME/yaki/config.toml`. Read external changes at startup.
- Show power flow between the adapter, battery, and system. Reverse the battery flow during discharge. Show a CPU branch only when a separate CPU reading is available.
- Mark calculated power as `Estimated`. Show `Unavailable` if the necessary measurements are missing. Do not use an adapter rating as a measurement.
- Use separate controls for a charging power limit in watts and a charge level limit in percent. Enable each control only when the hardware supports it.
- Remember limits that the user enables. At startup, read the hardware settings and restore an enabled limit only if necessary. Do not assume the hardware keeps a limit during shutdown.

## Technical choices

Use Winio for the GTK interface and Compio for asynchronous work. Winio 0.12 has a GTK 4 backend, but its default Linux backend is Qt. Use these dependency options:

```toml
winio = { version = "0.12", default-features = false, features = ["gtk", "compio-compat"] }
compio = { version = "0.19", features = ["fs", "time"] }
```

Let Winio start the event loop from `main`. Its GTK adapter connects the Compio runtime to GLib. Do not start a second runtime with `#[compio::main]`. The backend requires GTK 4.14 or later. The development shell reports GTK 4.24.0. This is a source review, not a build of the proposed dependencies.

Use the Winio `Canvas` to draw the power flow. Use regular widgets for settings. Open a separate window from the panel. A GTK popover needs a parent widget. A Waybar command or a tray callback does not provide the panel widget.

Sources: [Winio features](https://docs.rs/crate/winio/0.12.0/features), [GTK backend manifest](https://docs.rs/crate/winio-ui-gtk/0.6.0/source/Cargo.toml.orig), [Compio features](https://docs.rs/crate/compio/0.19.0/features), [Winio application](https://docs.rs/crate/winio/0.12.0/source/src/ui/app.rs), [GTK runtime adapter](https://docs.rs/crate/winio-ui-gtk/0.6.0/source/src/compat.rs), [Canvas](https://docs.rs/crate/winio/0.12.0/source/src/widgets/canvas.rs), [GTK popover](https://docs.gtk.org/gtk4/class.Popover.html).

### Configuration and errors

- At startup, use [`dirs::config_dir`](https://docs.rs/dirs/latest/dirs/fn.config_dir.html) to locate `yaki/config.toml`. Use [Figment](https://docs.rs/figment/latest/figment/) with its `toml` feature. Merge the file over serialized defaults, then extract one typed Serde configuration. If the file is invalid, report the error. Do not restore charge limits from invalid settings.
- On a UI change, use [`toml_edit`](https://docs.rs/toml_edit/latest/toml_edit/) to update the selected key without replacing unrelated settings or comments. Save through a temporary file in the same directory. Do not reload other settings until startup.
- Use [SNAFU](https://docs.rs/snafu/latest/snafu/) for application errors. Keep the source error and identify the failed operation and file or device. Distinguish a missing sensor from a read error and an authorization denial.

### Panel integration

See the [tray and window implementation note](TRAY.md) for the process model, activation, and Waybar configuration.

Yaki exports a StatusNotifierItem and a D-Bus menu through `compio-zbus`. Send tray actions to the UI loop. For Waybar text, use its [custom module](https://github.com/Alexays/Waybar/blob/master/man/waybar-custom.5.scd). The panel does not need a plugin.

### Power measurements and controls

See the [Linux hardware support note](HARDWARE.md) for platform evidence and control limits.

- Use [`upower_dbus`](https://docs.rs/upower_dbus/latest/upower_dbus/) for [UPower](https://upower.freedesktop.org/docs/Device.html) status and change notifications where available. Read selected [power supply attributes](https://github.com/torvalds/linux/blob/master/Documentation/ABI/testing/sysfs-class-power) when the source of a value matters. Discover supplies by type and role, not by device name.
- On the development machine, the active UCSI port reported 20 V and 3 A. The Linux [UCSI driver](https://github.com/torvalds/linux/blob/master/drivers/usb/typec/ucsi/psy.c) gets these values from the USB Power Delivery contract. Do not show 60 W as adapter draw. The battery reported current, voltage, and charging status. Use those readings to estimate battery watts. Without an independent input or system measurement, leave those watts unavailable while plugged in.
- If compatible readings exist, estimate system load as input power minus battery charging power, or plus battery discharge power. This includes conversion losses. For CPU package power, use an identified [hwmon](https://docs.kernel.org/hwmon/sysfs-interface.html) power channel or calculate average watts from changes in a [RAPL](https://docs.kernel.org/power/powercap/powercap.html) package energy counter over elapsed time. Handle counter wrap and discard samples across suspend. Do not add nested zones to the package total. The local package counters were not readable by the current user.
- The local battery exposed a stop threshold of 80%. It did not expose a battery charging watt limit. The kernel distinguishes input power limits, charging current limits, and charge level thresholds. Never present one as another. Read back the applied value because a device can round the request.
- Keep the UI unprivileged. The [UPower threshold method](https://upower.freedesktop.org/docs/Device.html) enables a policy, not an arbitrary percentage. For a protected write not covered by a system service, use a small system service with [polkit](https://polkit.pages.freedesktop.org/polkit/polkit.8.html). Authorize the caller, validate the control and value, and resolve the device in the service. Do not accept file paths from the UI. If startup restoration requires interactive authorization, report that the limit was not restored.
