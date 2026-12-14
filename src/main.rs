#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod audio;
mod config;
mod engine;
mod eq;
mod hotkeys;
mod sound;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui::{self, Color32, RichText};

use config::{Info, Settings, SLOTS};
use engine::*;
use eq::*;

/// (title, help) for each slot.
const CHANNELS: [(&str, &str); SLOTS] = [
    ("Mic", "Microphone: your voice."),
    ("PC Audio", "Loopback: captures what plays on a device, such as games, music and videos."),
    ("AUX", "Auxiliary input: any extra source, such as a second mic or a console."),
    ("Soundboard", "Plays audio files into your mic. Add files in the panel below."),
    ("Monitor (A)", "Bus A: what YOU hear, usually your headphones."),
    ("Virtual Mic (B)", "Bus B: what OTHERS hear. Needs a virtual cable (VB-CABLE)."),
];
const HELP_DB: &str = "dB (decibel): 0 dB keeps the original volume. -6 dB is about half the \
amplitude, +6 dB about double. All the way down is silence. Double-click the fader for 0 dB.";
const HELP_PEAK: &str = "Peak meter in dBFS (decibels relative to full scale). 0 dBFS is the \
digital maximum. Red means you are close: lower the gain.";
const HELP_MUTE: &str = "Mute: silences this channel without moving the fader.";
const HELP_ROUTING: &str = "Routing: which bus receives this channel. A = Monitor (you hear it). \
B = Virtual Mic (others hear it).";
const HELP_PAN: &str = "Balance: moves the sound between the left and right side. The centre \
keeps both sides at full level. Double-click for the centre.";
const HELP_SOLO: &str = "Solo: while any channel is soloed, only soloed channels reach the buses. \
Use it to find which source makes a noise.";
const HELP_PRESETS: &str = "Presets: the whole mixer in one click: the devices, the faders, \
mute, solo, balance, the EQ and the A/B routing buttons. Type a name and press Save to keep what you \
see now. Click a preset to put it back; the name is lit while the mixer shows it. The x deletes it.";
const HELP_SOUNDBOARD: &str = "Soundboard: click a sound to play it, click again to stop it. \
Right-click a sound to give it any key (also on the number pad), to remove the key or to remove the sound. \
A key plays and stops the sound even while another window has the focus. Its fader and routing are in \
the Soundboard channel.";
const HELP_EQ: &str = "EQ (equalizer): seven bands for this channel. Each band is a cut, a \
shelf or a bell, with its own frequency, level (up to 12 dB) and width (Q). Double-click a \
slider to put it back to its default value.";

/// Text under the waiting sound: the keys the soundboard takes.
const KEY_HINT: &str = "any key (Esc cancels)";

const CARD_WIDTH: f32 = 158.0;
const GREEN: Color32 = Color32::from_rgb(46, 140, 87);
const RED: Color32 = Color32::from_rgb(178, 58, 58);
const AMBER: Color32 = Color32::from_rgb(184, 138, 34);

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1090.0, 880.0])
            .with_min_inner_size([780.0, 620.0]),
        ..Default::default()
    };
    eframe::run_native("audioM", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}

type Decoded = (String, Result<Vec<Frame>, String>);

/// What waits for the next key press.
#[derive(Clone, PartialEq)]
enum Binding {
    Sound(String),
    StopAll,
}

struct App {
    mixer: Arc<Mutex<Mixer>>,
    inputs: Vec<audio::Device>,
    outputs: Vec<audio::Device>,
    streams: [Option<audio::Running>; SLOTS],
    errors: [Option<String>; SLOTS],
    meters: [f32; SLOTS],
    /// Loudest level seen per slot since its device was opened.
    loudest: [f32; SLOTS],
    settings: Settings,
    saved: Settings,
    blocked: Routes,
    /// Channels whose equalizer window is open.
    eq_open: [bool; SLOTS],
    /// Band that each equalizer window edits.
    eq_band: [usize; SLOTS],
    /// Name typed for a new preset.
    new_preset: String,
    /// Sound, or "Stop all", that waits for the user to press its key.
    binding: Option<Binding>,
    /// Keys pressed while another window has the focus.
    global: Option<Receiver<&'static str>>,
    /// True while a text field has the keyboard: the keys of the soundboard then stay quiet.
    typing: bool,
    /// Decoded clips, by path.
    clips: HashMap<String, Arc<Vec<Frame>>>,
    loading: HashSet<String>,
    sound_errors: HashMap<String, String>,
    sender: Sender<Decoded>,
    decoded: Receiver<Decoded>,
}

fn info(d: &audio::Device) -> Info<'_> {
    (&d.name, d.loopback, d.default)
}

fn device_index(slot: usize) -> Option<usize> {
    if slot < DEVICE_INPUTS {
        Some(slot)
    } else {
        slot.checked_sub(INPUTS)
    }
}

/// The small "!" that explains a term.
fn help(ui: &mut egui::Ui, text: &str) {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(15.0, 15.0), egui::Sense::hover());
    let color = if response.hovered() { Color32::WHITE } else { Color32::from_gray(150) };
    // drawn with shapes: a font glyph does not sit exactly in the middle
    let c = rect.center();
    ui.painter().circle_stroke(c, 7.0, egui::Stroke::new(1.0_f32, color));
    ui.painter().line_segment(
        [c + egui::vec2(0.0, -4.0), c + egui::vec2(0.0, 0.5)],
        egui::Stroke::new(1.6_f32, color),
    );
    ui.painter().circle_filled(c + egui::vec2(0.0, 3.5), 1.0, color);
    response.on_hover_text(text);
}

/// A centred line of text followed by its "!".
fn label_with_help(ui: &mut egui::Ui, text: RichText, explanation: &str) {
    ui.horizontal(|ui| {
        let galley = egui::WidgetText::from(text.clone()).into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::TextStyle::Body,
        );
        let width = galley.size().x + ui.spacing().item_spacing.x + 15.0;
        ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
        ui.label(text);
        help(ui, explanation);
    });
}

fn toggle(ui: &mut egui::Ui, text: &str, on: bool, color: Color32, width: f32) -> egui::Response {
    let mut button = egui::Button::new(RichText::new(text).strong()).min_size(egui::vec2(width, 28.0));
    if on {
        button = button.fill(color);
    }
    ui.add(button)
}

/// Puts a slider back to `normal` when the user double-clicks it.
/// A slider senses drags only, so `Response::double_clicked` stays false on it:
/// the pointer tells us instead.
fn reset_on_double_click(ui: &egui::Ui, response: &egui::Response, value: &mut f32, normal: f32) {
    let double = ui.input(|i| i.pointer.button_double_clicked(egui::PointerButton::Primary));
    if double && response.contains_pointer() {
        *value = normal;
    }
}

/// Name of a key, or None when the soundboard does not accept that key.
/// Every key has a name, so letters, digits (also on the number pad), arrows,
/// Insert, Home, Page Up and the rest all work. Only the keys the window uses
/// itself stay free.
fn key_name(key: egui::Key) -> Option<&'static str> {
    match key {
        // Escape gives up the waiting binding, Tab moves the focus, and Ctrl+C,
        // Ctrl+X and Ctrl+V edit text
        egui::Key::Escape | egui::Key::Tab | egui::Key::Copy | egui::Key::Cut | egui::Key::Paste => {
            None
        }
        key => Some(key.name()),
    }
}

/// Where `hz` sits on the log axis of a curve: 0 at 20 Hz, 1 at 20 kHz.
fn hz_x(hz: f32) -> f32 {
    ((hz.max(MIN_HZ) / MIN_HZ).log10() / (MAX_HZ / MIN_HZ).log10()).clamp(0.0, 1.0)
}

/// Draws the level change of `bands` in `rect`: 20 Hz to 20 kHz, plus or minus 12 dB.
fn curve(ui: &egui::Ui, bands: &[Band; BANDS], rect: egui::Rect) {
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, Color32::from_gray(26));
    let y_of = |db: f32| rect.center().y - (db / EQ_DB).clamp(-1.0, 1.0) * rect.height() * 0.42;
    for db in [EQ_DB, EQ_DB / 2.0, 0.0, -EQ_DB / 2.0, -EQ_DB] {
        let color = if db == 0.0 { Color32::from_gray(90) } else { Color32::from_gray(48) };
        let y = y_of(db);
        painter.line_segment(
            [egui::pos2(rect.min.x, y), egui::pos2(rect.max.x, y)],
            egui::Stroke::new(1.0_f32, color),
        );
    }
    for hz in [100.0, 1_000.0, 10_000.0] {
        let x = rect.min.x + rect.width() * hz_x(hz);
        painter.line_segment(
            [egui::pos2(x, rect.min.y), egui::pos2(x, rect.max.y)],
            egui::Stroke::new(1.0_f32, Color32::from_gray(48)),
        );
    }
    let points: Vec<egui::Pos2> = (0..=64)
        .map(|i| {
            let hz = MIN_HZ * (MAX_HZ / MIN_HZ).powf(i as f32 / 64.0);
            egui::pos2(rect.min.x + rect.width() * hz_x(hz), y_of(response_db(bands, hz)))
        })
        .collect();
    painter.add(egui::Shape::line(points, egui::Stroke::new(1.6_f32, GREEN)));
    for band in bands.iter().filter(|b| !b.is_off()) {
        let db = if band.kind.has_gain() { band.db } else { 0.0 };
        let point = egui::pos2(rect.min.x + rect.width() * hz_x(band.hz), y_of(db));
        painter.circle_filled(point, 2.5, AMBER);
    }
}

fn file_name(path: &str) -> String {
    Path::new(path).file_stem().map_or_else(|| path.to_string(), |n| n.to_string_lossy().into())
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        cc.egui_ctx.style_mut(|s| s.interaction.tooltip_delay = 0.0);
        let settings = config::load();
        let (sender, decoded) = channel();
        let mut app = App {
            mixer: Arc::default(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            streams: Default::default(),
            errors: Default::default(),
            meters: [MIN_DB; SLOTS],
            loudest: [MIN_DB; SLOTS],
            saved: settings.clone(),
            settings,
            blocked: Default::default(),
            eq_open: Default::default(),
            eq_band: Default::default(),
            new_preset: String::new(),
            binding: None,
            global: hotkeys::start(cc.egui_ctx.clone()),
            typing: false,
            clips: HashMap::new(),
            loading: HashSet::new(),
            sound_errors: HashMap::new(),
            sender,
            decoded,
        };
        app.refresh();
        app
    }

    /// Looks for devices again and reopens everything.
    fn refresh(&mut self) {
        self.streams = Default::default();
        (self.inputs, self.outputs) = audio::devices();
        let inputs: Vec<Info> = self.inputs.iter().map(info).collect();
        let outputs: Vec<Info> = self.outputs.iter().map(info).collect();
        for slot in 0..SLOTS {
            if self.settings.devices[slot].is_none() {
                self.settings.devices[slot] = config::pick_default(slot, &inputs, &outputs);
            }
        }
        for slot in 0..SLOTS {
            self.open(slot);
        }
    }

    /// Saves the whole mixer state as a preset, or replaces the one with the same name.
    fn save_preset(&mut self) {
        let name = self.new_preset.trim().to_string();
        if name.is_empty() {
            return;
        }
        let preset = config::Preset::capture(name.clone(), &self.settings);
        let same = |p: &config::Preset| p.name.eq_ignore_ascii_case(&name);
        match self.settings.presets.iter_mut().find(|p| same(p)) {
            Some(old) => *old = preset,
            None => self.settings.presets.push(preset),
        }
        self.new_preset.clear();
    }

    /// Puts the mixer back to what a preset holds. A device is opened again only if it changed.
    fn apply_preset(&mut self, index: usize) {
        let Some(preset) = self.settings.presets.get(index).cloned() else { return };
        self.settings.routes = preset.routes;
        if let Some(v) = preset.gain_db {
            self.settings.gain_db = v;
        }
        if let Some(v) = preset.muted {
            self.settings.muted = v;
        }
        if let Some(v) = preset.pan {
            self.settings.pan = v;
        }
        if let Some(v) = preset.solo {
            self.settings.solo = v;
        }
        if let Some(v) = preset.eq {
            self.settings.eq = v;
        }
        if let Some(devices) = preset.devices {
            for slot in 0..SLOTS {
                if self.settings.devices[slot] != devices[slot] {
                    self.settings.devices[slot] = devices[slot].clone();
                    self.open(slot);
                }
            }
        }
    }

    fn list(&self, slot: usize) -> &[audio::Device] {
        if slot < INPUTS { &self.inputs } else { &self.outputs }
    }

    fn selected(&self, slot: usize) -> Option<&audio::Device> {
        let key = self.settings.devices[slot].as_deref()?;
        self.list(slot).iter().find(|d| d.key() == key)
    }

    fn open(&mut self, slot: usize) {
        self.streams[slot] = None;
        self.errors[slot] = None;
        self.loudest[slot] = MIN_DB;
        let Some(index) = device_index(slot) else { return };
        if let Some(device) = self.selected(slot).cloned() {
            match audio::start(&self.mixer, &device, slot < INPUTS, index) {
                Ok(running) => self.streams[slot] = Some(running),
                Err(e) => self.errors[slot] = Some(e),
            }
        }
    }

    fn output_running(&self, output: usize) -> bool {
        self.streams[INPUTS + output].as_ref().is_some_and(|s| s.alive())
    }

    /// Pushes the on-screen settings to the engine.
    fn apply(&mut self) {
        self.blocked = config::feedback_routes(
            std::array::from_fn(|i| self.selected(i).map(info)),
            std::array::from_fn(|o| self.selected(INPUTS + o).map(info)),
        );
        let active = std::array::from_fn(|o| self.output_running(o));
        let Ok(mut m) = self.mixer.lock() else { return };
        m.set_routes(self.settings.routes, self.blocked);
        m.set_solo(std::array::from_fn(|i| self.settings.solo[i]));
        m.set_active(active);
        for slot in 0..SLOTS {
            let strip = if slot < INPUTS { &mut m.inputs[slot] } else { &mut m.outputs[slot - INPUTS] };
            strip.gain_db = self.settings.gain_db[slot];
            strip.muted = self.settings.muted[slot];
            strip.pan = self.settings.pan[slot];
            // the meter jumps up at once and falls slowly
            let peak = gain_to_db(strip.take_level());
            self.loudest[slot] = self.loudest[slot].max(peak);
            self.meters[slot] = peak.max(self.meters[slot] - 1.5);
            if slot < INPUTS {
                for output in 0..OUTPUTS {
                    m.eq[slot][output].set(self.settings.eq[slot]);
                }
            }
        }
    }

    fn card(&mut self, ui: &mut egui::Ui, slot: usize) {
        egui::Frame::group(ui.style()).inner_margin(8.0).show(ui, |ui| {
            ui.set_width(CARD_WIDTH - 18.0);
            ui.set_min_height(580.0);
            ui.vertical_centered(|ui| {
                let (title, explanation) = CHANNELS[slot];
                label_with_help(ui, RichText::new(title).strong().size(15.0), explanation);
                ui.add_space(6.0);
                if slot == SOUNDBOARD {
                    ui.add_enabled(false, egui::Button::new("Audio files").min_size(egui::vec2(CARD_WIDTH - 30.0, 0.0)));
                } else {
                    self.device_picker(ui, slot);
                }
                ui.add_space(8.0);
                self.fader(ui, slot);
                let db = self.settings.gain_db[slot];
                let gain = if db <= MIN_DB { "-inf dB".to_string() } else { format!("{db:+.1} dB") };
                label_with_help(ui, RichText::new(gain).strong(), HELP_DB);
                let peak = self.meters[slot];
                let peak = if peak <= MIN_DB { "Peak -inf".to_string() } else { format!("Peak {peak:.0} dBFS") };
                label_with_help(ui, RichText::new(peak).small(), HELP_PEAK);
                ui.add_space(4.0);
                let muted = self.settings.muted[slot];
                if slot < INPUTS {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if toggle(ui, "Mute", muted, RED, 62.0).on_hover_text(HELP_MUTE).clicked() {
                            self.settings.muted[slot] = !muted;
                        }
                        let solo = self.settings.solo[slot];
                        if toggle(ui, "Solo", solo, AMBER, 62.0).on_hover_text(HELP_SOLO).clicked() {
                            self.settings.solo[slot] = !solo;
                        }
                    });
                    self.pan(ui, slot);
                    self.eq(ui, slot);
                    ui.add_space(8.0);
                    label_with_help(ui, RichText::new("Routing").weak(), HELP_ROUTING);
                    self.route_button(ui, slot, MONITOR, "A  Monitor");
                    self.route_button(ui, slot, VIRTUAL_MIC, "B  Virtual Mic");
                }
                if slot >= INPUTS {
                    ui.add_space(8.0);
                    if toggle(ui, "Mute", muted, RED, 130.0).on_hover_text(HELP_MUTE).clicked() {
                        self.settings.muted[slot] = !muted;
                    }
                }
                if let Some(output) = slot.checked_sub(INPUTS) {
                    ui.add_space(8.0);
                    let button = egui::Button::new("Test tone").min_size(egui::vec2(130.0, 28.0));
                    let tone = ui
                        .add_enabled(self.output_running(output), button)
                        .on_hover_text("Plays a 1 second beep straight into this bus.");
                    if tone.clicked() {
                        if let Ok(mut m) = self.mixer.lock() {
                            m.play_test(output);
                        }
                    }
                }
                self.status(ui, slot);
            });
        });
    }

    fn device_picker(&mut self, ui: &mut egui::Ui, slot: usize) {
        let current = match (self.selected(slot), self.settings.devices[slot].as_deref()) {
            (Some(d), _) => d.label(),
            (None, None | Some("")) => "None".to_string(),
            (None, Some(_)) => "(disconnected)".to_string(),
        };
        let mut choice = None;
        egui::ComboBox::from_id_salt(slot)
            .width(CARD_WIDTH - 30.0)
            .truncate()
            .selected_text(current)
            .show_ui(ui, |ui| {
                let chosen = self.settings.devices[slot].as_deref().unwrap_or("");
                if ui.selectable_label(chosen.is_empty(), "None").clicked() {
                    choice = Some(String::new());
                }
                for d in self.list(slot) {
                    if ui.selectable_label(chosen == d.key(), d.label()).clicked() {
                        choice = Some(d.key());
                    }
                }
            });
        if let Some(key) = choice {
            self.settings.devices[slot] = Some(key);
            self.open(slot);
        }
    }

    /// Balance control of an input channel.
    fn pan(&mut self, ui: &mut egui::Ui, slot: usize) {
        ui.add_space(4.0);
        label_with_help(ui, RichText::new("Balance").weak(), HELP_PAN);
        ui.horizontal(|ui| {
            ui.spacing_mut().slider_width = CARD_WIDTH - 44.0;
            let slider = egui::Slider::new(&mut self.settings.pan[slot], -1.0..=1.0)
                .step_by(0.05)
                .show_value(false);
            let response = ui.add(slider);
            reset_on_double_click(ui, &response, &mut self.settings.pan[slot], 0.0);
        });
    }

    /// Small curve of the equalizer of an input channel, and the button that opens it.
    fn eq(&mut self, ui: &mut egui::Ui, slot: usize) {
        ui.add_space(4.0);
        label_with_help(ui, RichText::new("EQ").weak(), HELP_EQ);
        let width = CARD_WIDTH - 34.0;
        let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 34.0), egui::Sense::click());
        curve(ui, &self.settings.eq[slot], rect);
        let on = self.settings.eq[slot].iter().filter(|b| !b.is_off()).count();
        let text = if on == 0 { "Flat".to_string() } else { format!("{on} of {BANDS} bands on") };
        ui.label(RichText::new(text).small().weak());
        let picture = response.on_hover_text("Click to open the equalizer.").clicked();
        let button = ui
            .add(egui::Button::new("Equalizer").min_size(egui::vec2(width, 22.0)))
            .on_hover_text("Opens the full equalizer of this channel.")
            .clicked();
        if picture || button {
            self.eq_open[slot] = true;
        }
    }

    /// A window for each channel whose equalizer is open.
    fn eq_windows(&mut self, ctx: &egui::Context) {
        for slot in 0..INPUTS {
            if !self.eq_open[slot] {
                continue;
            }
            let mut open = true;
            egui::Window::new(format!("Equalizer - {}", CHANNELS[slot].0))
                .id(egui::Id::new(("equalizer", slot)))
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| self.eq_panel(ui, slot));
            if !open {
                self.eq_open[slot] = false;
            }
        }
    }

    /// Curve, band choice and band settings of one channel's equalizer.
    fn eq_panel(&mut self, ui: &mut egui::Ui, slot: usize) {
        let mut selected = self.eq_band[slot].min(BANDS - 1);
        let bands = &mut self.settings.eq[slot];
        ui.set_width(470.0);
        ui.horizontal(|ui| {
            if ui
                .button("Flat")
                .on_hover_text("Puts every band back to the default, with no level change.")
                .clicked()
            {
                *bands = DEFAULT_BANDS;
            }
            let on = bands.iter().filter(|b| !b.is_off()).count();
            ui.label(RichText::new(format!("{on} of {BANDS} bands on")).weak());
            ui.label(RichText::new("Double-click a slider to reset it.").weak().small());
        });
        ui.add_space(6.0);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(450.0, 150.0), egui::Sense::hover());
        curve(ui, bands, rect);
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            for band in 0..BANDS {
                let mut text = RichText::new(format!("{}", band + 1)).small();
                if bands[band].is_off() {
                    text = text.weak();
                }
                if ui.selectable_label(selected == band, text).clicked() {
                    selected = band;
                }
            }
        });
        ui.add_space(6.0);
        let normal = DEFAULT_BANDS[selected];
        let band = &mut bands[selected];
        ui.horizontal(|ui| {
            ui.label("Type");
            egui::ComboBox::from_id_salt(("eq kind", slot))
                .width(120.0)
                .selected_text(band.kind.name())
                .show_ui(ui, |ui| {
                    for kind in Kind::ALL {
                        if ui.selectable_label(band.kind == kind, kind.name()).clicked() {
                            band.kind = kind;
                        }
                    }
                });
        });
        ui.add_enabled_ui(band.kind.has_gain(), |ui| {
            ui.horizontal(|ui| {
                ui.label("Level");
                ui.spacing_mut().slider_width = 220.0;
                let response = ui.add(
                    egui::Slider::new(&mut band.db, -EQ_DB..=EQ_DB).step_by(0.5).show_value(false),
                );
                reset_on_double_click(ui, &response, &mut band.db, normal.db);
                ui.label(format!("{:+.1} dB", band.db));
            });
        });
        ui.horizontal(|ui| {
            ui.label("Frequency");
            ui.spacing_mut().slider_width = 220.0;
            let response = ui.add(
                egui::Slider::new(&mut band.hz, MIN_HZ..=MAX_HZ)
                    .logarithmic(true)
                    .step_by(1.0)
                    .show_value(false),
            );
            reset_on_double_click(ui, &response, &mut band.hz, normal.hz);
            ui.label(format!("{:.0} Hz", band.hz));
        });
        ui.add_enabled_ui(band.kind.has_q(), |ui| {
            ui.horizontal(|ui| {
                ui.label("Width");
                help(ui, "Q (quality): a high value gives a narrow band, a low value a wide one.");
                ui.spacing_mut().slider_width = 200.0;
                let response = ui.add(
                    egui::Slider::new(&mut band.q, MIN_Q..=MAX_Q).logarithmic(true).show_value(false),
                );
                reset_on_double_click(ui, &response, &mut band.q, normal.q);
                ui.label(format!("{:.2}", band.q));
            });
        });
        ui.add_space(4.0);
        ui.label(
            RichText::new("The curve shows the level change of this channel. Grey lines: 6 and 12 dB.")
                .weak()
                .small(),
        );
        self.eq_band[slot] = selected;
    }

    fn fader(&mut self, ui: &mut egui::Ui, slot: usize) {
        const HEIGHT: f32 = 150.0;
        ui.horizontal(|ui| {
            ui.add_space(CARD_WIDTH / 2.0 - 40.0);
            ui.spacing_mut().slider_width = HEIGHT;
            let slider = egui::Slider::new(&mut self.settings.gain_db[slot], MIN_DB..=MAX_DB)
                .vertical()
                .step_by(0.5)
                .show_value(false);
            let response = ui.add(slider);
            reset_on_double_click(ui, &response, &mut self.settings.gain_db[slot], 0.0);
            ui.add_space(12.0);
            let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, HEIGHT), egui::Sense::hover());
            let level = ((self.meters[slot] - MIN_DB) / -MIN_DB).clamp(0.0, 1.0);
            let mut bar = rect;
            bar.min.y = rect.max.y - rect.height() * level;
            let color = if self.meters[slot] > -3.0 { RED } else { GREEN };
            ui.painter().rect_filled(rect, 3.0, Color32::from_gray(50));
            ui.painter().rect_filled(bar, 3.0, color);
        });
    }

    fn route_button(&mut self, ui: &mut egui::Ui, input: usize, output: usize, text: &str) {
        let on = self.settings.routes[input][output];
        if self.blocked[input][output] {
            ui.add_enabled(false, egui::Button::new(text).min_size(egui::vec2(130.0, 28.0)))
                .on_disabled_hover_text("Disabled: this audio is already playing there (it would echo).");
        } else if toggle(ui, text, on, GREEN, 130.0).clicked() {
            self.settings.routes[input][output] = !on;
        }
    }

    fn status(&mut self, ui: &mut egui::Ui, slot: usize) {
        let lost = self.streams[slot].as_ref().is_some_and(|s| !s.alive())
            || (self.selected(slot).is_none()
                && self.settings.devices[slot].as_deref().is_some_and(|k| !k.is_empty()));
        ui.add_space(6.0);
        if let Some(e) = &self.errors[slot] {
            ui.colored_label(RED, "Failed to open");
            ui.label(RichText::new(e).small());
        } else if lost {
            ui.colored_label(RED, "Disconnected: Refresh");
        } else if let Some(running) = &self.streams[slot] {
            ui.label(RichText::new(&running.format).weak().small());
        }
    }

    /// Plain-text state of every device, to paste when asking for help.
    fn diagnostics(&self) -> String {
        let mut text =
            format!("audioM {} ({})\n", env!("CARGO_PKG_VERSION"), std::env::consts::OS);
        for slot in (0..SLOTS).filter(|&s| s != SOUNDBOARD) {
            let chosen = self.settings.devices[slot].as_deref().unwrap_or("");
            let state = match (&self.errors[slot], &self.streams[slot]) {
                (Some(e), _) => format!("FAILED: {e}"),
                (None, Some(r)) => format!(
                    "{}, callbacks {}, loudest {:.0} dBFS{}",
                    r.format,
                    r.callbacks(),
                    self.loudest[slot],
                    r.error().map_or(String::new(), |e| format!(", ERROR: {e}")),
                ),
                (None, None) => "not open".to_string(),
            };
            let routes = self.settings.routes.get(slot).map_or(String::new(), |r| {
                format!(" [A={} B={}]", r[MONITOR] as u8, r[VIRTUAL_MIC] as u8)
            });
            let muted = if self.settings.muted[slot] { " MUTED" } else { "" };
            let solo = if self.settings.solo[slot] { " SOLO" } else { "" };
            let pan = match self.settings.pan[slot] {
                p if p != 0.0 => format!(" pan {p:+.2}"),
                _ => String::new(),
            };
            let bands: Vec<String> = self.settings.eq[slot]
                .iter()
                .enumerate()
                .filter(|(_, b)| !b.is_off())
                .map(|(i, b)| format!("{}:{} {}Hz{:+.0}dB", i + 1, b.kind.name(), b.hz as u32, b.db))
                .collect();
            let eq = if bands.is_empty() { String::new() } else { format!(" EQ {{{}}}", bands.join(", ")) };
            text += &format!(
                "{}: \"{chosen}\" {:+.1} dB{muted}{solo}{pan}{eq}{routes} -> {state}\n",
                CHANNELS[slot].0, self.settings.gain_db[slot],
            );
        }
        for (kind, list) in [("input", &self.inputs), ("output", &self.outputs)] {
            for d in list {
                text += &format!("available {kind}: {}\n", d.label());
            }
        }
        text
    }

    fn add_sound(&mut self, path: PathBuf) {
        // any file is accepted; one that cannot be decoded turns red and says why
        let is_file = path.is_file();
        let path = path.to_string_lossy().into_owned();
        if is_file && !self.settings.sounds.contains(&path) {
            self.settings.sounds.push(path);
        }
    }

    fn pick_files(&mut self) {
        #[cfg(windows)]
        if let Some(files) = rfd::FileDialog::new()
            .add_filter("Audio and video", &sound::EXTENSIONS)
            .add_filter("All files", &["*"])
            .pick_files()
        {
            for file in files {
                self.add_sound(file);
            }
        }
    }

    /// Plays a sound, or stops it if it already plays.
    fn toggle_sound(&mut self, path: &str) {
        let playing = self.mixer.lock().is_ok_and(|m| m.is_playing(path));
        if playing {
            if let Ok(mut m) = self.mixer.lock() {
                m.stop(path);
            }
        } else {
            self.play(path);
        }
    }

    /// Stops every sound of the soundboard.
    fn stop_all(&mut self) {
        self.loading.clear();
        if let Ok(mut m) = self.mixer.lock() {
            m.stop_all();
        }
    }

    /// Binds the next key pressed to a sound or to "Stop all", or plays the sound of a key.
    ///
    /// The keys come from this window; `global_keys` takes the ones pressed in other programs.
    /// A focused button does not eat them, so only a text field stops them (see `typing`).
    fn keybinds(&mut self, ctx: &egui::Context) {
        // the hook stays quiet while this window reads the keys itself
        hotkeys::set_focused(ctx.input(|i| i.focused));
        if self.typing {
            return;
        }
        let pressed: Vec<egui::Key> = ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|event| match event {
                    egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. }
                        if !modifiers.any() =>
                    {
                        Some(*key)
                    }
                    _ => None,
                })
                .collect()
        });
        for key in pressed {
            if let Some(name) = key_name(key) {
                self.use_key(name);
            } else if key == egui::Key::Escape {
                // gives up a waiting key
                self.binding = None;
            }
        }
    }

    /// Takes the keys pressed in other programs, in order.
    fn global_keys(&mut self) {
        let mut names = Vec::new();
        if let Some(global) = &self.global {
            while let Ok(name) = global.try_recv() {
                names.push(name);
            }
        }
        for name in names {
            self.use_key(name);
        }
    }

    /// Does the one job of a key: bind it while a sound waits, or play, stop or stop all.
    fn use_key(&mut self, name: &str) {
        if let Some(binding) = self.binding.take() {
            // one key, one job: the key leaves every other sound and "Stop all"
            self.settings.sound_keys.retain(|_, k| k != name);
            if self.settings.stop_key.as_deref() == Some(name) {
                self.settings.stop_key = None;
            }
            match binding {
                Binding::Sound(path) => {
                    self.settings.sound_keys.insert(path, name.to_string());
                }
                Binding::StopAll => self.settings.stop_key = Some(name.to_string()),
            }
            return;
        }
        if self.settings.stop_key.as_deref() == Some(name) {
            self.stop_all();
            return;
        }
        let path = self
            .settings
            .sound_keys
            .iter()
            .find(|(_, k)| *k == name)
            .map(|(p, _)| p.clone());
        if let Some(path) = path {
            self.toggle_sound(&path);
        }
    }

    fn play(&mut self, path: &str) {
        self.sound_errors.remove(path);
        if let Some(clip) = self.clips.get(path) {
            if let Ok(mut m) = self.mixer.lock() {
                m.play(path, clip.clone());
            }
        } else if self.loading.insert(path.to_string()) {
            // decoding can take a moment, so keep it off the UI thread
            let (path, sender) = (path.to_string(), self.sender.clone());
            std::thread::spawn(move || {
                let result = sound::decode(Path::new(&path));
                let _ = sender.send((path, result));
            });
        }
    }

    fn receive_decoded(&mut self) {
        while let Ok((path, result)) = self.decoded.try_recv() {
            // ignore files removed or cancelled while loading
            if !self.loading.remove(&path) {
                continue;
            }
            match result {
                Ok(frames) => {
                    self.clips.insert(path.clone(), Arc::new(frames));
                    self.play(&path);
                }
                Err(e) => {
                    self.sound_errors.insert(path, e);
                }
            }
        }
    }

    fn soundboard(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Soundboard").strong().size(15.0));
            help(ui, HELP_SOUNDBOARD);
            if ui.add_enabled(cfg!(windows), egui::Button::new("+ Add sounds")).clicked() {
                self.pick_files();
            }
            let stop_label = match &self.settings.stop_key {
                Some(key) => format!("Stop all  [{key}]"),
                None => "Stop all".to_string(),
            };
            let stop = ui
                .button(stop_label)
                .on_hover_text("Stops every sound. Right-click to give it a key.");
            if stop.clicked() {
                self.stop_all();
            }
            stop.context_menu(|ui| {
                if ui.button("Set key...").clicked() {
                    self.binding = Some(Binding::StopAll);
                    ui.close_menu();
                }
                if self.settings.stop_key.is_some() && ui.button("Clear key").clicked() {
                    self.settings.stop_key = None;
                    ui.close_menu();
                }
            });
            match &self.binding {
                Some(Binding::Sound(path)) => {
                    let name = file_name(path);
                    ui.colored_label(AMBER, format!("Press a key for {name}: {KEY_HINT}"));
                }
                Some(Binding::StopAll) => {
                    ui.colored_label(AMBER, format!("Press a key for Stop all: {KEY_HINT}"));
                }
                None => {
                    ui.label(RichText::new("or drag audio files into this window").weak());
                }
            }
        });
        ui.add_space(4.0);
        let (mut remove, mut set, mut clear) = (None, None, None);
        let waiting = match &self.binding {
            Some(Binding::Sound(path)) => Some(path.clone()),
            _ => None,
        };
        egui::ScrollArea::vertical().max_height(90.0).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for path in self.settings.sounds.clone() {
                    let playing = self.mixer.lock().is_ok_and(|m| m.is_playing(&path));
                    let mut name = file_name(&path);
                    if self.loading.contains(&path) {
                        name.push_str(" (loading)");
                    }
                    // "Airhorn  [F1]"
                    if let Some(key) = self.settings.sound_keys.get(&path) {
                        name.push_str(&format!("  [{key}]"));
                    }
                    let error = self.sound_errors.get(&path);
                    let color = if error.is_some() { RED } else { GREEN };
                    let response = toggle(ui, &name, playing || error.is_some(), color, 110.0)
                        .on_hover_text(error.map_or("Click to play or stop. Right-click for the key.", String::as_str));
                    if response.clicked() && waiting.as_deref() != Some(path.as_str()) {
                        self.toggle_sound(&path);
                    }
                    response.context_menu(|ui| {
                        if ui.button("Set key...").clicked() {
                            set = Some(path.clone());
                            ui.close_menu();
                        }
                        if self.settings.sound_keys.contains_key(&path)
                            && ui.button("Clear key").clicked()
                        {
                            clear = Some(path.clone());
                            ui.close_menu();
                        }
                        if ui.button("Remove").clicked() {
                            remove = Some(path.clone());
                            ui.close_menu();
                        }
                    });
                }
            });
        });
        if let Some(path) = set {
            self.binding = Some(Binding::Sound(path));
        }
        if let Some(path) = clear {
            self.settings.sound_keys.remove(&path);
        }
        if let Some(path) = remove {
            if let Ok(mut m) = self.mixer.lock() {
                m.stop(&path);
            }
            self.settings.sounds.retain(|s| *s != path);
            self.settings.sound_keys.remove(&path);
            if matches!(&self.binding, Some(Binding::Sound(p)) if *p == path) {
                self.binding = None;
            }
            self.clips.remove(&path);
            self.loading.remove(&path);
        }
    }

    fn hints(&self) -> Vec<&'static str> {
        let mut hints = Vec::new();
        let has_cable = self.outputs.iter().any(|d| config::is_virtual_output(&d.name));
        let virtual_mic = self.selected(INPUTS + VIRTUAL_MIC);
        if !has_cable {
            hints.push("So others can hear you, install VB-CABLE (free, vb-audio.com/Cable), reboot and press Refresh devices.");
        } else if !virtual_mic.is_some_and(|d| config::is_virtual_output(&d.name)) {
            hints.push("Virtual Mic (B) is not sending to the cable: choose CABLE Input in its device list.");
        } else {
            hints.push("In Discord, Teams, OBS, etc. choose CABLE Output as your microphone, and turn off their noise suppression.");
        }
        let pc_is_monitor = match (self.selected(PC), self.selected(INPUTS + MONITOR)) {
            (Some(pc), Some(out)) => pc.loopback && pc.name == out.name,
            _ => false,
        };
        let routes = self.settings.routes;
        if pc_is_monitor && routes[PC][VIRTUAL_MIC] {
            hints.push("Warning: PC Audio includes everything you hear. In a call, others will hear themselves.");
            if routes[MIC][MONITOR] || routes[SOUNDBOARD][MONITOR] {
                hints.push("Turn off A on Mic and Soundboard, or others will get them twice.");
            }
        }
        hints
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        for file in ctx.input(|i| i.raw.dropped_files.clone()) {
            if let Some(path) = file.path {
                self.add_sound(path);
            }
        }
        self.receive_decoded();
        self.apply();
        self.keybinds(ctx);
        self.global_keys();
        self.eq_windows(ctx);

        egui::TopBottomPanel::top("presets").show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Refresh devices").clicked() {
                        self.refresh();
                    }
                    if ui
                        .button("Copy diagnostics")
                        .on_hover_text("Copies the state of every device to the clipboard.")
                        .clicked()
                    {
                        ui.ctx().copy_text(self.diagnostics());
                    }
                });
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Presets:");
                help(ui, HELP_PRESETS);
                let name_edit = ui.add(
                    egui::TextEdit::singleline(&mut self.new_preset)
                        .hint_text("Name")
                        .desired_width(120.0),
                );
                // keeps the soundboard keys quiet while the name is typed
                self.typing = name_edit.has_focus();
                if ui
                    .button("Save")
                    .on_hover_text("Saves the whole mixer you see now under this name.")
                    .clicked()
                {
                    self.save_preset();
                }
                let (mut apply, mut remove) = (None, None);
                for (index, preset) in self.settings.presets.iter().enumerate() {
                    let on = preset.matches(&self.settings);
                    if ui
                        .selectable_label(on, &preset.name)
                        .on_hover_text("Puts the devices, the faders, mute, solo, balance, the EQ and the A/B buttons back.")
                        .clicked()
                    {
                        apply = Some(index);
                    }
                    if ui.small_button("x").on_hover_text("Deletes this preset.").clicked() {
                        remove = Some(index);
                    }
                }
                if let Some(index) = apply {
                    self.apply_preset(index);
                }
                if let Some(index) = remove {
                    self.settings.presets.remove(index);
                }
                if self.settings.presets.is_empty() {
                    ui.label(RichText::new("No presets yet.").weak().small());
                }
            });
            ui.add_space(6.0);
        });

        egui::TopBottomPanel::bottom("hints").show(ctx, |ui| {
            ui.add_space(4.0);
            for hint in self.hints() {
                ui.label(hint);
            }
            ui.add_space(4.0);
        });

        egui::TopBottomPanel::bottom("soundboard").show(ctx, |ui| {
            ui.add_space(6.0);
            self.soundboard(ui);
            ui.add_space(6.0);
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::both().show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    for slot in 0..SLOTS {
                        if slot == INPUTS {
                            ui.separator();
                        }
                        self.card(ui, slot);
                    }
                });
            });
        });

        if self.settings != self.saved && !ctx.input(|i| i.pointer.any_down()) {
            // if the disk fails, the settings still hold for this session
            let _ = config::save(&self.settings);
            self.saved = self.settings.clone();
        }
        ctx.request_repaint_after(Duration::from_millis(33));
    }
}
