//! The settings window: your monitor on a wall, with the lights glowing beside it.
use crate::{
    capture::{self, Monitor},
    config::{Config, LightId, Placement, Processing},
    engine::{Identify, State},
    lights::{self, Rgb},
    link::{Client, Request, Status},
    system,
};
use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Id, Mesh, Pos2, Rect, Response, RichText, Role, Sense, Shape,
    Stroke, StrokeKind, Ui, Vec2, WidgetInfo, pos2, vec2,
};
use std::{
    io,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};
use windows::{
    Win32::UI::WindowsAndMessaging::{FindWindowW, SW_RESTORE, SetForegroundWindow, ShowWindow},
    core::w,
};

const WALL_TOP: Color32 = Color32::from_rgb(0x47, 0x4C, 0x74);
const WALL: Color32 = Color32::from_rgb(0x2F, 0x33, 0x50);
const DESK: Color32 = Color32::from_rgb(0x25, 0x28, 0x40);
const SCREEN: Color32 = Color32::from_rgb(0x15, 0x17, 0x27);
const CHALK: Color32 = Color32::from_rgb(0xF1, 0xEE, 0xF8);
const HAZE: Color32 = Color32::from_rgb(0xB3, 0xB2, 0xCC);
const LAMP: Color32 = Color32::from_rgb(0xFF, 0xC5, 0x6B);
const UNLIT: Color32 = Color32::from_rgb(0x6B, 0x70, 0x98);

const REFRESH: Duration = Duration::from_millis(100);
const MARGIN: f32 = 24.0;

pub fn run() {
    let icon = egui::IconData { rgba: include_bytes!("../assets/icon-64.rgba").to_vec(), width: 64, height: 64 };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([480.0, 720.0]).with_min_inner_size([420.0, 480.0]).with_icon(icon),
        centered: true,
        ..Default::default()
    };
    let _ = eframe::run_native("Goviaty", options, Box::new(|context| Ok(Box::new(Window::new(&context.egui_ctx)?))));
}

/// False if no window is open.
pub fn bring_to_front() -> bool {
    unsafe {
        let Ok(window) = FindWindowW(w!("Window Class"), w!("Goviaty")) else { return false };
        let _ = ShowWindow(window, SW_RESTORE);
        SetForegroundWindow(window).as_bool()
    }
}

enum Setup {
    Finding(mpsc::Receiver<io::Result<Vec<LightId>>>),
    NothingFound,
    PortBusy,
    Choose(Vec<LightId>),
    /// Unknown model: ask for the number of sections.
    Count(LightId, usize),
    /// `placed[section]` is the spot that was clicked for it.
    Place { light: LightId, sections: usize, placement: Placement, placed: Vec<usize> },
}

impl Setup {
    fn find() -> Self {
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || sender.send(lights::find()));
        Self::Finding(receiver)
    }

    fn chosen(light: LightId) -> Self {
        match lights::model(&light.model) {
            Some(model) => Self::place(light, model.sections),
            None => Self::Count(light, 6),
        }
    }

    fn place(light: LightId, sections: usize) -> Self {
        Self::Place { light, sections, placement: Placement::Beside, placed: Vec::new() }
    }
}

struct Window {
    client: Client,
    config: Config,
    state: State,
    colors: Vec<Rgb>,
    setup: Option<Setup>,
    monitors: Vec<Monitor>,
    has_efficiency_cores: bool,
    starts_with_windows: bool,
    /// Typed text, only used once the field is left.
    address: String,
    asked: Instant,
    unanswered: u32,
}

impl Window {
    fn new(context: &egui::Context) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        dress(context);
        let client = Client::new()?;
        let status = (0..20).find_map(|_| client.ask(&Request::Status)).ok_or("The background program does not answer")?;
        Ok(Self {
            client,
            setup: (!status.config.is_set_up()).then(Setup::find),
            address: status.config.home_assistant.clone(),
            config: status.config,
            state: status.state,
            colors: status.colors,
            monitors: capture::monitors(),
            has_efficiency_cores: system::efficiency_cores().is_some(),
            starts_with_windows: system::starts_with_windows(),
            asked: Instant::now(),
            unanswered: 0,
        })
    }

    fn ask(&mut self, request: &Request) {
        self.asked = Instant::now();
        match self.client.ask(request) {
            Some(Status { config, state, colors }) => {
                (self.config, self.state, self.colors) = (config, state, colors);
                self.unanswered = 0;
            }
            None => self.unanswered += 1,
        }
    }

    fn refresh(&mut self) {
        if self.asked.elapsed() < REFRESH {
            return;
        }
        let request = match &self.setup {
            Some(Setup::Place { light, sections, placed, .. }) => {
                Request::Identify(Identify { ip: light.ip.clone(), sections: *sections, section: placed.len() })
            }
            _ => Request::Status,
        };
        self.ask(&request);
    }

    fn advance_setup(&mut self) {
        if let Some(Setup::Finding(result)) = &self.setup
            && let Ok(result) = result.try_recv()
        {
            self.setup = Some(match result {
                Err(_) => Setup::PortBusy,
                Ok(found) => match found.len() {
                    0 => Setup::NothingFound,
                    1 => Setup::chosen(found[0].clone()),
                    _ => Setup::Choose(found),
                },
            });
        }
    }

    fn screen_text(&self) -> String {
        match &self.setup {
            Some(Setup::Finding(_)) => "Looking for your lights".into(),
            Some(Setup::NothingFound) => "No lights found".into(),
            Some(Setup::PortBusy) => "Could not look for lights".into(),
            Some(Setup::Choose(_)) => "Which light is it?".into(),
            Some(Setup::Count(..)) => "How many sections?".into(),
            Some(Setup::Place { sections, placed, .. }) => format!("Click the spot that is lit\n{} of {}", placed.len() + 1, sections),
            None => match self.state {
                State::Off | State::NotSetUp => "Off",
                State::Syncing => "Following your screen",
                State::Released => "Nothing on screen,\nlights are free",
                State::NoNetwork => "No network",
            }
            .into(),
        }
    }

    /// Draws the wall. Returns the spot that was clicked during setup.
    fn scene(&self, ui: &mut Ui) -> Option<usize> {
        let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), 262.0), Sense::hover());
        let painter = ui.painter_at(area);
        let mut wall = Mesh::default();
        for (corner, color) in [(area.left_top(), WALL_TOP), (area.right_top(), WALL_TOP), (area.right_bottom(), WALL), (area.left_bottom(), WALL)] {
            wall.colored_vertex(corner, color);
        }
        wall.add_triangle(0, 1, 2);
        wall.add_triangle(0, 2, 3);
        painter.add(wall);

        let shape = self.monitor().map_or(16.0 / 9.0, |monitor| monitor.width as f32 / monitor.height as f32);
        let height = (270.0 / shape).min(150.0);
        let screen = Rect::from_center_size(area.center_top() + vec2(0.0, 118.0), vec2(height * shape, height));

        // During setup the picture shows progress, afterwards the live colours.
        let (count, placement, placed) = match &self.setup {
            Some(Setup::Place { sections, placement, placed, .. }) => (*sections, *placement, Some(placed)),
            Some(_) => (0, Placement::Beside, None),
            None => (self.config.spots.len(), self.config.placement, None),
        };
        let spots: Vec<Rect> = (0..count).map(|spot| spot_area(placement, spot, count, screen)).collect();
        let mut lit = vec![UNLIT; count];
        if let Some(placed) = placed {
            placed.iter().for_each(|&spot| lit[spot] = LAMP);
        } else {
            for (&spot, color) in self.config.spots.iter().zip(&self.colors) {
                let [r, g, b] = color.map(|channel| channel as u8);
                lit[spot] = Color32::from_rgb(r, g, b);
                glow(&painter, spots[spot].center(), 105.0, lit[spot]);
            }
        }

        let stand = Rect::from_center_size(screen.center_bottom() + vec2(0.0, 12.0), vec2(20.0, 26.0));
        painter.rect_filled(stand, 0.0, SCREEN);
        painter.rect_filled(Rect::from_center_size(stand.center_bottom(), vec2(84.0, 6.0)), 3.0, SCREEN);
        painter.rect(screen, 7.0, SCREEN, Stroke::new(1.0, WALL_TOP), StrokeKind::Outside);
        let text = painter.layout(self.screen_text(), display(19.0), CHALK, screen.width() - 24.0);
        let mut job = (*text.job).clone();
        job.halign = egui::Align::Center;
        let text = painter.layout_job(job);
        painter.galley(screen.center() - vec2(0.0, text.size().y / 2.0), text, CHALK);

        let mut clicked = None;
        for (spot, &bar) in spots.iter().enumerate() {
            let free = placed.is_some_and(|placed| !placed.contains(&spot));
            if free {
                let button = ui.interact(bar.expand(8.0), Id::unique(("spot", spot)), Sense::click());
                let name = spot_name(placement, spot, count);
                button.widget_info(|| WidgetInfo::labeled(Role::Button, true, &name));
                if button.hovered() || button.has_focus() {
                    painter.rect_stroke(bar.expand(4.0), 9.0, Stroke::new(2.0, CHALK), StrokeKind::Outside);
                }
                if button.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    clicked = Some(spot);
                }
            }
            painter.rect_filled(bar, 6.0, lit[spot]);
        }
        clicked
    }

    fn monitor(&self) -> Option<&Monitor> {
        self.monitors.iter().find(|monitor| self.config.monitor.as_ref().map_or(monitor.primary, |id| *id == monitor.id))
    }

    fn setup_controls(&mut self, ui: &mut Ui, clicked: Option<usize>) {
        let mut next = None;
        let mut finished = None;
        match self.setup.as_mut().expect("only called during setup") {
            Setup::Finding(_) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("This takes a few seconds.");
                });
            }
            Setup::NothingFound => {
                ui.label("In the Govee Home app, open your light, go to its settings and turn on LAN Control. The light and this PC must be on the same network.");
                ui.add_space(8.0);
                if ui.button("Look again").clicked() {
                    next = Some(Setup::find());
                }
            }
            Setup::PortBusy => {
                ui.label("Another program is talking to your lights, for example a different light sync app. Close it, then look again.");
                ui.add_space(8.0);
                if ui.button("Look again").clicked() {
                    next = Some(Setup::find());
                }
            }
            Setup::Choose(found) => {
                for light in found {
                    if ui.button(format!("{}  ({})", light_name(light), light.ip)).clicked() {
                        next = Some(Setup::chosen(light.clone()));
                    }
                }
            }
            Setup::Count(light, count) => {
                ui.label(format!("Goviaty does not know the {} yet. The Govee Home app shows how many sections you can color separately.", light.model));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(count).range(1..=lights::MAX_SECTIONS).suffix(" sections"));
                    if ui.button("Continue").clicked() {
                        next = Some(Setup::place(light.clone(), *count));
                    }
                });
            }
            Setup::Place { light, sections, placement, placed } => {
                ui.label(RichText::new(light_name(light)).strong());
                ui.label("One section of your lights is glowing. Click the same spot in the picture above.");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label("The lights are");
                    let before = *placement;
                    ui.selectable_value(placement, Placement::Beside, "beside the screen");
                    ui.selectable_value(placement, Placement::Below, "below the screen");
                    if *placement != before {
                        placed.clear();
                    }
                });
                ui.add_space(8.0);
                if ui.add_enabled(!placed.is_empty(), egui::Button::new("Undo last spot")).clicked() {
                    placed.pop();
                }
                if let Some(spot) = clicked {
                    placed.push(spot);
                    if placed.len() == *sections {
                        finished = Some((light.clone(), *placement, std::mem::take(placed)));
                    }
                }
            }
        }
        if self.config.is_set_up() && ui.button("Cancel").clicked() {
            self.setup = None;
            return;
        }
        if next.is_some() {
            self.setup = next;
        }
        if let Some((light, placement, spots)) = finished {
            self.setup = None;
            self.ask(&Request::Set(Config { light: Some(light), placement, spots, on: true, ..self.config.clone() }));
        }
    }

    fn controls(&mut self, ui: &mut Ui) {
        let mut config = self.config.clone();

        ui.horizontal(|ui| {
            ui.label(RichText::new("Follow the screen").font(display(20.0)).color(CHALK));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| switch(ui, &mut config.on, "Follow the screen"));
        });
        ui.add_space(10.0);
        slider(ui, "Brightness", egui::Slider::new(&mut config.brightness, 1..=100).suffix("%"));
        let mut calm = config.smoothness * 100.0;
        slider(ui, "Smoothness", egui::Slider::new(&mut calm, 0.0..=95.0).fixed_decimals(0).suffix("%"));
        config.smoothness = calm / 100.0;
        slider(ui, "Color boost", egui::Slider::new(&mut config.color_boost, 1.0..=2.5).fixed_decimals(1).suffix("×"));
        ui.add_space(6.0);

        section(ui, "Screen and lights", |ui| {
            if self.monitors.len() > 1 {
                let current = self.monitor().map_or("Not connected".into(), monitor_name);
                row(ui, "Follow", |ui| {
                    egui::ComboBox::from_id_salt("monitor").selected_text(current).show_ui(ui, |ui| {
                        for monitor in &self.monitors {
                            ui.selectable_value(&mut config.monitor, Some(monitor.id.clone()), monitor_name(monitor));
                        }
                    });
                });
            }
            row(ui, "Lights", |ui| {
                ui.label(config.light.as_ref().map(light_name).unwrap_or_default());
                if ui.button("Set up again").clicked() {
                    self.setup = Some(Setup::find());
                }
            });
        });
        section(ui, "When nothing is on screen", |ui| {
            row(ui, "Free the lights after", |ui| {
                ui.add(egui::DragValue::new(&mut config.release_after).range(0..=3600).custom_formatter(|n, _| if n == 0.0 { "Never".into() } else { format!("{n} seconds") }));
            });
            note(ui, "When the screen is black, locked or off, other apps can use the lights until a picture returns.");
            row(ui, "Tell Home Assistant", |ui| {
                let field = ui.add(egui::TextEdit::singleline(&mut self.address).hint_text("Webhook address").desired_width(f32::INFINITY));
                if field.lost_focus() {
                    config.home_assistant = self.address.trim().to_owned();
                }
            });
        });
        section(ui, "Performance", |ui| {
            slider(ui, "Updates per second", egui::Slider::new(&mut config.fps, 5..=60));
            row(ui, "Work done by", |ui| {
                ui.selectable_value(&mut config.processing, Processing::Gpu, "Graphics card");
                ui.selectable_value(&mut config.processing, Processing::Cpu, "Processor");
            });
            if self.has_efficiency_cores {
                row(ui, "Only use E-cores", |ui| {
                    switch(ui, &mut config.efficiency_cores, "Only use E-cores");
                });
            }
        });
        ui.add_space(8.0);
        row(ui, "Start with Windows", |ui| {
            let mut enabled = self.starts_with_windows;
            if switch(ui, &mut enabled, "Start with Windows").clicked() && system::start_with_windows(enabled) {
                self.starts_with_windows = enabled;
            }
        });
        if config != self.config {
            self.ask(&Request::Set(config));
        }
    }
}

impl eframe::App for Window {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.refresh();
        self.advance_setup();
        if self.unanswered > 8 {
            // The background program was quit from the tray.
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
        egui::CentralPanel::default().frame(egui::Frame::new().fill(DESK)).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let clicked = self.scene(ui);
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                egui::Frame::new().inner_margin(egui::Margin::symmetric(MARGIN as i8, 20)).show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                    if self.setup.is_some() { self.setup_controls(ui, clicked) } else { self.controls(ui) }
                });
            });
        });
        ui.ctx().request_repaint_after(REFRESH);
    }
}

fn spot_area(placement: Placement, spot: usize, count: usize, screen: Rect) -> Rect {
    const GAP: f32 = 4.0;
    match placement {
        Placement::Below => {
            let width = screen.width() / count as f32;
            Rect::from_min_size(screen.left_bottom() + vec2(spot as f32 * width + GAP / 2.0, 44.0), vec2(width - GAP, 12.0))
        }
        Placement::Beside => {
            let left = count.div_ceil(2);
            let (x, place, in_bar) = if spot < left { (screen.left() - 40.0, spot, left) } else { (screen.right() + 28.0, spot - left, count - left) };
            let height = (screen.height() + 14.0) / in_bar as f32;
            Rect::from_min_size(pos2(x, screen.bottom() + 7.0 - (place + 1) as f32 * height + GAP / 2.0), vec2(12.0, height - GAP))
        }
    }
}

fn spot_name(placement: Placement, spot: usize, count: usize) -> String {
    let left = count.div_ceil(2);
    match placement {
        Placement::Below => format!("Spot {} from the left", spot + 1),
        Placement::Beside if spot < left => format!("Left light, spot {} from the bottom", spot + 1),
        Placement::Beside => format!("Right light, spot {} from the bottom", spot - left + 1),
    }
}

fn light_name(light: &LightId) -> String {
    lights::model(&light.model).map_or(format!("Govee {}", light.model), |model| model.name.to_owned())
}

fn monitor_name(monitor: &Monitor) -> String {
    format!("{} × {}{}", monitor.width, monitor.height, if monitor.primary { ", main" } else { "" })
}

/// Light falling on the wall: added to it, fading out with distance.
fn glow(painter: &egui::Painter, center: Pos2, radius: f32, color: Color32) {
    const RINGS: [(f32, f32); 5] = [(0.0, 0.42), (0.25, 0.3), (0.5, 0.14), (0.75, 0.045), (1.0, 0.0)];
    const STEPS: u32 = 40;
    let mut mesh = Mesh::default();
    for (distance, strength) in RINGS {
        let [r, g, b, _] = color.to_array().map(|channel| (channel as f32 * strength) as u8);
        for step in 0..STEPS {
            let direction = Vec2::angled(step as f32 / STEPS as f32 * std::f32::consts::TAU);
            mesh.colored_vertex(center + direction * radius * distance, Color32::from_rgba_premultiplied(r, g, b, 0));
        }
    }
    for ring in 0..RINGS.len() as u32 - 1 {
        for step in 0..STEPS {
            let (a, b) = (ring * STEPS + step, ring * STEPS + (step + 1) % STEPS);
            mesh.add_triangle(a, b, a + STEPS);
            mesh.add_triangle(b, b + STEPS, a + STEPS);
        }
    }
    painter.add(Shape::mesh(mesh));
}

fn display(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("display".into()))
}

fn row<R>(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(vec2(140.0, 24.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.set_min_width(140.0);
            ui.label(label);
        });
        add(ui)
    })
    .inner
}

fn slider(ui: &mut Ui, label: &str, slider: egui::Slider) {
    row(ui, label, |ui| {
        ui.spacing_mut().slider_width = (ui.available_width() - 100.0).max(80.0);
        let response = ui.add(slider.trailing_fill(true));
        response.widget_info(|| WidgetInfo::labeled(Role::Slider, true, label));
    });
}

fn section(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    egui::CollapsingHeader::new(RichText::new(title).font(display(16.0)).color(CHALK)).show_unindented(ui, |ui| {
        add(ui);
        ui.add_space(8.0);
    });
}

fn note(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(13.0).color(HAZE));
}

fn switch(ui: &mut Ui, on: &mut bool, label: &str) -> Response {
    let (area, mut response) = ui.allocate_exact_size(vec2(46.0, 26.0), Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    response.widget_info(|| WidgetInfo::selected(Role::Switch, true, *on, label));
    let along = ui.ctx().animate_bool_responsive(response.id, *on);
    ui.painter().rect_filled(area, 13.0, UNLIT.lerp_to_gamma(LAMP, along));
    if response.has_focus() {
        ui.painter().rect_stroke(area.expand(2.0), 15.0, Stroke::new(2.0, CHALK), StrokeKind::Outside);
    }
    ui.painter().circle_filled(pos2(egui::lerp(area.left() + 13.0..=area.right() - 13.0, along), area.center().y), 9.5, SCREEN);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Fonts that come with Windows, and Goviaty's colours.
fn dress(context: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let mut display_fonts = fonts.families[&FontFamily::Proportional].clone();
    for (name, file) in [("Segoe UI", "segoeui.ttf"), ("Bahnschrift", "bahnschrift.ttf")] {
        let folder = std::env::var("SystemRoot").unwrap_or(r"C:\Windows".into());
        if let Ok(bytes) = std::fs::read(format!(r"{folder}\Fonts\{file}")) {
            fonts.font_data.insert(name.into(), Arc::new(FontData::from_owned(bytes)));
            if name == "Segoe UI" {
                fonts.families.get_mut(&FontFamily::Proportional).unwrap().insert(0, name.into());
            }
            display_fonts.insert(0, name.into());
        }
    }
    fonts.families.insert(FontFamily::Name("display".into()), display_fonts);
    context.set_fonts(fonts);
    context.set_theme(egui::Theme::Dark);
    context.all_styles_mut(|style| {
        style.text_styles.insert(egui::TextStyle::Body, FontId::proportional(15.0));
        style.text_styles.insert(egui::TextStyle::Button, FontId::proportional(15.0));
        style.spacing.button_padding = vec2(12.0, 5.0);
        style.spacing.interact_size.y = 26.0;
        let visuals = &mut style.visuals;
        visuals.panel_fill = DESK;
        visuals.window_fill = WALL;
        visuals.extreme_bg_color = SCREEN;
        visuals.selection.bg_fill = LAMP;
        visuals.selection.stroke = Stroke::new(1.0, SCREEN);
        let widgets = &mut visuals.widgets;
        for (widget, fill) in [
            (&mut widgets.noninteractive, DESK),
            (&mut widgets.inactive, Color32::from_rgb(0x3D, 0x42, 0x66)),
            (&mut widgets.hovered, WALL_TOP),
            (&mut widgets.active, WALL_TOP),
            (&mut widgets.open, WALL_TOP),
        ] {
            (widget.bg_fill, widget.weak_bg_fill) = (fill, fill);
            widget.fg_stroke = Stroke::new(1.5, CHALK);
            widget.bg_stroke = Stroke::NONE;
            widget.corner_radius = CornerRadius::same(6);
            widget.expansion = 0.0;
        }
        widgets.hovered.bg_stroke = Stroke::new(1.0, UNLIT);
        widgets.active.bg_stroke = Stroke::new(2.0, CHALK);
    });
}
