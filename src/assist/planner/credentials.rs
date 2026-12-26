use super::{Selection, Url};
use std::{collections::HashMap, time::Duration};
use zbus::{
    blocking::{Proxy, connection::Builder},
    zvariant::{OwnedObjectPath, OwnedValue, Value},
};

const SERVICE: &str = "org.freedesktop.secrets";
const UNAVAILABLE: &str = "Cannot read a unique unlocked Assist key from Secret Service.";

/// Only look up the user's pre-provisioned entry. Never prompt to unlock,
/// enumerate unrelated secrets, or fall back to a different profile or file.
pub(super) fn lookup(endpoint: &Url, selection: &Selection) -> Result<String, String> {
    let connection = Builder::session()
        .and_then(|builder| builder.method_timeout(Duration::from_secs(4)).build())
        .map_err(|_| UNAVAILABLE)?;
    let service = Proxy::new(
        &connection,
        SERVICE,
        "/org/freedesktop/secrets",
        "org.freedesktop.Secret.Service",
    )
    .map_err(|_| UNAVAILABLE)?;
    let profile = selection
        .profile
        .as_ref()
        .map(|id| format!("profile:{id}"))
        .unwrap_or_else(|| "default".into());
    let attrs = HashMap::from([
        ("application", "mage-assist"),
        ("profile", profile.as_str()),
        ("endpoint", endpoint.as_str()),
    ]);
    let (unlocked, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) = service
        .call("SearchItems", &(attrs,))
        .map_err(|_| UNAVAILABLE)?;
    let [path] = unlocked.as_slice() else {
        return Err(UNAVAILABLE.into());
    };
    if !locked.is_empty() {
        return Err(UNAVAILABLE.into());
    }
    crate::assist::check()?;
    let (_, session): (OwnedValue, OwnedObjectPath) = service
        .call("OpenSession", &("plain", Value::from("")))
        .map_err(|_| UNAVAILABLE)?;
    let channel = Proxy::new(
        &connection,
        SERVICE,
        session.as_str(),
        "org.freedesktop.Secret.Session",
    )
    .map_err(|_| UNAVAILABLE)?;
    let secret = Proxy::new(
        &connection,
        SERVICE,
        path.as_str(),
        "org.freedesktop.Secret.Item",
    )
    .and_then(|item| item.call("GetSecret", &(&session,)));
    channel
        .call::<_, _, ()>("Close", &())
        .map_err(|_| UNAVAILABLE)?;
    let (reply, parameters, bytes, _): (OwnedObjectPath, Vec<u8>, Vec<u8>, String) =
        secret.map_err(|_| UNAVAILABLE)?;
    if reply != session
        || !parameters.is_empty()
        || bytes.is_empty()
        || bytes.len() > 8192
        || !bytes.iter().all(u8::is_ascii_graphic)
    {
        return Err(UNAVAILABLE.into());
    }
    crate::assist::check()?;
    String::from_utf8(bytes).map_err(|_| UNAVAILABLE.into())
}
