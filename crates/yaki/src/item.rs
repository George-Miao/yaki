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
    tokens: Tokens,
}

// Different panels can interleave their token and activation messages.
#[derive(Default)]
struct Tokens(Vec<(UniqueName<'static>, Instant, String)>);

impl Tokens {
    fn provide(&mut self, host: &UniqueName<'_>, token: String, now: Instant) {
        self.take(host, now);
        if !token.is_empty() {
            let expires = now + Duration::from_millis(100);
            self.0.push((host.to_owned(), expires, token));
        }
    }

    fn take(&mut self, host: &UniqueName<'_>, now: Instant) -> Option<String> {
        let mut token = None;
        self.0.retain_mut(|(owner, expires, value)| {
            if *expires < now {
                return false;
            }
            if *owner != *host {
                return true;
            }
            token = Some(std::mem::take(value));
            false
        });
        token
    }
}

impl Item {
    pub(crate) fn new(sender: UnboundedSender<Action>, tooltip: String) -> Self {
        Self {
            sender,
            tooltip,
            tokens: Tokens::default(),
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

    fn take_token(&mut self, header: &Header<'_>) -> Option<String> {
        self.tokens.take(header.sender()?, Instant::now())
    }

    fn show(&mut self, header: &Header<'_>) -> fdo::Result<()> {
        let token = self.take_token(header);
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
        if let Some(host) = header.sender() {
            self.tokens.provide(host, token, Instant::now());
        }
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

    fn context_menu(
        &mut self,
        _x: i32,
        _y: i32,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<()> {
        self.take_token(&header);
        Err(fdo::Error::NotSupported(
            "Use the exported menu at /MenuBar".into(),
        ))
    }

    fn scroll(
        &mut self,
        _delta: i32,
        _orientation: &str,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<()> {
        self.take_token(&header);
        Err(fdo::Error::NotSupported("Yaki has no scroll action".into()))
    }

    #[zbus(signal)]
    async fn new_tool_tip(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interleaved_hosts_consume_only_their_own_tokens() {
        let first = UniqueName::try_from(":1.1").unwrap();
        let second = UniqueName::try_from(":1.2").unwrap();
        let now = Instant::now();
        let mut tokens = Tokens::default();
        tokens.provide(&first, "one".into(), now);
        tokens.provide(&second, "two".into(), now);

        assert_eq!(tokens.take(&first, now).as_deref(), Some("one"));
        assert_eq!(tokens.take(&first, now), None);

        tokens.provide(&first, "again".into(), now);
        tokens.provide(&first, String::new(), now);
        assert_eq!(tokens.take(&first, now), None);
        assert_eq!(tokens.take(&second, now).as_deref(), Some("two"));

        tokens.provide(&second, "expired".into(), now);
        let later = now + Duration::from_millis(101);
        assert_eq!(tokens.take(&second, later), None);
    }
}
