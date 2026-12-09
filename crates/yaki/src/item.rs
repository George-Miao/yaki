use std::time::{Duration, Instant};

use futures_channel::mpsc::UnboundedSender;
use zbus::message::Header;
use zbus::names::UniqueName;
use zbus::object_server::SignalEmitter;
use zbus::{ObjectPath, fdo};

use crate::tray::Action;

const ICON: &str = "battery-symbolic";
const TITLE: &str = "Yaki";
type Pixmaps = Vec<(i32, i32, Vec<u8>)>;

pub(crate) struct Item {
    sender: UnboundedSender<Action>,
    tooltip: String,
    token: Option<(UniqueName<'static>, Instant, String)>,
}

impl Item {
    pub(crate) fn new(sender: UnboundedSender<Action>, tooltip: String) -> Self {
        Self {
            sender,
            tooltip,
            token: None,
        }
    }

    pub(crate) async fn update(
        &mut self,
        tooltip: String,
        emitter: &SignalEmitter<'_>,
    ) -> zbus::Result<()> {
        if self.tooltip != tooltip {
            self.tooltip = tooltip;
            Self::new_tool_tip(emitter).await?;
            self.tool_tip_changed(emitter).await?;
        }
        Ok(())
    }

    fn show(&mut self, header: &Header<'_>) -> fdo::Result<()> {
        // The token belongs to one interaction from this host, never a later click.
        let token = self.token.take().and_then(|(host, received, token)| {
            (Some(&host) == header.sender() && received.elapsed() <= Duration::from_millis(100))
                .then_some(token)
        });
        self.sender
            .unbounded_send(Action::Show(token))
            .map_err(|_| {
                fdo::Error::Failed("The application is no longer accepting tray actions".into())
            })
    }
}

// Process a host's token and activation in the order its messages reach the bus.
#[zbus::interface(name = "org.kde.StatusNotifierItem", spawn = false)]
impl Item {
    #[zbus(property(emits_changed_signal = "const"))]
    fn category(&self) -> &str {
        "Hardware"
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn id(&self) -> &str {
        "yaki"
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn title(&self) -> &str {
        TITLE
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn status(&self) -> &str {
        "Active"
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn window_id(&self) -> i32 {
        0
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn icon_theme_path(&self) -> &str {
        ""
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn icon_name(&self) -> &str {
        ICON
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn icon_pixmap(&self) -> Pixmaps {
        Vec::new()
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn overlay_icon_name(&self) -> &str {
        ""
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn overlay_icon_pixmap(&self) -> Pixmaps {
        Vec::new()
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn attention_icon_name(&self) -> &str {
        ""
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn attention_icon_pixmap(&self) -> Pixmaps {
        Vec::new()
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn attention_movie_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn tool_tip(&self) -> (&str, Pixmaps, &str, &str) {
        (ICON, Vec::new(), TITLE, &self.tooltip)
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn menu(&self) -> ObjectPath<'static> {
        ObjectPath::from_static_str_unchecked("/MenuBar")
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn item_is_menu(&self) -> bool {
        false
    }

    fn provide_xdg_activation_token(&mut self, token: String, #[zbus(header)] header: Header<'_>) {
        self.token = header
            .sender()
            .filter(|_| !token.is_empty())
            .map(|host| (host.to_owned(), Instant::now(), token));
    }

    fn activate(
        &mut self,
        _x: i32,
        _y: i32,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<()> {
        self.show(&header)
    }

    fn secondary_activate(
        &mut self,
        _x: i32,
        _y: i32,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<()> {
        self.show(&header)
    }

    fn context_menu(&mut self, _x: i32, _y: i32) -> fdo::Result<()> {
        self.token = None;
        Err(fdo::Error::NotSupported(
            "Use the exported menu at /MenuBar".into(),
        ))
    }

    fn scroll(&mut self, _delta: i32, _orientation: &str) -> fdo::Result<()> {
        self.token = None;
        Err(fdo::Error::NotSupported("Yaki has no scroll action".into()))
    }

    #[zbus(signal)]
    async fn new_tool_tip(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}
