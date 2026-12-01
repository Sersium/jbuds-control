use crate::backend::{Action, CODECS, EQS, Event, Snapshot};
use crate::headset::Playback;
use ksni::menu::{CheckmarkItem, RadioGroup, RadioItem, StandardItem, SubMenu};
use ksni::{Icon, MenuItem, ToolTip, Tray, TrayMethods};
use std::{
    io::Cursor,
    sync::{LazyLock, mpsc},
};
use tokio::sync::{mpsc::UnboundedSender, watch};

pub const APP_ID: &str = "io.github.sersium.JBudsControl";
const ICON: &[u8] = include_bytes!("../assets/io.github.sersium.JBudsControl.png");

struct HeadphoneTray {
    actions: UnboundedSender<Action>,
    events: mpsc::Sender<Event>,
    settings: Option<Snapshot>,
}

impl HeadphoneTray {
    fn show(&self, equalizer: bool) {
        let _ = self.events.send(Event::Show {
            equalizer,
            activation: ksni::current_xdg_activation_token(),
        });
    }
}

impl Tray for HeadphoneTray {
    fn id(&self) -> String {
        APP_ID.into()
    }

    fn title(&self) -> String {
        "JBuds Control".into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        static PIXMAP: LazyLock<Option<Icon>> = LazyLock::new(|| {
            let image = gtk::gdk_pixbuf::Pixbuf::from_read(Cursor::new(ICON)).ok()?;
            let image = image.scale_simple(32, 32, gtk::gdk_pixbuf::InterpType::Bilinear)?;
            let bytes = image.read_pixel_bytes();
            let mut data = Vec::with_capacity((image.width() * image.height() * 4) as usize);
            for y in 0..image.height() as usize {
                let start = y * image.rowstride() as usize;
                let end = start + (image.width() * image.n_channels()) as usize;
                for pixel in bytes.as_ref()[start..end].chunks_exact(image.n_channels() as usize) {
                    data.extend_from_slice(&[
                        pixel.get(3).copied().unwrap_or(255),
                        pixel[0],
                        pixel[1],
                        pixel[2],
                    ]);
                }
            }
            Some(Icon {
                width: image.width(),
                height: image.height(),
                data,
            })
        });
        PIXMAP.iter().cloned().collect()
    }

    fn tool_tip(&self) -> ToolTip {
        let description = if let Some(state) = &self.settings {
            let mode = match state.playback {
                Playback::Movie => "Movie Mode",
                Playback::Music => "Music Mode",
            };
            match state.battery {
                Some(battery) => format!("{mode} · {battery}% battery"),
                None => mode.into(),
            }
        } else {
            "Headphones disconnected".into()
        };
        ToolTip {
            title: self.title(),
            description,
            ..ToolTip::default()
        }
    }

    fn activate(&mut self, _: i32, _: i32) {
        self.show(false);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let state = self.settings.as_ref();
        let is_movie = state.is_some_and(|state| state.playback == Playback::Movie);
        let noise = state
            .and_then(|state| state.noise)
            .map(|noise| usize::from(noise.mode()));
        let eq = state.and_then(|state| state.equalizer.as_ref());
        let audio = state.and_then(|state| state.audio.as_ref());

        vec![
            StandardItem {
                label: "Open JBuds Control".into(),
                activate: Box::new(|tray: &mut Self| tray.activate(0, 0)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            CheckmarkItem {
                label: "Movie Mode".into(),
                checked: is_movie,
                enabled: state.is_some(),
                activate: Box::new(move |tray: &mut Self| {
                    let mode = if is_movie {
                        Playback::Music
                    } else {
                        Playback::Movie
                    };
                    let _ = tray.actions.send(Action::Playback(mode));
                }),
                ..Default::default()
            }
            .into(),
            SubMenu {
                label: "Noise control".into(),
                enabled: noise.is_some(),
                submenu: vec![
                    RadioGroup {
                        selected: noise.unwrap_or(usize::MAX),
                        options: ["Off", "ANC", "Be Aware"]
                            .map(|label| RadioItem {
                                label: label.into(),
                                ..Default::default()
                            })
                            .to_vec(),
                        select: Box::new(|tray: &mut Self, index| {
                            if let Some(noise) = tray.settings.as_ref().and_then(|state| {
                                state
                                    .noise_modes
                                    .iter()
                                    .find(|noise| usize::from(noise.mode()) == index)
                            }) {
                                let _ = tray.actions.send(Action::Noise(*noise));
                            }
                        }),
                    }
                    .into(),
                ],
                ..Default::default()
            }
            .into(),
            SubMenu {
                label: "Equalizer".into(),
                enabled: eq.is_some(),
                submenu: vec![
                    RadioGroup {
                        selected: EQS
                            .iter()
                            .position(|(id, _)| eq.is_some_and(|eq| eq.current == *id))
                            .unwrap_or(usize::MAX),
                        options: EQS
                            .map(|(id, label)| RadioItem {
                                label: label.into(),
                                enabled: eq.is_some_and(|eq| eq.gains(id).is_some()),
                                ..Default::default()
                            })
                            .to_vec(),
                        select: Box::new(|tray: &mut Self, index| {
                            if let Some(&(mode, _)) = EQS.get(index) {
                                let _ = tray.actions.send(Action::Equalizer(mode, None));
                            }
                        }),
                    }
                    .into(),
                ],
                ..Default::default()
            }
            .into(),
            SubMenu {
                label: "Bluetooth codec".into(),
                enabled: audio.is_some(),
                submenu: vec![
                    RadioGroup {
                        selected: CODECS
                            .iter()
                            .position(|codec| {
                                audio.and_then(|audio| audio.active_codec()).as_ref() == Some(codec)
                            })
                            .unwrap_or(usize::MAX),
                        options: CODECS
                            .map(|codec| RadioItem {
                                label: codec.name().into(),
                                enabled: audio.is_some_and(|audio| {
                                    audio.available.iter().any(|(item, _)| *item == codec)
                                }),
                                ..Default::default()
                            })
                            .to_vec(),
                        select: Box::new(|tray: &mut Self, index| {
                            if let Some(&codec) = CODECS.get(index) {
                                let _ = tray.actions.send(Action::Codec(codec));
                            }
                        }),
                    }
                    .into(),
                ],
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Open equalizer".into(),
                enabled: eq.is_some_and(|eq| eq.gains(eq.current).is_some()),
                activate: Box::new(|tray: &mut Self| tray.show(true)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit".into(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.events.send(Event::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

pub async fn run(
    actions: UnboundedSender<Action>,
    events: mpsc::Sender<Event>,
    mut snapshots: watch::Receiver<Option<Snapshot>>,
) {
    let settings = snapshots.borrow_and_update().clone();
    let tray = HeadphoneTray {
        actions,
        events: events.clone(),
        settings,
    };
    let Ok(handle) = tray.spawn().await else {
        let _ = events.send(Event::TrayReady(false));
        return;
    };
    if events.send(Event::TrayReady(true)).is_err() {
        return;
    }
    while snapshots.changed().await.is_ok() {
        let settings = snapshots.borrow_and_update().clone();
        if handle
            .update(move |tray| tray.settings = settings)
            .await
            .is_none()
        {
            let _ = events.send(Event::TrayReady(false));
            break;
        }
    }
}
