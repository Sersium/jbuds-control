use gtk::cairo;
use gtk::glib;
use gtk::prelude::*;
use std::{cell::Cell, rc::Rc};

const BANDS: usize = 10;
const MIN_GAIN: i8 = -8;
const MAX_GAIN: i8 = 8;

#[derive(Clone, Copy)]
struct Plot {
    left: f64,
    top: f64,
    width: f64,
    height: f64,
}

impl Plot {
    fn new(width: i32, height: i32) -> Self {
        Self {
            left: 32.0,
            top: 15.0,
            width: (f64::from(width) - 50.0).max(1.0),
            height: (f64::from(height) - 43.0).max(1.0),
        }
    }

    fn x(self, band: usize) -> f64 {
        self.left + self.width * band as f64 / (BANDS - 1) as f64
    }

    fn y(self, gain: i8) -> f64 {
        self.top
            + self.height * f64::from(MAX_GAIN - gain.clamp(MIN_GAIN, MAX_GAIN))
                / f64::from(MAX_GAIN - MIN_GAIN)
    }

    fn band_at(self, x: f64) -> usize {
        (((x - self.left) / self.width * (BANDS - 1) as f64).round() as usize).min(BANDS - 1)
    }

    fn gain_at(self, y: f64) -> i8 {
        (f64::from(MAX_GAIN) - (y - self.top) / self.height * f64::from(MAX_GAIN - MIN_GAIN))
            .round()
            .clamp(f64::from(MIN_GAIN), f64::from(MAX_GAIN)) as i8
    }
}

pub struct EqGraph {
    pub widget: gtk::Box,
    plot: gtk::DrawingArea,
    editor: gtk::Box,
    band: gtk::DropDown,
    gain: gtk::SpinButton,
    selected: Cell<usize>,
    dragging: Cell<Option<(usize, f64)>>,
    syncing: Cell<bool>,
    frequencies: Cell<[u16; BANDS]>,
    preview: Cell<[i8; BANDS]>,
    editable: Cell<bool>,
    draft: Cell<[i8; BANDS]>,
    saved: Cell<Option<[i8; BANDS]>>,
}

impl EqGraph {
    pub fn new(apply: &gtk::Button) -> Rc<Self> {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let plot = gtk::DrawingArea::builder()
            .content_height(172)
            .hexpand(true)
            .focusable(true)
            .build();
        plot.add_css_class("eq-graph");
        plot.update_property(&[gtk::accessible::Property::Label("Equalizer gain graph")]);
        widget.append(&plot);

        let editor = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let band = gtk::DropDown::from_strings(&[]);
        band.update_property(&[gtk::accessible::Property::Label("EQ band")]);
        let gain = gtk::SpinButton::with_range(f64::from(MIN_GAIN), f64::from(MAX_GAIN), 1.0);
        gain.set_width_chars(3);
        gain.set_numeric(true);
        gain.update_property(&[gtk::accessible::Property::Label(
            "Selected band gain in decibels",
        )]);
        editor.append(&band);
        editor.append(&gain);
        editor.append(&gtk::Label::new(Some("dB")));
        let gap = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        gap.set_hexpand(true);
        editor.append(&gap);
        editor.append(apply);
        widget.append(&editor);

        let graph = Rc::new(Self {
            widget,
            plot,
            editor,
            band,
            gain,
            selected: Cell::new(0),
            dragging: Cell::new(None),
            syncing: Cell::new(false),
            frequencies: Cell::new([0; BANDS]),
            preview: Cell::new([0; BANDS]),
            editable: Cell::new(false),
            draft: Cell::new([0; BANDS]),
            saved: Cell::new(None),
        });
        graph.bind();
        graph
    }

    pub fn values(&self) -> [i8; BANDS] {
        self.draft.get()
    }

    pub fn focus(&self) {
        self.plot.grab_focus();
    }

    pub fn show(
        &self,
        frequencies: [u16; BANDS],
        curve: [i8; BANDS],
        saved: Option<[i8; BANDS]>,
        editable: bool,
    ) {
        if let Some(gains) = saved {
            let old = self.saved.replace(saved);
            if old.is_none() || old == Some(self.draft.get()) {
                self.draft.set(gains);
            }
        }
        self.preview.set(curve);
        self.editable.set(editable);
        self.editor.set_visible(editable);
        self.plot
            .set_cursor_from_name(editable.then_some("crosshair"));
        if self.frequencies.replace(frequencies) != frequencies {
            let labels = frequencies.map(|frequency| format!("{frequency} Hz"));
            let model = gtk::StringList::new(&labels.each_ref().map(String::as_str));
            self.syncing.set(true);
            self.band.set_model(Some(&model));
            self.syncing.set(false);
        }
        let description = if editable {
            "Drag a band vertically. Use Left and Right to select a band, and Up and Down to change its gain.".into()
        } else {
            frequencies
                .into_iter()
                .zip(curve)
                .map(|(frequency, gain)| format!("{frequency} Hz, {gain:+} dB"))
                .collect::<Vec<_>>()
                .join(". ")
        };
        self.plot
            .update_property(&[gtk::accessible::Property::Description(&description)]);
        self.select(self.selected.get());
    }

    fn select(&self, band: usize) {
        self.selected.set(band);
        self.syncing.set(true);
        self.band.set_selected(band as u32);
        self.gain.set_value(f64::from(self.draft.get()[band]));
        self.syncing.set(false);
        self.plot.queue_draw();
    }

    fn set(&self, band: usize, gain: i8) {
        if !self.editable.get() {
            return;
        }
        let mut values = self.draft.get();
        values[band] = gain.clamp(MIN_GAIN, MAX_GAIN);
        self.draft.set(values);
        self.select(band);
    }

    fn bounds(&self) -> Plot {
        Plot::new(self.plot.width(), self.plot.height())
    }

    fn bind(self: &Rc<Self>) {
        let graph = Rc::downgrade(self);
        self.plot.set_draw_func(move |_, cairo, width, height| {
            if let Some(graph) = graph.upgrade() {
                graph.draw(cairo, Plot::new(width, height));
            }
        });
        let drag = gtk::GestureDrag::new();
        drag.set_button(1);
        let graph = Rc::downgrade(self);
        drag.connect_drag_begin(move |_, x, y| {
            if let Some(graph) = graph.upgrade() {
                let plot = graph.bounds();
                let band = plot.band_at(x);
                graph.plot.grab_focus();
                if graph.editable.get() {
                    graph.dragging.set(Some((band, y)));
                    graph.set(band, plot.gain_at(y));
                } else {
                    graph.select(band);
                }
            }
        });
        let graph = Rc::downgrade(self);
        drag.connect_drag_update(move |_, _, dy| {
            if let Some(graph) = graph.upgrade()
                && let Some((band, y)) = graph.dragging.get()
            {
                graph.set(band, graph.bounds().gain_at(y + dy));
            }
        });
        let graph = Rc::downgrade(self);
        drag.connect_drag_end(move |_, _, _| {
            if let Some(graph) = graph.upgrade() {
                graph.dragging.set(None);
            }
        });
        self.plot.add_controller(drag);

        let keys = gtk::EventControllerKey::new();
        let graph = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            let Some(graph) = graph.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let band = graph.selected.get();
            let gain = graph.draft.get()[band];
            match key {
                gtk::gdk::Key::Left => graph.select(band.saturating_sub(1)),
                gtk::gdk::Key::Right => graph.select((band + 1).min(BANDS - 1)),
                gtk::gdk::Key::Up if graph.editable.get() => graph.set(band, gain + 1),
                gtk::gdk::Key::Down if graph.editable.get() => graph.set(band, gain - 1),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        self.plot.add_controller(keys);

        self.plot.set_has_tooltip(true);
        let graph = Rc::downgrade(self);
        self.plot
            .connect_query_tooltip(move |_, x, _, keyboard, tooltip| {
                let Some(graph) = graph.upgrade() else {
                    return false;
                };
                let band = if keyboard {
                    graph.selected.get()
                } else {
                    graph.bounds().band_at(f64::from(x))
                };
                let frequency = graph.frequencies.get()[band];
                let gain = graph.curve()[band];
                tooltip.set_text(Some(&format!("{frequency} Hz · {gain:+} dB")));
                true
            });

        let graph = Rc::downgrade(self);
        self.band.connect_selected_notify(move |menu| {
            if let Some(graph) = graph.upgrade()
                && !graph.syncing.get()
                && menu.selected() < BANDS as u32
            {
                graph.select(menu.selected() as usize);
            }
        });
        let graph = Rc::downgrade(self);
        self.gain.connect_value_changed(move |input| {
            if let Some(graph) = graph.upgrade()
                && !graph.syncing.get()
            {
                graph.set(graph.selected.get(), input.value_as_int() as i8);
            }
        });
    }

    fn curve(&self) -> [i8; BANDS] {
        if self.editable.get() {
            self.draft.get()
        } else {
            self.preview.get()
        }
    }

    fn draw(&self, cr: &cairo::Context, plot: Plot) {
        cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Normal);
        cr.set_font_size(10.0);
        for gain in [-8, -4, 0, 4, 8] {
            let y = plot.y(gain);
            cr.set_source_rgb(0.30, 0.29, 0.39);
            cr.set_line_width(if gain == 0 { 1.4 } else { 0.8 });
            cr.move_to(plot.left, y);
            cr.line_to(plot.left + plot.width, y);
            let _ = cr.stroke();
            cr.set_source_rgb(0.77, 0.75, 0.84);
            cr.move_to(8.0, y + 3.0);
            let _ = cr.show_text(&gain.to_string());
        }
        for (band, hz) in self.frequencies.get().into_iter().enumerate() {
            let x = plot.x(band);
            cr.set_source_rgb(0.26, 0.25, 0.34);
            cr.set_line_width(0.7);
            cr.move_to(x, plot.top);
            cr.line_to(x, plot.top + plot.height);
            let _ = cr.stroke();

            let label = if hz >= 1000 {
                format!("{}k", hz / 1000)
            } else {
                hz.to_string()
            };
            let text_width = cr
                .text_extents(&label)
                .map(|extent| extent.x_advance())
                .unwrap_or(0.0);
            cr.set_source_rgb(0.77, 0.75, 0.84);
            cr.move_to(x - text_width / 2.0, plot.top + plot.height + 17.0);
            let _ = cr.show_text(&label);
        }

        let gains = self.curve();
        cr.set_source_rgb(0.78, 0.68, 0.99);
        cr.set_line_width(2.5);
        cr.move_to(plot.x(0), plot.y(gains[0]));
        for (band, pair) in gains.windows(2).enumerate() {
            let (x0, x1) = (plot.x(band), plot.x(band + 1));
            let midpoint = (x0 + x1) / 2.0;
            cr.curve_to(
                midpoint,
                plot.y(pair[0]),
                midpoint,
                plot.y(pair[1]),
                x1,
                plot.y(pair[1]),
            );
        }
        let _ = cr.stroke();

        for (band, gain) in gains.into_iter().enumerate() {
            let selected = band == self.selected.get();
            cr.set_source_rgb(0.13, 0.12, 0.19);
            cr.arc(
                plot.x(band),
                plot.y(gain),
                if selected { 6.8 } else { 5.0 },
                0.0,
                std::f64::consts::TAU,
            );
            let _ = cr.fill_preserve();
            cr.set_source_rgb(0.88, 0.82, 1.0);
            cr.set_line_width(1.7);
            if selected {
                let _ = cr.fill();
            } else {
                let _ = cr.stroke();
            }
        }
    }
}
