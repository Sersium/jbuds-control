use crate::headset::{Equalizer, Headset, Noise, Playback};
use anyhow::{Context, Result, ensure};
use gtk::{gio, glib};
use serde_json::Value;
use std::{collections::HashMap, process::Command, sync::mpsc, time::Duration};
use tokio::sync::{mpsc as async_channel, watch};

pub const EQS: [(u8, &str); 4] = [
    (0, "Signature"),
    (1, "Balanced"),
    (2, "Bass Boost"),
    (6, "Custom"),
];
pub const CODECS: [Codec; 2] = [Codec::Aac, Codec::Sbc];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    Aac,
    Sbc,
}

impl Codec {
    pub fn name(self) -> &'static str {
        match self {
            Self::Aac => "AAC",
            Self::Sbc => "SBC",
        }
    }
}

#[derive(Debug, Clone)]
pub struct AudioProfiles {
    card: String,
    pipewire_id: Option<String>,
    bluez_path: Option<String>,
    pub active: String,
    pub available: Vec<(Codec, String)>,
}

impl AudioProfiles {
    pub fn active_codec(&self) -> Option<Codec> {
        self.available
            .iter()
            .find(|(_, profile)| profile == &self.active)
            .map(|(codec, _)| *codec)
    }
}

fn pactl(args: &[&str]) -> Result<Vec<u8>> {
    let output = Command::new("pactl")
        .env("LC_ALL", "C")
        .args(args)
        .output()
        .context("Install pactl to manage Linux audio profiles")?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output.stdout)
}

fn audio_profiles(address: &str) -> Result<AudioProfiles> {
    let card = format!("bluez_card.{}", address.replace(':', "_"));
    let cards: Vec<Value> = serde_json::from_slice(&pactl(&["-f", "json", "list", "cards"])?)?;
    let properties = cards
        .iter()
        .find(|entry| entry["name"].as_str() == Some(&card))
        .context("Linux has no Bluetooth audio profile for these headphones")?;
    let active = properties["active_profile"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let profiles = properties["profiles"]
        .as_object()
        .context("Linux did not provide audio profiles")?;
    let available = profiles
        .iter()
        .filter_map(|(id, profile)| {
            if !id.starts_with("a2dp-sink") || profile["available"] == false {
                return None;
            }
            let description = profile["description"].as_str().unwrap_or_default();
            let codec = match id.as_str() {
                "a2dp-sink-sbc" => Codec::Sbc,
                "a2dp-sink-aac" => Codec::Aac,
                "a2dp-sink" if description.ends_with("codec AAC)") => Codec::Aac,
                "a2dp-sink" if description.ends_with("codec SBC)") => Codec::Sbc,
                _ => return None,
            };
            Some((codec, id.clone()))
        })
        .collect();
    Ok(AudioProfiles {
        card,
        pipewire_id: properties["properties"]["object.id"]
            .as_str()
            .map(str::to_owned),
        bluez_path: properties["properties"]["api.bluez5.path"]
            .as_str()
            .map(str::to_owned),
        active,
        available,
    })
}

async fn set_codec(address: &str, codec: Codec) -> Result<()> {
    let audio = audio_profiles(address)?;
    let (_, profile) = audio
        .available
        .iter()
        .find(|(item, _)| *item == codec)
        .context("This codec is unavailable on the current Bluetooth connection")?;
    pactl(&["set-card-profile", &audio.card, profile])?;
    wait_for_profile(address, profile).await
}

async fn wait_for_profile(address: &str, profile: &str) -> Result<()> {
    ensure!(
        wait_for_audio(|| audio_profiles(address).is_ok_and(|audio| audio.active == profile)).await,
        "Linux did not activate the {profile} profile"
    );
    Ok(())
}

async fn wait_for_audio(mut ready: impl FnMut() -> bool) -> bool {
    for _ in 0..10 {
        if ready() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    false
}

fn has_aac_transport(device: &str, states: &[&str]) -> Result<bool> {
    type Interfaces = HashMap<String, HashMap<String, glib::Variant>>;
    let bus = gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE)?;
    let reply = bus.call_sync(
        Some("org.bluez"),
        "/",
        "org.freedesktop.DBus.ObjectManager",
        "GetManagedObjects",
        None,
        None,
        gio::DBusCallFlags::NONE,
        500,
        gio::Cancellable::NONE,
    )?;
    let (objects,) = reply
        .get::<(HashMap<glib::variant::ObjectPath, Interfaces>,)>()
        .context("BlueZ did not return its media transports")?;
    Ok(objects
        .values()
        .filter_map(|interfaces| interfaces.get("org.bluez.MediaTransport1"))
        .any(|transport| {
            // BlueZ reports A2DP AAC as codec 0x02.
            transport.get("Codec").and_then(glib::Variant::get::<u8>) == Some(0x02)
                && transport.get("Device").and_then(glib::Variant::str) == Some(device)
                && transport
                    .get("State")
                    .and_then(glib::Variant::str)
                    .is_some_and(|state| states.contains(&state))
        }))
}

async fn reopen_aac(
    address: &str,
    audio: &AudioProfiles,
    device_id: &str,
    path: &str,
) -> Result<()> {
    // Keep Off temporary so a disconnect during the reset cannot save it as the default.
    let output = Command::new("pw-cli")
        .args([
            "set-param",
            device_id,
            "Profile",
            "{ index: 0, save: false }",
        ])
        .output()
        .context("Install pw-cli to reopen the AAC stream")?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let closed = wait_for_profile(address, "off").await;
    let released = closed.is_ok()
        && wait_for_audio(|| {
            has_aac_transport(path, &["active", "pending"]).is_ok_and(|busy| !busy)
        })
        .await;
    let restore = || pactl(&["set-card-profile", &audio.card, &audio.active]);
    if restore().is_err() {
        tokio::time::sleep(Duration::from_millis(150)).await;
        restore()?;
    }
    wait_for_profile(address, &audio.active).await?;
    closed?;
    ensure!(released, "BlueZ did not release the original AAC stream");
    eprintln!("Reopened AAC after releasing the active Bluetooth stream");
    Ok(())
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub playback: Playback,
    pub battery: Option<u8>,
    pub noise: Option<Noise>,
    pub noise_modes: Vec<Noise>,
    pub equalizer: Option<Equalizer>,
    pub audio: Option<AudioProfiles>,
}

pub async fn snapshot(headset: &mut Headset) -> Result<Snapshot> {
    let playback = headset.playback().await?;
    let noise = headset.noise().await.ok();
    let noise_modes = match noise {
        Some(_) => headset.noise_modes().await.unwrap_or_default(),
        None => Vec::new(),
    };
    let equalizer = headset.equalizer().await.ok();
    let battery = headset.device.battery_percentage().await.ok().flatten();
    let audio = audio_profiles(&headset.device.address().to_string()).ok();
    Ok(Snapshot {
        playback,
        battery,
        noise,
        noise_modes,
        equalizer,
        audio,
    })
}

pub enum Action {
    Refresh,
    Playback(Playback),
    Noise(Noise),
    Equalizer(u8, Option<[i8; 10]>),
    Codec(Codec),
}

pub struct Update {
    pub snapshot: Result<Snapshot>,
    pub action_error: Option<String>,
}

pub enum Event {
    Headset(Box<Update>),
    TrayReady(bool),
    Show {
        equalizer: bool,
        activation: Option<String>,
    },
    Quit,
}

pub fn start() -> (
    async_channel::UnboundedSender<Action>,
    mpsc::Receiver<Event>,
) {
    let (actions, mut pending) = async_channel::unbounded_channel();
    let (out, updates) = mpsc::channel();
    let tray_actions = actions.clone();
    std::thread::spawn(move || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            let _ = out.send(Event::TrayReady(false));
            let _ = out.send(Event::Headset(Box::new(Update {
                snapshot: Err(anyhow::anyhow!("Could not start the Bluetooth worker")),
                action_error: None,
            })));
            return;
        };
        runtime.block_on(async move {
            let (tray_state, snapshots) = watch::channel(None);
            tokio::spawn(crate::tray::run(tray_actions, out.clone(), snapshots));
            let mut headset = None;
            let mut action = Action::Refresh;
            let mut reopen_audio = false;
            loop {
                let default_to_movie = headset.is_none() && !matches!(&action, Action::Playback(_));
                let audio_override = matches!(&action, Action::Playback(_) | Action::Codec(_));
                if headset.is_none() || audio_override {
                    reopen_audio = default_to_movie && !audio_override;
                }
                let update = match headset.take() {
                    Some(connected) => Ok(connected),
                    None => Headset::connect().await,
                };
                let mut action_error = None;
                let result = match update {
                    Ok(mut connected) => {
                        let result = match action {
                            Action::Refresh => Ok(()),
                            Action::Playback(mode) => connected.set_playback(mode).await,
                            Action::Noise(mode) => connected.set_noise(mode).await,
                            Action::Equalizer(mode, gains) => {
                                connected.set_equalizer(mode, gains).await
                            }
                            Action::Codec(codec) => {
                                set_codec(&connected.device.address().to_string(), codec).await
                            }
                        };
                        action_error = result.err().map(|error| format!("{error:#}"));
                        let mut result = snapshot(&mut connected).await;
                        if default_to_movie
                            && let Ok(state) = &mut result
                            && state.playback != Playback::Movie
                        {
                            match connected.set_playback(Playback::Movie).await {
                                Ok(()) => state.playback = Playback::Movie,
                                Err(error) => {
                                    action_error.get_or_insert_with(|| {
                                        format!("Could not enable Movie Mode: {error:#}")
                                    });
                                }
                            }
                        }
                        if reopen_audio
                            && let Ok(state) = &mut result
                            && state.playback == Playback::Movie
                            && let Some(audio) = &state.audio
                            && audio.active_codec() == Some(Codec::Aac)
                            && let (Some(device_id), Some(path)) =
                                (&audio.pipewire_id, &audio.bluez_path)
                            && has_aac_transport(path, &["active"]).unwrap_or(false)
                        {
                            reopen_audio = false;
                            let address = connected.device.address().to_string();
                            if let Err(error) = reopen_aac(&address, audio, device_id, path).await {
                                let message = format!("Could not reopen AAC audio: {error:#}");
                                eprintln!("{message}");
                                action_error.get_or_insert(message);
                            }
                            state.audio = audio_profiles(&address).ok();
                        }
                        if result.is_ok() {
                            headset = Some(connected);
                        }
                        result
                    }
                    Err(error) => Err(error),
                };
                tray_state.send_replace(result.as_ref().ok().cloned());
                if out
                    .send(Event::Headset(Box::new(Update {
                        snapshot: result,
                        action_error,
                    })))
                    .is_err()
                {
                    break;
                }
                action = match tokio::time::timeout(Duration::from_secs(4), pending.recv()).await {
                    Ok(Some(next)) => next,
                    Ok(None) => break,
                    Err(_) => Action::Refresh,
                };
            }
        });
    });
    (actions, updates)
}
