//! Audio routes come only from the user's global file, never from the workspace.

use cpal::traits::{DeviceTrait, HostTrait};
use std::fmt;

#[derive(Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    input_device: Option<String>,
    output_device: Option<String>,
    volume_percent: Option<u16>,
    speed_percent: Option<u16>,
}

const INVALID: &str = "Check [desktop.audio] in the global config. Use IDs from audio-devices, volume_percent 0–100 and speed_percent 75–150.";

fn parse(text: &str) -> Result<Settings, String> {
    let config = toml::from_str::<toml::Value>(text).map_err(|_| INVALID)?;
    let Some(audio) = config.get("desktop").and_then(|d| d.get("audio")) else {
        return Ok(Settings::default());
    };
    let settings: Settings = audio.clone().try_into().map_err(|_| INVALID)?;
    if settings.volume_percent.unwrap_or(100) > 100
        || !(75..=150).contains(&settings.speed_percent.unwrap_or(100))
    {
        return Err(INVALID.into());
    }
    Ok(settings)
}

fn load() -> Result<Settings, String> {
    let path = crate::config::global_config_path().ok_or("No global config directory.")?;
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(_) => Err("Cannot read global audio settings.".into()),
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(in crate::assist) struct Route {
    pub(in crate::assist) id: cpal::DeviceId,
    selected: bool,
    input: bool,
}

impl Route {
    fn resolve(selection: Option<String>, input: bool) -> Result<Self, String> {
        let host = cpal::default_host();
        let selected = selection.is_some();
        let id = if let Some(selection) = selection {
            selection.parse().map_err(|_| INVALID)?
        } else {
            default_device(&host, input)
                .ok_or("No default audio device.")?
                .id()
                .map_err(|_| "Cannot identify the default audio device.")?
        };
        let route = Self {
            id,
            selected,
            input,
        };
        if selected {
            route.device(&host)?;
        }
        Ok(route)
    }

    pub(in crate::assist) fn device(&self, host: &cpal::Host) -> Result<cpal::Device, String> {
        let current = if self.selected {
            host.device_by_id(&self.id)
        } else {
            default_device(host, self.input)
        };
        current
            .filter(|device| device.id().ok().as_ref() == Some(&self.id))
            .ok_or_else(|| "Audio device changed or unavailable. Check audio-devices.".into())
    }

    pub(in crate::assist) fn current_id(
        &self,
        host: &cpal::Host,
        device: &cpal::Device,
    ) -> Option<cpal::DeviceId> {
        // The backend reports stream loss. Don't reopen or enumerate hardware
        // on every progress check for an explicitly selected device.
        if self.selected {
            device.id().ok()
        } else {
            default_device(host, self.input)?.id().ok()
        }
    }
}

fn default_device(host: &cpal::Host, input: bool) -> Option<cpal::Device> {
    if input {
        host.default_input_device()
    } else {
        host.default_output_device()
    }
}

impl fmt::Display for Route {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let source = if self.selected { "selected" } else { "default" };
        write!(f, "{source} {:?}", self.id.to_string())
    }
}

pub(in crate::assist) fn input() -> Result<Route, String> {
    Route::resolve(load()?.input_device, true)
}

#[derive(PartialEq, Eq)]
pub(in crate::assist) struct Output {
    pub(super) route: Route,
    pub(super) volume: u16,
    pub(super) speed: u16,
}

impl fmt::Display for Output {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}, volume {}%, speed {}%",
            self.route, self.volume, self.speed
        )
    }
}

pub(in crate::assist) fn output() -> Result<Output, String> {
    let settings = load()?;
    Ok(Output {
        route: Route::resolve(settings.output_device, false)?,
        volume: settings.volume_percent.unwrap_or(100),
        speed: settings.speed_percent.unwrap_or(100),
    })
}

pub(in crate::assist) fn live_output() -> Result<Output, String> {
    // Preserve the provider's timeline for barge-in and streaming replies.
    Ok(Output {
        speed: 100,
        ..output()?
    })
}
