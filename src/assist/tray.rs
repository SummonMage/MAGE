//! Optional session-bus indicator. Other session clients can also invoke the
//! two buttons, so neither operation may start or authorize anything.
use super::ProfileStatus;
use std::{collections::HashMap, time::Duration};
use zbus::{
    ObjectServer,
    blocking::{Connection, connection::Builder, object_server::InterfaceRef},
    fdo,
    object_server::SignalEmitter,
    zvariant::{ObjectPath, Value},
};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const PATH: &str = "/StatusNotifierItem";
const MENU: &str = "/Menu";
const ROOT: i32 = 0;
const STOP: i32 = 1;
const PAUSE: i32 = 2;
const STATUS: i32 = 3;
const ROWS: [i32; 3] = [STATUS, STOP, PAUSE];
type Action = Box<dyn Fn() -> Result<(), String> + Send + Sync>;
type ToolTip = (String, Vec<(i32, i32, Vec<u8>)>, String, String);
type Properties = HashMap<&'static str, Value<'static>>;
type Layout = (i32, Properties, Vec<Value<'static>>);

struct Item {
    profile: ProfileStatus,
    stop: Action,
    pause: Action,
}

impl Item {
    fn display(&self) -> (&'static str, &'static str) {
        match (self.profile.recording, self.profile.paused) {
            ("recording", _) => ("Recording", "media-record"),
            (_, true) => ("Paused", "media-playback-pause"),
            ("idle", false) => ("Ready", "emblem-default"),
            ("busy", false) => ("Busy", "emblem-synchronizing"),
            _ => ("Unknown", "dialog-warning"),
        }
    }

    fn menu_properties(&self, id: i32, names: &[String]) -> fdo::Result<Properties> {
        let mut properties = Properties::new();
        if id == ROOT {
            properties.insert("children-display", "submenu".into());
        } else {
            let label = match id {
                STATUS => self.title().into(),
                STOP => "Stop".into(),
                PAUSE => "Pause".into(),
                _ => return Err(fdo::Error::InvalidArgs("Unknown menu item.".into())),
            };
            properties.insert("label", label);
            properties.insert("enabled", (id != STATUS).into());
            properties.insert("visible", true.into());
        }
        if !names.is_empty() {
            properties.retain(|key, _| names.iter().any(|name| name == *key));
        }
        Ok(properties)
    }

    fn menu_event(&self, id: i32, event: &str) -> fdo::Result<()> {
        match (id, event) {
            (STOP, "clicked") => (self.stop)().map_err(fdo::Error::Failed),
            (PAUSE, "clicked") => (self.pause)().map_err(fdo::Error::Failed),
            (ROOT | STATUS | STOP | PAUSE, "opened" | "closed" | "hovered") => Ok(()),
            _ => Err(fdo::Error::InvalidArgs("Unsupported menu event.".into())),
        }
    }
}

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl Item {
    #[zbus(property)]
    fn id(&self) -> &str {
        "mage-assist"
    }

    #[zbus(property)]
    fn category(&self) -> &str {
        "ApplicationStatus"
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "Active"
    }

    #[zbus(property)]
    fn menu(&self) -> ObjectPath<'static> {
        ObjectPath::from_static_str(MENU).unwrap()
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }

    #[zbus(property(emits_changed_signal = "false"))]
    fn title(&self) -> String {
        format!("MAGE Assist: {}", self.display().0)
    }

    #[zbus(property(emits_changed_signal = "false"))]
    fn icon_name(&self) -> &str {
        self.display().1
    }

    #[zbus(property(emits_changed_signal = "false"))]
    fn tool_tip(&self) -> ToolTip {
        (
            self.icon_name().into(),
            Vec::new(),
            self.title(),
            "Click to stop. Middle-click to pause.".into(),
        )
    }

    fn activate(&self, _x: i32, _y: i32) -> fdo::Result<()> {
        self.menu_event(STOP, "clicked")
    }

    fn secondary_activate(&self, _x: i32, _y: i32) -> fdo::Result<()> {
        self.menu_event(PAUSE, "clicked")
    }

    #[zbus(signal)]
    async fn new_title(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn new_icon(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn new_tool_tip(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

// Read the same Item as the indicator so the menu never keeps a second copy
// of the profile or a different set of actions.
struct Menu;

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl Menu {
    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property)]
    fn text_direction(&self) -> &str {
        "ltr"
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "normal"
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        Vec::new()
    }

    #[zbus(out_args("revision", "layout"))]
    async fn get_layout(
        &self,
        parent_id: i32,
        recursion_depth: i32,
        property_names: Vec<String>,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> fdo::Result<(u32, Layout)> {
        let item = server.interface::<_, Item>(PATH).await?;
        let item = item.get().await;
        let properties = item.menu_properties(parent_id, &property_names)?;
        let mut children = Vec::new();
        if parent_id == ROOT && recursion_depth != 0 {
            for id in ROWS {
                let row: Layout = (id, item.menu_properties(id, &property_names)?, Vec::new());
                children.push(Value::from(row));
            }
        }
        // The layout is fixed. Only the status label changes.
        Ok((1, (parent_id, properties, children)))
    }

    async fn get_group_properties(
        &self,
        ids: Vec<i32>,
        property_names: Vec<String>,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> fdo::Result<Vec<(i32, Properties)>> {
        let item = server.interface::<_, Item>(PATH).await?;
        let item = item.get().await;
        let ids = if ids.is_empty() {
            std::iter::once(ROOT).chain(ROWS).collect()
        } else {
            ids
        };
        Ok(ids
            .into_iter()
            .filter_map(|id| Some((id, item.menu_properties(id, &property_names).ok()?)))
            .collect())
    }

    async fn get_property(
        &self,
        id: i32,
        name: String,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> fdo::Result<Value<'static>> {
        let item = server.interface::<_, Item>(PATH).await?;
        let item = item.get().await;
        item.menu_properties(id, &[])?
            .remove(name.as_str())
            .ok_or(fdo::Error::UnknownProperty(name))
    }

    async fn event(
        &self,
        id: i32,
        event_id: String,
        _data: Value<'_>,
        _timestamp: u32,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> fdo::Result<()> {
        let item = server.interface::<_, Item>(PATH).await?;
        item.get().await.menu_event(id, &event_id)
    }

    async fn event_group(
        &self,
        events: Vec<(i32, String, Value<'_>, u32)>,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> fdo::Result<Vec<i32>> {
        let item = server.interface::<_, Item>(PATH).await?;
        let item = item.get().await;
        let mut errors = Vec::new();
        for (id, event, _, _) in events {
            if item.menu_event(id, &event).is_err() {
                errors.push(id);
            }
        }
        Ok(errors)
    }

    fn about_to_show(&self, id: i32) -> fdo::Result<bool> {
        if id == ROOT || ROWS.contains(&id) {
            Ok(false)
        } else {
            Err(fdo::Error::InvalidArgs("Unknown menu item.".into()))
        }
    }

    #[zbus(out_args("updatesNeeded", "idErrors"))]
    fn about_to_show_group(&self, ids: Vec<i32>) -> (Vec<i32>, Vec<i32>) {
        let errors = ids
            .into_iter()
            .filter(|&id| self.about_to_show(id).is_err())
            .collect();
        (Vec::new(), errors)
    }

    #[zbus(signal)]
    async fn items_properties_updated(
        emitter: &SignalEmitter<'_>,
        updated: Vec<(i32, Properties)>,
        removed: Vec<(i32, Vec<String>)>,
    ) -> zbus::Result<()>;
}

struct Registration {
    conn: Connection,
    owner: String,
    item: InterfaceRef<Item>,
}

fn watcher(conn: &Connection) -> zbus::Result<String> {
    conn.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "GetNameOwner",
        &WATCHER,
    )?
    .body()
    .deserialize()
}

fn register(bus: Builder<'_>, item: Item) -> zbus::Result<Registration> {
    let conn = bus
        .method_timeout(Duration::from_secs(2))
        .serve_at(PATH, item)?
        .serve_at(MENU, Menu)?
        .build()?;
    let owner = watcher(&conn)?;
    let name = conn.unique_name().ok_or(zbus::Error::MissingField)?;
    conn.call_method(
        Some(owner.as_str()),
        "/StatusNotifierWatcher",
        Some(WATCHER),
        "RegisterStatusNotifierItem",
        &name.as_str(),
    )?;
    let item = conn.object_server().interface(PATH)?;
    Ok(Registration { conn, owner, item })
}

fn update(item: &InterfaceRef<Item>, profile: ProfileStatus) -> zbus::Result<()> {
    let label = {
        let mut current = item.get_mut();
        if current.profile == profile {
            return Ok(());
        }
        current.profile = profile;
        current.title()
    };
    let emitter = item.signal_emitter();
    let menu = SignalEmitter::new(emitter.connection(), MENU)?;
    futures::executor::block_on(async {
        Item::new_title(emitter).await?;
        Item::new_icon(emitter).await?;
        Item::new_tool_tip(emitter).await?;
        let changes = Properties::from([("label", label.into())]);
        Menu::items_properties_updated(&menu, vec![(STATUS, changes)], Vec::new()).await
    })
}

pub(crate) fn start() {
    if std::env::var_os("MAGE_ASSIST_TRAY").as_deref() != Some(std::ffi::OsStr::new("1")) {
        return;
    }
    // Absence of a session bus or watcher must not prevent the window opening.
    let _ = std::thread::Builder::new()
        .name("assist-tray".into())
        .spawn(|| {
            loop {
                let _ = serve();
                std::thread::sleep(Duration::from_secs(5));
            }
        });
}

fn serve() -> zbus::Result<()> {
    let item = register(
        Builder::session()?,
        Item {
            profile: super::profile_status(),
            stop: Box::new(super::stop_remote),
            pause: Box::new(|| super::set_paused(true)),
        },
    )?;
    loop {
        std::thread::sleep(Duration::from_secs(1));
        if watcher(&item.conn)? != item.owner {
            return Ok(());
        }
        update(&item.item, super::profile_status())?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader},
        process::{Child, Stdio},
        sync::mpsc,
    };
    use zbus::blocking::{Proxy, proxy};

    struct Bus(Child);
    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    struct Watcher(mpsc::Sender<String>);
    #[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
    impl Watcher {
        fn register_status_notifier_item(&self, name: String) {
            self.0.send(name).unwrap();
        }
    }

    #[test]
    fn private_bus_reports_changes_and_only_stops_or_pauses() -> zbus::Result<()> {
        let mut bus = Bus(crate::procs::command("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap());
        let mut address = String::new();
        BufReader::new(bus.0.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        let connect = || Builder::address(address.trim());
        let (tx, calls) = mpsc::channel();
        let action = |name| -> Action {
            let tx = tx.clone();
            Box::new(move || {
                tx.send(name).unwrap();
                Ok(())
            })
        };
        let make_item = || Item {
            profile: ProfileStatus {
                paused: false,
                recording: "idle",
            },
            stop: action("stop"),
            pause: action("pause"),
        };
        assert!(register(connect()?, make_item()).is_err());
        let (notify, names) = mpsc::channel();
        let host = connect()?
            .name(WATCHER)?
            .serve_at("/StatusNotifierWatcher", Watcher(notify))?
            .build()?;
        let registration = register(connect()?, make_item())?;
        let item = &registration.item;
        assert_eq!(registration.owner, host.unique_name().unwrap().as_str());
        let proxy = proxy::Builder::<Proxy>::new(&host)
            .destination(names.try_recv().unwrap())?
            .path(PATH)?
            .interface("org.kde.StatusNotifierItem")?
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()?;
        assert_eq!(proxy.get_property::<String>("Title")?, "MAGE Assist: Ready");
        let mut signals = proxy.receive_signal("NewIcon")?;
        let (tx, icons) = mpsc::channel();
        std::thread::spawn(move || {
            for _ in signals.by_ref().take(3) {
                tx.send(()).unwrap();
            }
        });
        for (paused, recording, label, icon) in [
            (false, "busy", "Busy", "emblem-synchronizing"),
            (true, "recording", "Recording", "media-record"),
            (true, "idle", "Paused", "media-playback-pause"),
        ] {
            update(item, ProfileStatus { paused, recording })?;
            icons.recv_timeout(Duration::from_secs(2)).unwrap();
            let tip: ToolTip = proxy.get_property("ToolTip")?;
            assert_eq!(tip.0, icon);
            assert_eq!(tip.2, format!("MAGE Assist: {label}"));
        }
        assert!(calls.try_recv().is_err());
        for name in ["Resume", "Approve", "Enable"] {
            assert!(proxy.call::<_, _, ()>(name, &()).is_err());
        }
        for (method, expected) in [
            ("Activate", "stop"),
            ("SecondaryActivate", "pause"),
            ("SecondaryActivate", "pause"),
        ] {
            proxy.call::<_, _, ()>(method, &(10_i32, 20_i32))?;
            assert_eq!(calls.try_recv().unwrap(), expected);
        }
        assert!(calls.try_recv().is_err());
        assert!(host.release_name(WATCHER)?);
        assert!(watcher(&registration.conn).is_err());
        let (notify, names) = mpsc::channel();
        let restarted = connect()?
            .name(WATCHER)?
            .serve_at("/StatusNotifierWatcher", Watcher(notify))?
            .build()?;
        assert_ne!(watcher(&registration.conn)?, registration.owner);
        let replacement = register(connect()?, make_item())?;
        assert_eq!(replacement.owner, restarted.unique_name().unwrap().as_str());
        assert_eq!(
            names.try_recv().unwrap(),
            replacement.conn.unique_name().unwrap().as_str()
        );
        Ok(())
    }
}
