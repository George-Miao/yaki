use std::collections::HashMap;

use futures_channel::mpsc::UnboundedSender;
use zbus::{Variant, fdo};

use crate::tray::Action;

pub(crate) const PATH: &str = "/MenuBar";

const ROOT: i32 = 0;
const OPEN: i32 = 1;
const QUIT: i32 = 2;
const IDS: [i32; 3] = [ROOT, OPEN, QUIT];

type Properties = HashMap<&'static str, Variant<'static>>;
type Layout = (i32, Properties, Vec<Variant<'static>>);

pub(crate) struct Menu {
    actions: UnboundedSender<Action>,
}

impl Menu {
    pub(crate) fn new(actions: UnboundedSender<Action>) -> Self {
        Self { actions }
    }

    fn dispatch(&self, id: i32, event: &str) -> fdo::Result<()> {
        check_id(id)?;
        let action = match (event, id) {
            ("clicked", OPEN) => Action::Show(None),
            ("clicked", QUIT) => Action::Quit,
            _ => return Ok(()),
        };
        self.actions
            .unbounded_send(action)
            .map_err(|_| fdo::Error::Failed("Application is shutting down".into()))
    }
}

fn check_id(id: i32) -> fdo::Result<()> {
    if IDS.contains(&id) {
        Ok(())
    } else {
        Err(fdo::Error::InvalidArgs(format!("Unknown menu item {id}")))
    }
}

fn property(id: i32, name: &str) -> Option<Variant<'static>> {
    match (id, name) {
        (ROOT, "children-display") => Some("submenu".into()),
        (OPEN, "label") => Some("Open diagram".into()),
        (QUIT, "label") => Some("Quit".into()),
        (_, "enabled" | "visible") => Some(true.into()),
        (_, "type") => Some("standard".into()),
        _ => None,
    }
}

fn properties(id: i32, names: &[&str]) -> Properties {
    ["children-display", "label", "enabled", "visible", "type"]
        .into_iter()
        .filter(|name| match names {
            // DBusMenu clients supply the standard type and both true flags.
            [] => !matches!(*name, "enabled" | "visible" | "type"),
            names => names.contains(name),
        })
        .filter_map(|name| property(id, name).map(|value| (name, value)))
        .collect()
}

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl Menu {
    #[zbus(property(emits_changed_signal = "const"))]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn text_direction(&self) -> &str {
        "ltr"
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn status(&self) -> &str {
        "normal"
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn icon_theme_path(&self) -> Vec<String> {
        Vec::new()
    }

    #[zbus(out_args("revision", "layout"))]
    fn get_layout(
        &self,
        parent_id: i32,
        recursion_depth: i32,
        property_names: Vec<&str>,
    ) -> fdo::Result<(u32, Layout)> {
        check_id(parent_id)?;
        let children = if parent_id == ROOT && recursion_depth != 0 {
            [OPEN, QUIT]
                .into_iter()
                .map(|id| {
                    let leaf: Layout = (id, properties(id, &property_names), Vec::new());
                    Variant::from(leaf)
                })
                .collect()
        } else {
            Vec::new()
        };
        Ok((
            1,
            (parent_id, properties(parent_id, &property_names), children),
        ))
    }

    fn get_group_properties(
        &self,
        ids: Vec<i32>,
        property_names: Vec<&str>,
    ) -> Vec<(i32, Properties)> {
        let ids = if ids.is_empty() { &IDS[..] } else { &ids };
        ids.iter()
            .copied()
            .filter(|id| IDS.contains(id))
            .map(|id| (id, properties(id, &property_names)))
            .collect()
    }

    fn get_property(&self, id: i32, name: &str) -> fdo::Result<Variant<'static>> {
        check_id(id)?;
        property(id, name).ok_or_else(|| fdo::Error::UnknownProperty(name.into()))
    }

    fn event(
        &self,
        id: i32,
        event_id: &str,
        _data: Variant<'_>,
        _timestamp: u32,
    ) -> fdo::Result<()> {
        self.dispatch(id, event_id)
    }

    fn event_group(&self, events: Vec<(i32, &str, Variant<'_>, u32)>) -> fdo::Result<Vec<i32>> {
        let count = events.len();
        let errors: Vec<_> = events
            .into_iter()
            .filter_map(|(id, event, _, _)| self.dispatch(id, event).err().map(|_| id))
            .collect();
        if count != 0 && errors.len() == count {
            return Err(fdo::Error::Failed("No menu event was handled".into()));
        }
        Ok(errors)
    }

    fn about_to_show(&self, id: i32) -> fdo::Result<bool> {
        check_id(id)?;
        Ok(false)
    }

    #[zbus(out_args("updatesNeeded", "idErrors"))]
    fn about_to_show_group(&self, ids: Vec<i32>) -> fdo::Result<(Vec<i32>, Vec<i32>)> {
        let count = ids.len();
        let errors: Vec<_> = ids.into_iter().filter(|id| !IDS.contains(id)).collect();
        if count != 0 && errors.len() == count {
            return Err(fdo::Error::InvalidArgs("No known menu items".into()));
        }
        Ok((Vec::new(), errors))
    }
}
