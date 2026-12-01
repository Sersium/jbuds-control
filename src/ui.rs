use crate::backend::{self, Action, CODECS, Codec, EQS, Event, Snapshot, Update};
use crate::graph::EqGraph;
use crate::headset::Playback;
use crate::tray::APP_ID;
use gtk::glib;
use gtk::prelude::*;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};
use tokio::sync::mpsc::UnboundedSender;

const CSS: &str = include_str!("style.css");
pub fn run(start_in_tray: bool) {
    let app = gtk::Application::builder().application_id(APP_ID).build();
    app.connect_activate(move |application| {
        if let Some(window) = application.windows().first() {
            window.present();
            return;
        }
        let Some(display) = gtk::gdk::Display::default() else {
            return;
        };
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_application_prefer_dark_theme(true);
        }
        gtk::Window::set_default_icon_name(APP_ID);
        let provider = gtk::CssProvider::new();
        provider.load_from_data(CSS);
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );

        let (actions, events) = backend::start();
        let controls = Controls::new(application, actions);
        let window = controls.window.clone();
        let tray_ready = Rc::new(Cell::new(false));
        if !start_in_tray {
            window.present();
        }

        let hold = application.hold();
        let app = application.downgrade();
        let ready = tray_ready.clone();
        let source = glib::timeout_add_local(Duration::from_millis(75), move || {
            let _keep_running = &hold;
            let Some(app) = app.upgrade() else {
                return glib::ControlFlow::Break;
            };
            while let Ok(event) = events.try_recv() {
                match event {
                    Event::Headset(update) => controls.render(*update),
                    Event::TrayReady(available) => {
                        ready.set(available);
                        if !available && !controls.window.is_visible() {
                            controls.window.present();
                        }
                    }
                    Event::Show {
                        equalizer,
                        activation,
                    } => {
                        if let Some(token) = activation {
                            controls.window.set_startup_id(&token);
                        }
                        controls.window.present();
                        if equalizer {
                            controls.graph.focus();
                        }
                    }
                    Event::Quit => {
                        app.quit();
                        return glib::ControlFlow::Continue;
                    }
                }
            }
            glib::ControlFlow::Continue
        });
        let source = Rc::new(Cell::new(Some(source)));
        window.connect_close_request({
            let source = source.clone();
            move |window| {
                if tray_ready.get() {
                    window.set_visible(false);
                    return glib::Propagation::Stop;
                }
                if let Some(source) = source.take() {
                    source.remove();
                }
                glib::Propagation::Proceed
            }
        });
        application.connect_shutdown(move |_| {
            if let Some(source) = source.take() {
                source.remove();
            }
        });
    });
    app.run_with_args(&["jbuds-control"]);
}

fn label(text: &str, class: &str) -> gtk::Label {
    let view = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .build();
    view.add_css_class(class);
    view
}

fn row(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Horizontal, spacing)
}

fn column(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Vertical, spacing)
}

fn choices<const N: usize>(labels: [&str; N]) -> (gtk::Box, [gtk::Button; N]) {
    let group = row(6);
    group.set_homogeneous(true);
    let buttons = labels.map(|title| {
        let button = gtk::Button::with_label(title);
        button.add_css_class("choice");
        button.set_sensitive(false);
        group.append(&button);
        button
    });
    (group, buttons)
}

fn select(button: &gtk::Button, selected: bool, available: bool) {
    if selected {
        button.add_css_class("selected");
    } else {
        button.remove_css_class("selected");
    }
    button.set_sensitive(available);
    let state = if selected {
        gtk::AccessibleTristate::True
    } else {
        gtk::AccessibleTristate::False
    };
    button.update_state(&[gtk::accessible::State::Pressed(state)]);
}

struct Controls {
    window: gtk::ApplicationWindow,
    status: gtk::Label,
    battery: gtk::Label,
    playback: [gtk::Button; 2],
    noise: [gtk::Button; 3],
    eq: [gtk::Button; 4],
    graph: Rc<EqGraph>,
    apply_custom: gtk::Button,
    codec: [gtk::Button; 2],
    codec_status: gtk::Label,
    error: gtk::Label,
    snapshot: Rc<RefCell<Option<Snapshot>>>,
}

impl Controls {
    fn new(app: &gtk::Application, actions: UnboundedSender<Action>) -> Self {
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("JBuds Control")
            .default_width(530)
            .default_height(790)
            .build();
        window.add_css_class("jbuds");
        window.set_size_request(415, 380);

        let header = gtk::HeaderBar::new();
        header.add_css_class("topbar");
        let title = gtk::Label::new(Some("JBuds Control"));
        title.add_css_class("app-title");
        header.set_title_widget(Some(&title));
        let refresh = gtk::Button::from_icon_name("view-refresh-symbolic");
        refresh.set_tooltip_text(Some("Refresh headset settings"));
        refresh.update_property(&[gtk::accessible::Property::Label("Refresh headset settings")]);
        refresh.add_css_class("flat");
        header.pack_end(&refresh);
        window.set_titlebar(Some(&header));

        let page = column(16);
        page.set_margin_top(20);
        page.set_margin_bottom(22);
        page.set_margin_start(24);
        page.set_margin_end(24);
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&page)
            .build();
        window.set_child(Some(&scroll));

        let identity = row(12);
        let device = column(3);
        device.set_hexpand(true);
        device.append(&label("JBuds Lux ANC", "device-title"));
        let status = label("Connecting to headphones…", "muted");
        device.append(&status);
        identity.append(&device);
        let battery = label("", "battery");
        battery.set_wrap(false);
        battery.set_valign(gtk::Align::Center);
        battery.set_visible(false);
        identity.append(&battery);
        page.append(&identity);

        let hero = column(9);
        hero.add_css_class("playback");
        hero.append(&label("Playback mode", "section-title"));
        let (playback_row, playback) = choices(["Music", "Movie"]);
        hero.append(&playback_row);
        hero.append(&label("Movie Mode reduces Bluetooth audio delay.", "muted"));
        page.append(&hero);

        let noise_section = column(7);
        noise_section.append(&label("Noise control", "section-title"));
        let (noise_row, noise) = choices(["Off", "ANC", "Be Aware"]);
        noise[1].set_tooltip_text(Some("Active Noise Cancelling"));
        noise[2].set_tooltip_text(Some("Let outside sound through"));
        noise_section.append(&noise_row);
        page.append(&noise_section);

        let eq_section = column(7);
        eq_section.append(&label("Equalizer", "section-title"));
        let (eq_row, eq) = choices(EQS.map(|(_, name)| name));
        eq_section.append(&eq_row);
        let apply = gtk::Button::with_label("Apply custom EQ");
        apply.add_css_class("suggested-action");
        let graph = EqGraph::new(&apply);
        graph.widget.set_visible(false);
        eq_section.append(&graph.widget);
        page.append(&eq_section);

        let codec_section = column(7);
        let codec_heading = row(12);
        let codec_title = label("Linux Bluetooth codec", "section-title");
        codec_title.set_hexpand(true);
        codec_heading.append(&codec_title);
        let codec_status = label("", "muted");
        codec_heading.append(&codec_status);
        codec_section.append(&codec_heading);
        let (codec_row, codec) = choices(CODECS.map(Codec::name));
        codec_section.append(&codec_row);
        page.append(&codec_section);

        page.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        page.append(&label("For lower delay, connect the included USB-C cable and select the USB audio output in Linux.", "muted"));
        let error = label("", "error-text");
        error.set_visible(false);
        page.append(&error);

        let snapshot = Rc::new(RefCell::new(None::<Snapshot>));
        let enqueue = {
            let status = status.clone();
            let error = error.clone();
            let all: Vec<_> = [&playback[..], &noise[..], &eq[..], &codec[..]].concat();
            let apply = apply.clone();
            move |action| {
                if actions.send(action).is_ok() {
                    status.set_label("Reading headset settings…");
                    error.set_visible(false);
                    all.iter().for_each(|button| button.set_sensitive(false));
                    apply.set_sensitive(false);
                }
            }
        };

        refresh.connect_clicked({
            let enqueue = enqueue.clone();
            move |_| enqueue(Action::Refresh)
        });
        for (button, mode) in playback.iter().zip([Playback::Music, Playback::Movie]) {
            let enqueue = enqueue.clone();
            button.connect_clicked(move |_| enqueue(Action::Playback(mode)));
        }
        for (mode, button) in noise.iter().enumerate() {
            let snapshot = snapshot.clone();
            let enqueue = enqueue.clone();
            button.connect_clicked(move |_| {
                let state = snapshot.borrow();
                if let Some(setting) = state.as_ref().and_then(|s| {
                    s.noise_modes
                        .iter()
                        .find(|noise| usize::from(noise.mode()) == mode)
                }) {
                    enqueue(Action::Noise(*setting));
                }
            });
        }
        for (button, (preset, _)) in eq.iter().zip(EQS) {
            let enqueue = enqueue.clone();
            button.connect_clicked(move |_| enqueue(Action::Equalizer(preset, None)));
        }
        apply.connect_clicked({
            let enqueue = enqueue.clone();
            let graph = graph.clone();
            move |_| enqueue(Action::Equalizer(6, Some(graph.values())))
        });
        for (button, codec) in codec.iter().zip(CODECS) {
            let enqueue = enqueue.clone();
            button.connect_clicked(move |_| enqueue(Action::Codec(codec)));
        }

        Self {
            window,
            status,
            battery,
            playback,
            noise,
            eq,
            graph,
            apply_custom: apply,
            codec,
            codec_status,
            error,
            snapshot,
        }
    }

    fn render(&self, update: Update) {
        let (state, error) = match update.snapshot {
            Ok(snapshot) => (Some(snapshot), update.action_error),
            Err(error) => (None, Some(format!("{error:#}"))),
        };
        self.error.set_visible(error.is_some());
        self.error.set_label(error.as_deref().unwrap_or(""));
        self.status.set_label(if state.is_some() {
            "Connected over Bluetooth"
        } else {
            "Headset controls unavailable"
        });
        let battery = state.as_ref().and_then(|state| state.battery);
        self.battery.set_visible(battery.is_some());
        if let Some(value) = battery {
            self.battery.set_label(&format!("{value}% battery"));
        }

        for (button, mode) in self.playback.iter().zip([Playback::Music, Playback::Movie]) {
            select(
                button,
                state.as_ref().is_some_and(|s| s.playback == mode),
                state.is_some(),
            );
        }
        for (mode, button) in self.noise.iter().enumerate() {
            let current = state
                .as_ref()
                .and_then(|s| s.noise)
                .map(|noise| usize::from(noise.mode()));
            let available = state.as_ref().is_some_and(|s| {
                s.noise_modes
                    .iter()
                    .any(|noise| usize::from(noise.mode()) == mode)
            });
            select(button, current == Some(mode), available);
        }

        let eq = state.as_ref().and_then(|s| s.equalizer.as_ref());
        for (button, (preset, _)) in self.eq.iter().zip(EQS) {
            select(
                button,
                eq.is_some_and(|eq| eq.current == preset),
                eq.is_some_and(|eq| eq.gains(preset).is_some()),
            );
        }
        let curve = eq.and_then(|eq| eq.gains(eq.current));
        self.graph.widget.set_visible(curve.is_some());
        let custom = eq.is_some_and(|eq| eq.current == 6) && curve.is_some();
        if let Some(eq) = eq
            && let Some(curve) = curve
        {
            self.graph.show(eq.frequencies, curve, eq.gains(6), custom);
        }

        let audio = state.as_ref().and_then(|s| s.audio.as_ref());
        let current = audio.and_then(|audio| audio.active_codec());
        self.codec_status.set_label(if current.is_some() {
            ""
        } else if audio.is_some() {
            "Other profile active"
        } else {
            "Unavailable"
        });
        for (button, codec) in self.codec.iter().zip(CODECS) {
            let available = audio.is_some_and(|audio| {
                audio
                    .available
                    .iter()
                    .any(|(candidate, _)| *candidate == codec)
            });
            select(button, current == Some(codec), available);
        }

        self.apply_custom.set_sensitive(custom);
        *self.snapshot.borrow_mut() = state;
    }
}
